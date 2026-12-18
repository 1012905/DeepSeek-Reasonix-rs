use tui_model::{
    AdapterCommand, AdapterEvent, AdapterReply, AdapterReplyEnvelope, AgentSpec, CapabilityIssue,
    CapabilitySet, EventNotification, ModelSpec, NodeStatus, PermissionMode, PermissionState,
    SessionId, caps,
};
use tui_shell::{Shell, ShellError};

use crate::support::{adapter, caps, meta, raw, session_event};

#[test]
fn models_catalog_and_switch_round_trip() {
    let capabilities = caps().with(caps::MODELS_LIST).with(caps::MODELS_SWITCH);
    let mut shell = Shell::new(adapter(), capabilities);
    let request = shell
        .refresh_models()
        .expect("models request")
        .expect("not loading");
    assert!(shell.state.models_loading);
    let models = vec![
        ModelSpec {
            id: "mock-1".to_owned(),
            label: "Mock 1".to_owned(),
            provider: None,
            description: None,
            is_default: true,
            efforts: ["default", "high"].map(str::to_owned).to_vec(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
        ModelSpec {
            id: "mock-2".to_owned(),
            label: "Mock 2".to_owned(),
            provider: None,
            description: None,
            is_default: false,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: Vec::new(),
        },
    ];
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::ModelList(models),
    });
    assert!(shell.state.models_loaded);
    assert_eq!(shell.state.models.len(), 2);
    assert!(shell.ensure_models().expect("ensure").is_none());

    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let session = SessionId::new("s-1");
    let request = shell
        .set_model(&session, "mock-2".to_owned())
        .expect("set model");
    assert!(matches!(request.command, AdapterCommand::SetModel { .. }));
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });
    let mut updated = meta("s-1");
    updated.model = Some("mock-2".to_owned());
    shell.apply_event(session_event(
        2,
        AdapterEvent::SessionUpdated { meta: updated },
    ));
    assert_eq!(
        shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .meta
            .model
            .as_deref(),
        Some("mock-2")
    );
}

#[test]
fn model_switching_hides_without_its_capability() {
    let mut list_only = Shell::new(adapter(), caps().with(caps::MODELS_LIST));
    list_only.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        list_only.set_model(&SessionId::new("s-1"), "mock-2".to_owned()),
        Err(ShellError::CapabilityUnavailable(caps::MODELS_SWITCH))
    ));
    let mut none = Shell::new(adapter(), caps());
    assert!(matches!(
        none.refresh_models(),
        Err(ShellError::CapabilityUnavailable(caps::MODELS_LIST))
    ));
}

#[test]
fn agents_catalog_and_switch_round_trip() {
    let mut shell = Shell::new(
        adapter(),
        caps().with(caps::AGENTS_LIST).with(caps::AGENTS_SWITCH),
    );
    let request = shell
        .refresh_agents()
        .expect("agents request")
        .expect("not loading");
    assert!(shell.state.agents_loading);
    let agents = vec![
        AgentSpec {
            id: "build".to_owned(),
            label: "Build".to_owned(),
            description: None,
            is_default: true,
        },
        AgentSpec {
            id: "plan".to_owned(),
            label: "Plan".to_owned(),
            description: None,
            is_default: false,
        },
    ];
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::AgentList(agents),
    });
    assert!(shell.state.agents_loaded);
    assert_eq!(shell.state.agents.len(), 2);
    assert!(shell.ensure_agents().expect("ensure").is_none());

    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let session = SessionId::new("s-1");
    let request = shell
        .set_agent(&session, "plan".to_owned())
        .expect("set agent");
    assert!(matches!(request.command, AdapterCommand::SetAgent { .. }));
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });
    let mut updated = meta("s-1");
    updated.agent = Some("plan".to_owned());
    shell.apply_event(session_event(
        2,
        AdapterEvent::SessionUpdated { meta: updated },
    ));
    assert_eq!(
        shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .meta
            .agent
            .as_deref(),
        Some("plan")
    );
}

