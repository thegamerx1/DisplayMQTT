use crate::{
    config::Config,
    discovery::{self, Publication},
    engine::SharedRuntime,
    model::Snapshot,
    protocol::{self, CommandResult, QueuedCommand},
    AppResult,
};
use rand::Rng;
use rumqttc::{
    AsyncClient, Event, Incoming, LastWill, MqttOptions, Outgoing, QoS, SubscribeFilter,
    SubscribeReasonCode, TlsConfiguration, Transport,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::SyncSender,
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
};

const ACK_TIMEOUT: Duration = Duration::from_secs(10);

/// Each attempt has one event pump and one writer. The writer may await ACKs or
/// disk I/O without starving the network pump. No old application publish queue
/// survives a failed connection; the latest snapshot rebuilds it instead.
struct Session {
    client: AsyncClient,
    events: mpsc::Receiver<Result<Event, String>>,
    pump: JoinHandle<()>,
    config: Arc<Config>,
    commands: SyncSender<QueuedCommand>,
    epoch: u64,
    ready: bool,
    birth_pending: bool,
    stop: Arc<AtomicBool>,
    awaiting_publish: bool,
    publish_id: Option<u16>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.pump.abort();
    }
}
impl Session {
    fn new(
        options: MqttOptions,
        config: Arc<Config>,
        commands: SyncSender<QueuedCommand>,
        epoch: u64,
        stop: Arc<AtomicBool>,
        current_epoch: Arc<AtomicU64>,
    ) -> Self {
        let (client, mut eventloop) = AsyncClient::new(options, 8);
        eventloop
            .network_options
            .set_connection_timeout(config.connect_timeout_seconds);
        let (sender, events) = mpsc::channel(256);
        let pump = tokio::spawn(async move {
            loop {
                match eventloop.poll().await {
                    Ok(event) => {
                        let done = matches!(event, Event::Outgoing(Outgoing::Disconnect));
                        // A hostile message flood cannot block keepalive. Failing
                        // the epoch closes the transport and invokes normal retry.
                        if sender.try_send(Ok(event)).is_err() {
                            log::error!(
                                "MQTT event queue saturated/closed; dropping this connection"
                            );
                            break;
                        }
                        if done {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = sender.try_send(Err(format!("{error:?}")));
                        break;
                    }
                }
            }
            let _ = current_epoch.compare_exchange(
                epoch,
                epoch + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        });
        Self {
            client,
            events,
            pump,
            config,
            commands,
            epoch,
            ready: false,
            birth_pending: false,
            stop,
            awaiting_publish: false,
            publish_id: None,
        }
    }
    async fn receive(&mut self) -> Result<Event, String> {
        let event = self
            .events
            .recv()
            .await
            .ok_or("MQTT event pump stopped")??;
        if let Event::Incoming(Incoming::Publish(publish)) = &event {
            if self.config.discovery_enabled
                && publish.topic == self.config.home_assistant_status_topic
            {
                if publish.payload.as_ref() == self.config.home_assistant_online_payload.as_bytes()
                {
                    self.birth_pending = true;
                }
            } else if self.ready && !self.stop.load(Ordering::Acquire) {
                match protocol::parse_command(
                    &self.config.effective_base_topic(),
                    &publish.topic,
                    &publish.payload,
                    publish.retain,
                ) {
                    Ok(command) => {
                        let queued = QueuedCommand {
                            command,
                            received_at: Instant::now(),
                            connection_epoch: self.epoch,
                        };
                        if self.commands.try_send(queued).is_err() {
                            log::warn!("Command queue saturated/closed; command rejected");
                        }
                    }
                    Err(error) => log::warn!("MQTT command rejected: {error}"),
                }
            } else {
                log::warn!("MQTT command rejected while the agent is reconciling or stopping");
            }
        }
        Ok(event)
    }
    async fn start(&mut self) -> Result<(), String> {
        let timeout = Duration::from_secs(self.config.connect_timeout_seconds + 2);
        match tokio::time::timeout(timeout, self.receive())
            .await
            .map_err(|_| "CONNACK timed out")??
        {
            Event::Incoming(Incoming::ConnAck(ack)) => log::info!(
                "MQTT connected; epoch={}, session_present={}",
                self.epoch,
                ack.session_present
            ),
            _ => return Err("Expected CONNACK".into()),
        }
        let mut filters = vec![SubscribeFilter::new(
            format!("{}/monitors/+/+/set", self.config.effective_base_topic()),
            QoS::AtLeastOnce,
        )];
        if self.config.discovery_enabled {
            filters.push(SubscribeFilter::new(
                self.config.home_assistant_status_topic.clone(),
                QoS::AtLeastOnce,
            ));
        }
        let expected = filters.len();
        self.client
            .subscribe_many(filters)
            .await
            .map_err(|e| e.to_string())?;
        tokio::time::timeout(ACK_TIMEOUT, async {
            loop {
                if let Event::Incoming(Incoming::SubAck(ack)) = self.receive().await? {
                    if ack.return_codes.len() != expected
                        || ack
                            .return_codes
                            .iter()
                            .any(|code| matches!(code, SubscribeReasonCode::Failure))
                    {
                        return Err(
                            "Required MQTT subscription was rejected; check broker ACL".into()
                        );
                    }
                    log::info!("All {expected} MQTT subscriptions acknowledged");
                    return Ok(());
                }
            }
        })
        .await
        .map_err(|_| "SUBACK timed out".to_string())?
    }
    async fn publish(&mut self, message: &Publication, timeout: Duration) -> Result<(), String> {
        // There is exactly one application PUBLISH in flight. Its Outgoing event
        // supplies the packet ID; only that packet's PUBACK confirms delivery.
        if self.awaiting_publish {
            return Err("An application publication is already awaiting acknowledgement".into());
        }
        self.client
            .try_publish(
                &message.topic,
                QoS::AtLeastOnce,
                message.retain,
                message.payload.clone(),
            )
            .map_err(|e| e.to_string())?;
        self.awaiting_publish = true;
        self.publish_id = None;
        self.wait_publish_ack(timeout).await
    }
    async fn wait_publish_ack(&mut self, timeout: Duration) -> Result<(), String> {
        tokio::time::timeout(timeout, async {
            loop {
                match self.receive().await? {
                    Event::Outgoing(Outgoing::Publish(id)) => self.publish_id = Some(id),
                    Event::Incoming(Incoming::PubAck(ack)) if self.publish_id == Some(ack.pkid) => {
                        self.awaiting_publish = false;
                        self.publish_id = None;
                        return Ok(());
                    }
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| "PUBACK timed out".to_string())?
    }
    async fn shutdown(&mut self) {
        self.ready = false;
        if self.awaiting_publish && self.wait_publish_ack(Duration::from_secs(2)).await.is_err() {
            return;
        }
        let offline = Publication::text(
            format!("{}/status", self.config.effective_base_topic()),
            b"offline".to_vec(),
            3,
        );
        if let Err(error) = self.publish(&offline, Duration::from_secs(3)).await {
            // A normal DISCONNECT suppresses LWT. Preserve LWT by dropping the
            // transport if we could not confirm the retained offline publish.
            log::warn!("Offline state was not acknowledged; closing transport and leaving LWT active: {error}");
            return;
        }
        if self.client.disconnect().await.is_ok() {
            let _ = tokio::time::timeout(Duration::from_secs(2), async {
                while !matches!(self.receive().await?, Event::Outgoing(Outgoing::Disconnect)) {}
                Ok::<(), String>(())
            })
            .await;
        }
    }
    async fn close(&mut self) {
        self.pump.abort();
        let _ = (&mut self.pump).await;
    }
}

pub fn options(config: &Config) -> AppResult<MqttOptions> {
    let mut options = MqttOptions::new(
        config.effective_client_id(),
        &config.broker_host,
        config.broker_port,
    );
    options.set_keep_alive(Duration::from_secs(u64::from(config.keep_alive_seconds)));
    // Commands are interactive. Clean sessions deliberately avoid queued old
    // commands and obsolete subscriptions; every connect rebuilds subscriptions.
    options.set_clean_session(true);
    options.set_max_packet_size(64 * 1024, 64 * 1024);
    options.set_inflight(8);
    options.set_last_will(LastWill::new(
        format!("{}/status", config.effective_base_topic()),
        "offline",
        QoS::AtLeastOnce,
        true,
    ));
    if let Some(username) = &config.username {
        options.set_credentials(username, config.password.as_deref().unwrap_or(""));
    }
    if config.use_encryption {
        let tls = if let Some(path) = &config.ca_certificate_path {
            let ca = std::fs::read(path)?;
            native_tls::Certificate::from_pem(&ca)?;
            TlsConfiguration::SimpleNative {
                ca,
                client_auth: None,
            }
        } else {
            TlsConfiguration::Native
        };
        options.set_transport(Transport::tls_with_config(tls));
    }
    Ok(options)
}

/// Bounded exponential full jitter. Reset is controlled by stable session time,
/// never merely by receiving a single successful CONNACK.
pub fn backoff_cap(minimum: u64, maximum: u64, attempt: u32) -> u64 {
    minimum
        .saturating_mul(1u64.checked_shl(attempt.min(63)).unwrap_or(u64::MAX))
        .min(maximum)
}

pub struct RunContext {
    pub config: Arc<Config>,
    pub runtime: SharedRuntime,
    pub state_path: PathBuf,
    pub snapshots: watch::Receiver<Snapshot>,
    pub commands: SyncSender<QueuedCommand>,
    pub results: mpsc::Receiver<CommandResult>,
    pub epoch: Arc<AtomicU64>,
    pub stop: Arc<AtomicBool>,
    pub shutdown: watch::Receiver<bool>,
}

pub async fn run(mut context: RunContext) -> AppResult<()> {
    let options = options(&context.config)?;
    let mut attempt = 0u32;
    let mut shutdown = context.shutdown.clone();
    while !*context.shutdown.borrow() {
        while context.results.try_recv().is_ok() {
            log::debug!("Discarding a command result from a disconnected epoch");
        }
        let epoch = context.epoch.fetch_add(1, Ordering::AcqRel) + 1;
        log::info!(
            "Connecting to {}:{}; client_id={}, epoch={epoch}, protocol=3.1.1, tls={}",
            context.config.broker_host,
            context.config.broker_port,
            context.config.effective_client_id(),
            context.config.use_encryption
        );
        let started = Instant::now();
        let mut session = Session::new(
            options.clone(),
            context.config.clone(),
            context.commands.clone(),
            epoch,
            context.stop.clone(),
            context.epoch.clone(),
        );
        let result = tokio::select! {
            result = connected(&mut session, &mut context) => result,
            _ = shutdown.changed() => Ok(()),
        };
        context.epoch.fetch_add(1, Ordering::AcqRel); // invalidate queued old commands
        if *context.shutdown.borrow() {
            session.shutdown().await;
            session.close().await;
            log::info!("MQTT stopped");
            break;
        }
        session.close().await;
        drop(session);
        let error = result.err().unwrap_or_else(|| "Connection ended".into());
        if started.elapsed() >= Duration::from_secs(60) {
            attempt = 0;
        }
        let cap = backoff_cap(
            context.config.reconnect_min_seconds,
            context.config.reconnect_max_seconds,
            attempt,
        );
        let classified = error.to_ascii_lowercase();
        let configuration_failure = [
            "notauthorized",
            "badusernamepassword",
            "tls",
            "certificate",
            "acl",
        ]
        .iter()
        .any(|s| classified.contains(s));
        let delay = if configuration_failure {
            Duration::from_secs(cap.max(30))
        } else {
            Duration::from_millis(rand::thread_rng().gen_range(0..=cap.saturating_mul(1000)))
        };
        log::warn!(
            "MQTT disconnected; epoch={epoch}, attempt={attempt}, retry_in_ms={}: {error}",
            delay.as_millis()
        );
        attempt = attempt.saturating_add(1);
        tokio::select! { _ = tokio::time::sleep(delay) => {}, _ = shutdown.changed() => {} }
    }
    Ok(())
}

async fn connected(session: &mut Session, context: &mut RunContext) -> Result<(), String> {
    session.start().await?;
    let mut cache: BTreeMap<String, Publication> = BTreeMap::new();
    let mut pending = BTreeMap::new();
    let mut ready = false;
    let mut birth_due = None;
    let mut refresh = true;
    let mut stale_projected = false;
    loop {
        if refresh {
            let source = context.snapshots.borrow_and_update().clone();
            stale_projected = snapshot_is_stale(&source, &context.config);
            let snapshot = project_snapshot(&source, &context.config);
            let mut desired = prepare_discovery(
                &context.config,
                &snapshot,
                &context.runtime,
                &context.state_path,
            )
            .await
            .map_err(|e| e.to_string())?;
            desired.extend(discovery::states(&context.config, &snapshot));
            // Replace, rather than append: a value can revert to the ACKed
            // value while an obsolete different value is still pending.
            pending = pending_publications(desired, &cache);
            refresh = false;
        }
        if session.birth_pending && birth_due.is_none() {
            session.birth_pending = false;
            birth_due = Some(
                Instant::now() + Duration::from_millis(rand::thread_rng().gen_range(250..=5000)),
            );
            log::info!("Home Assistant birth received; scheduled coalesced state reconciliation");
        }
        if let Some(topic) = pending
            .values()
            .min_by_key(|publication| publication.priority)
            .map(|p| p.topic.clone())
        {
            let publication = pending.remove(&topic).unwrap();
            let clear_old_retained = publication.priority == 1
                && !publication.retain
                && context
                    .runtime
                    .lock()
                    .unwrap()
                    .retained_discovery_topics
                    .contains(&topic);
            if clear_old_retained {
                let clear = Publication::text(topic.clone(), Vec::new(), 0);
                session.publish(&clear, ACK_TIMEOUT).await?;
                clear_retention_ownership(&topic, &context.runtime, &context.state_path)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            session.publish(&publication, ACK_TIMEOUT).await?;
            if publication.priority == 0 {
                finish_cleanup(&publication, &context.runtime, &context.state_path)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            cache.insert(topic, publication);
            // Recompute from the newest snapshot rather than draining an old
            // backlog when hardware changes during a reconciliation pass.
            // Bootstrap has a finite snapshot barrier; continuous changes must
            // not prevent the agent from ever reaching readiness.
            if ready && context.snapshots.has_changed().unwrap_or(false) {
                refresh = true;
            }
            continue;
        }
        if !ready {
            let online = Publication::text(
                format!("{}/status", context.config.effective_base_topic()),
                b"online".to_vec(),
                3,
            );
            session.publish(&online, ACK_TIMEOUT).await?;
            session.ready = true;
            ready = true;
            log::info!("MQTT ready; subscriptions, discovery and state acknowledged");
        }
        tokio::select! {
            event = session.receive() => { event?; },
            changed = context.snapshots.changed() => { changed.map_err(|_| "DDC worker stopped")?; refresh = true; },
            Some(result) = context.results.recv() => {
                let publication = Publication { topic: format!("{}/result", protocol::monitor_root(&context.config.effective_base_topic(), &result.monitor_id)), payload: serde_json::to_vec(&result).unwrap(), retain: false, priority: 2 };
                session.publish(&publication, ACK_TIMEOUT).await?;
            },
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if snapshot_is_stale(&context.snapshots.borrow(), &context.config) != stale_projected { refresh = true; }
                if birth_due.is_some_and(|due| Instant::now() >= due) {
                    birth_due = None;
                    // Retained discovery is replayed by the broker. For the
                    // non-retained policy explicitly reannounce it on Birth.
                    if !context.config.discovery_retain { cache.clear(); }
                    else { cache.retain(|_, p| p.priority == 1); }
                    refresh = true;
                }
            }
        }
    }
}

pub fn pending_publications(
    desired: BTreeMap<String, Publication>,
    acknowledged: &BTreeMap<String, Publication>,
) -> BTreeMap<String, Publication> {
    desired
        .into_iter()
        .filter(|(topic, publication)| acknowledged.get(topic) != Some(publication))
        .collect()
}

fn snapshot_is_stale(snapshot: &Snapshot, config: &Config) -> bool {
    crate::model::unix_ms().saturating_sub(snapshot.updated_at)
        > (config.poll_interval_ms.saturating_mul(3)).max(30_000)
}
pub fn project_snapshot(snapshot: &Snapshot, config: &Config) -> Snapshot {
    let mut projected = snapshot.clone();
    if snapshot_is_stale(snapshot, config) {
        projected.backend_error =
            Some("DDC worker state is stale; a native driver call may be blocked".into());
        for monitor in projected.monitors.values_mut() {
            monitor.invalidate("Hardware observation is stale");
        }
    }
    projected
}

async fn prepare_discovery(
    config: &Config,
    snapshot: &Snapshot,
    runtime: &SharedRuntime,
    path: &Path,
) -> AppResult<BTreeMap<String, Publication>> {
    let mut publications = discovery::configs(config, snapshot);
    let topics: std::collections::BTreeSet<_> = publications.keys().cloned().collect();
    let runtime = runtime.clone();
    let path = path.to_path_buf();
    let instance = config.instance_id.clone();
    let availability = format!("{}/status", config.effective_base_topic());
    let current_availability = availability.clone();
    let retain = config.discovery_retain;
    let (old, old_availability) = tokio::task::spawn_blocking(move || -> AppResult<_> {
        let mut state = runtime.lock().unwrap();
        let old = state.discovery_topics.clone();
        let old_availability = state.availability_topics.clone();
        let before = state.discovery_topics.len();
        let retained_before = state.retained_discovery_topics.len();
        if retain {
            state
                .retained_discovery_topics
                .extend(topics.iter().cloned());
        }
        state.discovery_topics.extend(topics);
        let availability_changed = state.availability_topics.insert(availability);
        if state.discovery_topics.len() > 2048 || state.availability_topics.len() > 64 {
            return Err("Discovery ownership registry exceeds its safety bound".into());
        }
        if state.discovery_topics.len() != before
            || state.retained_discovery_topics.len() != retained_before
            || availability_changed
        {
            state.save(&path)?;
        }
        Ok((old, old_availability))
    })
    .await??;
    for topic in old {
        if !publications.contains_key(&topic) && discovery::owns_discovery_topic(&topic, &instance)
        {
            let object = topic.rsplit('/').nth(1).unwrap_or_default();
            if let Some(id) = object.strip_prefix(&format!("displaymqtt-{instance}-")) {
                if !snapshot.monitors.contains_key(id) {
                    let root = protocol::monitor_root(&config.effective_base_topic(), id);
                    for suffix in [
                        "status",
                        "ddc/status",
                        "brightness/status",
                        "contrast/status",
                        "power/status",
                    ] {
                        let retired = format!("{root}/{suffix}");
                        publications.insert(
                            retired.clone(),
                            Publication::text(retired, b"offline".to_vec(), 0),
                        );
                    }
                    for suffix in ["state", "capabilities", "brightness", "contrast", "power"] {
                        let retired = format!("{root}/{suffix}");
                        publications
                            .insert(retired.clone(), Publication::text(retired, Vec::new(), 0));
                    }
                }
            }
            // Ownership remains durable until the broker acknowledges cleanup;
            // a crash before then repeats the idempotent deletion.
            publications.insert(topic.clone(), Publication::text(topic, Vec::new(), 0));
        }
    }
    for topic in old_availability {
        if topic != current_availability
            && crate::config::validate_topic("previous availability", &topic).is_ok()
        {
            publications.insert(
                topic.clone(),
                Publication::text(topic, b"offline".to_vec(), 0),
            );
        }
    }
    Ok(publications)
}

async fn finish_cleanup(
    publication: &Publication,
    runtime: &SharedRuntime,
    path: &Path,
) -> AppResult<()> {
    let runtime = runtime.clone();
    let path = path.to_path_buf();
    let topic = publication.topic.clone();
    tokio::task::spawn_blocking(move || -> AppResult<()> {
        let mut state = runtime.lock().unwrap();
        let changed =
            state.discovery_topics.remove(&topic) | state.availability_topics.remove(&topic);
        state.retained_discovery_topics.remove(&topic);
        if changed {
            state.save(&path)?;
        }
        Ok(())
    })
    .await?
}

async fn clear_retention_ownership(
    topic: &str,
    runtime: &SharedRuntime,
    path: &Path,
) -> AppResult<()> {
    let runtime = runtime.clone();
    let path = path.to_path_buf();
    let topic = topic.to_owned();
    tokio::task::spawn_blocking(move || -> AppResult<()> {
        let mut state = runtime.lock().unwrap();
        if state.retained_discovery_topics.remove(&topic) {
            state.save(&path)?;
        }
        Ok(())
    })
    .await?
}
