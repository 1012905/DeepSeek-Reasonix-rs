//! The real job table behind the tool seam (`bgjobs::JobManager`). Until this
//! file the trait had implementors only in `tests/`, so no composed call could
//! reach a table; `tool_bgjobs.rs` runs the same tools against a stub.
//!
//! Fixtures come from the Go oracle: `internal/tools/jobs/jobs.go:697` is the
//! cursor read, `progress.go:28` the wait result, `watch.go:127` the wait.

#![forbid(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;

use reasonix_tools::CallBindings;
use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::builtin::bgjobs::{
    BashOutputTool, JobManager, JobResult, JobStatus, JobView, WaitOutcome,
};
use reasonix_tools::builtin::jobs::{
    CancelOutcome, Job, Manager, Presentation, Status, validate_path_segment,
};

const START: i64 = 1_700_000_000_000;

fn table() -> Arc<Manager> {
    Arc::new(Manager::new(None))
}

fn seam(manager: Arc<Manager>) -> Arc<dyn JobManager> {
    manager
}

fn started(m: &Arc<Manager>, session: &str, label: &str) -> Arc<Job> {
    m.start(session, "bash", label, Presentation::default(), START)
        .expect("start validates")
}

fn wait(
    jm: &Arc<dyn JobManager>,
    session: &str,
    ids: &[&str],
    timeout: Duration,
    pattern: Option<&str>,
) -> (Vec<JobResult>, WaitOutcome) {
    let ids: Vec<String> = ids.iter().map(|id| (*id).to_owned()).collect();
    jm.wait_for_session(session, &ids, timeout, pattern)
}

/// The impl existing at all is the port: an `Arc<Manager>` is an
/// `Arc<dyn JobManager>` with no adapter and no second table.
#[test]
fn the_table_is_a_job_manager_without_an_adapter() {
    let jm = seam(table());
    assert_eq!(jm.session(), "", "an unscoped manager holds no session");
}

#[test]
fn the_active_session_is_the_managers_own() {
    let m = table();
    m.set_active_session("s-7");
    assert_eq!(seam(m.clone()).session(), "s-7");
    m.set_active_session("");
    assert_eq!(seam(m).session(), "");
}

#[test]
fn a_running_row_carries_the_panel_identity() {
    let m = table();
    m.set_active_session("s1");
    started(&m, "s1", "npm test");
    let other = started(&m, "s2", "other session");
    other.write(b"never listed", START);

    let rows = seam(m.clone()).running_for_session("s1");
    assert_eq!(
        rows,
        vec![JobView {
            id: "bash-1".into(),
            kind: "bash".into(),
            label: "npm test".into(),
            started_at_ms: START,
        }]
    );
    // An ended row leaves the running surface (jobs_view.go:39-42).
    m.complete_job(&other, Status::Done, None, None, String::new(), START + 10);
    assert_eq!(
        seam(m).running_for_session("s2"),
        Vec::new(),
        "a finished job is not running"
    );
}

/// Go `OutputForSession` (jobs.go:697-727) hands a reader what it has not seen:
/// a second read of an unchanged job is empty, and `ok` is false for an id the
/// session does not own.
#[test]
fn an_output_read_advances_the_readers_cursor() {
    let m = table();
    let job = started(&m, "s1", "seq");
    job.write(b"first\n", START + 1);
    let jm = seam(m.clone());

    let (text, status, found) = jm.output_for_session("s1", "bash-1");
    assert_eq!(
        (text.as_str(), status, found),
        ("first\n", JobStatus::Running, true)
    );

    let (again, _, _) = jm.output_for_session("s1", "bash-1");
    assert_eq!(again, "", "the same bytes are not delivered twice");

    job.write(b"second\n", START + 2);
    let (tail, _, _) = jm.output_for_session("s1", "bash-1");
    assert_eq!(tail, "second\n");

    let (missing, status, found) = jm.output_for_session("s1", "bash-9");
    assert!(
        !found && missing.is_empty() && status == JobStatus::Running,
        "an unknown id is not found, not empty-and-running"
    );
    // A foreign scope does not answer either (jobs.go:695).
    assert!(!jm.output_for_session("s2", "bash-1").2);
}

