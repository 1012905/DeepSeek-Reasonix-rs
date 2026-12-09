//! The event → `session/update` sink and the in-flight request cancellation
//! (dispatch.go:44-251, 570-571; cancel_request.go:19-72; server.go:241-253).
//!
//! The sink turns one runtime event into the ACP updates it produces: a
//! thought or message chunk, a pending tool card, a tool result, a warning, a
//! compaction note, or a plan replacement. Events with no ACP form produce
//! nothing. The runner registers a request in the flight set, so a
//! `$/cancel_request` that arrives mid-handler answers `-32800`.

use serde_json::Value;

use crate::cancel::{FlightSet, should_rewrite_cancelled};
use crate::client_io::ClientNotifier;
use crate::dispatch::{
    AgentEventKind, EventDispatch, map_event, raw_input, tool_kind, tool_locations,
    tool_result_text,
};
use crate::errors::RpcError;
use crate::update::{PlanEntry, SessionUpdate, SessionUpdateParams, ToolContent, map_plan_entries};
use crate::warnings::{WarningEvent, warning_chunk};
use crate::wire::ContentBlock;

/// One runtime event, as the sink sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEvent {
    pub kind: AgentEventKind,
    /// The event's text, for reasoning, text, and notice events.
    pub text: String,
    /// The tool call this event carries.
    pub tool: ToolEvent,
    /// The notice code, for a warning event.
    pub code: String,
    /// The notice detail, for a warning event.
    pub detail: String,
    /// How many earlier messages a compaction summarized.
    pub compacted_messages: i64,
    /// The plan rows of a `todo_write` call.
    pub todos: Vec<crate::update::TodoDraft>,
}

/// One tool dispatch or tool result.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolEvent {
    pub id: String,
    pub name: String,
    pub args: String,
    pub output: String,
    pub error: String,
    /// The dispatch is a partial preview; it publishes nothing.
    pub partial: bool,
    /// The dispatch refreshes a preview; it publishes nothing.
    pub refreshed: bool,
    /// The result is a whole unified diff; it is fenced instead of clipped.
    pub output_diff: bool,
}

/// The session the sink is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SinkContext {
    pub session_id: String,
    /// The session root, used to absolutize tool-call locations.
    pub cwd: String,
    /// The live message id of the current assistant message.
    pub message_id: Option<String>,
}

/// Builds a text content block.
fn text_block(text: &str) -> ContentBlock {
    ContentBlock {
        block_type: "text".to_owned(),
        text: Some(text.to_owned()),
        ..Default::default()
    }
}

/// The updates one event produces. An event with no ACP form yields an empty
/// list (dispatch.go:142-251).
pub fn updates_for(event: &AgentEvent, context: &SinkContext) -> Vec<SessionUpdate> {
    match map_event(event.kind) {
        EventDispatch::ThoughtChunk => {
            if event.text.is_empty() {
                return Vec::new();
            }
            vec![SessionUpdate::AgentThoughtChunk {
                message_id: context.message_id.clone(),
                content: text_block(&event.text),
                metadata: None,
            }]
        }
        EventDispatch::MessageChunk => {
            if event.text.is_empty() {
                return Vec::new();
            }
            vec![SessionUpdate::AgentMessageChunk {
                message_id: context.message_id.clone(),
                content: text_block(&event.text),
                metadata: None,
            }]
        }
        EventDispatch::ToolCallPending => {
            let mut updates = Vec::new();
            if event.tool.partial || event.tool.refreshed {
                return updates;
            }
            if event.tool.name == "todo_write" {
                let entries = map_plan_entries(&event.todos);
                if !entries.is_empty() {
                    updates.push(SessionUpdate::Plan { entries });
                }
            }
            updates.push(SessionUpdate::ToolCall {
                tool_call_id: event.tool.id.clone(),
                name: Some(event.tool.name.clone()),
                title: Some(event.tool.name.clone()),
                kind: Some(tool_kind(&event.tool.name).to_owned()),
                status: Some("pending".to_owned()),
                raw_input: raw_input(&event.tool.args),
                locations: tool_locations(&event.tool.name, &event.tool.args, &context.cwd),
            });
            updates
        }
        EventDispatch::ToolCallUpdate => {
            let failed = !event.tool.error.is_empty();
            let text = if failed {
                &event.tool.error
            } else {
                &event.tool.output
            };
            vec![SessionUpdate::ToolCallUpdate {
                tool_call_id: event.tool.id.clone(),
                status: Some(if failed { "failed" } else { "completed" }.to_owned()),
                content: Some(vec![ToolContent {
                    block_type: "content".to_owned(),
                    content: text_block(&tool_result_text(text, event.tool.output_diff)),
                }]),
            }]
        }
        EventDispatch::WarningChunk => {
            if event.text.is_empty() {
                return Vec::new();
            }
            vec![warning_chunk(&WarningEvent {
                code: Some(event.code.clone()).filter(|code| !code.is_empty()),
                text: event.text.clone(),
                detail: event.detail.clone(),
            })]
        }
        EventDispatch::CompactionChunk => {
            if event.text.is_empty() {
                return Vec::new();
            }
            vec![SessionUpdate::AgentMessageChunk {
                message_id: None,
                content: text_block(&format!(
                    "\n\n[compacted {} earlier messages to save context]",
                    event.compacted_messages
                )),
                metadata: None,
            }]
        }
        EventDispatch::NoUpdate
        | EventDispatch::BookkeepingOnly
        | EventDispatch::PublishMcpStatus
        | EventDispatch::PermissionRequest
        | EventDispatch::AskRoundTrip
        | EventDispatch::ExtensionDualEmission => Vec::new(),
    }
}

