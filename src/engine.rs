use crate::{
    backend::Backend,
    config::Config,
    model::{unix_ms, Feature, MonitorState, PowerState, Snapshot, Value},
    protocol::{Command, CommandResult, CommandStatus, QueuedCommand},
    storage::RuntimeState,
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{mpsc as async_mpsc, watch};

pub type SharedRuntime = Arc<Mutex<RuntimeState>>;
pub struct Worker {
    pub commands: mpsc::SyncSender<QueuedCommand>,
    pub snapshots: watch::Receiver<Snapshot>,
    pub results: async_mpsc::Receiver<CommandResult>,
    pub thread: thread::JoinHandle<()>,
}

pub struct Engine {
    backend: Box<dyn Backend>,
    config: Arc<Config>,
    pub snapshot: Snapshot,
    completed: VecDeque<(Command, CommandResult, Instant)>,
}
impl Engine {
    pub fn new(backend: Box<dyn Backend>, config: Arc<Config>, mut snapshot: Snapshot) -> Self {
        snapshot.monitors.retain(|id, _| config.monitor_enabled(id));
        // A persisted observation is history, never a fresh hardware reading.
        for monitor in snapshot.monitors.values_mut() {
            monitor.present = false;
            monitor.invalidate("Awaiting a fresh hardware reading");
        }
        snapshot.updated_at = unix_ms();
        Self {
            backend,
            config,
            snapshot,
            completed: VecDeque::new(),
        }
    }
    pub fn rescan(&mut self, forgotten: &std::collections::BTreeSet<String>) {
        match self.backend.enumerate() {
            Ok(descriptors) => {
                self.snapshot.backend_error = None;
                let mut present = std::collections::BTreeSet::new();
                for mut descriptor in descriptors {
                    if !self.config.monitor_enabled(&descriptor.id)
                        || forgotten.contains(&descriptor.id)
                    {
                        continue;
                    }
                    if let Some(name) = self
                        .config
                        .monitors
                        .get(&descriptor.id)
                        .and_then(|m| m.name.clone())
                    {
                        descriptor.name = name;
                    }
                    let id = descriptor.id.clone();
                    if !self.snapshot.monitors.contains_key(&id)
                        && self.snapshot.monitors.len() >= self.config.max_monitors
                    {
                        log::warn!("Monitor inventory limit reached; ignoring {id}. Forget unused monitors to free a slot.");
                        continue;
                    }
                    present.insert(id.clone());
                    match self.snapshot.monitors.get_mut(&id) {
                        Some(monitor) => {
                            descriptor
                                .capabilities
                                .merge(&monitor.descriptor.capabilities);
                            monitor.descriptor = descriptor;
                            monitor.present = true;
                        }
                        None => {
                            self.snapshot
                                .monitors
                                .insert(id, MonitorState::new(descriptor));
                        }
                    }
                }
                self.snapshot
                    .monitors
                    .retain(|id, _| !forgotten.contains(id) && self.config.monitor_enabled(id));
                for (id, monitor) in &mut self.snapshot.monitors {
                    if !present.contains(id) {
                        monitor.present = false;
                        monitor.invalidate("Monitor disconnected or not enumerable");
                    }
                }
            }
            Err(error) => {
                self.snapshot.backend_error = Some(error.to_string());
                for monitor in self.snapshot.monitors.values_mut() {
                    monitor.present = false;
                    monitor.invalidate("Monitor enumeration failed");
                }
                log::warn!("Monitor enumeration failed: {error}");
            }
        }
    }
    pub fn poll(&mut self) {
        let now = unix_ms();
        for (id, monitor) in &mut self.snapshot.monitors {
            if !monitor.present {
                continue;
            }
            let mut reachable = false;
            for feature in Feature::ALL {
                if !monitor.descriptor.capabilities.supports(feature) {
                    continue;
                }
                let state = monitor.features.entry(feature).or_default();
                match self.backend.read(id, feature) {
                    Ok(raw) => {
                        reachable = true;
                        if let Err(error) = state.observe(feature, raw, now) {
                            state.invalidate(error);
                        }
                    }
                    Err(error) => state.invalidate(error.to_string()),
                }
            }
            monitor.ddc_reachable = reachable;
            if reachable {
                monitor.last_seen = Some(now);
            }
        }
        self.snapshot.updated_at = now;
    }
    pub fn execute(&mut self, queued: QueuedCommand, current_epoch: u64) -> CommandResult {
        let command = queued.command;
        let reject = |message: &str| {
            CommandResult::new(
                &command,
                CommandStatus::Rejected,
                None,
                Some(message.into()),
            )
        };
        if queued.connection_epoch != current_epoch
            || queued.received_at.elapsed() > Duration::from_secs(self.config.command_ttl_seconds)
            || command.expires_at.is_some_and(|t| t <= unix_ms())
        {
            return reject("Command expired or belongs to a disconnected MQTT connection");
        }
        self.completed
            .retain(|(_, _, time)| time.elapsed() < Duration::from_secs(600));
        if let Some(request_id) = &command.request_id {
            if let Some((previous, result, _)) = self
                .completed
                .iter()
                .find(|(previous, _, _)| previous.request_id.as_ref() == Some(request_id))
            {
                return if previous == &command {
                    result.clone()
                } else {
                    reject("request_id was already used for a different command")
                };
            }
        }
        let deadline = queued.received_at + Duration::from_secs(self.config.command_ttl_seconds);
        let result = self.apply(&command, deadline);
        if command.request_id.is_some() {
            if self.completed.len() >= 256 {
                self.completed.pop_front();
            }
            self.completed
                .push_back((command, result.clone(), Instant::now()));
        }
        result
    }
    fn apply(&mut self, command: &Command, deadline: Instant) -> CommandResult {
        let reject = |message: &str| {
            CommandResult::new(command, CommandStatus::Rejected, None, Some(message.into()))
        };
        let Some(monitor) = self.snapshot.monitors.get_mut(&command.monitor_id) else {
            return reject("Unknown monitor");
        };
        if !monitor.present || !monitor.descriptor.capabilities.supports(command.feature) {
            return reject("Monitor not present or control not supported");
        }
        let native = match (&command.value, command.feature) {
            (Value::Percent(percent), Feature::Brightness | Feature::Contrast)
                if *percent <= 100 =>
            {
                // Refresh the range rather than using a persisted/stale maximum.
                match self.backend.read(&command.monitor_id, command.feature) {
                    Ok(raw)
                        if raw.maximum > 0
                            && raw.maximum <= u16::MAX as u32
                            && raw.current <= raw.maximum =>
                    {
                        (u64::from(raw.maximum) * u64::from(*percent) + 50) as u32 / 100
                    }
                    _ => return reject("Cannot read a usable native range for this control"),
                }
            }
            (Value::Power(PowerState::On), Feature::Power) => 1,
            (Value::Power(PowerState::Off), Feature::Power) => {
                let selected = self.config.off_value(&command.monitor_id);
                if !monitor.descriptor.capabilities.power_off_values.is_empty()
                    && !monitor
                        .descriptor
                        .capabilities
                        .power_off_values
                        .contains(&selected)
                {
                    return reject("Configured PowerOffValue was not advertised by this monitor; check capabilities and configure 4 or 5");
                }
                selected
            }
            _ => return reject("Invalid control/value combination"),
        };
        if Instant::now() >= deadline || command.expires_at.is_some_and(|t| t <= unix_ms()) {
            return reject("Command expired while reading monitor range");
        }
        let state = monitor.features.entry(command.feature).or_default();
        state.desired = Some(command.value.clone());
        if let Err(error) = self
            .backend
            .write(&command.monitor_id, command.feature, native)
        {
            state.invalidate(error.to_string());
            return CommandResult::new(
                command,
                CommandStatus::Failed,
                None,
                Some(error.to_string()),
            );
        }
        if command.feature == Feature::Power {
            // Power changes can invalidate all observations, not just D6.
            monitor.invalidate("Awaiting readback after power command");
        }
        // Allow the panel to apply a new setting. A second read handles normal
        // firmware latency without unbounded retries or invented success.
        let mut last_error = None;
        let mut confirmed = None;
        for delay in [100, 250] {
            thread::sleep(Duration::from_millis(delay));
            let state = monitor.features.entry(command.feature).or_default();
            match self.backend.read(&command.monitor_id, command.feature) {
                Ok(raw) => match state.observe(command.feature, raw, unix_ms()) {
                    Ok(()) => {
                        monitor.ddc_reachable = true;
                        monitor.last_seen = Some(unix_ms());
                        confirmed = state.value.clone();
                        let matches = if command.feature == Feature::Power {
                            // 0x05 is a write-only off request; a readable 0x04
                            // confirms OFF even though its raw code differs.
                            state.value.as_ref() == Some(&command.value)
                        } else {
                            raw.current.abs_diff(native) <= 1
                        };
                        if matches {
                            self.snapshot.updated_at = unix_ms();
                            return CommandResult::new(
                                command,
                                CommandStatus::Applied,
                                confirmed,
                                None,
                            );
                        }
                        last_error = Some("Readback does not yet match the requested value".into());
                    }
                    Err(error) => {
                        state.invalidate(error.clone());
                        last_error = Some(error);
                    }
                },
                Err(error) => {
                    state.invalidate(error.to_string());
                    last_error = Some(error.to_string());
                }
            }
        }
        self.snapshot.updated_at = unix_ms();
        CommandResult::new(
            command,
            CommandStatus::SentUnconfirmed,
            confirmed,
            last_error,
        )
    }
}

pub fn spawn(
    config: Arc<Config>,
    backend: Box<dyn Backend>,
    runtime: SharedRuntime,
    state_path: PathBuf,
    epoch: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
) -> Worker {
    let initial = runtime.lock().unwrap().snapshot.clone();
    let mut engine = Engine::new(backend, config.clone(), initial);
    let (snapshots_tx, snapshots) = watch::channel(engine.snapshot.clone());
    let (commands, commands_rx) = mpsc::sync_channel::<QueuedCommand>(32);
    let (results_tx, results) = async_mpsc::channel(128);
    let thread = thread::Builder::new()
        .name("displaymqtt-ddc".into())
        .spawn(move || {
            let mut next_scan = Instant::now();
            let mut next_poll = Instant::now();
            while !stop.load(Ordering::Acquire) {
                let mut changed = false;
                if Instant::now() >= next_scan {
                    let forgotten = runtime.lock().unwrap().forgotten_monitors.clone();
                    engine.rescan(&forgotten);
                    next_scan =
                        Instant::now() + Duration::from_secs(config.rescan_interval_seconds);
                    next_poll = Instant::now();
                    changed = true;
                }
                if Instant::now() >= next_poll {
                    engine.poll();
                    next_poll = Instant::now() + Duration::from_millis(config.poll_interval_ms);
                    changed = true;
                }
                if changed {
                    publish_snapshot(&engine.snapshot, &snapshots_tx, &runtime, &state_path);
                }
                match commands_rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(command) => {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        let result = engine.execute(command, epoch.load(Ordering::Acquire));
                        // Bound result buffering independently from the latest-state
                        // watch channel. Failure is explicit; results are not durable.
                        if results_tx.try_send(result).is_err() {
                            log::warn!("Command result queue full/closed; result dropped");
                        }
                        publish_snapshot(&engine.snapshot, &snapshots_tx, &runtime, &state_path);
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
        })
        .expect("Cannot create DDC worker");
    Worker {
        commands,
        snapshots,
        results,
        thread,
    }
}

fn publish_snapshot(
    snapshot: &Snapshot,
    sender: &watch::Sender<Snapshot>,
    runtime: &SharedRuntime,
    path: &std::path::Path,
) {
    sender.send_replace(snapshot.clone());
    let mut state = runtime.lock().unwrap();
    state.snapshot = snapshot.clone();
    if let Err(error) = state.save(path) {
        log::error!("Cannot persist runtime state: {error}");
    }
}