/// A job whose artifact never opened keeps the notice on every read while the
/// cursor keeps the bytes one-shot (jobs.go:720-726).
#[test]
fn an_unopenable_artifact_is_named_on_every_read() {
    let m = table();
    let err = validate_path_segment("", "kind").expect_err("an empty kind has no artifact");
    let job = m.register_invalid("s1", "", &err, START + 1);
    let jm = seam(m);

    let (text, status, found) = jm.output_for_session("s1", &job.id);
    assert!(found);
    assert_eq!(status, JobStatus::Failed);
    assert!(
        text.contains("job artifact incomplete:") && text.contains("kind must not be empty"),
        "{text}"
    );
    let (again, _, _) = jm.output_for_session("s1", &job.id);
    assert_eq!(again, text, "the notice is not a one-shot like the bytes");
}

#[test]
fn kill_stops_a_running_row_and_refuses_any_other() {
    let m = table();
    let job = started(&m, "s1", "sleep 60");
    let ended = started(&m, "s1", "already over");
    m.complete_job(&ended, Status::Done, None, None, String::new(), START + 1);
    let jm = seam(m.clone());

    assert!(jm.kill_for_session("s1", "bash-1"));
    assert!(
        !jm.kill_for_session("s1", "bash-1"),
        "the second ask is a no-op"
    );
    assert!(
        !jm.kill_for_session("s1", "bash-9"),
        "an unknown id is a no-op"
    );
    assert!(
        !jm.kill_for_session("s1", "bash-2"),
        "an ended job is a no-op"
    );
    assert_eq!(job.status(), Status::Killed);
    // The panel's three-state answer keeps working off the same table.
    assert_eq!(
        m.request_cancel_for_session("s1", "bash-1"),
        CancelOutcome::StopInProgress
    );
}

#[test]
fn resumes_on_completion_needs_the_observer_the_host_installs() {
    let m = table();
    m.set_active_session("s1");
    // No observer: a completion has nowhere to resume into (completion.rs:196).
    assert!(!seam(m.clone()).resumes_on_completion("s1"));
    m.set_completion_observer(Some(Arc::new(Resuming)));
    let jm = seam(m.clone());
    assert!(jm.resumes_on_completion("s1"));
    assert!(!jm.resumes_on_completion("s2"), "another session's job");
    assert!(!jm.resumes_on_completion(""), "an unscoped ask");
    // The seam answers the table's own rule, not a copy of it.
    assert_eq!(
        jm.resumes_on_completion("s1"),
        m.resumes_on_completion("s1")
    );
}

struct Resuming;

impl reasonix_tools::builtin::jobs::CompletionObserver for Resuming {
    fn on_completion(
        &self,
        _event: &reasonix_tools::builtin::jobs::CompletionEvent,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Ok(())
    }
}

#[test]
fn a_wait_resolves_named_ids_and_running_rows() {
    let m = table();
    let first = started(&m, "s1", "one");
    started(&m, "s1", "two");
    first.write(b"alpha\n", START + 1);
    m.complete_job(&first, Status::Done, None, None, String::new(), START + 2);
    let jm = seam(m);

    // A named id is a target whatever its status (watch.go:843-850).
    let (results, outcome) = wait(&jm, "s1", &["bash-1"], Duration::from_secs(5), None);
    assert_eq!(outcome, WaitOutcome::Finished);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "bash-1");
    assert_eq!(results[0].status, JobStatus::Done);
    assert_eq!(results[0].output, "alpha\n");
    assert!(
        results[0].progress.is_none(),
        "a finished job has no progress"
    );

    // An empty id set is every job still running, not every job there is.
    let (running, _) = wait(&jm, "s1", &[], Duration::from_millis(20), None);
    assert_eq!(running.len(), 1, "only the still-running row is waited on");
    assert_eq!(running[0].id, "bash-2");
    assert_eq!(running[0].status, JobStatus::Running);
    assert_eq!(running[0].output, "");
}

