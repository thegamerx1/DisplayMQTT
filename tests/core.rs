use displaymqtt::{
    backend::{mock::MockBackend, Backend, BackendError},
    capabilities,
    config::Config,
    discovery,
    engine::Engine,
    identity,
    model::{Feature, MonitorDescriptor, PowerState, RawValue, Snapshot, Value},
    protocol::{parse_command, CommandStatus, QueuedCommand},
    storage::RuntimeState,
};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn config() -> Arc<Config> {
    Arc::new(Config {
        instance_id: "test-pc".into(),
        ..Config::default()
    })
}
fn queued(payload: &str, feature: &str) -> QueuedCommand {
    QueuedCommand {
        command: parse_command(
            "test",
            &format!("test/monitors/monitor-simulated/{feature}/set"),
            payload.as_bytes(),
            false,
        )
        .unwrap(),
        received_at: Instant::now(),
        connection_epoch: 7,
    }
}
fn engine(backend: Box<dyn Backend>) -> Engine {
    let mut engine = Engine::new(backend, config(), Snapshot::default());
    engine.rescan(&Default::default());
    engine.poll();
    engine
}

#[test]
fn capabilities_do_not_mistake_nested_values_for_feature_codes() {
    let caps = capabilities::parse("(model(10 12 D6) vcp(60(10 12) D6(01 04 05) 10))");
    assert!(caps.brightness && caps.power);
    assert!(!caps.contrast);
    assert_eq!(caps.power_off_values, vec![4, 5]);
    assert_eq!(capabilities::parse("(model(10 12 D6))"), Default::default());
}

#[test]
fn commands_are_strict_and_confined_to_this_instance() {
    for payload in [
        "-1",
        "101",
        "50.0",
        "NaN",
        "true",
        "null",
        "\"50\"",
        "1e1",
        "999999999999999999999999999999",
    ] {
        assert!(
            parse_command(
                "test",
                "test/monitors/a/brightness/set",
                payload.as_bytes(),
                false
            )
            .is_err(),
            "{payload}"
        );
    }
    for payload in ["off", "on", "0", "1", " ON", "OFF\n", "toggle", "garbage"] {
        assert!(parse_command(
            "test",
            "test/monitors/a/power/set",
            payload.as_bytes(),
            false
        )
        .is_err());
    }
    for topic in [
        "test2/monitors/a/power/set",
        "test/monitors/a/power/set/extra",
        "test/monitors//power/set",
        "test/monitors/a/input/set",
    ] {
        assert!(parse_command("test", topic, b"ON", false).is_err());
    }
    assert!(parse_command("test", "test/monitors/a/power/set", b"ON", true).is_err());
    assert!(parse_command(
        "test",
        "test/monitors/a/power/set",
        br#"{"value":"ON","expires_at":1}"#,
        false
    )
    .is_err());
    assert!(parse_command(
        "test",
        "test/monitors/a/power/set",
        br#"{"value":"ON","extra":1}"#,
        false
    )
    .is_err());
}

#[test]
fn expired_or_disconnected_commands_cannot_touch_hardware() {
    let mut engine = engine(Box::new(MockBackend::default()));
    let mut command = queued("20", "brightness");
    command.received_at = Instant::now() - Duration::from_secs(30);
    assert!(matches!(
        engine.execute(command, 7).status,
        CommandStatus::Rejected
    ));
    assert!(matches!(
        engine.execute(queued("20", "brightness"), 8).status,
        CommandStatus::Rejected
    ));
    assert_eq!(
        engine.snapshot.monitors["monitor-simulated"].features[&Feature::Brightness].value,
        Some(Value::Percent(50))
    );
}

#[test]
fn power_off_that_cuts_ddc_becomes_unknown_and_wake_is_attempted() {
    let mut backend = MockBackend::default();
    backend.off_disconnects = true;
    let mut engine = engine(Box::new(backend));
    let result = engine.execute(queued("OFF", "power"), 7);
    assert!(matches!(result.status, CommandStatus::SentUnconfirmed));
    let monitor = &engine.snapshot.monitors["monitor-simulated"];
    assert_eq!(monitor.features[&Feature::Power].value, None);
    assert_eq!(
        monitor.features[&Feature::Power].last_confirmed,
        Some(Value::Power(PowerState::On))
    );
    assert_eq!(monitor.features[&Feature::Brightness].value, None);
    let result = engine.execute(queued("ON", "power"), 7);
    assert!(matches!(result.status, CommandStatus::Failed)); // write attempted, not gated by read availability
    let configs = discovery::configs(&config(), &engine.snapshot);
    let document: serde_json::Value =
        serde_json::from_slice(&configs.values().next().unwrap().payload).unwrap();
    assert_eq!(
        document["components"]["power_on"]["availability_topic"],
        "displaymqtt/test-pc/status"
    );
}

