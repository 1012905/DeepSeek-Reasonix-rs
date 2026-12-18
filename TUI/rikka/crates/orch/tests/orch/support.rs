//! 共享夹具：内存版 `SessionRead` 与常用请求/事件

use std::collections::BTreeMap;
use std::path::Path;

use tui_model::{
    AdapterError, AdapterEvent, AgentSpec, CapabilitySet, ErrorCode, ModelSpec, PermissionMode,
    PermissionState, PromptDelivery, RequestId, RequestKind, SessionId, SessionMeta, SessionStatus,
    TurnId, UiField, UiOption, UiRequest, caps,
};
use tui_orch::{
    BranchCatalogState, Caller, EffectOutcome, ItemContent, ItemId, ItemKind, ItemNode,
    LastOutcome, OrchCore, OrchEffect, OrchEvent, OrchPolicy, OrchRequest, OrchResponse,
    PendingFact, QueuedFact, RetentionKind, SendMode, SessionFacts, SessionRead, SessionState,
    SpawnId, SpawnSpec, SpawnTarget, Truncate, TurnNode, TurnRange, TurnStatus,
};

pub struct FakeSession {
    pub meta: SessionMeta,
    pub facts: SessionFacts,
    pub turns: Vec<TurnNode>,
    pub items: BTreeMap<ItemId, ItemContent>,
}

pub struct Fake {
    pub caps: CapabilitySet,
    pub sessions: BTreeMap<SessionId, FakeSession>,
    pub models: Vec<ModelSpec>,
    pub agents: Vec<AgentSpec>,
    pub branches: BranchCatalogState,
}

impl Fake {
    pub fn new(capabilities: CapabilitySet) -> Self {
        Self {
            caps: capabilities,
            sessions: BTreeMap::new(),
            models: Vec::new(),
            agents: Vec::new(),
            branches: BranchCatalogState::NotRepo,
        }
    }

    pub fn with_session(mut self, id: &str) -> Self {
        self.add(id);
        self
    }

    pub fn add(&mut self, id: &str) {
        let session = SessionId::new(id);
        self.sessions.insert(
            session,
            FakeSession {
                meta: meta(id),
                facts: idle_facts(),
                turns: Vec::new(),
                items: BTreeMap::new(),
            },
        );
    }

    pub fn remove(&mut self, id: &str) {
        self.sessions.remove(&SessionId::new(id));
    }

    pub fn session_mut(&mut self, id: &str) -> &mut FakeSession {
        self.sessions
            .get_mut(&SessionId::new(id))
            .unwrap_or_else(|| panic!("missing fake session `{id}`"))
    }

    pub fn set_state(&mut self, id: &str, state: SessionState) {
        self.session_mut(id).facts.state = state;
    }

    pub fn set_last_outcome(&mut self, id: &str, outcome: LastOutcome) {
        self.session_mut(id).facts.last_outcome = Some(outcome);
    }

    pub fn add_pending(&mut self, id: &str, request: UiRequest, responding: bool) {
        self.session_mut(id).facts.pending.push(PendingFact {
            request,
            responding,
        });
    }

    pub fn add_queued(&mut self, id: &str, turn: &str, text: &str) {
        self.session_mut(id).facts.queued.push(QueuedFact {
            turn: TurnId::new(turn),
            text: text.to_owned(),
            delivery: PromptDelivery::FollowUp,
        });
    }

    pub fn add_turn(&mut self, id: &str, turn: &str, status: TurnStatus, items: Vec<ItemNode>) {
        self.session_mut(id).turns.push(TurnNode {
            turn: TurnId::new(turn),
            status,
            started_at_ms: None,
            ended_at_ms: None,
            items,
        });
    }

    pub fn add_item(&mut self, id: &str, id_value: &str, kind: ItemKind, text: &str) {
        let item = ItemContent {
            id: ItemId::new(id_value),
            kind,
            text: Some(text.to_owned()),
            blob: None,
            truncated: false,
        };
        self.session_mut(id).items.insert(item.id.clone(), item);
    }

