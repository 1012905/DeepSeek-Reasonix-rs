//! The replay of a loaded conversation (ACP-012).

use reasonix_acp::replay::{
    ReplayMessage, ReplayRole, ReplayToolCall, replay_history, replay_updates,
};
use reasonix_acp::update::SessionUpdate;
use reasonix_acp::update_sink::SinkContext;

fn context() -> SinkContext {
    SinkContext {
        session_id: "s1".to_owned(),
        cwd: "/proj".to_owned(),
        message_id: Some("replay-1".to_owned()),
    }
}

#[test]
fn a_user_message_replays_as_a_user_chunk() {
    let message = ReplayMessage {
        role: Some(ReplayRole::User),
        content: "hello".to_owned(),
        ..Default::default()
    };
    let updates = replay_updates(&message, &context());
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0].discriminant(), "user_message_chunk");
}

#[test]
fn an_assistant_message_replays_its_reasoning_text_and_tool_calls() {
    let message = ReplayMessage {
        role: Some(ReplayRole::Assistant),
        content: "done".to_owned(),
        reasoning: "thought".to_owned(),
        tool_calls: vec![ReplayToolCall {
            id: "t1".to_owned(),
            name: "read_file".to_owned(),
            arguments: "{\"path\":\"a.txt\"}".to_owned(),
        }],
        ..Default::default()
    };
    let updates = replay_updates(&message, &context());
    let kinds: Vec<&str> = updates.iter().map(|u| u.discriminant()).collect();
    assert_eq!(
        kinds,
        ["agent_thought_chunk", "agent_message_chunk", "tool_call"]
    );
    let SessionUpdate::ToolCall {
        status, locations, ..
    } = &updates[2]
    else {
        panic!("tool call")
    };
    assert_eq!(status.as_deref(), Some("completed"));
    assert_eq!(locations.as_ref().unwrap()[0].path, "/proj/a.txt");
}

#[test]
fn a_tool_message_replays_as_a_completed_update() {
    let message = ReplayMessage {
        role: Some(ReplayRole::Tool),
        tool_call_id: "t1".to_owned(),
        content: "file contents here".to_owned(),
        ..Default::default()
    };
    let updates = replay_updates(&message, &context());
    let SessionUpdate::ToolCallUpdate {
        status, content, ..
    } = &updates[0]
    else {
        panic!("tool call update")
    };
    assert_eq!(status.as_deref(), Some("completed"));
    assert_eq!(
        content.as_ref().unwrap()[0].content.text.as_deref(),
        Some("file contents here")
    );
}

#[test]
fn a_history_replays_in_order() {
    let messages = vec![
        ReplayMessage {
            role: Some(ReplayRole::User),
            content: "hello".to_owned(),
            ..Default::default()
        },
        ReplayMessage {
            role: Some(ReplayRole::Assistant),
            content: "hi".to_owned(),
            ..Default::default()
        },
    ];
    let updates = replay_history(&messages, &context());
    let kinds: Vec<&str> = updates.iter().map(|u| u.discriminant()).collect();
    assert_eq!(kinds, ["user_message_chunk", "agent_message_chunk"]);
}