#[test]
fn a_wait_with_nothing_to_wait_for_finishes_with_no_rows() {
    let m = table();
    let jm = seam(m.clone());
    let (results, outcome) = wait(&jm, "s1", &[], Duration::from_secs(5), None);
    assert_eq!(outcome, WaitOutcome::Finished);
    assert!(results.is_empty());
    // A name nothing resolves to is the same answer, not a timeout (watch.go:128).
    let (results, outcome) = wait(&jm, "s1", &["bash-4"], Duration::from_millis(20), None);
    assert_eq!(outcome, WaitOutcome::Finished);
    assert!(results.is_empty());
}

/// Go `results` reads each target separately and `resolve` keeps the asked
/// order, so a caller that names its jobs in an order gets them back in it
/// (`watch.go:843-850`, `progress.go:28-59`).
#[test]
fn a_wait_returns_each_target_with_what_it_produced() {
    let m = table();
    let first = started(&m, "s1", "one");
    let second = started(&m, "s1", "two");
    first.write(b"alpha\n", START + 1);
    second.write(b"beta\nbeta2\n", START + 2);
    m.complete_job(&first, Status::Done, None, None, String::new(), START + 3);
    m.complete_job(
        &second,
        Status::Failed,
        Some("boom"),
        None,
        String::new(),
        START + 4,
    );
    let jm = seam(m);

    let (results, outcome) = wait(
        &jm,
        "s1",
        &["bash-2", "bash-1"],
        Duration::from_secs(5),
        None,
    );
    assert_eq!(outcome, WaitOutcome::Finished);
    assert_eq!(
        results.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        vec!["bash-2", "bash-1"]
    );
    assert_eq!(results[0].status, JobStatus::Failed);
    assert_eq!(results[0].output, "beta\nbeta2\n");
    assert_eq!(results[1].status, JobStatus::Done);
    assert_eq!(results[1].output, "alpha\n");
}

/// A wait that runs out answers with the only reading that separates slow
/// progress from a stopped job: what each job produced and reported (watch.go:127).
#[test]
fn a_wait_that_outlives_its_timeout_carries_the_progress_reading() {
    let m = table();
    let job = started(&m, "s1", "slow");
    let jm = seam(m);
    let writer = job.clone();
    let pump = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        writer.write(b"chunk\n", START + 30);
    });

    let (results, outcome) = wait(&jm, "s1", &[], Duration::from_millis(300), None);
    pump.join().expect("writer joined");
    assert_eq!(outcome, WaitOutcome::TimedOut);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "bash-1");
    let progress = results[0]
        .progress
        .as_ref()
        .expect("a running job reports progress");
    assert_eq!(progress.produced, 6);
    assert_eq!(
        progress.delta, 6,
        "every byte arrived while this call waited"
    );
    assert_eq!(progress.steps, 0);
    assert_eq!(progress.step_delta, 0);
    assert!(progress.running_ms > 0, "the row started before this call");
    assert_eq!(results[0].status, JobStatus::Running);

    // The next call measures only what comes after it, not the whole stream.
    let (again, _) = wait(&jm, "s1", &[], Duration::from_millis(20), None);
    assert_eq!(again[0].progress.as_ref().expect("still running").delta, 0);
}

/// A pattern the tail already carries matches at once: a caller that asks a
/// moment too late must not wait out its timeout for a condition already true.
#[test]
fn a_pattern_already_in_the_tail_matches_without_waiting() {
    let m = table();
    let job = started(&m, "s1", "build");
    job.write(b"READY in 3s\n", START + 1);
    let jm = seam(m);

    let started_at = std::time::Instant::now();
    let (results, outcome) = wait(&jm, "s1", &[], Duration::from_secs(30), Some("READY"));
    assert_eq!(outcome, WaitOutcome::Matched);
    assert_eq!(results.len(), 1);
    assert!(
        started_at.elapsed() < Duration::from_secs(5),
        "an already-true condition answers immediately"
    );
}

