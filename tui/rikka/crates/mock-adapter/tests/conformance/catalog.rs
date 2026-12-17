//! 模型与代理目录、默认值与切换往返

use tui_model::{AdapterEvent, DEFAULT_EFFORT, caps};
use tui_protocol::{
    AgentSetParams, AgentsListParams, AgentsListResult, EffortSetParams, ModelSetParams,
    ModelsListParams, ModelsListResult, PermissionSetParams, SessionCreateParams,
    SessionCreateResult, error_code, method,
};

use crate::client::Client;

#[test]
fn model_catalog_and_switch_round_trip() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::MODELS_LIST));
    assert!(init.capabilities.contains(caps::MODELS_SWITCH));

    let models: ModelsListResult = serde_json::from_value(
        client
            .call("models-1", method::MODELS_LIST, &ModelsListParams {})
            .expect("models.list"),
    )
    .expect("models result");
    assert_eq!(models.models.len(), 2);
    assert!(models.models.iter().any(|model| model.is_default));

    let created: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-model",
                method::SESSION_CREATE,
                &SessionCreateParams {
                    model: Some("mock-2".to_owned()),
                    ..SessionCreateParams::default()
                },
            )
            .expect("session.create with model"),
    )
    .expect("create result");
    assert_eq!(created.session.model.as_deref(), Some("mock-2"));

    let result = client
        .call(
            "set-model",
            method::MODEL_SET,
            &ModelSetParams {
                session: created.session.id.clone(),
                model: "mock-1".to_owned(),
            },
        )
        .expect("model.set");
    assert!(result.is_null());
    let updated = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta } if meta.model.as_deref() == Some("mock-1")
        )
    });
    let AdapterEvent::SessionUpdated { meta } = updated.event else {
        panic!("expected session_updated");
    };
    assert_eq!(meta.model.as_deref(), Some("mock-1"));
    client.shutdown();
}

#[test]
fn agent_catalog_and_switch_round_trip() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::AGENTS_LIST));

    let agents: AgentsListResult = serde_json::from_value(
        client
            .call("agents-1", method::AGENTS_LIST, &AgentsListParams {})
            .expect("agents.list"),
    )
    .expect("agents result");
    assert_eq!(agents.agents.len(), 2);
    assert!(agents.agents.iter().any(|agent| agent.is_default));

    let created: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-agent",
                method::SESSION_CREATE,
                &SessionCreateParams {
                    agent: Some("mock-plan".to_owned()),
                    ..SessionCreateParams::default()
                },
            )
            .expect("session.create with agent"),
    )
    .expect("create result");
    assert_eq!(created.session.agent.as_deref(), Some("mock-plan"));

    let plain: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-agent-default",
                method::SESSION_CREATE,
                &SessionCreateParams::default(),
            )
            .expect("session.create without agent"),
    )
    .expect("create result");
    assert_eq!(plain.session.agent.as_deref(), Some("mock-build"));

    let result = client
        .call(
            "set-agent",
            method::AGENT_SET,
            &AgentSetParams {
                session: created.session.id.clone(),
                agent: "mock-build".to_owned(),
            },
        )
        .expect("agent.set");
    assert!(result.is_null());
    let updated = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta } if meta.agent.as_deref() == Some("mock-build")
        )
    });
    let AdapterEvent::SessionUpdated { meta } = updated.event else {
        panic!("expected session_updated");
    };
    assert_eq!(meta.agent.as_deref(), Some("mock-build"));
    client.shutdown();
}

#[test]
fn permission_catalog_and_switch_round_trip() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::INTERACTION_PERMISSION));

    let created: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-permission",
                method::SESSION_CREATE,
                &SessionCreateParams::default(),
            )
            .expect("session.create"),
    )
    .expect("create result");
    let permission = created
        .session
        .permission
        .as_ref()
        .expect("created session carries permission");
    assert_eq!(permission.mode, "ask");
    assert_eq!(permission.modes.len(), 5);

    let result = client
        .call(
            "set-permission",
            method::PERMISSION_SET,
            &PermissionSetParams {
                session: created.session.id.clone(),
                mode: "yolo".to_owned(),
            },
        )
        .expect("permission.set");
    assert!(result.is_null());
    let updated = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta }
                if meta.permission.as_ref().is_some_and(|permission| permission.mode == "yolo")
        )
    });
    let AdapterEvent::SessionUpdated { meta } = updated.event else {
        panic!("expected session_updated");
    };
    assert_eq!(
        meta.permission.expect("permission after set").mode.as_str(),
        "yolo"
    );
    client.shutdown();
}

#[test]
fn effort_catalog_and_switch_round_trip() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::MODELS_EFFORT));

    // 档位挂在模型上：mock-1 有等级，mock-2 没有
    let models: ModelsListResult = serde_json::from_value(
        client
            .call("models-effort", method::MODELS_LIST, &ModelsListParams {})
            .expect("models.list"),
    )
    .expect("models result");
    let level_ids = |id: &str| -> Vec<String> {
        models
            .models
            .iter()
            .find(|model| model.id == id)
            .map(|model| model.efforts.clone())
            .unwrap_or_default()
    };
    assert_eq!(level_ids("mock-1"), [DEFAULT_EFFORT, "low", "high"]);
    assert!(level_ids("mock-2").is_empty());

    let created: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-effort",
                method::SESSION_CREATE,
                &SessionCreateParams {
                    model: Some("mock-1".to_owned()),
                    effort: Some("high".to_owned()),
                    ..SessionCreateParams::default()
                },
            )
            .expect("session.create with effort"),
    )
    .expect("create result");
    assert_eq!(created.session.effort.as_deref(), Some("high"));

    // 保留档不落进 meta：跟随 provider 默认
    let following: SessionCreateResult = serde_json::from_value(
        client
            .call(
                "create-effort-default",
                method::SESSION_CREATE,
                &SessionCreateParams {
                    model: Some("mock-1".to_owned()),
                    effort: Some(DEFAULT_EFFORT.to_owned()),
                    ..SessionCreateParams::default()
                },
            )
            .expect("session.create following default"),
    )
    .expect("create result");
    assert_eq!(following.session.effort, None);

    let session = created.session.id.clone();
    let error = client
        .call(
            "set-effort-invalid",
            method::EFFORT_SET,
            &EffortSetParams {
                session: session.clone(),
                effort: "max".to_owned(),
            },
        )
        .expect_err("unknown level");
    assert_eq!(error.code, error_code::INVALID_PARAMS);

    let result = client
        .call(
            "set-effort",
            method::EFFORT_SET,
            &EffortSetParams {
                session: session.clone(),
                effort: "low".to_owned(),
            },
        )
        .expect("effort.set");
    assert!(result.is_null());
    let updated = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta } if meta.effort.as_deref() == Some("low")
        )
    });
    let AdapterEvent::SessionUpdated { meta } = updated.event else {
        panic!("expected session_updated");
    };
    assert_eq!(meta.effort.as_deref(), Some("low"));

    // 换到没有该档位的模型时退回默认
    client
        .call(
            "set-model-drops-effort",
            method::MODEL_SET,
            &ModelSetParams {
                session: session.clone(),
                model: "mock-2".to_owned(),
            },
        )
        .expect("model.set");
    let dropped = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta }
                if meta.model.as_deref() == Some("mock-2") && meta.effort.is_none()
        )
    });
    let AdapterEvent::SessionUpdated { meta } = dropped.event else {
        panic!("expected session_updated");
    };
    assert_eq!(meta.effort, None);
    client.shutdown();
}
