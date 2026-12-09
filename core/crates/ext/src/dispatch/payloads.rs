//! Host payload DTOs, one per intercept point, and the strict replacement
//! decode (contract §15.2).
//!
//! These are the shapes the dispatcher marshals into `extension/intercept`
//! params and — more importantly — the shapes an extension's `replace` answer
//! is strictly re-decoded against before it may substitute the live value.

use crate::enums::InterceptEvent;
use crate::provider::{ProviderMessage, ProviderRequest, ProviderToolCall, ProviderUsage};
use crate::rawjson::RawJson;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Why a payload (or a replacement for it) violates its shape.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct PayloadViolation(String);

impl PayloadViolation {
    /// Builds a violation with the decoder's detail.
    pub fn new(detail: impl Into<String>) -> Self {
        Self(detail.into())
    }
}

/// A host payload one intercept point dispatches and one extension may replace.
pub trait InterceptPayload: Serialize + DeserializeOwned + Clone {
    /// The point this payload serves (the family representative for session.*).
    const POINT: InterceptEvent;

    /// Enforces the fields the point requires.
    fn validate(&self) -> Result<(), PayloadViolation>;

    /// Validates against the point actually dispatched.
    fn validate_for_point(&self, point: InterceptEvent) -> Result<(), PayloadViolation> {
        if point != Self::POINT {
            return Err(PayloadViolation::new(format!(
                "payload for {} dispatched at {}",
                Self::POINT.as_wire(),
                point.as_wire()
            )));
        }
        self.validate()
    }

    /// Carries host-owned state across a replacement.
    fn adopt(&mut self, fresh: &mut Self, _plugin: &str) -> Result<(), PayloadViolation> {
        let _ = fresh;
        Ok(())
    }

    /// The host verdict this payload carries, when it carries one.
    fn host_decision(&self) -> Option<&str> {
        None
    }
}

/// One context block an extension adds to the turn's tail.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextBlock {
    pub label: String,
    pub text: String,
}

/// The `input.receive` payload: one user input line and the added context.
///
/// `context_from` credits each block to the plugin that added it; the host
/// writes it, so it never travels.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<ContextBlock>,
    #[serde(skip)]
    pub context_from: Vec<String>,
}

impl InterceptPayload for InputPayload {
    const POINT: InterceptEvent = InterceptEvent::InputReceive;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.text.is_empty() {
            return Err(PayloadViolation::new("text must be non-empty"));
        }
        for block in &self.context {
            if block.text.trim().is_empty() {
                return Err(PayloadViolation::new("a context block must have text"));
            }
        }
        Ok(())
    }

    fn adopt(&mut self, fresh: &mut Self, plugin: &str) -> Result<(), PayloadViolation> {
        adopt_input_context(self, fresh, plugin)
    }
}

/// Checks a replacement's context against the payload it replaces: earlier
/// blocks must be unchanged (each belongs to the plugin that added it) and the
/// new ones are credited to `plugin`.
pub fn adopt_input_context(
    old: &InputPayload,
    fresh: &mut InputPayload,
    plugin: &str,
) -> Result<(), PayloadViolation> {
    if fresh.context.len() < old.context.len()
        || fresh.context[..old.context.len()] != old.context[..]
    {
        return Err(PayloadViolation::new(
            "context blocks of an earlier extension may not be changed or removed",
        ));
    }
    fresh.context_from = old.context_from.clone();
    for _ in old.context.len()..fresh.context.len() {
        fresh.context_from.push(plugin.to_owned());
    }
    Ok(())
}

/// The `agent.before_start` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentStartPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(rename = "toolCount", default, skip_serializing_if = "is_zero_i64")]
    pub tool_count: i64,
    #[serde(
        rename = "sessionId",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub session_id: String,
}

impl InterceptPayload for AgentStartPayload {
    const POINT: InterceptEvent = InterceptEvent::AgentBeforeStart;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.session_id.is_empty() {
            return Err(PayloadViolation::new("sessionId must be non-empty"));
        }
        Ok(())
    }
}

/// The `system_prompt.build` payload. The prompt may be empty — a strategy
/// owner intentionally blanking it is policy, not a shape violation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SystemPromptPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt: String,
    #[serde(
        rename = "workspaceRoot",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub workspace_root: String,
}

