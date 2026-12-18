//! Failure records, status queries, and the status sink (MCP-022).
//!
//! Oracle: `internal/ext/plugin/failures.go`, `host_queries.go`, `status.go`,
//! `diagnostic.go`. A failure row says what the host knows about why a
//! configured server could not be reached; the status sink is where a
//! connection-state change is announced.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use reasonix_contract::eventwire::event::Event;

/// The event kind a connection-state change is announced under.
pub const KIND_MCP_SURFACE_READY: &str = "mcp_surface_ready";

/// Longest failure summary a status row carries.
const MAX_FAILURE_SUMMARY: usize = 500;

/// A server that was configured and could not be reached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Failure {
    pub name: String,
    pub transport: String,
    /// The summarised cause; never the raw error text.
    pub error: String,
    /// The startup stage that failed, when the failure came from one.
    pub stage: String,
    pub elapsed_ms: u64,
    /// Subprocess output is reduced to a byte count, never its content.
    pub stderr: String,
    /// What the endpoint answered; zero when the failure was not one.
    pub http_status: u16,
    /// The server is blocked pending the user's authorization.
    pub requires_launch_approval: bool,
    /// The approval is owed because what the server launches changed.
    pub declaration_changed: bool,
}

/// A server that is blocked before process or network startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchApprovalError {
    pub server: String,
    /// The declaration changed, so the previous approval no longer covers it.
    pub changed: bool,
}

impl std::fmt::Display for LaunchApprovalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.changed {
            write!(
                f,
                "project-provided MCP server {:?} changed; blocked before process or network startup and requires explicit re-authorization",
                self.server
            )
        } else {
            write!(
                f,
                "project-provided MCP server {:?} is blocked before process or network startup until the user authorizes it",
                self.server
            )
        }
    }
}

impl std::error::Error for LaunchApprovalError {}

/// Reports whether an error is a launch-approval refusal.
pub fn requires_launch_approval(error: &(dyn std::error::Error + 'static)) -> bool {
    find_launch_approval(error).is_some()
}

fn find_launch_approval<'a>(
    error: &'a (dyn std::error::Error + 'static),
) -> Option<&'a LaunchApprovalError> {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = current {
        if let Some(approval) = err.downcast_ref::<LaunchApprovalError>() {
            return Some(approval);
        }
        current = err.source();
    }
    None
}

/// Reports whether the refusal is because the declaration changed.
pub fn launch_declaration_changed(error: &(dyn std::error::Error + 'static)) -> bool {
    find_launch_approval(error).is_some_and(|approval| approval.changed)
}

/// Collapses a cause into one bounded line: whitespace folded, at most 500
/// characters, cut on a character boundary.
pub fn summarize_failure_error(message: &str) -> String {
    let mut collapsed = String::with_capacity(message.len());
    let mut pending_space = false;
    for ch in message.chars() {
        if ch.is_whitespace() {
            pending_space = !collapsed.is_empty();
            continue;
        }
        if pending_space {
            collapsed.push(' ');
            pending_space = false;
        }
        collapsed.push(ch);
    }
    if collapsed.chars().count() <= MAX_FAILURE_SUMMARY {
        return collapsed;
    }
    let cut = collapsed
        .char_indices()
        .nth(MAX_FAILURE_SUMMARY)
        .map(|(index, _)| index)
        .unwrap_or(collapsed.len());
    format!("{}...", &collapsed[..cut])
}

/// Where connection-state changes are announced.
pub trait StatusSink: Send + Sync {
    fn emit(&self, event: Event);
}

/// A sink that drops every event.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullStatusSink;

impl StatusSink for NullStatusSink {
    fn emit(&self, _event: Event) {}
}

/// The host's status surface: the failure rows and the announcement sink.
pub struct StatusLedger {
    failures: Mutex<Vec<Failure>>,
    sink: Mutex<Option<Arc<dyn StatusSink>>>,
}

impl Default for StatusLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusLedger {
    pub fn new() -> Self {
        Self {
            failures: Mutex::new(Vec::new()),
            sink: Mutex::new(None),
        }
    }

    /// Installs where connection-state changes are announced. A nil sink is
    /// tolerated and simply drops the announcements.
    pub fn set_status_sink(&self, sink: Arc<dyn StatusSink>) {
        *self.sink.lock().expect("status sink mutex") = Some(sink);
    }

    /// Announces a change in what the MCP surface would answer.
    pub fn announce(&self, text: impl Into<String>) {
        let sink = self.sink.lock().expect("status sink mutex").clone();
        if let Some(sink) = sink {
            sink.emit(Event {
                kind: KIND_MCP_SURFACE_READY.to_owned(),
                text: text.into(),
                ..Event::default()
            });
        }
    }

    /// Stores a failed connection attempt for status surfaces, replacing the
    /// row of the same server.
    pub fn record_failure(&self, failure: Failure) {
        let mut failures = self.failures.lock().expect("failures mutex");
        match failures.iter_mut().find(|row| row.name == failure.name) {
            Some(existing) => *existing = failure,
            None => failures.push(failure),
        }
    }

    /// Drops a recorded failure for a server.
    pub fn clear_failure(&self, name: &str) {
        let mut failures = self.failures.lock().expect("failures mutex");
        failures.retain(|row| row.name != name);
    }

    /// The recorded failures, in the order they were first seen.
    pub fn failures(&self) -> Vec<Failure> {
        self.failures.lock().expect("failures mutex").clone()
    }
}

/// The human-facing metadata of one tool in a server's listing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    /// Why the tool's schema was refused, when it was.
    pub schema_error: String,
}