#[test]
fn permission_switch_requires_its_capability_and_round_trips() {
    let mut denied = Shell::new(adapter(), caps());
    denied.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        denied.set_permission(&SessionId::new("s-1"), "yolo".to_owned()),
        Err(ShellError::CapabilityUnavailable(
            caps::INTERACTION_PERMISSION
        ))
    ));

    let mut shell = Shell::new(adapter(), caps().with(caps::INTERACTION_PERMISSION));
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .set_permission(&SessionId::new("s-1"), "yolo".to_owned())
        .expect("set permission");
    assert!(matches!(
        request.command,
        AdapterCommand::SetPermission { ref mode, .. } if mode == "yolo"
    ));
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });
    let mut updated = meta("s-1");
    updated.permission = Some(PermissionState {
        mode: "yolo".to_owned(),
        modes: vec![PermissionMode {
            id: "yolo".to_owned(),
            label: "YOLO".to_owned(),
            description: None,
        }],
    });
    shell.apply_event(session_event(
        2,
        AdapterEvent::SessionUpdated { meta: updated },
    ));
    assert_eq!(
        shell
            .state
            .sessions
            .get(&SessionId::new("s-1"))
            .unwrap()
            .meta
            .permission
            .as_ref()
            .expect("permission")
            .mode
            .as_str(),
        "yolo"
    );
}

#[test]
fn agents_hide_without_their_capability() {
    let mut none = Shell::new(adapter(), caps());
    assert!(matches!(
        none.refresh_agents(),
        Err(ShellError::CapabilityUnavailable(caps::AGENTS_LIST))
    ));
    none.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        none.set_agent(&SessionId::new("s-1"), "plan".to_owned()),
        Err(ShellError::CapabilityUnavailable(caps::AGENTS_SWITCH))
    ));
    assert!(matches!(
        none.create_session(None, None, Some("plan".to_owned()), None),
        Err(ShellError::CapabilityUnavailable(caps::AGENTS_LIST))
    ));
}

#[test]
fn creating_with_a_model_or_agent_requires_its_catalog_capability() {
    let mut none = Shell::new(adapter(), caps());
    assert!(matches!(
        none.create_session(None, Some("mock-1".to_owned()), None, None),
        Err(ShellError::CapabilityUnavailable(caps::MODELS_LIST))
    ));
    assert!(matches!(
        none.create_session(None, None, Some("build".to_owned()), None),
        Err(ShellError::CapabilityUnavailable(caps::AGENTS_LIST))
    ));
    // 不带选择时只要求 sessions.create
    assert!(none.create_session(None, None, None, None).is_ok());
}

#[test]
fn effort_round_trips_and_requires_models() {
    let mut shell = Shell::new(
        adapter(),
        caps().with(caps::MODELS_LIST).with(caps::MODELS_EFFORT),
    );
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let session = SessionId::new("s-1");
    let request = shell
        .set_effort(&session, "high".to_owned())
        .expect("set effort");
    assert!(matches!(request.command, AdapterCommand::SetEffort { .. }));
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });
    let mut updated = meta("s-1");
    updated.effort = Some("high".to_owned());
    shell.apply_event(session_event(
        2,
        AdapterEvent::SessionUpdated { meta: updated },
    ));
    assert_eq!(
        shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .meta
            .effort
            .as_deref(),
        Some("high")
    );

    // 等级目录挂在模型上：没有 models 时节点被阻断并进诊断
    let bare = Shell::new(adapter(), caps().with(caps::MODELS_EFFORT));
    assert!(
        bare.state.resolved.issues().iter().any(|issue| matches!(
            issue,
            tui_model::CapabilityIssue::Blocked { capability, .. }
                if *capability == caps::MODELS_EFFORT
        )),
        "{:?}",
        bare.state.resolved.issues()
    );

    let mut none = Shell::new(adapter(), caps());
    assert!(matches!(
        none.create_session(None, None, None, Some("high".to_owned())),
        Err(ShellError::CapabilityUnavailable(caps::MODELS_EFFORT))
    ));
}

#[test]
fn capability_change_refetches_agents_after_redeclaration() {
    let mut shell = Shell::new(adapter(), caps().with(caps::AGENTS_LIST));
    assert!(shell.ensure_agents().expect("initial fetch").is_some());
    shell.apply_reply(AdapterReplyEnvelope {
        id: tui_model::CommandId(0),
        reply: AdapterReply::AgentList(Vec::new()),
    });
    assert!(shell.state.agents_loaded);
    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: caps(),
        },
    ));
    assert!(!shell.state.agents_loaded);
    assert!(shell.state.agents.is_empty());
    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: caps().with(caps::AGENTS_LIST),
        },
    ));
    assert!(!shell.state.agents_loaded);
    assert!(shell.ensure_agents().expect("refetch").is_some());
}