impl InterceptPayload for SystemPromptPayload {
    const POINT: InterceptEvent = InterceptEvent::SystemPromptBuild;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.workspace_root.is_empty() {
            return Err(PayloadViolation::new("workspaceRoot must be non-empty"));
        }
        Ok(())
    }
}

/// The `context.prepare` payload; a replacement must carry `messages`
/// explicitly, even when empty.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextPayload {
    pub messages: Vec<ProviderMessage>,
}

impl InterceptPayload for ContextPayload {
    const POINT: InterceptEvent = InterceptEvent::ContextPrepare;

    fn validate(&self) -> Result<(), PayloadViolation> {
        Ok(())
    }
}

/// The `provider.request` payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderRequestPayload {
    pub request: ProviderRequest,
}

impl InterceptPayload for ProviderRequestPayload {
    const POINT: InterceptEvent = InterceptEvent::ProviderRequest;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.request.validate().is_err() {
            return Err(PayloadViolation::new(
                "request is not a valid provider request",
            ));
        }
        Ok(())
    }
}

/// The `provider.response` payload: the assembled terminal response of one
/// provider stream.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderResponsePayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<ProviderToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ProviderUsage>,
}

impl InterceptPayload for ProviderResponsePayload {
    const POINT: InterceptEvent = InterceptEvent::ProviderResponse;

    fn validate(&self) -> Result<(), PayloadViolation> {
        for (i, call) in self.calls.iter().enumerate() {
            if call.id.is_empty() || call.name.is_empty() {
                return Err(PayloadViolation::new(format!(
                    "calls[{i}]: id and name must be non-empty"
                )));
            }
        }
        Ok(())
    }
}

/// The `tool.before` payload. `arguments` is the tool's JSON object in text.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolBeforePayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    /// This invocation's identity: without it an extension cannot pair before
    /// with after, nor name the card it wants to redraw.
    #[serde(rename = "callId", default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
}

impl InterceptPayload for ToolBeforePayload {
    const POINT: InterceptEvent = InterceptEvent::ToolBefore;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.name.is_empty() {
            return Err(PayloadViolation::new("name must be non-empty"));
        }
        validate_arguments(&self.arguments)
    }
}

/// The `tool.after` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolAfterPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result: String,
    #[serde(
        rename = "isError",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_error: bool,
    #[serde(rename = "callId", default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
}

impl InterceptPayload for ToolAfterPayload {
    const POINT: InterceptEvent = InterceptEvent::ToolAfter;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.name.is_empty() {
            return Err(PayloadViolation::new("name must be non-empty"));
        }
        validate_arguments(&self.arguments)
    }
}

/// The `permission.decision` payload. `host_decision` is the verdict the host
/// reached on its own; an extension's allow may override a host deny.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PermissionPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arguments: String,
    #[serde(
        rename = "readOnly",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub read_only: bool,
    #[serde(
        rename = "hostDecision",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub host_decision: String,
}

impl InterceptPayload for PermissionPayload {
    const POINT: InterceptEvent = InterceptEvent::PermissionDecision;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.name.is_empty() {
            return Err(PayloadViolation::new("name must be non-empty"));
        }
        if self.host_decision != "allow" && self.host_decision != "deny" {
            return Err(PayloadViolation::new(
                "hostDecision must be \"allow\" or \"deny\"",
            ));
        }
        validate_arguments(&self.arguments)
    }

    fn host_decision(&self) -> Option<&str> {
        Some(&self.host_decision)
    }
}

/// The `compaction.prepare` payload.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionPreparePayload {
    pub messages: Vec<ProviderMessage>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub guidance: String,
}

impl InterceptPayload for CompactionPreparePayload {
    const POINT: InterceptEvent = InterceptEvent::CompactionPrepare;

    fn validate(&self) -> Result<(), PayloadViolation> {
        Ok(())
    }
}

/// The `compaction.complete` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompactionCompletePayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

impl InterceptPayload for CompactionCompletePayload {
    const POINT: InterceptEvent = InterceptEvent::CompactionComplete;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.summary.is_empty() {
            return Err(PayloadViolation::new("summary must be non-empty"));
        }
        Ok(())
    }
}

/// The five `session.*` phases, one per session point.
pub const PHASE_START: &str = "start";
/// `session.end`.
pub const PHASE_END: &str = "end";
/// `session.load`.
pub const PHASE_LOAD: &str = "load";
/// `session.save`.
pub const PHASE_SAVE: &str = "save";
/// `session.rotate`.
pub const PHASE_ROTATE: &str = "rotate";

