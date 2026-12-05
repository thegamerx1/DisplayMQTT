use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    Brightness,
    Contrast,
    Power,
}

impl Feature {
    pub const ALL: [Self; 3] = [Self::Brightness, Self::Contrast, Self::Power];
    pub fn code(self) -> u8 {
        match self {
            Self::Brightness => 0x10,
            Self::Contrast => 0x12,
            Self::Power => 0xd6,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Brightness => "brightness",
            Self::Contrast => "contrast",
            Self::Power => "power",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub brightness: bool,
    pub contrast: bool,
    pub power: bool,
    #[serde(default)]
    pub power_off_values: Vec<u32>,
}
impl Capabilities {
    pub fn supports(&self, feature: Feature) -> bool {
        match feature {
            Feature::Brightness => self.brightness,
            Feature::Contrast => self.contrast,
            Feature::Power => self.power,
        }
    }
    pub fn merge(&mut self, other: &Self) {
        self.brightness |= other.brightness;
        self.contrast |= other.contrast;
        self.power |= other.power;
        for value in &other.power_off_values {
            if !self.power_off_values.contains(value) {
                self.power_off_values.push(*value);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorDescriptor {
    pub id: String,
    pub name: String,
    pub device_path: String,
    pub capabilities: Capabilities,
}

#[derive(Debug, Clone, Copy)]
pub struct RawValue {
    pub current: u32,
    pub maximum: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Percent(u8),
    Power(PowerState),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum PowerState {
    On,
    Off,
    Standby,
    Suspend,
    Unknown,
}
impl PowerState {
    pub fn from_raw(value: u32) -> Self {
        match value {
            1 => Self::On,
            2 => Self::Standby,
            3 => Self::Suspend,
            4 => Self::Off,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureState {
    pub value: Option<Value>,
    pub last_confirmed: Option<Value>,
    pub desired: Option<Value>,
    pub raw_value: Option<u32>,
    pub raw_maximum: Option<u32>,
    pub observed_at: Option<u64>,
    pub error: Option<String>,
}
impl FeatureState {
    pub fn invalidate(&mut self, reason: impl Into<String>) {
        self.value = None;
        self.raw_value = None;
        self.error = Some(reason.into());
    }
    pub fn observe(&mut self, feature: Feature, raw: RawValue, now: u64) -> Result<(), String> {
        let value = match feature {
            Feature::Power => Value::Power(PowerState::from_raw(raw.current)),
            _ if raw.maximum > 0 && raw.current <= raw.maximum => Value::Percent(
                ((u64::from(raw.current) * 100 + u64::from(raw.maximum) / 2)
                    / u64::from(raw.maximum)) as u8,
            ),
            _ => return Err("Monitor returned an invalid continuous value/range".into()),
        };
        self.value = Some(value.clone());
        self.last_confirmed = Some(value);
        self.raw_value = Some(raw.current);
        self.raw_maximum = Some(raw.maximum);
        self.observed_at = Some(now);
        self.error = None;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorState {
    pub descriptor: MonitorDescriptor,
    pub present: bool,
    pub ddc_reachable: bool,
    pub features: BTreeMap<Feature, FeatureState>,
    pub last_seen: Option<u64>,
}
impl MonitorState {
    pub fn new(descriptor: MonitorDescriptor) -> Self {
        Self {
            descriptor,
            present: true,
            ddc_reachable: false,
            features: Feature::ALL
                .into_iter()
                .map(|f| (f, FeatureState::default()))
                .collect(),
            last_seen: None,
        }
    }
    pub fn invalidate(&mut self, reason: &str) {
        self.ddc_reachable = false;
        for feature in self.features.values_mut() {
            feature.invalidate(reason);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub monitors: BTreeMap<String, MonitorState>,
    pub backend_error: Option<String>,
    pub updated_at: u64,
}
pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}