struct ScaledBackend {
    mock: MockBackend,
    value: Arc<Mutex<u32>>,
    writes: Arc<Mutex<usize>>,
}
impl Backend for ScaledBackend {
    fn enumerate(&mut self) -> Result<Vec<MonitorDescriptor>, BackendError> {
        self.mock.enumerate()
    }
    fn read(&mut self, id: &str, feature: Feature) -> Result<RawValue, BackendError> {
        if feature == Feature::Brightness {
            Ok(RawValue {
                current: *self.value.lock().unwrap(),
                maximum: 255,
            })
        } else if feature == Feature::Contrast {
            Err(BackendError::new("Contrast unavailable"))
        } else {
            self.mock.read(id, feature)
        }
    }
    fn write(&mut self, id: &str, feature: Feature, value: u32) -> Result<(), BackendError> {
        *self.writes.lock().unwrap() += 1;
        if feature == Feature::Brightness {
            *self.value.lock().unwrap() = value.saturating_sub(1);
            Ok(())
        } else {
            self.mock.write(id, feature, value)
        }
    }
}

#[test]
fn scales_native_ranges_confirms_quantization_and_deduplicates_requests() {
    let value = Arc::new(Mutex::new(128));
    let writes = Arc::new(Mutex::new(0));
    let mut engine = engine(Box::new(ScaledBackend {
        mock: MockBackend::default(),
        value: value.clone(),
        writes: writes.clone(),
    }));
    let payload = r#"{"value":50,"request_id":"request-1"}"#;
    let result = engine.execute(queued(payload, "brightness"), 7);
    assert!(matches!(result.status, CommandStatus::Applied));
    assert_eq!(*value.lock().unwrap(), 127);
    assert!(matches!(
        engine.execute(queued(payload, "brightness"), 7).status,
        CommandStatus::Applied
    ));
    assert_eq!(*writes.lock().unwrap(), 1);
    assert!(matches!(
        engine
            .execute(
                queued(r#"{"value":60,"request_id":"request-1"}"#, "brightness"),
                7
            )
            .status,
        CommandStatus::Rejected
    ));
    *value.lock().unwrap() = 255; // physical OSD change
    engine.poll();
    assert_eq!(
        engine.snapshot.monitors["monitor-simulated"].features[&Feature::Brightness].value,
        Some(Value::Percent(100))
    );
    assert!(
        engine.snapshot.monitors["monitor-simulated"].features[&Feature::Contrast]
            .value
            .is_none()
    );
    assert!(engine.snapshot.monitors["monitor-simulated"].ddc_reachable);
    assert_eq!(*writes.lock().unwrap(), 1); // polling observes without enforcing the old desired value
}

#[test]
fn state_restart_preserves_history_without_claiming_freshness_or_replaying_commands() {
    let mut first = engine(Box::new(MockBackend::default()));
    first.execute(queued("80", "brightness"), 7);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime-state.json");
    let runtime = RuntimeState {
        schema_version: 1,
        snapshot: first.snapshot,
        ..Default::default()
    };
    runtime.save(&path).unwrap();
    runtime.save(&path).unwrap(); // replacing existing files also needs to work on Windows
    let loaded = RuntimeState::load(&path).unwrap();
    let mut second = Engine::new(Box::new(MockBackend::default()), config(), loaded.snapshot);
    let state = &second.snapshot.monitors["monitor-simulated"].features[&Feature::Brightness];
    assert!(state.value.is_none());
    assert_eq!(state.last_confirmed, Some(Value::Percent(80)));
    second.rescan(&Default::default());
    second.poll();
    assert_eq!(
        second.snapshot.monitors["monitor-simulated"].features[&Feature::Brightness].value,
        Some(Value::Percent(50))
    );
}

#[test]
fn discovery_ids_survive_names_and_json_escaping() {
    let mut engine = engine(Box::new(MockBackend::default()));
    let before = discovery::configs(&config(), &engine.snapshot);
    engine
        .snapshot
        .monitors
        .get_mut("monitor-simulated")
        .unwrap()
        .descriptor
        .name = "Monitor \"A\"\n\\".into();
    let after = discovery::configs(&config(), &engine.snapshot);
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        after.keys().collect::<Vec<_>>()
    );
    let first: serde_json::Value =
        serde_json::from_slice(&before.values().next().unwrap().payload).unwrap();
    let second: serde_json::Value =
        serde_json::from_slice(&after.values().next().unwrap().payload).unwrap();
    assert_eq!(
        first["device"]["identifiers"],
        second["device"]["identifiers"]
    );
    assert_eq!(first["components"], second["components"]);
    assert!(second["origin"]["name"].is_string());
    for component in second["components"].as_object().unwrap().values() {
        assert!(component["unique_id"].is_string());
        assert!(component["platform"].is_string());
    }
    assert!(discovery::owns_discovery_topic(
        "homeassistant/device/displaymqtt-test-pc-monitor-simulated/config",
        "test-pc"
    ));
    assert!(!discovery::owns_discovery_topic(
        "homeassistant/device/displaymqtt-other-monitor/config",
        "test-pc"
    ));
}

