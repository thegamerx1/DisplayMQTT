use super::{Backend, BackendError};
use crate::model::{Capabilities, Feature, MonitorDescriptor, RawValue};

/// Explicit opt-in simulation. It is never selected automatically on Windows.
pub struct MockBackend {
    values: [u32; 3],
    pub off_disconnects: bool,
    pub connected: bool,
}
impl Default for MockBackend {
    fn default() -> Self {
        Self {
            values: [50, 70, 1],
            off_disconnects: false,
            connected: true,
        }
    }
}
impl MockBackend {
    fn index(feature: Feature) -> usize {
        match feature {
            Feature::Brightness => 0,
            Feature::Contrast => 1,
            Feature::Power => 2,
        }
    }
}
impl Backend for MockBackend {
    fn enumerate(&mut self) -> Result<Vec<MonitorDescriptor>, BackendError> {
        Ok(if self.connected {
            vec![MonitorDescriptor {
                id: "monitor-simulated".into(),
                name: "Simulated DDC/CI Monitor".into(),
                device_path: "simulation://displaymqtt/1".into(),
                capabilities: Capabilities {
                    brightness: true,
                    contrast: true,
                    power: true,
                    power_off_values: vec![4, 5],
                },
            }]
        } else {
            vec![]
        })
    }
    fn read(&mut self, _: &str, feature: Feature) -> Result<RawValue, BackendError> {
        if !self.connected || (self.off_disconnects && self.values[2] != 1) {
            return Err(BackendError::new("Simulated monitor unreachable"));
        }
        Ok(RawValue {
            current: self.values[Self::index(feature)],
            maximum: if feature == Feature::Power { 5 } else { 100 },
        })
    }
    fn write(&mut self, _: &str, feature: Feature, value: u32) -> Result<(), BackendError> {
        if !self.connected || (self.off_disconnects && self.values[2] != 1) {
            return Err(BackendError::new("Simulated monitor unreachable"));
        }
        self.values[Self::index(feature)] = if feature == Feature::Power && value == 5 {
            4
        } else {
            value
        };
        Ok(())
    }
}
