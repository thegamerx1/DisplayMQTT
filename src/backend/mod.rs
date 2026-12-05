use crate::model::{Feature, MonitorDescriptor, RawValue};

pub mod mock;
#[cfg(any(windows, test))]
pub mod windows;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct BackendError(pub String);
impl BackendError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// One worker owns a backend and every physical monitor handle for its entire life.
pub trait Backend: Send {
    fn enumerate(&mut self) -> Result<Vec<MonitorDescriptor>, BackendError>;
    fn read(&mut self, id: &str, feature: Feature) -> Result<RawValue, BackendError>;
    fn write(&mut self, id: &str, feature: Feature, value: u32) -> Result<(), BackendError>;
}
