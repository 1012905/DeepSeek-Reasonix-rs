//! 错误码与适配器错误

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{SessionId, TurnId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Auth,
    RateLimit,
    ContextOverflow,
    Cancelled,
    ToolFailed,
    Protocol,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AdapterError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub session: Option<SessionId>,
    pub turn: Option<TurnId>,
}