    pub fn set_permission(&mut self, id: &str, mode: &str, modes: &[&str]) {
        self.session_mut(id).meta.permission = Some(PermissionState {
            mode: mode.to_owned(),
            modes: modes
                .iter()
                .map(|id| PermissionMode {
                    id: (*id).to_owned(),
                    label: (*id).to_owned(),
                    description: None,
                })
                .collect(),
        });
    }
}

impl SessionRead for Fake {
    fn has(&self, capability: &str) -> bool {
        self.caps.contains(capability)
    }

    fn sessions(&self) -> Vec<SessionId> {
        self.sessions.keys().cloned().collect()
    }

    fn meta(&self, session: &SessionId) -> Option<&SessionMeta> {
        self.sessions.get(session).map(|entry| &entry.meta)
    }

    fn facts(&self, session: &SessionId) -> Option<SessionFacts> {
        self.sessions.get(session).map(|entry| entry.facts.clone())
    }

    fn turns(&self, session: &SessionId, range: TurnRange) -> Vec<TurnNode> {
        let Some(entry) = self.sessions.get(session) else {
            return Vec::new();
        };
        let end = entry.turns.len().saturating_sub(range.offset);
        let start = end.saturating_sub(range.limit);
        entry.turns[start..end].to_vec()
    }

    fn item(&self, session: &SessionId, id: &ItemId, _truncate: Truncate) -> Option<ItemContent> {
        self.sessions
            .get(session)
            .and_then(|entry| entry.items.get(id).cloned())
    }

    fn branches(&self, _repo: &Path) -> BranchCatalogState {
        self.branches.clone()
    }

    fn models(&self) -> &[ModelSpec] {
        &self.models
    }

    fn agents(&self) -> &[AgentSpec] {
        &self.agents
    }
}

pub fn full_caps() -> CapabilitySet {
    CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::PROMPT_ATTACHMENTS)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_FORK)
        .with(caps::SESSIONS_PARK)
        .with(caps::SESSIONS_REPLAY)
        .with(caps::SESSIONS_INTERRUPT)
        .with(caps::SESSIONS_INTERRUPT_KEEP_QUEUE)
        .with(caps::MODELS_LIST)
        .with(caps::MODELS_SWITCH)
        .with(caps::MODELS_EFFORT)
        .with(caps::AGENTS_LIST)
        .with(caps::AGENTS_SWITCH)
        .with(caps::INTERACTION_APPROVALS)
        .with(caps::INTERACTION_PLAN_REVIEW)
        .with(caps::INTERACTION_QUESTIONS)
        .with(caps::INTERACTION_PERMISSION)
        .with_hard_deps()
}