#[test]
fn capability_change_refetches_models_after_redeclaration() {
    let mut shell = Shell::new(adapter(), caps().with(caps::MODELS_LIST));
    assert!(shell.ensure_models().expect("initial fetch").is_some());
    shell.apply_reply(AdapterReplyEnvelope {
        id: tui_model::CommandId(0),
        reply: AdapterReply::ModelList(Vec::new()),
    });
    assert!(shell.state.models_loaded);
    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: caps(),
        },
    ));
    assert!(!shell.state.models_loaded);
    assert!(shell.state.models.is_empty());
    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: caps().with(caps::MODELS_LIST),
        },
    ));
    assert!(!shell.state.models_loaded);
    assert!(shell.ensure_models().expect("refetch").is_some());
}

#[test]
fn capability_change_hides_actions_without_dropping_sessions() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.attach(&session).expect("attach");
    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: CapabilitySet::new(),
        },
    ));
    assert!(shell.state.sessions.get(&session).is_some());
    assert!(!tui_shell::action_available(
        &shell.state.resolved,
        &tui_shell::Action::NewSession
    ));
    assert!(shell.state.resolved.issues().is_empty());
}

#[test]
fn fork_is_blocked_without_park() {
    let mut shell = Shell::new(adapter(), raw(caps().with(caps::SESSIONS_FORK)));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(!shell.state.has(caps::SESSIONS_FORK));
    assert_eq!(
        shell.state.resolved.status(caps::SESSIONS_FORK),
        NodeStatus::Blocked {
            missing: caps::SESSIONS_PARK
        }
    );
    assert!(matches!(
        shell.fork(&session, &tui_model::TurnId::new("t-1")),
        Err(ShellError::CapabilityUnavailable(capability)) if capability == caps::SESSIONS_FORK
    ));
}

#[test]
fn park_without_replay_degrades_but_keeps_parking() {
    let mut shell = Shell::new(adapter(), raw(caps().with(caps::SESSIONS_PARK)));
    assert!(shell.state.has(caps::SESSIONS_PARK), "软前置缺失只降级");
    assert_eq!(
        shell.state.resolved.status(caps::SESSIONS_PARK),
        NodeStatus::Degraded {
            missing: caps::SESSIONS_REPLAY
        }
    );
    assert!(matches!(
        shell.state.resolved.issues().as_slice(),
        [CapabilityIssue::Degraded { capability, missing }]
            if *capability == caps::SESSIONS_PARK && *missing == caps::SESSIONS_REPLAY
    ));

    // 停放照常可用；降级只影响历史提示，不影响能力本身
    for id in ["s-1", "s-2"] {
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta(id) },
        ));
    }
    shell.attach(&SessionId::new("s-1")).expect("first");
    shell.attach(&SessionId::new("s-2")).expect("second parks");
}

#[test]
fn planned_declaration_is_inert_and_reported() {
    let shell = Shell::new(adapter(), raw(caps().with(caps::SESSIONS_EXPORT)));
    assert!(!shell.state.has(caps::SESSIONS_EXPORT));
    assert_eq!(
        shell.state.resolved.status(caps::SESSIONS_EXPORT),
        NodeStatus::Planned
    );
    assert!(matches!(
        shell.state.resolved.issues().as_slice(),
        [CapabilityIssue::Planned { capability }] if *capability == caps::SESSIONS_EXPORT
    ));
}

#[test]
fn unknown_declaration_is_reported_without_affecting_the_effective_set() {
    let shell = Shell::new(adapter(), raw(caps().with("custom.thing").with("models")));
    assert!(shell.state.has(caps::CHAT_STREAM));
    assert_eq!(shell.state.resolved.unknown(), ["custom.thing", "models"]);
    assert!(shell.state.resolved.issues().iter().any(|issue| matches!(
        issue,
        CapabilityIssue::Unknown { id } if id == "custom.thing"
    )));
}

#[test]
fn capability_changes_recompute_the_effective_set_and_keep_the_declared_history() {
    let mut shell = Shell::new(adapter(), raw(caps().with(caps::MODELS_SWITCH)));
    assert!(
        !shell.state.has(caps::MODELS_SWITCH),
        "缺 models.list 被阻断"
    );

    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: caps().with(caps::MODELS_SWITCH).with_hard_deps(),
        },
    ));
    assert!(shell.state.has(caps::MODELS_SWITCH), "前置补齐后生效");
    assert!(shell.state.resolved.issues().is_empty());

    shell.apply_event(EventNotification::global(
        AdapterEvent::CapabilitiesChanged {
            capabilities: caps(),
        },
    ));
    assert!(!shell.state.has(caps::MODELS_SWITCH), "降档后重新阻断");
    // 累计声明保留：降档不追溯已在途的载荷
    assert!(shell.state.ever_declared.contains(caps::MODELS_LIST));
    assert!(shell.state.ever_declared.contains(caps::MODELS_SWITCH));
}
