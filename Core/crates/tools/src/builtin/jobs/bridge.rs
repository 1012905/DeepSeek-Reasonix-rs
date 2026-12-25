//! The tool seam over the real job table (Go `internal/tools/jobs.Manager`,
//! which is both the table and what `bash_output`, `kill_shell` and `wait`
//! call). `panel.rs` binds the same table for a person reading it; this is the
//! model-facing half: the cursor read, the kill, and the blocking wait.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::builtin::bgjobs::{
    JobManager, JobProgress, JobResult, JobStatus, JobView, WaitOutcome as SeamWaitOutcome,
};
use crate::progress::ProgressSink;

use super::echo::Echo;
use super::lifecycle::now_ms;
use super::views::View;
use super::wait::{OutputWatch, ResolveRef, delta, resolve};
use super::{Job, Manager, Status};

/// The table has no wake channel yet — `wait.rs` records the merged hit channel
/// as WIP — so a wait parks on a fixed tick and the timeout bounds the block.
const WAIT_TICK: Duration = Duration::from_millis(10);

fn status_of(status: Status) -> JobStatus {
    match status {
        Status::Running => JobStatus::Running,
        Status::Done => JobStatus::Done,
        Status::Failed => JobStatus::Failed,
        Status::Killed => JobStatus::Killed,
        Status::Interrupted => JobStatus::Interrupted,
    }
}

fn view_of(row: &View) -> JobView {
    JobView {
        id: row.id.clone(),
        kind: row.kind.clone(),
        label: row.label.clone(),
        started_at_ms: row.started_at,
    }
}

/// Go `sinceMs`: how long ago a stamp was, zero when it never was.
fn since_ms(stamp: i64, now_ms: i64) -> i64 {
    if stamp <= 0 {
        0
    } else {
        (now_ms - stamp).max(0)
    }
}

impl Job {
    /// Go `job.unwatch` (`watch.go:100-109`): a watch registered for one wait
    /// must not outlive it, or every later write feeds a dead caller.
    fn drop_watch(&self, want: &Arc<OutputWatch>) {
        self.inner
            .lock()
            .expect("job lock")
            .watches
            .retain(|held| !Arc::ptr_eq(held, want));
    }

    /// Go `job.watch` (`watch.go:69-87`): the tail test, the carry seed and the
    /// registration are one locked step, so no write falls between them or is
    /// counted twice. A watch that already matched is returned unregistered.
    fn watch_match(&self, re: Regex) -> (Arc<OutputWatch>, bool) {
        let mut inner = self.inner.lock().expect("job lock");
        let (watch, fired) = OutputWatch::new(Some(re), None, &inner.tail);
        if !fired {
            inner.watches.push(Arc::clone(&watch));
        }
        (watch, fired)
    }

    /// Go `job.echoTo` (`echo.go:134-152`): register the pump and hand it the
    /// already-written partial line under the same lock.
    fn echo_to(&self, pump: &Arc<Echo>) -> Arc<OutputWatch> {
        let id = self.id.clone();
        let mut inner = self.inner.lock().expect("job lock");
        let seed = Echo::seed_from_tail(&inner.tail);
        if !seed.is_empty() {
            pump.take(&id, &seed);
        }
        let line_sink = Arc::clone(pump);
        let (watch, _) = OutputWatch::new(
            None,
            Some(Arc::new(move |bytes: &[u8]| line_sink.take(&id, bytes))),
            &[],
        );
        inner.watches.push(Arc::clone(&watch));
        watch
    }
}

