//! JSON-RPC 2.0 信封的解析与编码
//!
//! 前端侧是严格帧：版本、id 类型、params 形状不合规就回解析/请求错误

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::model::RequestId;

pub const JSONRPC_VERSION: &str = "2.0";

pub mod error_code {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const BUSINESS_ERROR: i32 = -32000;
    pub const INCOMPATIBLE_VERSION: i32 = -32010;
    pub const CAPABILITY_UNAVAILABLE: i32 = -32011;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProtocolVersion {
    pub major: u16,
    pub minor: u16,
}

impl ProtocolVersion {
    pub const CURRENT: Self = Self { major: 2, minor: 0 };

    pub fn is_compatible_with(self, other: Self) -> bool {
        self.major == other.major
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Limits {
    pub max_inflight_events_per_session: u32,
    pub max_blob_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_inflight_events_per_session: 64,
            max_blob_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("empty protocol frame")]
    EmptyFrame,
    #[error("invalid protocol json: {0}")]
    Json(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("invalid params: {0}")]
    InvalidParams(String),
    #[error("method not found: {0}")]
    MethodNotFound(String),
    #[error("incompatible protocol: peer {peer:?}, local {local:?}")]
    IncompatibleVersion {
        peer: ProtocolVersion,
        local: ProtocolVersion,
    },
}

impl ProtocolError {
    pub fn code(&self) -> i32 {
        match self {
            Self::EmptyFrame | Self::Json(_) => error_code::PARSE_ERROR,
            Self::InvalidRequest(_) => error_code::INVALID_REQUEST,
            Self::InvalidParams(_) => error_code::INVALID_PARAMS,
            Self::MethodNotFound(_) => error_code::METHOD_NOT_FOUND,
            Self::IncompatibleVersion { .. } => error_code::INCOMPATIBLE_VERSION,
        }
    }
}

/// 前端发来的两类帧；适配器不应收到响应
#[derive(Debug, Clone)]
pub enum Frame {
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

#[derive(Deserialize)]
struct RawFrame {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

pub fn decode_line(line: &str) -> Result<Frame, ProtocolError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(ProtocolError::EmptyFrame);
    }
    let raw: RawFrame = serde_json::from_str(line).map_err(|error| {
        if error.is_syntax() {
            ProtocolError::Json(error.to_string())
        } else {
            ProtocolError::InvalidRequest(error.to_string())
        }
    })?;

    if raw.jsonrpc.as_deref() != Some(JSONRPC_VERSION) {
        return Err(ProtocolError::InvalidRequest(
            "jsonrpc must be \"2.0\"".to_owned(),
        ));
    }
    if raw.result.is_some() || raw.error.is_some() {
        return Err(ProtocolError::InvalidRequest(
            "adapter does not accept responses".to_owned(),
        ));
    }
    let Some(method) = raw.method else {
        return Err(ProtocolError::InvalidRequest(
            "message has neither method nor request id".to_owned(),
        ));
    };
    if method.is_empty() {
        return Err(ProtocolError::InvalidRequest(
            "method must not be empty".to_owned(),
        ));
    }
    let params = match raw.params {
        None => json!({}),
        Some(value @ (Value::Object(_) | Value::Array(_))) => value,
        Some(Value::Null) => {
            return Err(ProtocolError::InvalidRequest(
                "params must not be null".to_owned(),
            ));
        }
        Some(_) => {
            return Err(ProtocolError::InvalidRequest(
                "params must be an object or array".to_owned(),
            ));
        }
    };

    match raw.id {
        None => Ok(Frame::Notification { method, params }),
        Some(Value::String(id)) if !id.is_empty() => Ok(Frame::Request {
            id: RequestId::new(id),
            method,
            params,
        }),
        Some(_) => Err(ProtocolError::InvalidRequest(
            "request id must be a non-empty string".to_owned(),
        )),
    }
}

pub fn response_line(id: &RequestId, result: &Value) -> String {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "result": result,
    })
    .to_string()
}

pub fn error_line(
    id: Option<&RequestId>,
    code: i32,
    message: impl Into<String>,
    data: Option<Value>,
) -> String {
    let mut error = Map::new();
    error.insert("code".to_owned(), json!(code));
    error.insert("message".to_owned(), json!(message.into()));
    if let Some(data) = data {
        error.insert("data".to_owned(), data);
    }
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "id": id,
        "error": Value::Object(error),
    })
    .to_string()
}

pub fn notification_line(method: &str, params: &Value) -> String {
    json!({
        "jsonrpc": JSONRPC_VERSION,
        "method": method,
        "params": params,
    })
    .to_string()
}