#[test]
fn a_pattern_that_arrives_later_ends_the_wait() {
    let m = table();
    let job = started(&m, "s1", "build");
    let jm = seam(m.clone());
    let writer = job.clone();
    let pump = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        writer.write(b"== done ==\n", START + 9);
    });

    let (_, outcome) = wait(&jm, "s1", &[], Duration::from_secs(20), Some("== done =="));
    assert_eq!(outcome, WaitOutcome::Matched);
    pump.join().expect("writer joined");
    // The watch is gone with the wait: a later write is not echoed to nobody.
    let (results, _) = wait(&jm, "s1", &[], Duration::from_millis(20), None);
    assert_eq!(results[0].output, "== done ==\n");
}

/// The echoing wait is the same block with whole lines handed to the caller's
/// sink, and the sink never sees a partial rune split across two writes.
#[test]
fn an_echoing_wait_hands_the_caller_whole_lines() {
    use reasonix_tools::builtin::bgjobs::WaitJobTool;
    use reasonix_tools::progress::ProgressSink;

    let m = table();
    m.set_active_session("s1");
    let job = started(&m, "s1", "streaming");
    let chunks: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen = chunks.clone();
    let sink: ProgressSink =
        Arc::new(move |chunk: &str| seen.lock().expect("chunk lock").push(chunk.to_owned()));
    let ctx: CallContext = CallBindings {
        jobs: Some(seam(m.clone())),
        progress: Some(sink),
        ..CallBindings::default()
    }
    .into_context();

    let writer = job.clone();
    let runner = m.clone();
    let pump = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        writer.write(b"line one\nline two\n", START + 30);
        writer.write(b"tail", START + 31);
        runner.complete_job(&writer, Status::Done, None, None, String::new(), START + 32);
    });
    let out = WaitJobTool
        .execute(&ctx, &json!({"job_ids": ["bash-1"], "timeout_seconds": 10}))
        .expect("the wait runs against the real table");
    pump.join().expect("writer joined");

    assert!(out.contains("[bash-1 (streaming)] done"), "{out}");
    assert!(out.contains("line one"), "{out}");
    let echoed = chunks.lock().expect("chunk lock").clone();
    assert!(
        echoed.iter().all(|chunk| chunk.ends_with('\n')),
        "a flush never ends mid-line: {echoed:?}"
    );
    assert_eq!(echoed.concat(), "line one\nline two\ntail\n");
    job.write(b"after\n", START + 40);
    assert_eq!(
        chunks.lock().expect("chunk lock").concat(),
        "line one\nline two\ntail\n",
        "the wait's watch is gone with the wait"
    );
}

/// The seam is what the model's tools call: the same table answers
/// `bash_output` through the real call bindings, and the second read of an
/// unchanged job reports that there is nothing new.
#[test]
fn the_bash_output_tool_reads_the_real_table() {
    let m = table();
    m.set_active_session("s1");
    let job = started(&m, "s1", "seq");
    job.write(b"hello\n", START + 1);
    let ctx = CallBindings {
        jobs: Some(seam(m)),
        ..CallBindings::default()
    }
    .into_context();

    let first = BashOutputTool
        .execute(&ctx, &json!({"job_id": "bash-1"}))
        .expect("the tool reaches the table");
    assert!(first.contains("hello"), "{first}");
    let listed = BashOutputTool
        .execute(&ctx, &json!({}))
        .expect("a bare call lists the running jobs");
    assert!(listed.contains("bash-1"), "{listed}");
    assert!(
        !BashOutputTool
            .execute(&ctx, &json!({"job_id": "bash-9"}))
            .is_ok(),
        "an unknown id still refuses"
    );
}