/// The plan entries one tool's args carry.
pub fn plan_entries(event: &AgentEvent) -> Vec<PlanEntry> {
    map_plan_entries(&event.todos)
}

/// Publishes updates as `session/update` notifications.
pub fn publish(notifier: &dyn ClientNotifier, session_id: &str, updates: Vec<SessionUpdate>) {
    for update in updates {
        let params = SessionUpdateParams {
            session_id: session_id.to_owned(),
            update,
        };
        let value = serde_json::to_value(&params).expect("session update serializes");
        notifier.notify("session/update", value);
    }
}

/// The in-flight request registry: it registers a request, runs the handler,
/// and answers `-32800` when the request was cancelled and its context is
/// done (server.go:241-253).
///
/// The registry is shared so a `$/cancel_request` arriving while a handler
/// runs reaches the flight it names.
#[derive(Debug, Default)]
pub struct FlightRegistry {
    flights: std::sync::Mutex<FlightSet>,
}

impl FlightRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FlightSet> {
        self.flights
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Marks the named flight cancelled. An unknown or malformed id is a
    /// no-op.
    pub fn cancel(&self, params: Option<&Value>) {
        self.lock().cancel(params);
    }

    /// True when the flight for this id was cancelled.
    pub fn is_cancelled(&self, id: &str) -> bool {
        self.lock().is_cancelled(id)
    }

    /// The number of registered flights, for diagnostics and tests.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// Runs one request under its flight. `ctx_done` is the runtime's
    /// statement that the request's context ended; the rewrite needs both it
    /// and the cancellation flag.
    pub fn run(
        &self,
        id: &Value,
        ctx_done: bool,
        handler: impl FnOnce() -> Result<Value, RpcError>,
    ) -> Result<Value, RpcError> {
        let key = self.lock().begin(id);
        let result = handler();
        let cancelled = self.lock().is_cancelled(&key);
        self.lock().end(&key);
        match result {
            Ok(value) => Ok(value),
            Err(err) => {
                if should_rewrite_cancelled(cancelled, ctx_done) {
                    Err(err.rewrite_cancelled())
                } else {
                    Err(err)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::RpcErrorCode;

    fn empty_event() -> AgentEvent {
        AgentEvent {
            kind: AgentEventKind::TurnStarted,
            text: String::new(),
            tool: empty_tool(),
            code: String::new(),
            detail: String::new(),
            compacted_messages: 0,
            todos: Vec::new(),
        }
    }

    fn empty_tool() -> ToolEvent {
        ToolEvent {
            id: String::new(),
            name: String::new(),
            args: String::new(),
            output: String::new(),
            error: String::new(),
            partial: false,
            refreshed: false,
            output_diff: false,
        }
    }

    fn context() -> SinkContext {
        SinkContext {
            session_id: "s1".to_owned(),
            cwd: "/proj".to_owned(),
            message_id: Some("m1".to_owned()),
        }
    }

    #[test]
    fn a_reasoning_event_becomes_a_thought_chunk() {
        let event = AgentEvent {
            kind: AgentEventKind::Reasoning,
            text: "thinking".to_owned(),
            ..empty_event()
        };
        let updates = updates_for(&event, &context());
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].discriminant(), "agent_thought_chunk");
    }

    #[test]
    fn an_empty_text_event_publishes_nothing() {
        let event = AgentEvent {
            kind: AgentEventKind::Text,
            ..empty_event()
        };
        assert!(updates_for(&event, &context()).is_empty());
    }

    #[test]
    fn a_tool_dispatch_publishes_one_pending_card() {
        let event = AgentEvent {
            kind: AgentEventKind::ToolDispatch,
            tool: ToolEvent {
                id: "t1".to_owned(),
                name: "read_file".to_owned(),
                args: "{\"path\":\"a.txt\"}".to_owned(),
                ..empty_tool()
            },
            ..empty_event()
        };
        let updates = updates_for(&event, &context());
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].discriminant(), "tool_call");
        let SessionUpdate::ToolCall {
            tool_call_id,
            status,
            locations,
            ..
        } = &updates[0]
        else {
            panic!("tool call")
        };
        assert_eq!(tool_call_id, "t1");
        assert_eq!(status.as_deref(), Some("pending"));
        assert_eq!(locations.as_ref().unwrap()[0].path, "/proj/a.txt");
    }

