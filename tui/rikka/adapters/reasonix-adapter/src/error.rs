use serde::{Deserialize, Serialize};

use crate::protocol::{SessionId, TurnId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdapterError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    pub session: Option<SessionId>,
    pub turn: Option<TurnId>,
}

impl AdapterError {
    pub fn new(code: ErrorCode, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code,
            message: message.into(),
            retryable,
            session: None,
            turn: None,
        }
    }

    pub fn in_session(mut self, session: &SessionId) -> Self {
        self.session = Some(session.clone());
        self
    }

    pub fn in_turn(mut self, session: &SessionId, turn: &TurnId) -> Self {
        self.session = Some(session.clone());
        self.turn = Some(turn.clone());
        self
    }
}
