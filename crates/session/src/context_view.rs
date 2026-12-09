//! The `/context` read model (Go: `internal/runtime/agent/
//! context_breakdown.go` + `serve/context_window.go`'s `contextView`).
//!
//! The gauge alone says a session is at 70%; the breakdown says whether that
//! is the tool catalogue, a memory file, or one enormous output. Every figure
//! uses the window's own estimator, so the parts describe the prompt the
//! gauge measured.
//!
//! Rust difference: the agent's `providerProjectionMessages` pass is
//! `pub(crate)`, so class figures size the window's visible messages directly.
//! The estimator (calibration, CJK share, image tokens) is the same one the
//! compaction thresholds use.

use reasonix_agent::Agent;
use reasonix_agent::window::estimate::{estimated_prompt_tokens, estimated_request_tokens};
use reasonix_agent::window::is_compaction_summary;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::ChatCompletionRequest;
use reasonix_tools::Registry;
use serde::Serialize;

/// One message among a class's largest (Go `ContextHolder`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ContextHolder {
    pub class: &'static str,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tool: String,
    pub tokens: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub active: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Where the prompt's tokens went (Go `ContextBreakdown`).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ContextView {
    pub system: i64,
    pub tools: i64,
    pub user: i64,
    pub reply: i64,
    pub output: i64,
    pub used: i64,
    pub window: i64,
    #[serde(rename = "compact_at")]
    pub compact_at: i64,
    pub boundary: String,
    #[serde(rename = "capacity_at")]
    pub capacity_at: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub largest: Vec<ContextHolder>,
}

/// Sizes the visible request one message class at a time (Go
/// `Agent.ContextBreakdown`).
pub fn context_view(agent: &Agent, registry: &Registry) -> ContextView {
    let Some(window) = agent.window() else {
        return ContextView::default();
    };
    let visible = window.model_visible_messages();
    let mut out = ContextView {
        used: window.context_used_tokens(),
        window: window.effective_context_window(),
        compact_at: window.compact_trigger(),
        boundary: window.compact_boundary().to_owned(),
        capacity_at: window.capacity_compact_trigger(),
        tools: tools_tokens(&window, registry),
        ..ContextView::default()
    };
    out.system = class_tokens(&window, &visible, Role::SYSTEM);
    out.user = class_tokens(&window, &visible, Role::USER);
    out.reply = class_tokens(&window, &visible, Role::ASSISTANT);
    out.output = class_tokens(&window, &visible, Role::TOOL);
    out.largest = holders_by_class(&window, &visible);
    out
}

fn class_tokens(window: &reasonix_agent::window::Window, visible: &[Message], role: Role) -> i64 {
    let msgs: Vec<Message> = visible.iter().filter(|m| m.role == role).cloned().collect();
    if msgs.is_empty() {
        return 0;
    }
    estimated_prompt_tokens(window, &msgs)
}

fn tools_tokens(window: &reasonix_agent::window::Window, registry: &Registry) -> i64 {
    let schemas: Vec<reasonix_provider::ToolSchema> = registry
        .schemas()
        .into_iter()
        .map(|schema| reasonix_provider::ToolSchema {
            name: schema.name,
            description: schema.description,
            parameters: if schema.parameters.is_null() {
                String::new()
            } else {
                serde_json::to_string(&schema.parameters).unwrap_or_default()
            },
        })
        .collect();
    if schemas.is_empty() {
        return 0;
    }
    estimated_request_tokens(
        window,
        &ChatCompletionRequest {
            tools: schemas,
            ..ChatCompletionRequest::default()
        },
    )
}

const LARGEST_HOLDERS_PER_CLASS: usize = 5;

fn holders_by_class(
    window: &reasonix_agent::window::Window,
    visible: &[Message],
) -> Vec<ContextHolder> {
    let active_start = window.active_turn_start(visible);
    let mut items: Vec<ContextHolder> = Vec::new();
    for (index, message) in visible.iter().enumerate() {
        if message.role == Role::SYSTEM || is_compaction_summary(message) {
            continue;
        }
        let class = if message.role == Role::USER {
            "user"
        } else if message.role == Role::ASSISTANT {
            "reply"
        } else if message.role == Role::TOOL {
            "output"
        } else {
            continue;
        };
        items.push(ContextHolder {
            class,
            tool: if message.role == Role::TOOL {
                tool_caller_name(visible, index, &message.tool_call_id)
            } else {
                String::new()
            },
            tokens: estimated_prompt_tokens(window, std::slice::from_ref(message)),
            active: active_start >= 0 && index as i64 >= active_start,
        });
    }
    // Largest first, then one class's first few in arrival order (Go
    // `slices.SortStableFunc` + `holdersByClass`).
    items.sort_by_key(|item| std::cmp::Reverse(item.tokens));
    let mut kept = std::collections::HashMap::<&'static str, usize>::new();
    let mut out = Vec::new();
    for item in items {
        let count = kept.entry(item.class).or_default();
        if *count >= LARGEST_HOLDERS_PER_CLASS {
            continue;
        }
        *count += 1;
        out.push(item);
    }
    out
}

fn tool_caller_name(visible: &[Message], index: usize, id: &str) -> String {
    visible[..index]
        .iter()
        .rev()
        .find(|m| m.role == Role::ASSISTANT && m.tool_calls.iter().any(|c| c.id == id))
        .and_then(|m| {
            m.tool_calls
                .iter()
                .find(|c| c.id == id)
                .map(|c| c.name.clone())
        })
        .unwrap_or_default()
}
