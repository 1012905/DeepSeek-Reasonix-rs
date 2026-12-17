//! 握手、能力档、坏帧/错误码与 schema 导出

use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use tui_model::{PromptDelivery, RequestId, caps};
use tui_protocol::{
    InitializeResult, Limits, Message, PromptParams, ProtocolVersion, ResponseError,
    SessionListParams, SessionListResult, error_code, method,
};

use crate::client::{Client, TEST_TIMEOUT, create};

#[test]
fn handshake_full_profile() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert_eq!(init.protocol, ProtocolVersion::CURRENT);
    assert_eq!(init.adapter.id, "mock");
    assert_eq!(init.limits, Limits::default());
    assert!(init.capabilities.contains(caps::CHAT_TOOLS));
    assert!(init.capabilities.contains(caps::SESSIONS_REPLAY));
    client.shutdown();
}

#[test]
fn capability_profiles_and_disable() {
    let core = print_capabilities("core", &[]);
    assert_eq!(core.capabilities.len(), 7);
    assert!(core.capabilities.contains(caps::CHAT_STREAM));
    assert!(core.capabilities.contains(caps::PROMPT_SEND));
    assert!(core.capabilities.contains(caps::PROMPT_DELIVERY));
    assert!(core.capabilities.contains(caps::SESSIONS_LIST));
    assert!(core.capabilities.contains(caps::SESSIONS_CREATE));
    assert!(core.capabilities.contains(caps::SESSIONS_INTERRUPT));
    assert!(
        core.capabilities
            .contains(caps::SESSIONS_INTERRUPT_KEEP_QUEUE)
    );
    assert!(!core.capabilities.contains(caps::CHAT_TOOLS));
    assert!(!core.capabilities.contains(caps::SESSIONS_REPLAY));
    assert!(!core.capabilities.contains(caps::MODELS_LIST));

    let full = print_capabilities("full", &[caps::INTERACTION_APPROVALS, caps::CHAT_TOOLS]);
    assert!(!full.capabilities.contains(caps::INTERACTION_APPROVALS));
    assert!(!full.capabilities.contains(caps::CHAT_TOOLS));
    assert!(full.capabilities.contains(caps::INTERACTION_QUESTIONS));
    assert!(full.capabilities.contains(caps::MODELS_LIST));
    assert!(full.capabilities.contains(caps::MODELS_SWITCH));
    assert!(full.capabilities.contains(caps::AGENTS_LIST));
}

#[test]
fn disabled_event_capabilities_hide_their_scripts() {
    let mut client = Client::spawn(
        "full",
        &[
            "--disable",
            caps::STATUS_FIELDS,
            "--disable",
            caps::TASKS_TODOS,
            "--disable",
            caps::TASKS_SUBAGENTS,
        ],
    );
    let init = client.initialize();
    for capability in [
        caps::STATUS_FIELDS,
        caps::TASKS_TODOS,
        caps::TASKS_SUBAGENTS,
    ] {
        assert!(!init.capabilities.contains(capability));
    }
    let session = create(&mut client, "create-disabled");
    for (id, text) in [
        ("status-disabled", "status"),
        ("todo-disabled", "todo"),
        ("subagent-disabled", "subagent"),
    ] {
        let error = match client.call(
            id,
            method::PROMPT,
            &PromptParams {
                session: session.session.clone(),
                text: text.to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        ) {
            Ok(_) => panic!("{text} script must be unavailable"),
            Err(error) => error,
        };
        assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    }
    client.shutdown();
}

#[test]
fn incompatible_major_is_rejected_and_exits() {
    let mut client = Client::spawn("full", &[]);
    let error = client.initialize_with("bad-init", ProtocolVersion { major: 3, minor: 0 });
    assert_eq!(error.code, error_code::INCOMPATIBLE_VERSION);
    let data = error.data.expect("version data");
    assert_eq!(data["peer"]["major"], 3);
    assert_eq!(data["local"]["major"], 2);
    let status = client.expect_eof(Duration::from_secs(2));
    assert!(!status.success(), "handshake failure must exit non-zero");
}

#[test]
fn invalid_frames_and_error_codes() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();

    client.send_raw("not json");
    let error = client_error(&mut client, None);
    assert_eq!(error.code, error_code::PARSE_ERROR);
    assert!(error.data.is_none());

    client.send_raw(r#"{"jsonrpc":"2.0","id":"bad","method":"nope","params":{}}"#);
    let error = client_error(&mut client, Some("bad"));
    assert_eq!(error.code, error_code::METHOD_NOT_FOUND);

    let error = client
        .call("bad-params", method::SESSION_CREATE, &json!({"cwd": 5}))
        .expect_err("invalid params");
    assert_eq!(error.code, error_code::INVALID_PARAMS);

    let result = client
        .call("still-alive", method::SESSION_LIST, &SessionListParams {})
        .expect("list");
    let result: SessionListResult = serde_json::from_value(result).unwrap();
    assert!(result.sessions.is_empty());
    client.shutdown();
}

#[test]
fn schema_exports_are_generated() {
    assert!(
        tui_protocol::message_schema()
            .unwrap()
            .contains("\"jsonrpc\"")
    );
    assert!(
        tui_protocol::catalog_schema()
            .unwrap()
            .contains("EventNotification")
    );
}

fn client_error(client: &mut Client, id: Option<&str>) -> ResponseError {
    let id = id.map(RequestId::new);
    let (_, error) = client
        .take_match(TEST_TIMEOUT, |message| match message {
            Message::Response {
                id: response_id,
                error: Some(error),
                ..
            } if response_id == &id => Some((None::<Value>, Some(error.clone()))),
            _ => None,
        })
        .expect("error response");
    error.expect("error")
}

fn print_capabilities(profile: &str, disable: &[&str]) -> InitializeResult {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mock-adapter"));
    command.args(["--print-capabilities", "--profile", profile]);
    for capability in disable {
        command.args(["--disable", capability]);
    }
    let output = command.output().expect("run --print-capabilities");
    assert!(output.status.success(), "print capabilities failed");
    serde_json::from_slice(&output.stdout).expect("parse capabilities")
}