/// Serves all five `session.*` points; `phase` distinguishes them and must
/// agree with the point being dispatched.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionPayload {
    #[serde(
        rename = "sessionPath",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub session_path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub phase: String,
}

const SESSION_POINTS: [InterceptEvent; 5] = [
    InterceptEvent::SessionStart,
    InterceptEvent::SessionEnd,
    InterceptEvent::SessionLoad,
    InterceptEvent::SessionSave,
    InterceptEvent::SessionRotate,
];

impl InterceptPayload for SessionPayload {
    const POINT: InterceptEvent = InterceptEvent::SessionStart;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if !matches!(
            self.phase.as_str(),
            PHASE_START | PHASE_END | PHASE_LOAD | PHASE_SAVE | PHASE_ROTATE
        ) {
            return Err(PayloadViolation::new(format!(
                "phase must be one of {PHASE_START:?}, {PHASE_END:?}, {PHASE_LOAD:?}, {PHASE_SAVE:?}, {PHASE_ROTATE:?}"
            )));
        }
        Ok(())
    }

    fn validate_for_point(&self, point: InterceptEvent) -> Result<(), PayloadViolation> {
        if !SESSION_POINTS.contains(&point) {
            return Err(PayloadViolation::new(format!(
                "session payload dispatched at {}",
                point.as_wire()
            )));
        }
        self.validate()?;
        if format!("session.{}", self.phase) != point.as_wire() {
            return Err(PayloadViolation::new(format!(
                "phase {:?} does not match point {}",
                self.phase,
                point.as_wire()
            )));
        }
        Ok(())
    }
}

/// The `frontend.event` payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontendEventPayload {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl InterceptPayload for FrontendEventPayload {
    const POINT: InterceptEvent = InterceptEvent::FrontendEvent;

    fn validate(&self) -> Result<(), PayloadViolation> {
        if self.kind.is_empty() {
            return Err(PayloadViolation::new("kind must be non-empty"));
        }
        Ok(())
    }
}

fn validate_arguments(arguments: &str) -> Result<(), PayloadViolation> {
    if arguments.is_empty() {
        return Ok(());
    }
    let trimmed = arguments.trim();
    if !trimmed.starts_with('{') || serde_json::from_str::<serde_json::Value>(trimmed).is_err() {
        return Err(PayloadViolation::new("arguments must be a JSON object"));
    }
    Ok(())
}

