use crate::{
    config::valid_id,
    model::{unix_ms, Feature, PowerState, Value},
};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub monitor_id: String,
    pub feature: Feature,
    pub value: Value,
    pub request_id: Option<String>,
    pub expires_at: Option<u64>,
}
#[derive(Debug)]
pub struct QueuedCommand {
    pub command: Command,
    pub received_at: Instant,
    pub connection_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandStatus {
    Applied,
    SentUnconfirmed,
    Rejected,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    pub monitor_id: String,
    pub feature: Feature,
    pub request_id: Option<String>,
    pub requested: Value,
    pub status: CommandStatus,
    pub confirmed: Option<Value>,
    pub message: Option<String>,
    pub completed_at: u64,
}
impl CommandResult {
    pub fn new(
        command: &Command,
        status: CommandStatus,
        confirmed: Option<Value>,
        message: Option<String>,
    ) -> Self {
        Self {
            monitor_id: command.monitor_id.clone(),
            feature: command.feature,
            request_id: command.request_id.clone(),
            requested: command.value.clone(),
            status,
            confirmed,
            message,
            completed_at: unix_ms(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    value: serde_json::Value,
    request_id: Option<String>,
    expires_at: Option<u64>,
}

pub fn parse_command(
    base: &str,
    topic: &str,
    payload: &[u8],
    retained: bool,
) -> Result<Command, String> {
    if retained {
        return Err("Retained command replay rejected".into());
    }
    if payload.is_empty() || payload.len() > 1024 {
        return Err("Command payload must contain 1..1024 bytes".into());
    }
    let suffix = topic
        .strip_prefix(base)
        .and_then(|p| p.strip_prefix('/'))
        .ok_or("Command outside this instance namespace")?;
    let parts: Vec<_> = suffix.split('/').collect();
    if parts.len() != 4 || parts[0] != "monitors" || parts[3] != "set" || !valid_id(parts[1]) {
        return Err("Invalid command topic".into());
    }
    let feature = match parts[2] {
        "brightness" => Feature::Brightness,
        "contrast" => Feature::Contrast,
        "power" => Feature::Power,
        _ => return Err("Unknown control".into()),
    };
    let text = std::str::from_utf8(payload).map_err(|_| "Payload must be UTF-8")?;
    let (value, request_id, expires_at) =
        if text.trim_start().starts_with('{') {
            let envelope: Envelope =
                serde_json::from_str(text).map_err(|_| "Invalid command envelope")?;
            if envelope.request_id.as_ref().is_some_and(|id| {
                id.is_empty() || id.len() > 128 || id.chars().any(char::is_control)
            }) {
                return Err("Invalid request_id".into());
            }
            if envelope
                .expires_at
                .is_some_and(|expiry| expiry <= unix_ms())
            {
                return Err("Command expired".into());
            }
            (envelope.value, envelope.request_id, envelope.expires_at)
        } else {
            (
                if feature == Feature::Power {
                    serde_json::Value::String(text.into())
                } else {
                    serde_json::from_str(text).map_err(|_| "Expected an integer percentage")?
                },
                None,
                None,
            )
        };
    let value = match feature {
        Feature::Power => match value.as_str() {
            Some("ON") => Value::Power(PowerState::On),
            Some("OFF") => Value::Power(PowerState::Off),
            _ => return Err("Power accepts exactly ON or OFF".into()),
        },
        _ => match value.as_u64() {
            Some(v @ 0..=100) => Value::Percent(v as u8),
            _ => return Err("Percentage must be an integer in 0..100".into()),
        },
    };
    Ok(Command {
        monitor_id: parts[1].into(),
        feature,
        value,
        request_id,
        expires_at,
    })
}

pub fn monitor_root(base: &str, id: &str) -> String {
    format!("{base}/monitors/{id}")
}