pub fn meta(id: &str) -> SessionMeta {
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

pub fn idle_facts() -> SessionFacts {
    SessionFacts {
        state: SessionState::Idle,
        last_outcome: None,
        queued: Vec::new(),
        pending: Vec::new(),
        retention: RetentionKind::Full,
        incomplete: false,
        loading: false,
        gaps: 0,
    }
}

pub fn caller(id: &str) -> Caller {
    Caller::Session(SessionId::new(id))
}

pub fn user() -> Caller {
    Caller::User
}

pub fn item(id: &str, kind: ItemKind, preview: &str) -> ItemNode {
    ItemNode {
        id: ItemId::new(id),
        kind,
        at_ms: None,
        preview: preview.to_owned(),
    }
}

pub fn request(id: &str, kind: RequestKind) -> UiRequest {
    UiRequest {
        id: RequestId::new(id),
        kind,
        title: format!("request {id}"),
        body: "body".to_owned(),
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

pub fn form_request(id: &str) -> UiRequest {
    UiRequest {
        id: RequestId::new(id),
        kind: RequestKind::Form,
        title: "form".to_owned(),
        body: String::new(),
        options: Vec::new(),
        custom: false,
        fields: vec![UiField {
            id: "path".to_owned(),
            label: "Path".to_owned(),
            kind: tui_model::UiFieldKind::Text,
            required: true,
            default: None,
            options: Vec::new(),
            placeholder: None,
            max_len: None,
            multiple: false,
            custom: false,
            description: None,
        }],
        expires_at_ms: None,
    }
}

pub fn directory_spawn(prompt: &str) -> SpawnSpec {
    SpawnSpec {
        prompt: prompt.to_owned(),
        title: None,
        target: Some(SpawnTarget::Directory {
            cwd: std::path::PathBuf::from("C:/work"),
        }),
        inherit: None,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

pub fn inherit_spawn(source: &str, at: &str, prompt: &str) -> SpawnSpec {
    SpawnSpec {
        prompt: prompt.to_owned(),
        title: None,
        target: None,
        inherit: Some(tui_orch::InheritSpec {
            session: SessionId::new(source),
            at: TurnId::new(at),
        }),
        model: None,
        agent: None,
        effort: None,
        permission: None,
    }
}

pub fn effect<F>(effects: &[OrchEffect], predicate: F) -> OrchEffect
where
    F: Fn(&OrchEffect) -> bool,
{
    effects
        .iter()
        .find(|effect| predicate(effect))
        .cloned()
        .unwrap_or_else(|| panic!("expected effect, got {effects:?}"))
}

pub fn spawned(output: tui_orch::OrchOutput) -> SpawnId {
    match output.response {
        Ok(OrchResponse::Spawned { spawn }) => spawn,
        other => panic!("expected spawned, got {other:?}"),
    }
}

/// 目录派遣一路跑完：建会话 → 首句 → `spawned`
pub fn spawn_directory(
    core: &mut OrchCore,
    read: &mut Fake,
    parent: &str,
    child: &str,
    prompt: &str,
) -> SpawnId {
    let output = core.handle(
        &caller(parent),
        OrchRequest::Spawn(directory_spawn(prompt)),
        read,
    );
    let spawn = spawned(output.clone());
    let create = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::CreateSession { .. })
    });
    read.add(child);
    let output = core.on_effect_result(
        &create,
        EffectOutcome::SessionCreated { meta: meta(child) },
        read,
    );
    let prompt_effect = effect(&output.effects, |effect| {
        matches!(effect, OrchEffect::Prompt { .. })
    });
    let output = core.on_effect_result(
        &prompt_effect,
        EffectOutcome::PromptAccepted {
            turn: TurnId::new("t-spawn"),
        },
        read,
    );
    assert!(
        output
            .events
            .iter()
            .any(|event| matches!(event, OrchEvent::Spawned { .. })),
        "{:?}",
        output.events
    );
    spawn
}

pub fn created(id: &str) -> AdapterEvent {
    AdapterEvent::SessionCreated { meta: meta(id) }
}

pub fn updated(id: &str) -> AdapterEvent {
    AdapterEvent::SessionUpdated { meta: meta(id) }
}

pub fn turn_completed(session: &str, turn: &str) -> AdapterEvent {
    AdapterEvent::TurnCompleted {
        session: SessionId::new(session),
        turn: TurnId::new(turn),
        usage: None,
        ended_at_ms: None,
    }
}

pub fn turn_failed(session: &str, turn: &str, code: ErrorCode) -> AdapterEvent {
    AdapterEvent::TurnFailed {
        session: SessionId::new(session),
        turn: TurnId::new(turn),
        error: AdapterError {
            code,
            message: "boom".to_owned(),
            retryable: false,
            session: Some(SessionId::new(session)),
            turn: Some(TurnId::new(turn)),
        },
        ended_at_ms: None,
    }
}

pub fn request_pending(session: &str, request: UiRequest) -> AdapterEvent {
    AdapterEvent::Request {
        session: SessionId::new(session),
        request,
    }
}

pub fn request_resolved(session: &str, request: &str) -> AdapterEvent {
    AdapterEvent::RequestResolved {
        session: SessionId::new(session),
        request: RequestId::new(request),
        value: serde_json::Value::Null,
    }
}

pub fn removed(session: &str) -> AdapterEvent {
    AdapterEvent::SessionRemoved {
        session: SessionId::new(session),
    }
}

pub fn send_mode(session: &str, text: &str, mode: SendMode) -> OrchRequest {
    OrchRequest::Send {
        session: SessionId::new(session),
        text: text.to_owned(),
        mode,
        attachments: Vec::new(),
    }
}

pub fn policy() -> OrchPolicy {
    OrchPolicy::default()
}
