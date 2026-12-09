//! The canonical task list `/todos` serves (Go: `internal/runtime/agent/
//! todo_state.go` + `serve/todos.go`).
//!
//! Go keeps this state beside the transcript because it outlives a turn and
//! never rides in the prompt; `serve` only formats it. This build's agent tool
//! host is not bound, so the controller reconstructs the same state from the
//! tool results the turn machine emits: the latest successful `todo_write`
//! replaces the list, and every successful `complete_step` advances it with
//! the same serial rule the tool applies. A refused call is skipped 鈥?a
//! rejection never becomes the displayed plan.

use std::collections::HashSet;
use std::sync::Mutex;

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_contract::provider::{Message, Role};
use reasonix_tools::builtin::plan_evidence::{
    TodoItem, advance_serial_todo, match_step, match_step_id, todo_status,
};

/// The canonical list the sink records and the route reads.
#[derive(Debug, Default)]
pub struct TodoTracker {
    state: Mutex<Vec<TodoItem>>,
}

impl TodoTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// A copy for the read model (Go `CanonicalTodoState`).
    pub fn snapshot(&self) -> Vec<TodoItem> {
        self.state.lock().expect("todo lock").clone()
    }

    /// One tool-result event from the turn machine. `failed` is the tool
    /// frame's own account (error text or refusal code), never a sentence.
    pub fn observe(&self, name: &str, args: Option<&str>, failed: bool) {
        if failed {
            return;
        }
        let args = args.unwrap_or("");
        match name {
            "todo_write" => {
                if let Some(todos) = parse_todos(args) {
                    *self.state.lock().expect("todo lock") = todos;
                }
            }
            "complete_step" => {
                let Ok(value) = serde_json::from_str::<serde_json::Value>(args) else {
                    return;
                };
                let mut state = self.state.lock().expect("todo lock");
                if state.is_empty() {
                    return;
                }
                let index = complete_step_index(&value, &state);
                if let Some(index) = index {
                    advance_serial_todo(&mut state, index);
                }
            }
            _ => {}
        }
    }

    /// Rebuilds the state from a loaded transcript (Go `rebuildTodoState`):
    /// the latest successful `todo_write` is the base, then every successful
    /// `complete_step` after it advances the serial list. A resumed session
    /// therefore serves the plan its history recorded, not an empty list.
    pub fn rebuild(&self, messages: &[Message]) {
        let successful: HashSet<&str> = messages
            .iter()
            .filter(|m| m.role == Role::TOOL && !m.tool_call_id.is_empty())
            .filter(|m| !tool_result_failed(&m.content))
            .map(|m| m.tool_call_id.as_str())
            .collect();

        let mut todos: Option<Vec<TodoItem>> = None;
        let mut base = 0usize;
        for (index, message) in messages.iter().enumerate() {
            for call in &message.tool_calls {
                if call.name != "todo_write" || !successful.contains(call.id.as_str()) {
                    continue;
                }
                if let Some(items) = parse_todos(&call_arguments(call)) {
                    todos = Some(items);
                    base = index;
                }
            }
        }
        let Some(mut state) = todos else {
            *self.state.lock().expect("todo lock") = Vec::new();
            return;
        };
        for message in messages.iter().skip(base) {
            for call in &message.tool_calls {
                if call.name != "complete_step" || !successful.contains(call.id.as_str()) {
                    continue;
                }
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&call_arguments(call))
                    && let Some(index) = complete_step_index(&value, &state)
                {
                    advance_serial_todo(&mut state, index);
                }
            }
        }
        *self.state.lock().expect("todo lock") = state;
    }

    /// One event from the sink. Only a successful tool result moves the list.
    pub fn observe_event(&self, event: &Event) {
        if event.kind != "tool_result" {
            return;
        }
        let Some(tool) = event.tool.as_ref() else {
            return;
        };
        let failed = !tool.err.is_empty() || !tool.refusal_code.is_empty();
        self.observe(&tool.name, Some(&tool.args), failed);
    }
}

fn call_arguments(call: &reasonix_contract::provider::ToolCall) -> String {
    if !call.arguments.is_empty() {
        return call.arguments.clone();
    }
    call.argument_normalization
        .as_ref()
        .map(|normalization| normalization.effective.clone())
        .unwrap_or_default()
}

/// Go `toolResultFailed`: a result that names its own failure never counts as
/// a successful call when history is rebuilt.
fn tool_result_failed(content: &str) -> bool {
    let content = content.trim();
    content.starts_with("error:")
        || content.starts_with("blocked:")
        || content.starts_with("Error:")
        || content.starts_with("[error")
}

fn parse_todos(args: &str) -> Option<Vec<TodoItem>> {
    let value = serde_json::from_str::<serde_json::Value>(args).ok()?;
    let items = value.get("todos").and_then(|v| v.as_array())?;
    let mut todos = Vec::with_capacity(items.len());
    for item in items {
        let mut todo = serde_json::from_value::<TodoItem>(item.clone()).ok()?;
        todo.status = todo_status(&todo.status).to_owned();
        todo.step_id = todo.step_id.trim().to_owned();
        todos.push(todo);
    }
    Some(todos)
}

/// The sink wrapper the controller composes around its kit sink: every event
/// still reaches the kit, and the tool results among them move the canonical
/// list (Go: the agent records the state where the tool executes).
pub struct TodoSink {
    inner: std::sync::Arc<dyn Sink>,
    tracker: std::sync::Arc<TodoTracker>,
}

impl TodoSink {
    pub fn new(inner: std::sync::Arc<dyn Sink>, tracker: std::sync::Arc<TodoTracker>) -> Self {
        Self { inner, tracker }
    }
}

impl Sink for TodoSink {
    fn emit(&self, event: Event) {
        self.tracker.observe_event(&event);
        self.inner.emit(event);
    }