impl Manager {
    /// Go `Manager.results` (`progress.go:28-59`): the recorded answer wins
    /// over the tail, and only a running job carries a progress reading.
    fn result_of(&self, job: &Arc<Job>, now_ms: i64) -> JobResult {
        let inner = job.inner.lock().expect("job lock");
        let mut text = inner.result.clone();
        if text.is_empty() {
            text = String::from_utf8_lossy(&inner.tail).into_owned();
        }
        if !inner.artifact_err.is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&format!("job artifact incomplete: {}", inner.artifact_err));
        }
        let progress = (inner.status == Status::Running).then(|| JobProgress {
            running_ms: since_ms(inner.times.started, now_ms),
            produced: inner.written.max(0) as u64,
            delta: 0,
            steps: inner.times.steps.max(0) as u64,
            step_delta: 0,
        });
        JobResult {
            id: job.id.clone(),
            kind: job.kind.clone(),
            label: job.label.clone(),
            status: status_of(inner.status),
            output: text,
            progress,
        }
    }

    /// Go `Manager.WaitForSession` (`watch.go:127-186`). The trait's `Cancelled`
    /// arm needs the call's cancel token, which the seam does not carry.
    fn block_on(
        &self,
        session: &str,
        ids: &[String],
        timeout: Duration,
        matched: Option<&str>,
        echo: Option<ProgressSink>,
    ) -> (Vec<JobResult>, SeamWaitOutcome) {
        let held: Vec<ResolveRef> = self
            .scoped_jobs(session)
            .iter()
            .map(|job| ResolveRef {
                id: job.id.clone(),
                session: job.session_id.clone(),
                running: !job.is_done(),
            })
            .collect();
        let targets: Vec<Arc<Job>> = resolve(&held, session, ids)
            .into_iter()
            .filter_map(|r| self.job(&r.session, &r.id))
            .collect();
        if targets.is_empty() {
            return (Vec::new(), SeamWaitOutcome::Finished);
        }

        let before: Vec<(String, i64, i64)> = targets
            .iter()
            .map(|job| (job.id.clone(), job.written(), job.steps()))
            .collect();
        let order: Vec<String> = before.iter().map(|(id, _, _)| id.clone()).collect();
        let pump = echo
            .map(|sink| Echo::new(Arc::new(move |line: String| sink(&line)), targets.len() > 1));

        // A pattern the kernel cannot parse matches nothing rather than
        // silently becoming a wait for completion, which is a different ask.
        let pattern = matched.and_then(|raw| Regex::new(raw).ok());
        let mut attached: Vec<(Arc<Job>, Arc<OutputWatch>)> = Vec::new();
        let mut hit = false;
        for job in &targets {
            if let Some(re) = pattern.clone() {
                let (watch, fired) = job.watch_match(re);
                hit |= fired;
                if !fired {
                    attached.push((Arc::clone(job), watch));
                }
            }
            if let Some(pump) = pump.as_ref() {
                attached.push((Arc::clone(job), job.echo_to(pump)));
            }
        }

        let outcome = self.park(&targets, timeout, &attached, hit, pump.as_deref());

        for (job, watch) in &attached {
            job.drop_watch(watch);
        }
        if let Some(pump) = pump {
            pump.finish(&order);
        }

        let mut results: Vec<JobResult> = targets
            .iter()
            .map(|job| self.result_of(job, now_ms()))
            .collect();
        for result in &mut results {
            let Some(progress) = result.progress.as_mut() else {
                continue;
            };
            let Some((_, produced, steps)) = before.iter().find(|(id, _, _)| id == &result.id)
            else {
                continue;
            };
            progress.delta = delta(progress.produced as i64, *produced).max(0) as u64;
            progress.step_delta = delta(progress.steps as i64, *steps).max(0) as u64;
        }
        (results, outcome)
    }

    /// The block itself, in Go's priority order: a job that ends wins over a
    /// match that arrives with it, and the timer only speaks while work remains.
    /// The tick also stands in for the echo pump's wake channel (`echo.go:158`),
    /// so held lines reach the caller while the wait runs instead of only at it.
    fn park(
        &self,
        targets: &[Arc<Job>],
        timeout: Duration,
        attached: &[(Arc<Job>, Arc<OutputWatch>)],
        already_hit: bool,
        pump: Option<&Echo>,
    ) -> SeamWaitOutcome {
        let deadline = (timeout > Duration::ZERO).then(|| Instant::now() + timeout);
        let mut outcome = SeamWaitOutcome::Finished;
        loop {
            if targets.iter().all(|job| job.is_done()) {
                break;
            }
            if already_hit || attached.iter().any(|(_, w)| w.fired()) {
                outcome = SeamWaitOutcome::Matched;
                break;
            }
            if deadline.is_some_and(|at| Instant::now() >= at) {
                outcome = SeamWaitOutcome::TimedOut;
                break;
            }
            if let Some(pump) = pump {
                pump.flush();
            }
            thread::sleep(WAIT_TICK);
        }
        outcome
    }
}

impl JobManager for Manager {
    fn session(&self) -> String {
        self.active_session()
    }

    fn output_for_session(&self, session: &str, job_id: &str) -> (String, JobStatus, bool) {
        // Go answers an unknown id with its zero status; this enum has no zero
        // arm, and no caller reads status when `found` is false.
        let Some(job) = self.job(session, job_id) else {
            return (String::new(), JobStatus::Running, false);
        };
        let (text, status) = job.take_output();
        (text, status_of(status), true)
    }

    fn running_for_session(&self, session: &str) -> Vec<JobView> {
        self.running_for_session(session)
            .iter()
            .map(view_of)
            .collect()
    }

    fn kill_for_session(&self, session: &str, job_id: &str) -> bool {
        self.kill_for_session(session, job_id)
    }

    fn resumes_on_completion(&self, session: &str) -> bool {
        self.resumes_on_completion(session)
    }

    fn wait_for_session(
        &self,
        session: &str,
        job_ids: &[String],
        timeout: Duration,
        match_pattern: Option<&str>,
    ) -> (Vec<JobResult>, SeamWaitOutcome) {
        self.block_on(session, job_ids, timeout, match_pattern, None)
    }

    fn wait_for_session_echoing(
        &self,
        session: &str,
        job_ids: &[String],
        timeout: Duration,
        match_pattern: Option<&str>,
        echo: Option<ProgressSink>,
    ) -> (Vec<JobResult>, SeamWaitOutcome) {
        self.block_on(session, job_ids, timeout, match_pattern, echo)
    }
}
