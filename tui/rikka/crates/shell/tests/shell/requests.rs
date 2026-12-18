use tui_model::{
    AdapterCommand, AdapterEvent, AdapterReply, AdapterReplyEnvelope, RequestId, RequestKind,
    SessionId, UiField, UiFieldKind, UiOption, UiRequest, UiValueError,
};
use tui_shell::{AttentionPriority, Shell, ShellError};

use crate::support::{adapter, caps, meta, request, session_event};

fn form_request() -> UiRequest {
    UiRequest {
        id: RequestId::new("r-1"),
        kind: RequestKind::Form,
        title: "Form".to_owned(),
        body: "Fill".to_owned(),
        options: Vec::new(),
        custom: false,
        fields: vec![
            UiField {
                id: "name".to_owned(),
                label: "Name".to_owned(),
                kind: UiFieldKind::Text,
                required: true,
                default: None,
                options: Vec::new(),
                placeholder: None,
                max_len: Some(3),
                multiple: false,
                custom: false,
                description: None,
            },
            UiField {
                id: "mode".to_owned(),
                label: "Mode".to_owned(),
                kind: UiFieldKind::Select,
                required: true,
                default: Some(serde_json::json!("safe")),
                options: vec![UiOption {
                    id: "safe".to_owned(),
                    label: "Safe".to_owned(),
                    description: None,
                    destructive: false,
                }],
                placeholder: None,
                max_len: None,
                multiple: false,
                custom: false,
                description: None,
            },
            UiField {
                id: "confirm".to_owned(),
                label: "Confirm".to_owned(),
                kind: UiFieldKind::Bool,
                required: true,
                default: Some(serde_json::json!(false)),
                options: Vec::new(),
                placeholder: None,
                max_len: None,
                multiple: false,
                custom: false,
                description: None,
            },
        ],
        expires_at_ms: None,
    }
}

#[test]
fn parked_request_raises_attention_and_attach_clears_it() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.apply_event(session_event(
        2,
        AdapterEvent::Request {
            session: session.clone(),
            request: request(),
        },
    ));
    assert_eq!(shell.state.attention.len(), 1);
    assert_eq!(
        shell.state.attention.iter().next().unwrap().priority,
        AttentionPriority::Approval
    );

    shell.attach(&session).expect("attach");
    assert_eq!(shell.state.attention.len(), 0);
    assert!(shell.state.sessions.is_attached(&session));
}

#[test]
fn answering_a_request_waits_for_the_resolved_event() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.attach(&session).expect("attach");
    shell.apply_event(session_event(
        2,
        AdapterEvent::Request {
            session: session.clone(),
            request: request(),
        },
    ));

    let command = shell
        .respond(
            &session,
            &RequestId::new("r-1"),
            serde_json::json!({"allow": true}),
        )
        .expect("respond");
    shell.apply_reply(AdapterReplyEnvelope {
        id: command.id,
        reply: AdapterReply::Done,
    });
    let still_pending = shell
        .state
        .sessions
        .get(&session)
        .unwrap()
        .pending_requests
        .contains_key(&RequestId::new("r-1"));
    assert!(still_pending, "done reply is not settlement");

    shell.apply_event(session_event(
        3,
        AdapterEvent::RequestResolved {
            session: session.clone(),
            request: RequestId::new("r-1"),
            value: serde_json::json!({"allow": true}),
        },
    ));
    assert!(
        !shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .pending_requests
            .contains_key(&RequestId::new("r-1"))
    );
}

#[test]
fn dismissing_a_form_skips_field_validation() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.apply_event(session_event(
        2,
        AdapterEvent::Request {
            session: session.clone(),
            request: form_request(),
        },
    ));
    let request = RequestId::new("r-1");

    let command = shell.dismiss(&session, &request).expect("dismiss");
    assert!(matches!(
        command.command,
        AdapterCommand::DismissRequest { .. }
    ));
    assert!(
        shell.state.sessions.get(&session).unwrap().pending_requests[&request].responding,
        "dismiss waits for the adapter reply"
    );
    assert!(matches!(
        shell.dismiss(&session, &request),
        Err(ShellError::RequestBusy)
    ));
}

#[test]
fn form_answers_are_checked_before_the_command_is_sent() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.apply_event(session_event(
        2,
        AdapterEvent::Request {
            session: session.clone(),
            request: form_request(),
        },
    ));
    let request = RequestId::new("r-1");

    let rejected = shell.respond(
        &session,
        &request,
        serde_json::json!({"name": "abcd", "mode": "safe", "confirm": true}),
    );
    assert!(matches!(
        rejected,
        Err(ShellError::InvalidRequestValue(UiValueError::InvalidField(
            _
        )))
    ));
    let rejected = shell.respond(
        &session,
        &request,
        serde_json::json!({"name": "ab", "mode": "safe", "confirm": "true"}),
    );
    assert!(matches!(
        rejected,
        Err(ShellError::InvalidRequestValue(UiValueError::InvalidField(
            _
        )))
    ));
    let rejected = shell.respond(
        &session,
        &request,
        serde_json::json!({"mode": "safe", "confirm": true}),
    );
    assert!(matches!(
        rejected,
        Err(ShellError::InvalidRequestValue(UiValueError::MissingField(
            _
        )))
    ));
    assert!(
        !shell.state.sessions.get(&session).unwrap().pending_requests[&request].responding,
        "a rejected answer leaves the request answerable"
    );

    let command = shell
        .respond(
            &session,
            &request,
            serde_json::json!({"name": "ab", "mode": "safe", "confirm": false}),
        )
        .expect("valid answer");
    assert!(matches!(
        command.command,
        AdapterCommand::RespondRequest { .. }
    ));
}
