//! Interception DTOs and decision guards (contract §4, §12.6), plus the
//! host-side point registry and chain ordering (contract §18.13).
//!
//! The host blocks on `extension/intercept`; `extension/event` observes the
//! same 17 points fire-and-forget. Intercept payloads and replacements are
//! externalizable and carry a monotonic sequence for drop detection.

use crate::content::ExternalizedField;
use crate::enums::{InterceptDecision, InterceptEvent};
use crate::rawjson::RawJson;
use serde::{Deserialize, Serialize};

/// One blocking interception request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptParams {
    pub event: InterceptEvent,
    /// Host-monotonic intercept sequence for the session (>=1).
    pub seq: u64,
    /// Inline payload, or null when externalized.
    pub payload: Option<RawJson>,
    #[serde(rename = "timeoutMillis")]
    pub timeout_millis: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub externalized: Vec<ExternalizedField>,
}

/// The extension's ruling on an intercepted event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InterceptResult {
    pub decision: InterceptDecision,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<RawJson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub externalized: Vec<ExternalizedField>,
}

/// Why an interception result violates the frozen decision contract.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InterceptValidationError {
    #[error("intercept seq must be >= 1")]
    BadSeq,
    #[error("timeoutMillis must be non-negative")]
    BadTimeout,
    #[error("answer is only legal with block at tool.before")]
    IllegalAnswer,
    #[error("replacement is only legal with a replace decision")]
    IllegalReplacement,
    #[error("allow, deny, and ask are only legal at permission.decision")]
    IllegalPermissionDecision,
}

/// Validates an intercept request's wire invariants.
pub fn validate_intercept_params(params: &InterceptParams) -> Result<(), InterceptValidationError> {
    if params.seq < 1 {
        return Err(InterceptValidationError::BadSeq);
    }
    if params.timeout_millis < 0 {
        return Err(InterceptValidationError::BadTimeout);
    }
    Ok(())
}

/// Validates an intercept result against the frozen per-point rules.
///
/// `answer` is legal only with `block` at `tool.before`; `allow`/`deny`/`ask`
/// are legal only at `permission.decision`.
pub fn validate_intercept_result(
    event: InterceptEvent,
    result: &InterceptResult,
) -> Result<(), InterceptValidationError> {
    if !result.answer.is_empty()
        && !(result.decision == InterceptDecision::Block && event == InterceptEvent::ToolBefore)
    {
        return Err(InterceptValidationError::IllegalAnswer);
    }
    if result.replacement.is_some() && result.decision != InterceptDecision::Replace {
        return Err(InterceptValidationError::IllegalReplacement);
    }
    if matches!(
        result.decision,
        InterceptDecision::Allow | InterceptDecision::Deny | InterceptDecision::Ask
    ) && event != InterceptEvent::PermissionDecision
    {
        return Err(InterceptValidationError::IllegalPermissionDecision);
    }
    Ok(())
}

/// A fire-and-forget observation of one hook point.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventParams {
    pub event: InterceptEvent,
    pub payload: Option<RawJson>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub externalized: Vec<ExternalizedField>,
}

/// Default timeout families from contract §4.
pub mod timeouts {
    /// input/tool/permission points (milliseconds).
    pub const INTERACTIVE_MS: u64 = 5_000;
    /// session/context/compaction/system-prompt family (milliseconds).
    pub const FAMILY_MS: u64 = 30_000;
    /// Manifest ceiling per runtime (milliseconds).
    pub const CEILING_MS: u64 = 60_000;
}

/// Returns the default timeout for a hook point in milliseconds.
pub fn default_timeout_ms(event: InterceptEvent) -> u64 {
    match event {
        InterceptEvent::InputReceive
        | InterceptEvent::ToolBefore
        | InterceptEvent::ToolAfter
        | InterceptEvent::PermissionDecision => timeouts::INTERACTIVE_MS,
        _ => timeouts::FAMILY_MS,
    }
}

/// The point a chain is keyed by: a contribution ID naming one of the 17
/// frozen events.
pub type InterceptorPoint = str;

/// The bounds an interceptor priority must fall inside; an unbounded priority
/// would let one contributor squeeze ahead of every future interceptor.
pub const MIN_INTERCEPTOR_PRIORITY: i32 = -1000;
/// The upper bound of the same window.
pub const MAX_INTERCEPTOR_PRIORITY: i32 = 1000;

/// Whether an interceptor ID names a declared point. A misspelled point would
/// sit unused and its author would never notice.
pub fn known_interceptor_point(id: &str) -> bool {
    InterceptEvent::ALL.iter().any(|(name, _)| *name == id)
}