/// A summary of one connected server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerStatus {
    pub name: String,
    pub transport: String,
    /// The config plane that registered this server.
    pub config_source: String,
    /// The server's own account of itself.
    pub description: String,
    pub tools: usize,
    pub prompts: usize,
    pub resources: usize,
    pub has_tools: bool,
    pub tool_list: Vec<ToolInfo>,
}

/// The per-server counts a status summary draws from.
#[derive(Clone, Debug, Default)]
pub struct ServerSnapshot {
    pub name: String,
    pub transport: String,
    pub config_source: String,
    pub description: String,
    pub has_tools: bool,
    pub tools: Vec<ToolInfo>,
    /// Prompt and resource counts, keyed by the server that owns them.
    pub prompt_counts: BTreeMap<String, usize>,
    pub resource_counts: BTreeMap<String, usize>,
}

impl ServerSnapshot {
    /// Builds the status summary of one server.
    pub fn status(&self) -> ServerStatus {
        ServerStatus {
            name: self.name.clone(),
            transport: self.transport.clone(),
            config_source: self.config_source.trim().to_owned(),
            description: self.description.clone(),
            tools: self.tools.len(),
            prompts: self.prompt_counts.get(&self.name).copied().unwrap_or(0),
            resources: self.resource_counts.get(&self.name).copied().unwrap_or(0),
            has_tools: self.has_tools,
            tool_list: self.tools.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_row_replaces_the_row_of_the_same_server() {
        let ledger = StatusLedger::new();
        ledger.record_failure(Failure {
            name: "m".to_owned(),
            transport: "stdio".to_owned(),
            error: "boom".to_owned(),
            ..Failure::default()
        });
        ledger.record_failure(Failure {
            name: "m".to_owned(),
            transport: "stdio".to_owned(),
            error: "again".to_owned(),
            ..Failure::default()
        });
        ledger.record_failure(Failure {
            name: "n".to_owned(),
            ..Failure::default()
        });
        let failures = ledger.failures();
        assert_eq!(failures.len(), 2);
        assert_eq!(failures[0].error, "again");
        assert_eq!(failures[1].name, "n");
        ledger.clear_failure("m");
        assert_eq!(ledger.failures().len(), 1);
    }

    #[test]
    fn announcements_carry_the_surface_ready_kind() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        struct Recorder(Arc<Mutex<Vec<Event>>>);
        impl StatusSink for Recorder {
            fn emit(&self, event: Event) {
                self.0.lock().expect("events mutex").push(event);
            }
        }
        let ledger = StatusLedger::new();
        ledger.set_status_sink(Arc::new(Recorder(seen.clone())));
        ledger.announce("m: connecting");
        let events = seen.lock().expect("events mutex").clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, KIND_MCP_SURFACE_READY);
        assert_eq!(events[0].text, "m: connecting");
    }

    #[test]
    fn a_summary_counts_the_tools_and_the_prompts_of_its_own_server() {
        let snapshot = ServerSnapshot {
            name: "m".to_owned(),
            transport: "stdio".to_owned(),
            has_tools: true,
            tools: vec![ToolInfo {
                name: "a".to_owned(),
                ..ToolInfo::default()
            }],
            prompt_counts: BTreeMap::from([("m".to_owned(), 2), ("n".to_owned(), 5)]),
            resource_counts: BTreeMap::from([("m".to_owned(), 1)]),
            ..ServerSnapshot::default()
        };
        let status = snapshot.status();
        assert_eq!(status.tools, 1);
        assert_eq!(status.prompts, 2);
        assert_eq!(status.resources, 1);
        assert!(status.has_tools);
    }

    #[test]
    fn a_failure_summary_folds_whitespace_and_bounds_its_length() {
        assert_eq!(
            summarize_failure_error("npm error code ENOTEMPTY\nnpm error path /tmp/x"),
            "npm error code ENOTEMPTY npm error path /tmp/x"
        );
        let long = "x".repeat(MAX_FAILURE_SUMMARY + 10);
        let summary = summarize_failure_error(&long);
        assert_eq!(summary.chars().count(), MAX_FAILURE_SUMMARY + 3);
        assert!(summary.ends_with("..."));
    }

    #[test]
    fn a_launch_refusal_is_recognised_by_its_identity() {
        let changed = LaunchApprovalError {
            server: "m".to_owned(),
            changed: true,
        };
        assert!(requires_launch_approval(&changed));
        assert!(launch_declaration_changed(&changed));
        let plain = LaunchApprovalError {
            server: "m".to_owned(),
            changed: false,
        };
        assert!(requires_launch_approval(&plain));
        assert!(!launch_declaration_changed(&plain));
    }
}
