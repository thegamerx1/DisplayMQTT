use crate::{identity, storage, AppResult};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Config {
    pub config_version: u32,
    pub broker_host: String,
    pub broker_port: u16,
    pub client_id: String,
    pub instance_id: String,
    pub base_topic: String,
    pub use_instance_in_base_topic: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    pub use_encryption: bool,
    pub ca_certificate_path: Option<PathBuf>,
    pub discovery_enabled: bool,
    pub discovery_retain: bool,
    pub discovery_prefix: String,
    pub home_assistant_status_topic: String,
    pub home_assistant_online_payload: String,
    pub keep_alive_seconds: u16,
    pub connect_timeout_seconds: u64,
    pub reconnect_min_seconds: u64,
    pub reconnect_max_seconds: u64,
    pub poll_interval_ms: u64,
    pub rescan_interval_seconds: u64,
    pub command_ttl_seconds: u64,
    pub max_monitors: usize,
    pub power_off_value: u32,
    pub monitors: BTreeMap<String, MonitorConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct MonitorConfig {
    pub name: Option<String>,
    pub power_off_value: Option<u32>,
    pub disabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_version: 1,
            broker_host: "localhost".into(),
            broker_port: 1883,
            client_id: "displaymqtt".into(),
            instance_id: String::new(),
            base_topic: "displaymqtt".into(),
            use_instance_in_base_topic: true,
            username: None,
            password: None,
            use_encryption: false,
            ca_certificate_path: None,
            discovery_enabled: true,
            discovery_retain: true,
            discovery_prefix: "homeassistant".into(),
            home_assistant_status_topic: "homeassistant/status".into(),
            home_assistant_online_payload: "online".into(),
            keep_alive_seconds: 60,
            connect_timeout_seconds: 10,
            reconnect_min_seconds: 1,
            reconnect_max_seconds: 60,
            poll_interval_ms: 5000,
            rescan_interval_seconds: 30,
            command_ttl_seconds: 10,
            max_monitors: 32,
            power_off_value: 4,
            monitors: BTreeMap::new(),
        }
    }
}

impl Config {
    pub fn load_or_create(path: &Path) -> AppResult<Self> {
        let existed = path.exists();
        if existed && std::fs::metadata(path)?.len() > 1024 * 1024 {
            return Err("Configuration exceeds the 1 MiB limit".into());
        }
        let mut config: Self = if existed {
            serde_json::from_slice(&std::fs::read(path)?)?
        } else {
            Self::default()
        };
        let new_identity = config.instance_id.is_empty();
        if new_identity {
            config.instance_id = format!("pc-{:016x}", rand::random::<u64>());
        }
        config.validate()?;
        if !existed || new_identity {
            storage::atomic_json(path, &config)?;
        }
        Ok(config)
    }
    pub fn validate(&self) -> AppResult<()> {
        if self.config_version != 1 {
            return Err("ConfigVersion must be 1".into());
        }
        if self.broker_host.trim().is_empty()
            || self.broker_host.contains("://")
            || self.broker_host.chars().any(char::is_whitespace)
        {
            return Err(
                "BrokerHost must be a hostname or IP address without scheme/whitespace".into(),
            );
        }
        if self.broker_port == 0 {
            return Err("BrokerPort cannot be zero".into());
        }
        if self.username.as_ref().is_some_and(String::is_empty)
            || (self.password.is_some() && self.username.is_none())
        {
            return Err(
                "Username must be nonempty when configured; Password requires Username".into(),
            );
        }
        if self.client_id.is_empty() || !valid_id(&self.instance_id) {
            return Err("ClientId must be nonempty; InstanceId must contain only ASCII letters, digits, '-' or '_' (1..64 characters)".into());
        }
        for (name, value) in [
            ("BaseTopic", &self.base_topic),
            ("DiscoveryPrefix", &self.discovery_prefix),
            (
                "HomeAssistantStatusTopic",
                &self.home_assistant_status_topic,
            ),
        ] {
            validate_topic(name, value)?;
        }
        if !(15..=3600).contains(&self.keep_alive_seconds) {
            return Err("KeepAliveSeconds must be 15..3600".into());
        }
        if !(1..=120).contains(&self.connect_timeout_seconds)
            || self.reconnect_min_seconds == 0
            || self.reconnect_max_seconds < self.reconnect_min_seconds
            || self.reconnect_max_seconds > 3600
        {
            return Err("Invalid connection/reconnect timeout range".into());
        }
        if !(1000..=300_000).contains(&self.poll_interval_ms)
            || !(5..=3600).contains(&self.rescan_interval_seconds)
            || !(1..=300).contains(&self.command_ttl_seconds)
        {
            return Err("PollIntervalMs must be 1000..300000, RescanIntervalSeconds 5..3600, CommandTtlSeconds 1..300".into());
        }
        if !(1..=64).contains(&self.max_monitors) || !matches!(self.power_off_value, 4 | 5) {
            return Err("MaxMonitors must be 1..64; PowerOffValue must be 4 or 5".into());
        }
        if self.home_assistant_online_payload.is_empty()
            || self.home_assistant_online_payload.len() > 128
        {
            return Err("Invalid HomeAssistantOnlinePayload".into());
        }
        if self.ca_certificate_path.is_some() && !self.use_encryption {
            return Err("CaCertificatePath requires UseEncryption=true".into());
        }
        for (id, monitor) in &self.monitors {
            if !valid_id(id)
                || monitor.power_off_value.is_some_and(|v| !matches!(v, 4 | 5))
                || monitor
                    .name
                    .as_ref()
                    .is_some_and(|n| n.trim().is_empty() || n.len() > 256)
            {
                return Err(format!("Invalid monitor configuration for {id}").into());
            }
        }
        Ok(())
    }
    pub fn effective_base_topic(&self) -> String {
        if self.use_instance_in_base_topic {
            format!("{}/{}", self.base_topic, self.instance_id)
        } else {
            self.base_topic.clone()
        }
    }
    pub fn effective_client_id(&self) -> String {
        identity::client_id(&self.client_id, &self.instance_id)
    }
    pub fn off_value(&self, id: &str) -> u32 {
        self.monitors
            .get(id)
            .and_then(|m| m.power_off_value)
            .unwrap_or(self.power_off_value)
    }
    pub fn monitor_enabled(&self, id: &str) -> bool {
        !self.monitors.get(id).is_some_and(|m| m.disabled)
    }
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
pub fn validate_topic(name: &str, value: &str) -> AppResult<()> {
    if value.is_empty()
        || value.len() > 256
        || value.starts_with('/')
        || value.ends_with('/')
        || value.split('/').any(str::is_empty)
        || value
            .chars()
            .any(|c| matches!(c, '#' | '+' | '\0') || c.is_control())
    {
        return Err(format!("{name} must be a concrete MQTT topic without wildcards, empty levels, or leading/trailing slash").into());
    }
    Ok(())
}

pub fn default_config_path() -> AppResult<PathBuf> {
    #[cfg(windows)]
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .ok_or("LOCALAPPDATA is not defined; use --config")?;
    #[cfg(not(windows))]
    let root = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .ok_or("No configuration directory; use --config")?;
    Ok(root.join("displaymqtt").join("config.json"))
}