#[test]
fn installation_identity_and_config_validation_are_stable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let first = Config::load_or_create(&path).unwrap();
    let second = Config::load_or_create(&path).unwrap();
    assert_eq!(first.instance_id, second.instance_id);
    assert_eq!(first.effective_client_id(), second.effective_client_id());
    assert!(first.effective_client_id().len() <= 23);
    assert!(first
        .effective_client_id()
        .chars()
        .all(|c| c.is_ascii_alphanumeric()));
    assert_ne!(
        identity::client_id("a", "one"),
        identity::client_id("a", "two")
    );
    let mut invalid = first;
    invalid.base_topic = "displaymqtt/#".into();
    assert!(invalid.validate().is_err());
    std::fs::write(&path, "{broken}").unwrap();
    assert!(Config::load_or_create(&path).is_err());
    assert_eq!(std::fs::read_to_string(path).unwrap(), "{broken}");
}

#[test]
fn backoff_saturates_without_integer_overflow() {
    assert_eq!(displaymqtt::mqtt::backoff_cap(1, 60, 0), 1);
    assert_eq!(displaymqtt::mqtt::backoff_cap(1, 60, 5), 32);
    assert_eq!(displaymqtt::mqtt::backoff_cap(1, 60, 1000), 60);
}

#[test]
fn obsolete_pending_values_are_removed_after_an_observed_reversion() {
    use displaymqtt::{discovery::Publication, mqtt::pending_publications};
    use std::collections::BTreeMap;
    let a = Publication::text("state", b"A".to_vec(), 2);
    let b = Publication::text("state", b"B".to_vec(), 2);
    let acknowledged = BTreeMap::from([("state".into(), a.clone())]);
    assert_eq!(
        pending_publications(BTreeMap::from([("state".into(), b)]), &acknowledged).len(),
        1
    );
    assert!(pending_publications(BTreeMap::from([("state".into(), a)]), &acknowledged).is_empty());
}

#[test]
fn a_blocked_backend_cannot_keep_publishing_fresh_availability() {
    let mut snapshot = engine(Box::new(MockBackend::default())).snapshot;
    snapshot.updated_at = displaymqtt::model::unix_ms().saturating_sub(60_000);
    let projected = displaymqtt::mqtt::project_snapshot(&snapshot, &config());
    assert!(projected.backend_error.is_some());
    assert!(
        projected.monitors["monitor-simulated"].features[&Feature::Brightness]
            .value
            .is_none()
    );
    assert_eq!(
        projected.monitors["monitor-simulated"].features[&Feature::Brightness].last_confirmed,
        Some(Value::Percent(50))
    );
}

#[test]
fn write_only_power_off_mode_can_be_confirmed_by_a_readable_off_state() {
    let mut engine = Engine::new(
        Box::new(MockBackend::default()),
        Arc::new(Config {
            instance_id: "test-pc".into(),
            power_off_value: 5,
            ..Config::default()
        }),
        Snapshot::default(),
    );
    engine.rescan(&Default::default());
    engine.poll();
    let result = engine.execute(queued("OFF", "power"), 7);
    assert!(matches!(result.status, CommandStatus::Applied));
    assert_eq!(result.confirmed, Some(Value::Power(PowerState::Off)));
}

#[test]
fn a_command_that_expires_during_a_slow_range_read_is_never_written() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct SlowRange {
        inner: ScaledBackend,
        slow: Arc<AtomicBool>,
    }
    impl Backend for SlowRange {
        fn enumerate(&mut self) -> Result<Vec<MonitorDescriptor>, BackendError> {
            self.inner.enumerate()
        }
        fn read(&mut self, id: &str, feature: Feature) -> Result<RawValue, BackendError> {
            if self.slow.load(Ordering::Acquire) && feature == Feature::Brightness {
                std::thread::sleep(Duration::from_millis(350));
            }
            self.inner.read(id, feature)
        }
        fn write(&mut self, id: &str, feature: Feature, value: u32) -> Result<(), BackendError> {
            self.inner.write(id, feature, value)
        }
    }
    let writes = Arc::new(Mutex::new(0));
    let slow = Arc::new(AtomicBool::new(false));
    let backend = SlowRange {
        inner: ScaledBackend {
            mock: MockBackend::default(),
            value: Arc::new(Mutex::new(128)),
            writes: writes.clone(),
        },
        slow: slow.clone(),
    };
    let mut engine = Engine::new(
        Box::new(backend),
        Arc::new(Config {
            instance_id: "test-pc".into(),
            command_ttl_seconds: 1,
            ..Config::default()
        }),
        Snapshot::default(),
    );
    engine.rescan(&Default::default());
    engine.poll();
    slow.store(true, Ordering::Release);
    let mut command = queued("20", "brightness");
    command.received_at = Instant::now() - Duration::from_millis(800);
    assert!(matches!(
        engine.execute(command, 7).status,
        CommandStatus::Rejected
    ));
    assert_eq!(*writes.lock().unwrap(), 0);
}