    #[test]
    fn a_partial_or_refreshed_dispatch_publishes_nothing() {
        for flag in [true, false] {
            let event = AgentEvent {
                kind: AgentEventKind::ToolDispatch,
                tool: ToolEvent {
                    id: "t1".to_owned(),
                    name: "read_file".to_owned(),
                    partial: flag,
                    refreshed: !flag,
                    ..empty_tool()
                },
                ..empty_event()
            };
            assert!(updates_for(&event, &context()).is_empty());
        }
    }

    #[test]
    fn a_todo_write_also_replaces_the_plan() {
        let event = AgentEvent {
            kind: AgentEventKind::ToolDispatch,
            tool: ToolEvent {
                id: "t1".to_owned(),
                name: "todo_write".to_owned(),
                ..empty_tool()
            },
            todos: vec![crate::update::TodoDraft {
                content: "ship it".to_owned(),
                status: "in_progress".to_owned(),
                level: 1,
            }],
            ..empty_event()
        };
        let updates = updates_for(&event, &context());
        assert_eq!(updates.len(), 2);
        assert_eq!(updates[0].discriminant(), "plan");
        assert_eq!(updates[1].discriminant(), "tool_call");
    }

    #[test]
    fn a_failed_tool_result_carries_the_error_text() {
        let event = AgentEvent {
            kind: AgentEventKind::ToolResult,
            tool: ToolEvent {
                id: "t1".to_owned(),
                error: "boom".to_owned(),
                ..empty_tool()
            },
            ..empty_event()
        };
        let updates = updates_for(&event, &context());
        let SessionUpdate::ToolCallUpdate {
            status, content, ..
        } = &updates[0]
        else {
            panic!("tool call update")
        };
        assert_eq!(status.as_deref(), Some("failed"));
        assert_eq!(
            content.as_ref().unwrap()[0].content.text.as_deref(),
            Some("boom")
        );
    }

    #[test]
    fn a_warning_becomes_a_chunk_with_its_notice() {
        let event = AgentEvent {
            kind: AgentEventKind::Notice,
            text: "careful".to_owned(),
            code: "tool.result.truncated".to_owned(),
            detail: "dropped 10 chars".to_owned(),
            ..empty_event()
        };
        let updates = updates_for(&event, &context());
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].discriminant(), "agent_message_chunk");
    }

    #[test]
    fn a_dropped_event_kind_publishes_nothing() {
        for kind in [
            AgentEventKind::TurnStarted,
            AgentEventKind::Usage,
            AgentEventKind::Phase,
            AgentEventKind::TurnDone,
        ] {
            let event = AgentEvent {
                kind,
                text: "ignored".to_owned(),
                ..empty_event()
            };
            assert!(updates_for(&event, &context()).is_empty());
        }
    }

    #[test]
    fn a_cancelled_request_answers_the_cancelled_identity() {
        let runner = FlightRegistry::new();
        let id = serde_json::json!(7);
        let err = runner
            .run(&id, true, || {
                runner.cancel(Some(&serde_json::json!({"requestId": 7})));
                Err(RpcError::internal("boom"))
            })
            .unwrap_err();
        assert_eq!(err.code, RpcErrorCode::RequestCancelled);
        assert_eq!(err.message, "boom");
        assert!(err.data.is_none());
        assert!(runner.is_empty());
    }

    #[test]
    fn a_flight_that_was_not_cancelled_keeps_its_error() {
        let runner = FlightRegistry::new();
        let id = serde_json::json!(8);
        let err = runner
            .run(&id, true, || Err(RpcError::internal("boom")))
            .unwrap_err();
        assert_eq!(err.code, RpcErrorCode::Internal);
    }
}
