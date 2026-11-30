//! Session access DTOs (contract §12.9), the read/prompt seam §17.3 uses.
//!
//! The host answers from its own transcript: text an extension sends reaches
//! the model only as data from that extension.

use serde::{Deserialize, Serialize};

/// What `host/session/read` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionReadKind {
    /// The last response's token counts.
    Usage,
    /// The last transcript items.
    Messages,
}

/// Asks for the last `limit` transcript items (messages) or token counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionReadParams {
    pub what: SessionReadKind,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub limit: i64,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

/// The last response's token counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionUsage {
    #[serde(rename = "promptTokens")]
    pub prompt_tokens: i64,
    #[serde(rename = "completionTokens")]
    pub completion_tokens: i64,
    #[serde(rename = "cachedTokens")]
    pub cached_tokens: i64,
}

/// One transcript item, credential-redacted and bounded by the host.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMessage {
    pub role: String,
    pub text: String,
}

/// Carries `usage` or `messages`, by the kind asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionReadResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<SessionUsage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<SessionMessage>,
    /// Counts the older items the host's ceiling left out.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub omitted: i64,
}

/// Queues one prompt from the extension.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptSubmitParams {
    pub text: String,
}

/// Refused when the user's per-turn ceiling on queued prompts is spent.
pub const PROMPT_REFUSED_PER_TURN: &str = "submit_per_turn";
/// Refused when one prompt is over the user's byte ceiling.
pub const PROMPT_REFUSED_TOO_LONG: &str = "submit_bytes";
/// Refused when the session has no saved path yet, so nothing can be queued.
pub const PROMPT_REFUSED_NO_SESSION: &str = "no_session";

/// Says whether the prompt is queued. A refusal the host chose carries its
/// identity in `refused` and is not a protocol error.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptSubmitResult {
    pub queued: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refused: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_params_and_results_round_trip() {
        let params = SessionReadParams {
            what: SessionReadKind::Messages,
            limit: 5,
        };
        assert_eq!(
            serde_json::to_string(&params).unwrap(),
            "{\"what\":\"messages\",\"limit\":5}"
        );
        let result = SessionReadResult {
            messages: vec![SessionMessage {
                role: "user".into(),
                text: "hi".into(),
            }],
            ..Default::default()
        };
        let json = serde_json::to_string(&result).unwrap();
        assert_eq!(json, "{\"messages\":[{\"role\":\"user\",\"text\":\"hi\"}]}");
        assert_eq!(
            serde_json::from_str::<SessionReadResult>(&json).unwrap(),
            result
        );
        assert!(
            serde_json::from_str::<SessionReadResult>(r#"{"usage":{"promptTokens":1}}"#).is_err()
        );
    }

    #[test]
    fn prompt_submit_answers_a_refusal_identity() {
        let queued = PromptSubmitResult {
            queued: true,
            refused: String::new(),
        };
        assert_eq!(serde_json::to_string(&queued).unwrap(), "{\"queued\":true}");
        let refused = PromptSubmitResult {
            queued: false,
            refused: PROMPT_REFUSED_PER_TURN.into(),
        };
        assert_eq!(
            serde_json::to_string(&refused).unwrap(),
            "{\"queued\":false,\"refused\":\"submit_per_turn\"}"
        );
    }
}
