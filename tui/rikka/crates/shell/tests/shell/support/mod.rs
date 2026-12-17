//! Shared fixtures for the shell reducer tests.

use tui_model::{
    AdapterEvent, AdapterInfo, CapabilitySet, EventNotification, RequestId, RequestKind, Seq,
    SessionId, SessionMeta, SessionStatus, UiOption, UiRequest, caps,
};

pub(crate) fn adapter() -> AdapterInfo {
    AdapterInfo {
        id: "mock".to_owned(),
        name: "Mock".to_owned(),
        version: "0.1.0".to_owned(),
    }
}

pub(crate) fn caps() -> CapabilitySet {
    CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::SESSIONS_LIST)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_INTERRUPT)
        .with(caps::COMMANDS_INVOKE)
        .with(caps::INTERACTION_APPROVALS)
}

/// 原样声明：不补前置
pub(crate) fn raw(capabilities: CapabilitySet) -> CapabilitySet {
    capabilities
}

pub(crate) fn replay_caps() -> CapabilitySet {
    caps()
        .with(caps::SESSIONS_PARK)
        .with(caps::SESSIONS_SWITCH_RUNNING)
        .with(caps::SESSIONS_REPLAY)
}

pub(crate) fn meta(id: &str) -> SessionMeta {
    SessionMeta {
        id: SessionId::new(id),
        title: id.to_owned(),
        cwd: None,
        status: SessionStatus::Idle,
        updated_at_ms: 0,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

pub(crate) fn session_event(seq: u64, event: AdapterEvent) -> EventNotification {
    EventNotification::session(Seq(seq), event)
}

pub(crate) fn request() -> UiRequest {
    UiRequest {
        id: RequestId::new("r-1"),
        kind: RequestKind::Approval,
        title: "Approve".to_owned(),
        body: "Allow?".to_owned(),
        options: vec![UiOption {
            id: "allow".to_owned(),
            label: "Allow".to_owned(),
            description: None,
            destructive: false,
        }],
        custom: false,
        fields: Vec::new(),
        expires_at_ms: None,
    }
}
