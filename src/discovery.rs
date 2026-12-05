use crate::{
    config::{valid_id, Config},
    model::{Feature, PowerState, Snapshot, Value},
    protocol::monitor_root,
};
use serde_json::{json, Value as Json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publication {
    pub topic: String,
    pub payload: Vec<u8>,
    pub retain: bool,
    pub priority: u8,
}
impl Publication {
    pub fn text(topic: impl Into<String>, value: impl Into<Vec<u8>>, priority: u8) -> Self {
        Self {
            topic: topic.into(),
            payload: value.into(),
            retain: true,
            priority,
        }
    }
}
pub fn discovery_topic(config: &Config, id: &str) -> String {
    format!(
        "{}/device/displaymqtt-{}-{id}/config",
        config.discovery_prefix, config.instance_id
    )
}
pub fn owns_discovery_topic(topic: &str, instance: &str) -> bool {
    let Some((prefix, rest)) = topic.rsplit_once("/device/") else {
        return false;
    };
    let Some(object) = rest.strip_suffix("/config") else {
        return false;
    };
    crate::config::validate_topic("owned prefix", prefix).is_ok()
        && object
            .strip_prefix(&format!("displaymqtt-{instance}-"))
            .is_some_and(valid_id)
}

fn availability(agent: &str, control: &str) -> Json {
    json!({"availability": [{"topic": agent}, {"topic": control}], "availability_mode": "all", "payload_available": "online", "payload_not_available": "offline"})
}
fn with_availability(mut value: Json, agent: &str, control: &str) -> Json {
    value
        .as_object_mut()
        .unwrap()
        .extend(availability(agent, control).as_object().unwrap().clone());
    value
}

pub fn configs(config: &Config, snapshot: &Snapshot) -> BTreeMap<String, Publication> {
    let mut result = BTreeMap::new();
    if !config.discovery_enabled {
        return result;
    }
    let base = config.effective_base_topic();
    let agent = format!("{base}/status");
    for (id, monitor) in &snapshot.monitors {
        let root = monitor_root(&base, id);
        let unique = format!("displaymqtt-{}-{id}", config.instance_id);
        let mut components = serde_json::Map::new();
        for feature in [Feature::Brightness, Feature::Contrast] {
            if !monitor.descriptor.capabilities.supports(feature) {
                continue;
            }
            let name = feature.name();
            components.insert(name.into(), with_availability(json!({
                "platform": "number", "unique_id": format!("{unique}-{name}"), "name": name,
                "command_topic": format!("{root}/{name}/set"), "state_topic": format!("{root}/{name}"),
                "min": 0, "max": 100, "step": 1, "mode": "slider", "unit_of_measurement": "%",
                "optimistic": false, "retain": false, "qos": 1
            }), &agent, &format!("{root}/{name}/status")));
        }
        if monitor.descriptor.capabilities.power {
            components.insert("power".into(), with_availability(json!({
                "platform": "switch", "unique_id": format!("{unique}-power"), "name": "Power",
                "command_topic": format!("{root}/power/set"), "state_topic": format!("{root}/power"),
                "payload_on": "ON", "payload_off": "OFF", "optimistic": false, "retain": false, "qos": 1
            }), &agent, &format!("{root}/power/status")));
            // These buttons stay usable even when the panel cuts off DDC reads.
            for (name, payload) in [("power_on", "ON"), ("power_off", "OFF")] {
                components.insert(name.into(), json!({
                    "platform": "button", "unique_id": format!("{unique}-{name}"), "name": if payload == "ON" { "Turn on" } else { "Turn off" },
                    "command_topic": format!("{root}/power/set"), "payload_press": payload,
                    "availability_topic": agent, "payload_available": "online", "payload_not_available": "offline",
                    "retain": false, "qos": 1
                }));
            }
        }
        components.insert("ddc_reachable".into(), json!({
            "platform": "binary_sensor", "unique_id": format!("{unique}-ddc"), "name": "DDC/CI connection",
            "device_class": "connectivity", "entity_category": "diagnostic", "state_topic": format!("{root}/ddc/status"),
            "payload_on": "online", "payload_off": "offline", "availability_topic": agent,
            "payload_available": "online", "payload_not_available": "offline"
        }));
        let payload = json!({
            "device": {"identifiers": [unique], "name": monitor.descriptor.name, "model": "DDC/CI monitor", "sw_version": env!("CARGO_PKG_VERSION")},
            "origin": {"name": "DisplayMQTT", "sw_version": env!("CARGO_PKG_VERSION")},
            "components": components
        });
        let topic = discovery_topic(config, id);
        result.insert(
            topic.clone(),
            Publication {
                topic,
                payload: serde_json::to_vec(&payload).unwrap(),
                retain: config.discovery_retain,
                priority: 1,
            },
        );
    }
    result
}

pub fn states(config: &Config, snapshot: &Snapshot) -> BTreeMap<String, Publication> {
    let base = config.effective_base_topic();
    let mut result = BTreeMap::new();
    let mut add = |topic: String, payload: Vec<u8>| {
        result.insert(topic.clone(), Publication::text(topic, payload, 2));
    };
    add(format!("{base}/state"), serde_json::to_vec(&json!({"monitors": snapshot.monitors.keys().collect::<Vec<_>>(), "backend_error": snapshot.backend_error, "updated_at": snapshot.updated_at})).unwrap());
    for (id, monitor) in &snapshot.monitors {
        let root = monitor_root(&base, id);
        add(
            format!("{root}/state"),
            serde_json::to_vec(monitor).unwrap(),
        );
        add(
            format!("{root}/capabilities"),
            serde_json::to_vec(&monitor.descriptor).unwrap(),
        );
        add(
            format!("{root}/status"),
            if monitor.present {
                b"online".to_vec()
            } else {
                b"offline".to_vec()
            },
        );
        add(
            format!("{root}/ddc/status"),
            if monitor.ddc_reachable {
                b"online".to_vec()
            } else {
                b"offline".to_vec()
            },
        );
        for feature in Feature::ALL {
            let name = feature.name();
            let value = monitor
                .features
                .get(&feature)
                .and_then(|state| state.value.as_ref());
            let payload = match value {
                Some(Value::Percent(value)) => value.to_string().into_bytes(),
                Some(Value::Power(PowerState::On)) => b"ON".to_vec(),
                Some(Value::Power(PowerState::Off | PowerState::Standby | PowerState::Suspend)) => {
                    b"OFF".to_vec()
                }
                _ => Vec::new(),
            };
            add(
                format!("{root}/{name}/status"),
                if payload.is_empty() {
                    b"offline".to_vec()
                } else {
                    b"online".to_vec()
                },
            );
            // Empty retained payload removes an obsolete scalar value. Full JSON
            // retains history and timestamps even when the actual value is null.
            add(format!("{root}/{name}"), payload);
        }
    }
    result
}