/// Strictly decodes a replacement payload for one point.
///
/// Unknown fields are rejected, trailing JSON is rejected, and the DTO's own
/// validation runs before the value may substitute the live payload.
pub fn decode_payload<P: InterceptPayload>(
    point: InterceptEvent,
    raw: &RawJson,
) -> Result<P, PayloadViolation> {
    if raw.get().trim().is_empty() {
        return Err(PayloadViolation::new("replacement is empty"));
    }
    let fresh: P = serde_json::from_str(raw.get()).map_err(|err| {
        PayloadViolation::new(format!(
            "replacement does not match the {} payload: {err}",
            point.as_wire()
        ))
    })?;
    fresh.validate_for_point(point)?;
    Ok(fresh)
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(text: &str) -> RawJson {
        RawJson::parse(text).unwrap()
    }

    #[test]
    fn input_payload_round_trips_without_host_credit() {
        let payload = InputPayload {
            text: "hi".into(),
            context: vec![ContextBlock {
                label: "acme".into(),
                text: "note".into(),
            }],
            context_from: vec!["acme".into()],
        };
        let value = serde_json::to_value(&payload).unwrap();
        assert_eq!(value["text"], "hi");
        assert!(value.get("contextFrom").is_none());
        let decoded: InputPayload = serde_json::from_value(value).unwrap();
        assert!(decoded.context_from.is_empty());
    }

    #[test]
    fn replacements_are_strictly_decoded() {
        let ok: ToolBeforePayload =
            decode_payload(InterceptEvent::ToolBefore, &raw("{\"name\":\"bash\"}")).unwrap();
        assert_eq!(ok.name, "bash");
        assert!(
            decode_payload::<ToolBeforePayload>(
                InterceptEvent::ToolBefore,
                &raw("{\"name\":\"bash\",\"html\":1}")
            )
            .is_err()
        );
        assert!(
            RawJson::parse("{\"name\":\"bash\"} {}").is_err(),
            "a replacement holds exactly one JSON document"
        );
        assert!(
            RawJson::parse("   ").is_err(),
            "an empty replacement cannot become a raw payload"
        );
        assert!(
            decode_payload::<ToolBeforePayload>(
                InterceptEvent::ToolBefore,
                &raw("{\"name\":\"\"}")
            )
            .is_err()
        );
    }

    #[test]
    fn tool_arguments_must_be_a_json_object() {
        assert!(
            decode_payload::<ToolBeforePayload>(
                InterceptEvent::ToolBefore,
                &raw("{\"name\":\"bash\",\"arguments\":\"[1]\"}")
            )
            .is_err()
        );
        assert!(
            decode_payload::<ToolBeforePayload>(
                InterceptEvent::ToolBefore,
                &raw("{\"name\":\"bash\",\"arguments\":\"{\\\"cmd\\\":\\\"ls\\\"}\"}")
            )
            .is_ok()
        );
    }

    #[test]
    fn explicit_null_messages_are_rejected() {
        assert!(
            decode_payload::<ContextPayload>(
                InterceptEvent::ContextPrepare,
                &raw("{\"messages\":null}")
            )
            .is_err()
        );
        assert!(
            decode_payload::<ContextPayload>(InterceptEvent::ContextPrepare, &raw("{}")).is_err()
        );
        assert!(
            decode_payload::<ContextPayload>(
                InterceptEvent::ContextPrepare,
                &raw("{\"messages\":[]}")
            )
            .is_ok()
        );
    }

    #[test]
    fn permission_payload_carries_the_host_verdict() {
        let payload = PermissionPayload {
            name: "bash".into(),
            host_decision: "deny".into(),
            ..Default::default()
        };
        assert_eq!(payload.host_decision(), Some("deny"));
        assert!(
            decode_payload::<PermissionPayload>(
                InterceptEvent::PermissionDecision,
                &raw("{\"name\":\"bash\",\"hostDecision\":\"maybe\"}")
            )
            .is_err()
        );
        assert!(
            decode_payload::<PermissionPayload>(
                InterceptEvent::PermissionDecision,
                &raw("{\"name\":\"bash\",\"hostDecision\":\"allow\"}")
            )
            .is_ok()
        );
    }

    #[test]
    fn session_phase_must_match_the_dispatched_point() {
        assert!(
            decode_payload::<SessionPayload>(
                InterceptEvent::SessionSave,
                &raw("{\"sessionPath\":\"/tmp/s\",\"phase\":\"save\"}")
            )
            .is_ok()
        );
        assert!(
            decode_payload::<SessionPayload>(
                InterceptEvent::SessionSave,
                &raw("{\"sessionPath\":\"/tmp/s\",\"phase\":\"start\"}")
            )
            .is_err()
        );
        assert!(
            decode_payload::<SessionPayload>(
                InterceptEvent::ToolBefore,
                &raw("{\"phase\":\"start\"}")
            )
            .is_err()
        );
    }

    #[test]
    fn input_context_prefix_is_adopted_and_new_blocks_are_credited() {
        let mut old = InputPayload {
            text: "hi".into(),
            context: vec![ContextBlock {
                label: "a".into(),
                text: "one".into(),
            }],
            context_from: vec!["acme".into()],
        };
        let mut fresh = InputPayload {
            text: "hi".into(),
            context: vec![
                ContextBlock {
                    label: "a".into(),
                    text: "one".into(),
                },
                ContextBlock {
                    label: "b".into(),
                    text: "two".into(),
                },
            ],
            context_from: vec![],
        };
        old.adopt(&mut fresh, "other").unwrap();
        assert_eq!(fresh.context_from, vec!["acme", "other"]);

        let mut rewritten = InputPayload {
            text: "hi".into(),
            context: vec![ContextBlock {
                label: "a".into(),
                text: "changed".into(),
            }],
            context_from: vec![],
        };
        assert!(old.adopt(&mut rewritten, "other").is_err());
        let mut removed = InputPayload {
            text: "hi".into(),
            context: vec![],
            context_from: vec![],
        };
        assert!(old.adopt(&mut removed, "other").is_err());
    }

    #[test]
    fn provider_response_calls_need_identity() {
        let bad = ProviderResponsePayload {
            calls: vec![ProviderToolCall {
                id: String::new(),
                name: "bash".into(),
                arguments: "{}".into(),
                thought_signature: String::new(),
            }],
            ..Default::default()
        };
        assert!(bad.validate().is_err());
    }
}
