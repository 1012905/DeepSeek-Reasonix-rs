//! The event → `session/update` sink and the flight cancellation (ACP-012).

use reasonix_acp::cancel::cancel_request_id;
use reasonix_acp::dispatch::AgentEventKind;
use reasonix_acp::errors::RpcErrorCode;
use reasonix_acp::update::SessionUpdate;
use reasonix_acp::update_sink::{AgentEvent, FlightRegistry, SinkContext, ToolEvent, updates_for};

fn context() -> SinkContext {
    SinkContext {
        session_id: "s1".to_owned(),
        cwd: "/proj".to_owned(),
        message_id: Some("m1".to_owned()),
    }
}

fn tool_event(name: &str) -> ToolEvent {
    ToolEvent {
        id: "t1".to_owned(),
        name: name.to_owned(),
        args: "{\"path\":\"a.txt\"}".to_owned(),
        output: String::new(),
        error: String::new(),
        partial: false,
        refreshed: false,
        output_diff: false,
    }
}

#[test]
fn a_reasoning_event_becomes_a_thought_chunk_and_a_text_event_a_message_chunk() {
    let thought = AgentEvent {
        kind: AgentEventKind::Reasoning,
        text: "thinking".to_owned(),
        ..empty()
    };
    let updates = updates_for(&thought, &context());
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].discriminant(), "agent_thought_chunk");

    let said = AgentEvent {
        kind: AgentEventKind::Text,
        text: "hello".to_owned(),
        ..empty()
    };
    let updates = updates_for(&said, &context());
    assert_eq!(updates[0].discriminant(), "agent_message_chunk");
}

#[test]
fn an_empty_text_event_publishes_nothing() {
    let event = AgentEvent {
        kind: AgentEventKind::Text,
        ..empty()
    };
    assert!(updates_for(&event, &context()).is_empty());
}

#[test]
fn a_tool_dispatch_publishes_one_pending_card_with_its_location() {
    let event = AgentEvent {
        kind: AgentEventKind::ToolDispatch,
        tool: tool_event("read_file"),
        ..empty()
    };
    let updates = updates_for(&event, &context());
    assert_eq!(updates.len(), 1);
    let SessionUpdate::ToolCall {
        tool_call_id,
        status,
        locations,
        kind,
        ..
    } = &updates[0]
    else {
        panic!("tool call")
    };
    assert_eq!(tool_call_id, "t1");
    assert_eq!(status.as_deref(), Some("pending"));
    assert_eq!(kind.as_deref(), Some("read"));
    assert_eq!(locations.as_ref().unwrap()[0].path, "/proj/a.txt");
}

#[test]
fn a_partial_or_refreshed_dispatch_publishes_nothing() {
    for (partial, refreshed) in [(true, false), (false, true)] {
        let mut tool = tool_event("read_file");
        tool.partial = partial;
        tool.refreshed = refreshed;
        let event = AgentEvent {
            kind: AgentEventKind::ToolDispatch,
            tool,
            ..empty()
        };
        assert!(updates_for(&event, &context()).is_empty());
    }
}

#[test]
fn a_todo_write_also_replaces_the_plan() {
    let event = AgentEvent {
        kind: AgentEventKind::ToolDispatch,
        tool: tool_event("todo_write"),
        todos: vec![reasonix_acp::update::TodoDraft {
            content: "ship it".to_owned(),
            status: "in_progress".to_owned(),
            level: 1,
        }],
        ..empty()
    };
    let updates = updates_for(&event, &context());
    assert_eq!(updates.len(), 2);
    assert_eq!(updates[0].discriminant(), "plan");
    assert_eq!(updates[1].discriminant(), "tool_call");
}

#[test]
fn a_tool_result_carries_the_clipped_output_or_the_error() {
    let mut tool = tool_event("bash");
    tool.output = "done".to_owned();
    let event = AgentEvent {
        kind: AgentEventKind::ToolResult,
        tool,
        ..empty()
    };
    let updates = updates_for(&event, &context());
    let SessionUpdate::ToolCallUpdate {
        status, content, ..
    } = &updates[0]
    else {
        panic!("tool call update")
    };
    assert_eq!(status.as_deref(), Some("completed"));
    assert_eq!(
        content.as_ref().unwrap()[0].content.text.as_deref(),
        Some("done")
    );

    let mut tool = tool_event("bash");
    tool.error = "boom".to_owned();
    let event = AgentEvent {
        kind: AgentEventKind::ToolResult,
        tool,
        ..empty()
    };
    let updates = updates_for(&event, &context());
    let SessionUpdate::ToolCallUpdate { status, .. } = &updates[0] else {
        panic!("tool call update")
    };
    assert_eq!(status.as_deref(), Some("failed"));
}

#[test]
fn a_warning_becomes_a_chunk_carrying_its_notice() {
    let event = AgentEvent {
        kind: AgentEventKind::Notice,
        text: "careful".to_owned(),
        code: "tool.result.truncated".to_owned(),
        detail: "dropped 10 chars".to_owned(),
        ..empty()
    };
    let updates = updates_for(&event, &context());
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].discriminant(), "agent_message_chunk");
}

#[test]
fn the_dropped_event_kinds_publish_nothing() {
    for kind in [
        AgentEventKind::TurnStarted,
        AgentEventKind::Usage,
        AgentEventKind::Phase,
        AgentEventKind::TurnDone,
        AgentEventKind::Retrying,
    ] {
        let event = AgentEvent {
            kind,
            text: "ignored".to_owned(),
            ..empty()
        };
        assert!(updates_for(&event, &context()).is_empty());
    }
}

#[test]
fn a_cancelled_request_answers_the_cancelled_identity() {
    let registry = FlightRegistry::new();
    let id = serde_json::json!(7);
    let err = registry
        .run(&id, true, || {
            registry.cancel(Some(&serde_json::json!({"requestId": 7})));
            Err(reasonix_acp::errors::RpcError::internal("boom"))
        })
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::RequestCancelled);
    assert_eq!(err.message, "boom");
    assert!(err.data.is_none());
    assert!(registry.is_empty());
}

#[test]
fn a_request_that_was_not_cancelled_keeps_its_own_error() {
    let registry = FlightRegistry::new();
    let id = serde_json::json!(8);
    let err = registry
        .run(&id, true, || {
            Err(reasonix_acp::errors::RpcError::internal("boom"))
        })
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::Internal);
}

#[test]
fn a_cancel_notification_names_its_request() {
    assert_eq!(
        cancel_request_id(Some(&serde_json::json!({"requestId": "7"}))),
        Some("7".to_owned())
    );
    assert_eq!(cancel_request_id(None), None);
}

fn empty() -> AgentEvent {
    AgentEvent {
        kind: AgentEventKind::TurnStarted,
        text: String::new(),
        tool: ToolEvent {
            id: String::new(),
            name: String::new(),
            args: String::new(),
            output: String::new(),
            error: String::new(),
            partial: false,
            refreshed: false,
            output_diff: false,
        },
        code: String::new(),
        detail: String::new(),
        compacted_messages: 0,
        todos: Vec::new(),
    }
}
