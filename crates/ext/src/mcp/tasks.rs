//! Tasks extension (§27; Go `task_driver.go`, `task_job.go`).
//!
//! A server's poll hint is its word, so it is clamped: too short is a hot loop
//! against someone else's server, too long leaves a finished task unseen.
//!
//! Boundary: ext owns the bounds, the decode shape, the status table, the typed
//! failure identities, the inline/background slot accounting, the follow-outcome
//! classifier and the `TaskJobStarter` port the tool layer binds. The poll loop,
//! the input answering through the host elicitation path, the cooperative cancel
//! and the job registry lifecycle ride the live client assembly.

use std::sync::{Arc, Mutex};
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

/// One promoted-task run handed to the host starter. The closure writes its own
/// progress, then returns the result text; the host owns the job registry and
/// its lifecycle (Go `promoteTask` closure, `task_job.go:32-46`).
pub type TaskJobRun = Box<
    dyn FnOnce(&mut dyn std::io::Write) -> Result<String, Box<dyn std::error::Error + Send + Sync>>
        + Send,
>;

/// Host port that promotes a task into a background job. ext declares the seam
/// only: the tool layer binds its `BackgroundStarter` to it at assembly, so
/// reasonix-ext never depends on reasonix-tools.
pub trait TaskJobStarter: Send + Sync {
    /// Runs `run` as a background job of `kind`, labelled `label`, and returns
    /// the host-minted id the model addresses the job by.
    fn start(&self, kind: &str, label: &str, run: TaskJobRun) -> String;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotPool {
    Inline,
    Background,
}

/// Per-server task slot bookkeeping (Go `taskState`, `task_driver.go:45-77`).
/// Inline and promoted jobs draw from SEPARATE caps: a promoted job outlives the
/// call and must not hold an inline slot. The slots are pure in-process
/// accounting; the live driver, its wait queue and the job lifecycle ride the
/// host assembly.
#[derive(Debug, Default)]
pub struct TaskSlots {
    inner: Mutex<SlotInner>,
}

#[derive(Debug, Default)]
struct SlotInner {
    inline: usize,
    background: usize,
}

impl TaskSlots {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Takes an inline slot. The driver blocks on its own wait queue when none
    /// is free; this seam only answers the non-blocking take.
    pub fn try_acquire_inline(self: &Arc<Self>) -> Option<SlotPermit> {
        self.take(SlotPool::Inline)
    }

    /// Reserves a background slot without waiting; `None` when the server
    /// already has the most it may promote (Go `reserveBackground`).
    pub fn reserve_background(self: &Arc<Self>) -> Option<SlotPermit> {
        self.take(SlotPool::Background)
    }

    fn take(self: &Arc<Self>, pool: SlotPool) -> Option<SlotPermit> {
        let mut inner = self.inner.lock().unwrap();
        let count = match pool {
            SlotPool::Inline => &mut inner.inline,
            SlotPool::Background => &mut inner.background,
        };
        if *count >= MAX_CONCURRENT_TASKS {
            return None;
        }
        *count += 1;
        Some(SlotPermit {
            slots: self.clone(),
            pool,
        })
    }
}

/// A held slot; dropping the permit releases it.
#[derive(Debug)]
pub struct SlotPermit {
    slots: Arc<TaskSlots>,
    pool: SlotPool,
}

impl Drop for SlotPermit {
    fn drop(&mut self) {
        let mut inner = self.slots.inner.lock().unwrap();
        let count = match self.pool {
            SlotPool::Inline => &mut inner.inline,
            SlotPool::Background => &mut inner.background,
        };
        *count = count.saturating_sub(1);
    }
}

/// The follow-loop decision the driver reads off one decoded task (Go
/// `followTask` switch, `task_driver.go:164-195`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FollowOutcome {
    Completed,
    CompletedWithoutResult,
    Failed { rpc_code: i64 },
    Cancelled,
    InputRequired,
    Working,
    UnknownStatus,
}

/// Classifies a decoded task into the follow-loop decision. The transport
/// poll, the input answering and the cancel call stay with the host driver.
pub fn follow_outcome(task: &McpTask) -> FollowOutcome {
    match classify_task_status(&task.status) {
        TaskStatus::Completed => {
            if task.result.is_null() {
                FollowOutcome::CompletedWithoutResult
            } else {
                FollowOutcome::Completed
            }
        }
        TaskStatus::Failed => FollowOutcome::Failed {
            rpc_code: task.error.as_ref().map(|e| e.code).unwrap_or(0),
        },
        TaskStatus::Cancelled => FollowOutcome::Cancelled,
        TaskStatus::InputRequired => FollowOutcome::InputRequired,
        TaskStatus::Working => FollowOutcome::Working,
        TaskStatus::Unknown => FollowOutcome::UnknownStatus,
    }
}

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
    fn slots_cap_inline_and_background_separately() {
        let slots = TaskSlots::new();
        let inline: Vec<_> = (0..MAX_CONCURRENT_TASKS)
            .map(|_| slots.try_acquire_inline().expect("inline slot"))
            .collect();
        assert!(slots.try_acquire_inline().is_none(), "inline cap enforced");
        // The full inline pool never backs up the background pool.
        let background: Vec<_> = (0..MAX_CONCURRENT_TASKS)
            .map(|_| slots.reserve_background().expect("background slot"))
            .collect();
        assert!(
            slots.reserve_background().is_none(),
            "background cap enforced"
        );
        drop(inline);
        assert!(
            slots.try_acquire_inline().is_some(),
            "inline slots reopen on release"
        );
        drop(background);
        assert!(
            slots.reserve_background().is_some(),
            "background slots reopen on release"
        );
    }

    #[test]
    fn follow_outcome_classifies_every_status_the_driver_switches_on() {
        let decoded = |raw: &[u8]| McpTask::decode(raw).expect("decodes");
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"completed","result":{"x":1}}"#)),
            FollowOutcome::Completed
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"completed"}"#)),
            FollowOutcome::CompletedWithoutResult
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"failed","error":{"code":-32001}}"#)),
            FollowOutcome::Failed { rpc_code: -32001 }
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"failed"}"#)),
            FollowOutcome::Failed { rpc_code: 0 }
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"cancelled"}"#)),
            FollowOutcome::Cancelled
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"input_required"}"#)),
            FollowOutcome::InputRequired
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"working"}"#)),
            FollowOutcome::Working
        );
        assert_eq!(
            follow_outcome(&decoded(br#"{"status":"paused"}"#)),
            FollowOutcome::UnknownStatus
        );
    }

    #[test]
    fn a_starter_returns_the_host_minted_id() {
        struct Recording;
        impl TaskJobStarter for Recording {
            fn start(&self, _kind: &str, _label: &str, _run: TaskJobRun) -> String {
                "job-7".to_string()
            }
        }
        let starter = Recording;
        let id = starter.start("mcp_task", "s.tool", Box::new(|_w| Ok(String::new())));
        assert_eq!(id, "job-7");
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
