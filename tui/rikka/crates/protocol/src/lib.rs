//! Wire protocol shared by the shell and adapter processes.
//!
//! Frames are newline-delimited JSON-RPC 2.0 messages. The crate is I/O free:
//! transport lives in `tui-adapter`.

mod events;
mod message;
mod methods;

pub use events::{EventNotification, ReplayEvent};
pub use message::{JSONRPC_VERSION, JsonRpcVersion, Message, ResponseError, error_code};
pub use methods::{
    AgentSetParams, AgentsListParams, AgentsListResult, AttachHistory, BlobGetParams,
    BlobGetResult, BlobPutParams, BlobPutResult, CommandInvokeParams, CommandInvokeResult,
    CommandsListParams, CommandsListResult, EffortSetParams, FilesCompleteParams,
    FilesCompleteResult, FlowPauseParams, FlowResumeParams, GoalClearParams, GoalPauseParams,
    GoalResumeParams, GoalSetParams, InitializeParams, InitializeResult, ManageSupportParams,
    McpApplyParams, McpApplyResult, McpListParams, McpListResult, ModelSaveParams, ModelSaveResult,
    ModelSetParams, ModelsListParams, ModelsListResult, PermissionSetParams, PromptParams,
    PromptResult, ProtocolCatalog, ProviderProbeParams, ProviderRemoveParams, ProviderSaveParams,
    ProviderSaveResult, ProvidersListParams, ProvidersListResult, SessionAttachParams,
    SessionCompactParams, SessionCreateParams, SessionCreateResult, SessionDeleteParams,
    SessionForkParams, SessionForkResult, SessionInterruptParams, SessionListParams,
    SessionListResult, SessionRenameParams, SessionRewindParams, ShutdownParams,
    SkillEnabledParams, SkillInvokeParams, SkillInvokeResult, SkillMountParams, SkillRemoveParams,
    SkillSaveParams, SkillSaveResult, SkillsListParams, SkillsListResult, UiDismissParams,
    UiResponseParams, method,
};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;

use tui_model::RequestId;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub struct ProtocolVersion {
    pub major: u16,
    pub minor: u16,
}

impl ProtocolVersion {
    pub const CURRENT: Self = Self { major: 2, minor: 0 };

    /// Same major means the peers can talk; unknown optional fields are ignored.
    pub fn is_compatible_with(self, other: Self) -> bool {
        self.major == other.major
    }

    pub fn ensure_compatible(self, peer: Self) -> Result<(), ProtocolError> {
        if self.is_compatible_with(peer) {
            Ok(())
        } else {
            Err(ProtocolError::IncompatibleVersion { peer, local: self })
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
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

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("empty protocol frame")]
    EmptyFrame,
    #[error("invalid protocol json: {0}")]
    Json(#[from] serde_json::Error),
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
    #[error("cannot encode protocol message: {0}")]
    Encode(String),
    #[error("invalid base64 payload: {0}")]
    Base64(String),
    #[error("schema generation failed: {0}")]
    Schema(String),
}

impl ProtocolError {
    pub fn code(&self) -> i32 {
        match self {
            Self::EmptyFrame => error_code::PARSE_ERROR,
            Self::Json(error) if error.is_syntax() => error_code::PARSE_ERROR,
            Self::Json(_) | Self::Schema(_) | Self::Encode(_) => error_code::INTERNAL_ERROR,
            Self::Base64(_) => error_code::INVALID_PARAMS,
            Self::InvalidRequest(_) => error_code::INVALID_REQUEST,
            Self::InvalidParams(_) => error_code::INVALID_PARAMS,
            Self::MethodNotFound(_) => error_code::METHOD_NOT_FOUND,
            Self::IncompatibleVersion { .. } => error_code::INCOMPATIBLE_VERSION,
        }
    }

    /// Converts a local failure into a JSON-RPC error response. Parse failures
    /// always use `id: null`.
    pub fn to_response(&self, id: Option<RequestId>) -> Message {
        match self {
            Self::EmptyFrame | Self::Json(_) => {
                Message::error_with_data(None, self.code(), self.to_string(), None)
            }
            Self::IncompatibleVersion { peer, local } => Message::error_with_data(
                id,
                self.code(),
                self.to_string(),
                Some(json!({ "peer": peer, "local": local })),
            ),
            _ => Message::error_with_data(id, self.code(), self.to_string(), None),
        }
    }
}

pub fn encode(message: &Message) -> Result<String, ProtocolError> {
    message.validate().map_err(ProtocolError::Encode)?;
    serde_json::to_string(message).map_err(ProtocolError::Json)
}

pub fn decode(line: &str) -> Result<Message, ProtocolError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(ProtocolError::EmptyFrame);
    }
    match serde_json::from_str::<Message>(line) {
        Ok(message) => {
            message.validate().map_err(ProtocolError::InvalidRequest)?;
            Ok(message)
        }
        Err(error) if error.is_syntax() => Err(ProtocolError::Json(error)),
        Err(error) => Err(ProtocolError::InvalidRequest(error.to_string())),
    }
}