    fn record_memory_recall(&self, audit: MemoryRecallAudit) {
        self.inner.record_memory_recall(audit);
    }
}

fn complete_step_index(value: &serde_json::Value, todos: &[TodoItem]) -> Option<usize> {
    if let Some(n) = value.get("step_index").and_then(|v| v.as_i64())
        && n >= 1
        && (n as usize) <= todos.len()
    {
        return Some(n as usize - 1);
    }
    if let Some(step_id) = value.get("step_id").and_then(|v| v.as_str())
        && let (m, true) = match_step_id(step_id, todos)
        && m.index >= 1
    {
        return Some(m.index - 1);
    }
    if let Some(step) = value.get("step").and_then(|v| v.as_str())
        && let (m, true) = match_step(step, todos)
        && m.index >= 1
    {
        return Some(m.index - 1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_contract::eventwire::tool::Tool;

    fn todo(content: &str, status: &str, level: i64) -> serde_json::Value {
        serde_json::json!({
            "content": content,
            "status": status,
            "activeForm": content,
            "level": level
        })
    }

    fn write(args: serde_json::Value) -> String {
        serde_json::json!({ "todos": args }).to_string()
    }

    fn event(name: &str, args: &str, failed: bool) -> Event {
        Event {
            kind: "tool_result".to_owned(),
            tool: Some(Tool {
                name: name.to_owned(),
                args: args.to_owned(),
                err: if failed {
                    "refused".to_owned()
                } else {
                    String::new()
                },
                ..Tool::default()
            }),
            ..Event::default()
        }
    }

    #[test]
    fn a_todo_write_replaces_the_list_and_normalizes_status() {
        let tracker = TodoTracker::new();
        tracker.observe_event(&event(
            "todo_write",
            &write(serde_json::json!([
                todo("a", "", 1),
                todo("b", "pending", 1)
            ])),
            false,
        ));
        let state = tracker.snapshot();
        assert_eq!(state.len(), 2);
        assert_eq!(state[0].status, "pending");
        assert_eq!(state[1].status, "pending");
    }

    #[test]
    fn a_refused_todo_write_never_becomes_the_displayed_plan() {
        let tracker = TodoTracker::new();
        tracker.observe_event(&event(
            "todo_write",
            &write(serde_json::json!([todo("kept", "pending", 1)])),
            false,
        ));
        tracker.observe_event(&event(
            "todo_write",
            &write(serde_json::json!([todo("refused", "pending", 1)])),
            true,
        ));
        assert_eq!(tracker.snapshot()[0].content, "kept");
    }

    #[test]
    fn a_complete_step_advances_the_serial_list() {
        let tracker = TodoTracker::new();
        tracker.observe_event(&event(
            "todo_write",
            &write(serde_json::json!([
                todo("first", "in_progress", 1),
                todo("second", "pending", 1)
            ])),
            false,
        ));
        tracker.observe_event(&event(
            "complete_step",
            &serde_json::json!({ "step_index": 1, "step": "first" }).to_string(),
            false,
        ));
        let state = tracker.snapshot();
        assert_eq!(state[0].status, "completed");
        assert_eq!(state[1].status, "in_progress");
    }

    #[test]
    fn a_complete_step_that_the_list_does_not_move_is_a_renewal_not_an_advance() {
        let tracker = TodoTracker::new();
        tracker.observe_event(&event(
            "todo_write",
            &write(serde_json::json!([todo("only", "pending", 1)])),
            false,
        ));
        tracker.observe_event(&event(
            "complete_step",
            &serde_json::json!({ "step": "only" }).to_string(),
            false,
        ));
        assert_eq!(tracker.snapshot()[0].status, "pending");
    }

    #[test]
    fn a_rebuild_replays_the_latest_write_and_the_steps_after_it() {
        use reasonix_contract::provider::ToolCall;
        let call = |id: &str, name: &str, arguments: serde_json::Value| ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_string(),
            ..ToolCall::default()
        };
        let messages = vec![
            Message {
                role: Role::ASSISTANT,
                tool_calls: vec![
                    call(
                        "c1",
                        "todo_write",
                        serde_json::json!({ "todos": [
                            todo("first", "in_progress", 1),
                            todo("second", "pending", 1)
                        ] }),
                    ),
                    call(
                        "c2",
                        "complete_step",
                        serde_json::json!({ "step_index": 1 }),
                    ),
                ],
                ..Message::default()
            },
            Message {
                role: Role::TOOL,
                tool_call_id: "c1".to_owned(),
                content: "ok".to_owned(),
                ..Message::default()
            },
            Message {
                role: Role::TOOL,
                tool_call_id: "c2".to_owned(),
                content: "ok".to_owned(),
                ..Message::default()
            },
        ];
        let tracker = TodoTracker::new();
        tracker.rebuild(&messages);
        let state = tracker.snapshot();
        assert_eq!(state[0].status, "completed");
        assert_eq!(state[1].status, "in_progress");
    }

    #[test]
    fn a_rebuild_ignores_a_write_whose_result_failed() {
        use reasonix_contract::provider::ToolCall;
        let messages = vec![
            Message {
                role: Role::ASSISTANT,
                tool_calls: vec![ToolCall {
                    id: "c1".to_owned(),
                    name: "todo_write".to_owned(),
                    arguments: write(serde_json::json!([todo("refused", "pending", 1)])),
                    ..ToolCall::default()
                }],
                ..Message::default()
            },
            Message {
                role: Role::TOOL,
                tool_call_id: "c1".to_owned(),
                content: "error: denied".to_owned(),
                ..Message::default()
            },
        ];
        let tracker = TodoTracker::new();
        tracker.rebuild(&messages);
        assert!(tracker.snapshot().is_empty());
    }
}
