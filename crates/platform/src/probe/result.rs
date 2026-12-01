//! Probe results, their failure taxonomy, and the ordering the renderer reads.
//!
//! Parity target: `internal/platform/environment/probe.go` (paths.md §10.3).

use serde::de::{Deserialize, Deserializer};
use serde::ser::Serializer;

/// Why a probe did not answer, as the frozen taxonomy (paths.md §10.3).
///
/// The variants carry the distinction the caching layers act on — definitive
/// versus transient — which is what a snapshot text cannot answer on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeFailure {
    /// Nothing executable answered to the name.
    NotFound,
    /// The path this workspace refuses to run.
    NotTrusted,
    /// The command did not finish inside the probe timeout.
    Timeout,
    /// The command failed and printed nothing.
    Exit(String),
    /// The command failed and its own first line is the reason.
    Message(String),
}

impl ProbeFailure {
    /// The model-visible text (paths.md §10.3, §10.7).
    pub fn as_text(&self) -> String {
        match self {
            ProbeFailure::NotFound => "not found".to_owned(),
            ProbeFailure::NotTrusted => "not trusted".to_owned(),
            ProbeFailure::Timeout => "timeout".to_owned(),
            ProbeFailure::Exit(reason) => format!("exit {reason}"),
            ProbeFailure::Message(text) => text.clone(),
        }
    }

    /// Says nothing about whether the tool exists, so a previous success may
    /// stand in for it (paths.md §10.6).
    pub fn is_transient(&self) -> bool {
        matches!(self, ProbeFailure::Timeout | ProbeFailure::Exit(_))
    }

    /// Reads the taxonomy back out of snapshot text. Every spelling round
    /// trips, including one this port never wrote.
    pub fn from_text(text: &str) -> Option<ProbeFailure> {
        match text {
            "" => None,
            "not found" => Some(ProbeFailure::NotFound),
            "not trusted" => Some(ProbeFailure::NotTrusted),
            "timeout" => Some(ProbeFailure::Timeout),
            other => Some(match other.strip_prefix("exit ") {
                Some(reason) => ProbeFailure::Exit(reason.to_owned()),
                None => ProbeFailure::Message(other.to_owned()),
            }),
        }
    }
}

/// Snapshot field codec: the reference writes the taxonomy as one string,
/// empty for none.
mod error_text {
    use super::*;

    pub fn serialize<S: Serializer>(
        error: &Option<ProbeFailure>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let text = error
            .as_ref()
            .map(ProbeFailure::as_text)
            .unwrap_or_default();
        serializer.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<ProbeFailure>, D::Error> {
        let text = String::deserialize(deserializer)?;
        Ok(ProbeFailure::from_text(&text))
    }
}

/// One probe answer (Go `ProbeResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProbeResult {
    #[serde(rename = "Command", default)]
    pub command: String,
    #[serde(rename = "Binary", default)]
    pub binary: String,
    #[serde(rename = "Output", default)]
    pub output: String,
    #[serde(rename = "Found", default)]
    pub found: bool,
    #[serde(
        rename = "Error",
        default,
        serialize_with = "error_text::serialize",
        deserialize_with = "error_text::deserialize"
    )]
    pub error: Option<ProbeFailure>,
    /// What `binary` resolved to, so another workspace can re-check the answer
    /// against its own deny roots without resolving again. Nothing renders it.
    #[serde(rename = "Path", default)]
    pub path: String,
}

impl ProbeResult {
    /// A refusal belongs to the workspace that made it, and to no other.
    pub(crate) fn is_denied(&self) -> bool {
        self.error.as_ref() == Some(&ProbeFailure::NotTrusted)
    }

    /// A failure a previous successful observation may stand in for.
    pub(crate) fn is_transient_failure(&self) -> bool {
        !self.found && self.error.as_ref().is_some_and(|e| e.is_transient())
    }
}

/// Found first, then binary ascending (Go `sortResults`).
pub(crate) fn sort_results(results: &mut [ProbeResult]) {
    results.sort_by(|a, b| match (a.found, b.found) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.binary.cmp(&b.binary),
    });
}

/// Whether an answer taken for one workspace holds for this one (paths.md
/// §10.6). A result recorded before `path` existed cannot be checked against a
/// deny root, so it is not reused.
pub(crate) fn reusable_here(
    results: &[ProbeResult],
    deny_roots: &[String],
    host: &crate::probe::ProbeHost,
) -> bool {
    if results.iter().any(ProbeResult::is_denied) {
        return false;
    }
    if deny_roots.is_empty() {
        return true;
    }
    results.iter().all(|r| {
        !r.found
            || (!r.path.is_empty()
                && !crate::probe::resolve::blocked_executable(&r.path, deny_roots, host))
    })
}

/// Whether any probe was refused, which is what makes an answer belong to one
/// workspace rather than to the machine.
pub(crate) fn denied(results: &[ProbeResult]) -> bool {
    results.iter().any(ProbeResult::is_denied)
}

/// The first line, without a trailing carriage return (Go `firstLine`).
pub(crate) fn first_line(text: &str) -> String {
    let trimmed = text.trim();
    match trimmed.split_once('\n') {
        Some((head, _)) => head.trim_end_matches('\r').to_owned(),
        None => trimmed.to_owned(),
    }
}
