//! Tasks extension (§27; Go `task_driver.go`, `task_job.go`).
//!
//! A server's poll hint is its word, so it is clamped: too short is a hot loop
//! against someone else's server, too long leaves a finished task unseen. The
//! poll loop itself, the input answering, the cooperative cancel and the
//! background promotion ride the live client and the job-manager seam; this
//! slice owns the bounds, the decode shape, the status table and the typed
//! failure identities.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use super::wire::RpcError;

/// Extension advertisement carried in client capabilities; the constant itself
/// lives in [`super::version`] and is re-exported there (Go `tasksExtension`).
pub use super::version::TASKS_EXTENSION;

/// A poll hint below this one is treated as the minimum (Go `minTaskPoll`).
pub const MIN_TASK_POLL: Duration = Duration::from_secs(1);
/// A poll hint above this one is clamped to the maximum (Go `maxTaskPoll`).
pub const MAX_TASK_POLL: Duration = Duration::from_secs(30);
/// Poll interval when the server gives no usable hint (Go `defaultTaskPoll`).
pub const DEFAULT_TASK_POLL: Duration = Duration::from_secs(2);
/// Consecutive transport failures that end a polled task (Go `maxTaskPollErrors`).
pub const MAX_TASK_POLL_ERRORS: usize = 3;
/// Tasks one server is polled for at a time (Go `maxConcurrentTasks`).
pub const MAX_CONCURRENT_TASKS: usize = 8;
/// Best-effort cancel sent after the caller gave up (Go `taskCancelGrace`).
pub const TASK_CANCEL_GRACE: Duration = Duration::from_secs(5);
/// A promoted task with no `ttlMs` lives at most this long (Go `taskJobCeiling`).
pub const TASK_JOB_CEILING: Duration = Duration::from_secs(24 * 60 * 60);

// Typed failure identities (Go `ErrMCPTask*`). The driver loop wraps these with
// the server name and the bounded facts; the identity itself is frozen.

/// A task the server ended with a JSON-RPC error.
pub const ERR_MCP_TASK_FAILED: &str = "MCP task failed on the server";
/// A task the server reports as cancelled.
pub const ERR_MCP_TASK_CANCELLED: &str = "MCP task was cancelled";
/// A task id the server no longer knows: unknown or expired.
pub const ERR_MCP_TASK_GONE: &str = "MCP server no longer has this task";
/// A status this client has no meaning for.
pub const ERR_MCP_TASK_UNKNOWN_STATUS: &str =
    "MCP task reported a status this client does not know";
/// A server that wants the tasks extension from a client that did not declare it.
pub const ERR_MCP_TASK_UNSUPPORTED: &str = "MCP server requires the tasks extension";

/// Clamps a server's `pollIntervalMs` hint. The comparison happens in
/// milliseconds: converting a huge hint to a duration first would wrap it
/// around to the shortest value (Go `clampTaskPoll`).
pub fn clamp_task_poll(ms: Option<i64>) -> Duration {
    let Some(ms) = ms else {
        return DEFAULT_TASK_POLL;
    };
    if ms <= 0 {
        return DEFAULT_TASK_POLL;
    }
    let max_ms = MAX_TASK_POLL.as_millis() as i64;
    if ms >= max_ms {
        return MAX_TASK_POLL;
    }
    Duration::max(Duration::from_millis(ms as u64), MIN_TASK_POLL)
}

/// The part of a Task and its derived shapes the driver reads (Go `mcpTask`).
#[derive(Deserialize, Default, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct McpTask {
    #[serde(rename = "resultType")]
    pub result_type: String,
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub status: String,
    #[serde(rename = "pollIntervalMs")]
    pub poll_ms: Option<i64>,
    pub result: Value,
    pub error: Option<RpcError>,
    #[serde(rename = "inputRequests")]
    pub input_requests: serde_json::Map<String, Value>,
}

impl McpTask {
    /// Decodes a task body. An unreadable body surfaces as a decode error the
    /// driver wraps as `unreadable task` (Go `decodeTask`).
    pub fn decode(raw: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(raw)
    }
}

/// The lifecycle state a polled task reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskStatus {
    Completed,
    Failed,
    Cancelled,
    InputRequired,
    Working,
    Unknown,
}

/// Maps the server's status string onto the client's meaning (Go `followTask`
/// switch). An empty status counts as `working`, as in Go.
pub fn classify_task_status(status: &str) -> TaskStatus {
    match status {
        "completed" => TaskStatus::Completed,
        "failed" => TaskStatus::Failed,
        "cancelled" => TaskStatus::Cancelled,
        "input_required" => TaskStatus::InputRequired,
        "working" | "" => TaskStatus::Working,
        _ => TaskStatus::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_hints_are_clamped_in_milliseconds() {
        let cases: &[(Option<i64>, Duration)] = &[
            (None, DEFAULT_TASK_POLL),
            (Some(0), DEFAULT_TASK_POLL),
            (Some(-5), DEFAULT_TASK_POLL),
            (Some(1), MIN_TASK_POLL),
            (Some(5_000), Duration::from_secs(5)),
            (Some(1 << 62), MAX_TASK_POLL),
        ];
        for (input, want) in cases {
            assert_eq!(clamp_task_poll(*input), *want, "input {input:?}");
        }
    }

    #[test]
    fn status_table_matches_the_follow_switch() {
        assert_eq!(classify_task_status("completed"), TaskStatus::Completed);
        assert_eq!(classify_task_status("failed"), TaskStatus::Failed);
        assert_eq!(classify_task_status("cancelled"), TaskStatus::Cancelled);
        assert_eq!(
            classify_task_status("input_required"),
            TaskStatus::InputRequired
        );
        assert_eq!(classify_task_status("working"), TaskStatus::Working);
        assert_eq!(classify_task_status(""), TaskStatus::Working);
        assert_eq!(classify_task_status("paused"), TaskStatus::Unknown);
    }

    #[test]
    fn task_body_decodes_the_declared_fields() {
        let raw = br#"{"resultType":"task","taskId":"task-1","status":"working","pollIntervalMs":60000,"inputRequests":{"roots":{"method":"roots/list"}}}"#;
        let task = McpTask::decode(raw).expect("decodes");
        assert_eq!(task.task_id, "task-1");
        assert_eq!(task.status, "working");
        assert_eq!(task.poll_ms, Some(60_000));
        assert!(task.input_requests.contains_key("roots"));
    }

    #[test]
    fn failure_identities_are_the_frozen_strings() {
        assert_eq!(ERR_MCP_TASK_FAILED, "MCP task failed on the server");
        assert_eq!(ERR_MCP_TASK_CANCELLED, "MCP task was cancelled");
        assert_eq!(ERR_MCP_TASK_GONE, "MCP server no longer has this task");
        assert_eq!(
            ERR_MCP_TASK_UNKNOWN_STATUS,
            "MCP task reported a status this client does not know"
        );
        assert_eq!(
            ERR_MCP_TASK_UNSUPPORTED,
            "MCP server requires the tasks extension"
        );
    }
}
