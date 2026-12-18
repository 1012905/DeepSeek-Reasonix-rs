//! `session/update` 的反序列化与分类
//!
//! 只做协议层归一，不映射到 rikka 事件

use agent_client_protocol_schema::v1::{SessionId, SessionNotification, SessionUpdate};
use serde_json::Value;

use super::{Error, decode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    UserMessage,
    AgentMessage,
    AgentThought,
    ToolCall,
    ToolCallUpdate,
    Plan,
    PlanUpdate,
    PlanRemoved,
    AvailableCommands,
    CurrentMode,
    ConfigOption,
    SessionInfo,
    Usage,
    Notice,
    Compaction,
    CompactionSummary,
    Subagent,
    SessionMessage,
    SessionMessageChunk,
    Other,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub session: SessionId,
    pub kind: UpdateKind,
    pub update: SessionUpdate,
}

pub fn parse(params: &Value) -> Result<Notification, Error> {
    let notification: SessionNotification = decode(params.clone())?;
    let kind = classify(&notification.update);
    Ok(Notification {
        session: notification.session_id,
        kind,
        update: notification.update,
    })
}

pub fn classify(update: &SessionUpdate) -> UpdateKind {
    match update {
        SessionUpdate::UserMessageChunk(_) => UpdateKind::UserMessage,
        SessionUpdate::AgentMessageChunk(_) => UpdateKind::AgentMessage,
        SessionUpdate::AgentThoughtChunk(_) => UpdateKind::AgentThought,
        SessionUpdate::ToolCall(_) => UpdateKind::ToolCall,
        SessionUpdate::ToolCallUpdate(_) => UpdateKind::ToolCallUpdate,
        SessionUpdate::Plan(_) => UpdateKind::Plan,
        SessionUpdate::PlanUpdate(_) => UpdateKind::PlanUpdate,
        SessionUpdate::PlanRemoved(_) => UpdateKind::PlanRemoved,
        SessionUpdate::AvailableCommandsUpdate(_) => UpdateKind::AvailableCommands,
        SessionUpdate::CurrentModeUpdate(_) => UpdateKind::CurrentMode,
        SessionUpdate::ConfigOptionUpdate(_) => UpdateKind::ConfigOption,
        SessionUpdate::SessionInfoUpdate(_) => UpdateKind::SessionInfo,
        SessionUpdate::UsageUpdate(_) => UpdateKind::Usage,
        SessionUpdate::Notice(_) => UpdateKind::Notice,
        SessionUpdate::CompactionUpdate(_) => UpdateKind::Compaction,
        SessionUpdate::CompactionSummaryChunk(_) => UpdateKind::CompactionSummary,
        SessionUpdate::SubagentUpdate(_) => UpdateKind::Subagent,
        SessionUpdate::SessionMessage(_) => UpdateKind::SessionMessage,
        SessionUpdate::SessionMessageChunk(_) => UpdateKind::SessionMessageChunk,
        _ => UpdateKind::Other,
    }
}
