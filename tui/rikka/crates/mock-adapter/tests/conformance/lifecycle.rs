//! 生命周期事件：挂起/恢复成对、退出请求、能力门禁

use tui_model::{AdapterEvent, caps};
use tui_protocol::{CommandInvokeParams, error_code, method};

use crate::client::{Client, create};

fn invoke(
    client: &mut Client,
    session: &tui_model::SessionId,
    command: &str,
    args: Vec<String>,
) -> String {
    let result: tui_protocol::CommandInvokeResult = serde_json::from_value(
        client
            .call(
                command,
                method::COMMAND_INVOKE,
                &CommandInvokeParams {
                    session: session.clone(),
                    command: command.to_owned(),
                    args,
                },
            )
            .expect("command.invoke"),
    )
    .expect("command result");
    result.output.unwrap_or_default()
}

#[test]
fn suspend_resume_and_exit_are_global_events() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    for capability in [caps::INTERACTION_SUSPEND, caps::INTERACTION_EXIT] {
        assert!(init.capabilities.contains(capability), "{capability}");
    }
    let session = create(&mut client, "create-lifecycle").session;

    assert_eq!(
        invoke(
            &mut client,
            &session,
            "mock.suspend",
            vec!["hold".to_owned()]
        ),
        "suspend=mock-suspend-1"
    );
    let suspend =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::Suspend { .. }));
    assert!(suspend.seq.is_none(), "suspend must be global");
    match suspend.event {
        AdapterEvent::Suspend { id, title, text } => {
            assert_eq!(id, "mock-suspend-1");
            assert_eq!(title.as_deref(), Some("Mock Adapter"));
            assert_eq!(text, "hold");
        }
        other => panic!("expected suspend, got {other:?}"),
    }

    assert_eq!(
        invoke(&mut client, &session, "mock.resume", Vec::new()),
        "resume=mock-suspend-1"
    );
    let resume = client.wait_for_event(|event| matches!(event.event, AdapterEvent::Resume { .. }));
    assert!(resume.seq.is_none(), "resume must be global");
    assert!(matches!(
        resume.event,
        AdapterEvent::Resume { ref id } if id == "mock-suspend-1"
    ));

    assert_eq!(
        invoke(&mut client, &session, "mock.exit", vec!["bye".to_owned()]),
        "exit=mock-exit-1"
    );
    let exit =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::ExitRequest { .. }));
    assert!(exit.seq.is_none(), "exit_request must be global");
    assert!(matches!(
        exit.event,
        AdapterEvent::ExitRequest { ref id, ref text, .. }
            if id == "mock-exit-1" && text == "bye"
    ));
    client.shutdown();
}

#[test]
fn disabled_suspend_capability_rejects_the_trigger() {
    let mut client = Client::spawn("full", &["--disable", caps::INTERACTION_SUSPEND]);
    let init = client.initialize();
    assert!(!init.capabilities.contains(caps::INTERACTION_SUSPEND));
    let session = create(&mut client, "create-disabled").session;
    let error = client
        .call(
            "suspend-disabled",
            method::COMMAND_INVOKE,
            &CommandInvokeParams {
                session,
                command: "mock.suspend".to_owned(),
                args: Vec::new(),
            },
        )
        .expect_err("suspend must be rejected");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    client.shutdown();
}
