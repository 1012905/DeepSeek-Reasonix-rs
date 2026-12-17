//! 能力档门禁：core 档拒绝模型/代理/L5 方法，能力切换是全量快照

use serde_json::json;
use tui_model::{AdapterEvent, CapabilitySet, PromptDelivery, caps};
use tui_protocol::{
    AgentsListParams, CommandInvokeParams, CommandInvokeResult, ModelsListParams, PromptParams,
    SessionCreateParams, error_code, method,
};

use crate::client::{Client, create};

#[test]
fn core_profile_rejects_agent_methods() {
    let mut client = Client::spawn("core", &[]);
    let init = client.initialize();
    assert!(!init.capabilities.contains(caps::AGENTS_LIST));
    let error = client
        .call("agents-core", method::AGENTS_LIST, &AgentsListParams {})
        .expect_err("agents.list must be unavailable");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    let error = client
        .call(
            "create-core-agent",
            method::SESSION_CREATE,
            &SessionCreateParams {
                agent: Some("mock-plan".to_owned()),
                ..SessionCreateParams::default()
            },
        )
        .expect_err("agent selection must be unavailable");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    client.shutdown();
}

#[test]
fn core_profile_rejects_model_methods() {
    let mut client = Client::spawn("core", &[]);
    let init = client.initialize();
    assert!(!init.capabilities.contains(caps::MODELS_LIST));
    let error = client
        .call("models-core", method::MODELS_LIST, &ModelsListParams {})
        .expect_err("models.list must be unavailable");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    let error = client
        .call(
            "create-core-model",
            method::SESSION_CREATE,
            &SessionCreateParams {
                model: Some("mock-1".to_owned()),
                ..SessionCreateParams::default()
            },
        )
        .expect_err("model selection must be unavailable");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    client.shutdown();
}

#[test]
fn core_profile_rejects_l5_methods() {
    let mut client = Client::spawn("core", &[]);
    client.initialize();
    let session = create(&mut client, "create-core");
    for (id, name, params) in [
        (
            "commands-core",
            method::COMMANDS_LIST,
            json!({ "session": session.session }),
        ),
        (
            "complete-core",
            method::FILES_COMPLETE,
            json!({ "session": session.session, "query": "src" }),
        ),
        (
            "rename-core",
            method::SESSION_RENAME,
            json!({ "session": session.session, "title": "renamed" }),
        ),
        (
            "delete-core",
            method::SESSION_DELETE,
            json!({ "session": session.session }),
        ),
    ] {
        let error = match client.call(id, name, &params) {
            Ok(_) => panic!("{name} must be unavailable"),
            Err(error) => error,
        };
        assert_eq!(
            error.code,
            error_code::CAPABILITY_UNAVAILABLE,
            "{name} must be rejected by capability"
        );
    }
    client.shutdown();
}

#[test]
fn capability_change_is_a_full_snapshot() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-caps");
    let result: CommandInvokeResult = serde_json::from_value(
        client
            .call(
                "set-core",
                method::COMMAND_INVOKE,
                &CommandInvokeParams {
                    session: session.session.clone(),
                    command: "mock.set-profile".to_owned(),
                    args: vec!["core".to_owned()],
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.output.as_deref(), Some("profile=core"));
    let changed = client
        .wait_for_event(|event| matches!(event.event, AdapterEvent::CapabilitiesChanged { .. }));
    let capabilities: CapabilitySet = match changed.event {
        AdapterEvent::CapabilitiesChanged { capabilities } => capabilities,
        _ => unreachable!(),
    };
    assert_eq!(capabilities.len(), 7);
    assert!(!capabilities.contains(caps::CHAT_TOOLS));

    let error = client
        .call(
            "tool-after-core",
            method::PROMPT,
            &PromptParams {
                session: session.session.clone(),
                text: "tool now".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        )
        .expect_err("tools capability is gone");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    client.shutdown();
}