/// Why a priority is unusable as chain order.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("extension: interceptor priority {priority} out of range [{min}, {max}]")]
pub struct PriorityRange {
    pub priority: i32,
    pub min: i32,
    pub max: i32,
}

/// Checks a priority against the frozen window.
pub fn validate_priority(priority: i32) -> Result<(), PriorityRange> {
    if !(MIN_INTERCEPTOR_PRIORITY..=MAX_INTERCEPTOR_PRIORITY).contains(&priority) {
        return Err(PriorityRange {
            priority,
            min: MIN_INTERCEPTOR_PRIORITY,
            max: MAX_INTERCEPTOR_PRIORITY,
        });
    }
    Ok(())
}

/// Orders one chain for execution: ascending priority, then plugin ID so a
/// package's entries stay contiguous, then registration order. The trailing
/// ID and origin tiebreaks only fire when every specified key ties.
pub fn sort_interceptors(
    contribs: &[crate::catalog::Contribution],
) -> Vec<crate::catalog::Contribution> {
    let mut out = contribs.to_vec();
    out.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.source.plugin_id.cmp(&b.source.plugin_id))
            .then_with(|| a.order.cmp(&b.order))
            .then_with(|| a.id.cmp(&b.id))
            .then_with(|| a.source.origin.cmp(&b.source.origin))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Payload;
    use crate::source::{ContributionSource, Scope};

    fn interceptor(
        id: &str,
        priority: i32,
        plugin: &str,
        order: usize,
    ) -> crate::catalog::Contribution {
        crate::catalog::Contribution {
            kind: crate::catalog::ContributionKind::new("interceptor"),
            id: id.into(),
            source: ContributionSource {
                plugin_id: plugin.into(),
                origin: "unit".into(),
                scope: Scope::new("project"),
                ..Default::default()
            },
            priority,
            payload: Payload::Value(serde_json::Value::Null),
            order,
        }
    }

    #[test]
    fn the_seventeen_points_are_the_frozen_set() {
        assert_eq!(InterceptEvent::ALL.len(), 17);
        for (name, _) in InterceptEvent::ALL {
            assert!(known_interceptor_point(name), "{name}");
        }
        assert!(!known_interceptor_point("tool.pre"));
        assert!(!known_interceptor_point("Tool.Before"));
    }

    #[test]
    fn a_priority_outside_the_window_is_named_by_its_value() {
        for p in [-1000, -1, 0, 1, 1000] {
            assert_eq!(validate_priority(p), Ok(()), "{p}");
        }
        assert_eq!(
            validate_priority(1001).unwrap_err(),
            PriorityRange {
                priority: 1001,
                min: -1000,
                max: 1000
            }
        );
        assert_eq!(
            validate_priority(-1001).unwrap_err().to_string(),
            "extension: interceptor priority -1001 out of range [-1000, 1000]"
        );
        for p in [-100000, 100000] {
            assert!(validate_priority(p).is_err(), "{p}");
        }
    }

    #[test]
    fn the_chain_orders_by_priority_then_package_then_registration() {
        let chain = vec![
            interceptor("tool.after", 5, "beta", 0),
            interceptor("tool.before", 10, "acme", 1),
            interceptor("tool.before", 10, "acme", 0),
            interceptor("tool.before", -5, "zeta", 0),
        ];
        let sorted = sort_interceptors(&chain);
        assert_eq!(
            sorted
                .iter()
                .map(|ct| (
                    ct.id.as_str(),
                    ct.priority,
                    ct.source.plugin_id.as_str(),
                    ct.order
                ))
                .collect::<Vec<_>>(),
            vec![
                ("tool.before", -5, "zeta", 0),
                ("tool.after", 5, "beta", 0),
                ("tool.before", 10, "acme", 0),
                ("tool.before", 10, "acme", 1),
            ]
        );
        assert_eq!(chain[0].priority, 5, "the input keeps its order");
    }

    #[test]
    fn the_chain_order_matches_the_go_kernel_case() {
        let input = vec![
            interceptor("tool.before", 10, "plug-a", 0),
            interceptor("tool.before", -5, "plug-b", 2),
            interceptor("tool.before", -5, "plug-a", 7),
            interceptor("tool.before", -5, "plug-a", 3),
            interceptor("provider.request", 0, "", 1),
        ];
        let sorted = sort_interceptors(&input);
        let keys: Vec<(i32, &str, usize)> = sorted
            .iter()
            .map(|ct| (ct.priority, ct.source.plugin_id.as_str(), ct.order))
            .collect();
        assert_eq!(
            keys,
            vec![
                (-5, "plug-a", 3),
                (-5, "plug-a", 7),
                (-5, "plug-b", 2),
                (0, "", 1),
                (10, "plug-a", 0),
            ]
        );
        assert_eq!(input[0].priority, 10, "the input slice keeps its order");
    }

    #[test]
    fn id_then_origin_break_the_last_ties() {
        let mut zeta = interceptor("tool.before", 0, "acme", 0);
        zeta.source.origin = "zeta".into();
        let mut alpha = interceptor("tool.before", 0, "acme", 0);
        alpha.source.origin = "alpha".into();
        let mut other_id = interceptor("tool.after", 0, "acme", 0);
        other_id.source.origin = "alpha".into();
        let sorted = sort_interceptors(&[zeta, alpha, other_id]);
        assert_eq!(
            sorted.iter().map(|ct| ct.id.as_str()).collect::<Vec<_>>(),
            vec!["tool.after", "tool.before", "tool.before"]
        );
        assert_eq!(sorted[1].source.origin, "alpha");
        assert_eq!(sorted[2].source.origin, "zeta");
    }

    fn raw(s: &str) -> RawJson {
        RawJson::parse(s).unwrap()
    }

    #[test]
    fn intercept_params_round_trip_and_seq_guard() {
        let params = InterceptParams {
            event: InterceptEvent::ToolBefore,
            seq: 7,
            payload: Some(raw("{\"tool\":\"bash\"}")),
            timeout_millis: 250,
            externalized: vec![],
        };
        let json = serde_json::to_string(&params).unwrap();
        assert!(json.contains("\"seq\":7"));
        assert!(json.contains("\"event\":\"tool.before\""));
        let decoded: InterceptParams = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, params);
        assert!(validate_intercept_params(&params).is_ok());
        let mut bad = params;
        bad.seq = 0;
        assert_eq!(
            validate_intercept_params(&bad),
            Err(InterceptValidationError::BadSeq)
        );
    }

    #[test]
    fn replace_decision_round_trips() {
        let result = InterceptResult {
            decision: InterceptDecision::Replace,
            reason: "rewritten".into(),
            answer: String::new(),
            replacement: Some(raw("{\"tool\":\"read\"}")),
            externalized: vec![],
        };
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(
            json,
            "{\"decision\":\"replace\",\"reason\":\"rewritten\",\"replacement\":{\"tool\":\"read\"}}"
        );
        assert!(validate_intercept_result(InterceptEvent::ToolBefore, &result).is_ok());
    }

    #[test]
    fn answer_only_at_tool_before_block() {
        let answer = InterceptResult {
            decision: InterceptDecision::Block,
            reason: "handled".into(),
            answer: "here is the answer".into(),
            replacement: None,
            externalized: vec![],
        };
        assert!(validate_intercept_result(InterceptEvent::ToolBefore, &answer).is_ok());
        assert_eq!(
            validate_intercept_result(InterceptEvent::InputReceive, &answer),
            Err(InterceptValidationError::IllegalAnswer)
        );
        let continue_with_answer = InterceptResult {
            decision: InterceptDecision::Continue,
            answer: "x".into(),
            ..answer
        };
        assert_eq!(
            validate_intercept_result(InterceptEvent::ToolBefore, &continue_with_answer),
            Err(InterceptValidationError::IllegalAnswer)
        );
    }

    #[test]
    fn permission_decisions_are_point_scoped() {
        let allow = InterceptResult {
            decision: InterceptDecision::Allow,
            reason: String::new(),
            answer: String::new(),
            replacement: None,
            externalized: vec![],
        };
        assert!(validate_intercept_result(InterceptEvent::PermissionDecision, &allow).is_ok());
        assert_eq!(
            validate_intercept_result(InterceptEvent::SessionStart, &allow),
            Err(InterceptValidationError::IllegalPermissionDecision)
        );
    }

    #[test]
    fn default_timeout_families_match_contract() {
        assert_eq!(default_timeout_ms(InterceptEvent::InputReceive), 5_000);
        assert_eq!(
            default_timeout_ms(InterceptEvent::PermissionDecision),
            5_000
        );
        assert_eq!(default_timeout_ms(InterceptEvent::ContextPrepare), 30_000);
        assert_eq!(default_timeout_ms(InterceptEvent::SessionStart), 30_000);
        assert_eq!(timeouts::CEILING_MS, 60_000);
    }
}
