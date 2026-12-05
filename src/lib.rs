pub mod backend;
pub mod capabilities;
pub mod config;
pub mod discovery;
pub mod engine;
pub mod identity;
pub mod instance;
pub mod model;
pub mod mqtt;
pub mod protocol;
pub mod storage;

pub type AppError = Box<dyn std::error::Error + Send + Sync>;
pub type AppResult<T> = Result<T, AppError>;
