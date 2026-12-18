//! Replaying a loaded conversation back to the client (dispatch.go:337-395).
//!
//! A resumed session reconstructs its transcript view from the notifications
//! the load replays. History is reported as already completed, and the system
//! message is skipped: it is not user-visible.

use serde_json::Value;

use crate::dispatch::{raw_input, tool_kind, tool_locations, tool_result_text};
use crate::update::{SessionUpdate, ToolContent, map_plan_entries};
use crate::update_sink::SinkContext;
use crate::wire::ContentBlock;

/// The role a replayed message had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayRole {
    User,
    Assistant,
    Tool,
}

/// One tool call of a replayed assistant message.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplayToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

/// One message of the loaded history.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReplayMessage {
    pub role: Option<ReplayRole>,
    /// The user-visible text of the message.
    pub content: String,
    /// The reasoning text of an assistant message.
    pub reasoning: String,
    /// The tool calls of an assistant message.
    pub tool_calls: Vec<ReplayToolCall>,
    /// The call a tool message answers.
    pub tool_call_id: String,
    /// The plan rows of a `todo_write` call.
    pub todos: Vec<crate::update::TodoDraft>,
}

fn text_block(text: &str) -> ContentBlock {
    ContentBlock {
        block_type: "text".to_owned(),
        text: Some(text.to_owned()),
        ..Default::default()
    }
}

/// The updates one history message produces.
pub fn replay_updates(message: &ReplayMessage, context: &SinkContext) -> Vec<SessionUpdate> {
    let mut updates = Vec::new();
    match message.role {
        Some(ReplayRole::User) => {
            if !message.content.is_empty() {
                updates.push(SessionUpdate::UserMessageChunk {
                    message_id: None,
                    content: text_block(&message.content),
                    metadata: None,
                });
            }
        }
        Some(ReplayRole::Assistant) => {
            if !message.reasoning.is_empty() {
                updates.push(SessionUpdate::AgentThoughtChunk {
                    message_id: context.message_id.clone(),
                    content: text_block(&message.reasoning),
                    metadata: None,
                });
            }
            if !message.content.is_empty() {
                updates.push(SessionUpdate::AgentMessageChunk {
                    message_id: context.message_id.clone(),
                    content: text_block(&message.content),
                    metadata: None,
                });
            }
            for call in &message.tool_calls {
                updates.push(SessionUpdate::ToolCall {
                    tool_call_id: call.id.clone(),
                    name: Some(call.name.clone()),
                    title: Some(call.name.clone()),
                    kind: Some(tool_kind(&call.name).to_owned()),
                    status: Some("completed".to_owned()),
                    raw_input: raw_input(&call.arguments),
                    locations: tool_locations(&call.name, &call.arguments, &context.cwd),
                });
                if call.name == "todo_write" {
                    let entries = map_plan_entries(&message.todos);
                    if !entries.is_empty() {
                        updates.push(SessionUpdate::Plan { entries });
                    }
                }
            }
        }
        Some(ReplayRole::Tool) => {
            updates.push(SessionUpdate::ToolCallUpdate {
                tool_call_id: message.tool_call_id.clone(),
                status: Some("completed".to_owned()),
                content: Some(vec![ToolContent {
                    block_type: "content".to_owned(),
                    content: text_block(&tool_result_text(&message.content, false)),
                }]),
            });
        }
        None => {}
    }
    updates
}

/// The updates a whole loaded history produces.
pub fn replay_history(messages: &[ReplayMessage], context: &SinkContext) -> Vec<SessionUpdate> {
    messages
        .iter()
        .flat_map(|message| replay_updates(message, context))
        .collect()
}

/// The raw arguments of a replayed tool call, when they are valid JSON.
pub fn replay_raw_input(call: &ReplayToolCall) -> Option<Value> {
    raw_input(&call.arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_system_message_replays_as_nothing() {
        let message = ReplayMessage {
            role: None,
            content: "system prompt".to_owned(),
            ..Default::default()
        };
        assert!(replay_updates(&message, &context()).is_empty());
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
}
