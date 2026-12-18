//! The guardian assessment frame, mirroring the `Guardian` type in
//! `eventwire/wire.go`. Its JSON names stay snake_case because that is what
/// the Go tags spell and the frontend reads.
use crate::eventwire::usage::Usage;
use crate::eventwire::util;
use serde::{Deserialize, Serialize};

/// The safety guardian's reading of one tool call before it runs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guardian {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub tool: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub outcome: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub risk_level: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_authorization: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rationale: String,
    #[serde(default, skip_serializing_if = "util::is_zero")]
    pub duration_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // sse.md §9.1: the guardian frame keeps snake_case wire names
    // (`risk_level`, `user_authorization`, `duration_ms`) while every other
    // payload stays camelCase — a wire-stable quirk to reproduce, not fix.
    #[test]
    fn snake_case_wire_names_and_omitempty() {
        let g = Guardian {
            id: "g1".into(),
            tool: "bash".into(),
            subject: "rm".into(),
            outcome: "allow".into(),
            risk_level: "high".into(),
            user_authorization: "low".into(),
            rationale: String::new(),
            duration_ms: 42,
            usage: None,
        };
        let obj = serde_json::to_value(&g)
            .expect("guardian serializes")
            .as_object()
            .expect("guardian is an object")
            .clone();
        assert_eq!(obj["risk_level"], "high");
        assert_eq!(obj["user_authorization"], "low");
        assert_eq!(obj["duration_ms"], 42);
        // No camelCase alias may leak onto the guardian wire.
        for alias in ["riskLevel", "userAuthorization", "durationMs"] {
            assert!(!obj.contains_key(alias), "camelCase alias {alias} leaked");
        }

        // Empty optional guardian fields are omitted, matching omitempty.
        let empty = serde_json::to_value(Guardian::default())
            .expect("default guardian serializes")
            .as_object()
            .expect("default guardian is an object")
            .clone();
        for omitted in [
            "risk_level",
            "user_authorization",
            "rationale",
            "duration_ms",
            "usage",
        ] {
            assert!(!empty.contains_key(omitted), "{omitted} must be omitted");
        }
    }

    #[test]
    fn round_trips_the_snake_case_fields() {
        let g: Guardian = serde_json::from_str(
            r#"{"id":"g1","tool":"bash","subject":"rm","outcome":"allow","risk_level":"high","user_authorization":"low","duration_ms":42}"#,
        )
        .expect("legacy guardian frame decodes");
        assert_eq!(g.risk_level, "high");
        assert_eq!(g.user_authorization, "low");
        assert_eq!(g.duration_ms, 42);
    }
}
