//! ACP 客户端协议层：传输、关联、方法与反向请求

pub mod answer;
pub mod init;
pub mod rpc;
pub mod session;
pub mod transport;
pub mod update;

pub use rpc::{Connection, Incoming};
pub use transport::SpawnSpec;

pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<serde_json::Value, Error> {
    serde_json::to_value(value).map_err(|error| Error::Protocol(error.to_string()))
}

pub(crate) fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|error| Error::Protocol(error.to_string()))
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to start agent: {0}")]
    Spawn(String),
    #[error("agent connection closed")]
    Closed,
    #[error("agent is not accepting writes")]
    Busy,
    #[error("agent request timed out: {0}")]
    Timeout(String),
    #[error("invalid message from agent: {0}")]
    Json(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("agent returned error {code}: {message}")]
    Rpc {
        code: i64,
        message: String,
        data: Option<serde_json::Value>,
    },
}

impl Error {
    /// 协议错误的原文，供上层分类
    pub fn rpc_parts(&self) -> Option<(i64, &str, Option<&serde_json::Value>)> {
        match self {
            Self::Rpc {
                code,
                message,
                data,
            } => Some((*code, message.as_str(), data.as_ref())),
            _ => None,
        }
    }
}