pub fn encode_line(message: &Message) -> Result<String, ProtocolError> {
    let mut line = encode(message)?;
    line.push('\n');
    Ok(line)
}

pub fn encode_base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

pub fn decode_base64(text: &str) -> Result<Vec<u8>, ProtocolError> {
    STANDARD
        .decode(text)
        .map_err(|error| ProtocolError::Base64(error.to_string()))
}

pub fn message_schema() -> Result<String, ProtocolError> {
    let schema = schemars::schema_for!(Message);
    serde_json::to_string_pretty(&schema).map_err(|error| ProtocolError::Schema(error.to_string()))
}

pub fn catalog_schema() -> Result<String, ProtocolError> {
    let schema = schemars::schema_for!(ProtocolCatalog);
    serde_json::to_string_pretty(&schema).map_err(|error| ProtocolError::Schema(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_major_is_compatible() {
        let local = ProtocolVersion { major: 2, minor: 0 };
        let peer = ProtocolVersion { major: 2, minor: 7 };
        let other = ProtocolVersion { major: 3, minor: 0 };
        assert!(local.is_compatible_with(peer));
        assert!(!local.is_compatible_with(other));
        assert!(peer.ensure_compatible(local).is_ok());
        assert!(matches!(
            local.ensure_compatible(other),
            Err(ProtocolError::IncompatibleVersion { .. })
        ));
    }

    #[test]
    fn empty_frame_is_rejected() {
        assert!(matches!(decode("   "), Err(ProtocolError::EmptyFrame)));
    }

    #[test]
    fn schemas_are_generated() {
        let message = message_schema().unwrap();
        assert!(message.contains("\"title\""));
        assert!(message.contains("jsonrpc"));
        let catalog = catalog_schema().unwrap();
        assert!(catalog.contains("InitializeParams"));
        assert!(catalog.contains("EventNotification"));
    }

    #[test]
    fn base64_round_trips_blob_bytes() {
        let bytes = [0, 1, 2, 0xff, 0x80];
        let encoded = encode_base64(&bytes);
        assert_eq!(decode_base64(&encoded).unwrap(), bytes);
        assert!(matches!(
            decode_base64("not base64!"),
            Err(ProtocolError::Base64(_))
        ));
    }

    #[test]
    fn parse_error_response_has_null_id() {
        let response = ProtocolError::EmptyFrame.to_response(Some(RequestId::new("r-1")));
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["jsonrpc"], JSONRPC_VERSION);
        assert!(value["id"].is_null());
        assert_eq!(value["error"]["code"], error_code::PARSE_ERROR);
    }

    #[test]
    fn incompatible_response_carries_both_versions() {
        let error = ProtocolError::IncompatibleVersion {
            peer: ProtocolVersion { major: 3, minor: 0 },
            local: ProtocolVersion::CURRENT,
        };
        let response = error.to_response(Some(RequestId::new("r-1")));
        let Message::Response {
            result: None,
            error: Some(error),
            ..
        } = response
        else {
            panic!("expected error response");
        };
        assert_eq!(error.code, error_code::INCOMPATIBLE_VERSION);
        let data = error.data.unwrap();
        assert_eq!(data["peer"]["major"], 3);
        assert_eq!(data["local"]["major"], 2);
    }
}
