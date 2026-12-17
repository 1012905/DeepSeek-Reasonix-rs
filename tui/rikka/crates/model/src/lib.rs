//! Backend-neutral domain model: IDs, content, events, capabilities, commands.
//!
//! This crate has no I/O and no terminal dependency. It is the only vocabulary
//! shared by the shell, the protocol layer and adapter authors.
//!
//! Types live in topic modules and are re-exported flat from the crate root, so
//! `tui_model::SessionId` stays the single path adapters need.

mod capability;
mod command;
mod content;
mod error;
mod event;
mod goal;
mod ids;
mod manage;
mod mcp;
mod provider;
mod session;
mod status;
mod ui;

pub use capability::{
    CapabilityGroup, CapabilityIssue, CapabilityKind, CapabilityNode, CapabilitySet, GROUPS, NODES,
    NodeStatus, ResolvedCapabilities, caps,
};
pub use command::{
    AdapterCommand, AdapterReply, AdapterReplyEnvelope, AdapterRequest, BlobChunk, BlobPutAck,
    CommandSpec, CompletionItem, CompletionKind, PromptDelivery, SkillSpec,
};
pub use content::{BLOB_CHUNK_BYTES, BlobRef, ContentBlock, DiffStatus, SOURCE_GOAL};
pub use error::{AdapterError, ErrorCode};
pub use event::{
    AdapterEvent, AdapterInfo, EventNotification, ReplayEvent, RequestCancelReason, UsageMode,
};
pub use goal::{GoalPhase, GoalProgress, GoalState};
pub use ids::{CommandId, RequestId, Seq, SessionId, TimestampMs, TurnId};
pub use manage::{
    ManageSupport, ModelFields, ModelSupport, ProtocolChoice, ProviderFields, ProviderProbeResult,
    ProviderSpec, ProviderSupport,
};
pub use mcp::{McpServerSpec, McpState, McpStatus, McpTransport, SkillDraft, SkillScope};
pub use provider::{ModelProvider, resolve_provider};
pub use session::{
    AgentSpec, DEFAULT_EFFORT, ModelSpec, PermissionMode, PermissionState, SessionMeta,
    SessionStatus, Usage,
};
pub use status::{
    CompactionReason, CompactionState, CompactionStatus, StatusField, StatusTone, SubagentState,
    SubagentStatus, TodoItem, TodoStatus,
};
pub use ui::{RequestKind, UiField, UiFieldKind, UiOption, UiRequest, UiValueError};

#[cfg(test)]
mod tests;
