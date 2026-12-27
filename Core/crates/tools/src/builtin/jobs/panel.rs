//! The panel read side of the job table (Go `internal/tools/jobs` as
//! `internal/session/control/jobs_bridge.go` and `internal/frontend/serve/jobs.go`
//! use it): running/ended view snapshots, the non-consuming peek, the cancel
//! tri-state, and the `/processes` projection.
//!
//! The tool seam `bgjobs::JobManager` stays what the model's tools call; this
//! module binds the same table for a person looking at it.

use std::collections::HashMap;
use std::sync::Arc;

use reasonix_contract::process::{Cause, Kind, Process, State, process_id};

use super::session_matches;
use super::views::{Peek, View, backfill_exit_code, last_line, peek_from_tail};
use super::{Job, Manager, Status};

/// What one cancel request answered, as the caller must tell it apart.
/// Go splits the same three answers across `jobs.go:cancelJob` and its
/// running-list follow-up; the table owns the distinction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    /// The status flipped; the unwind is under way (`204`).
    Stopped,
    /// A stop was already requested and the tree has not gone; the row is
    /// still on the running surface (`job.stop_in_progress`).
    StopInProgress,
    /// No such job, or it had already ended (`job.not_running`).
    NotRunning,
}

/// Go `control.firstNonBlank`, the name pick for a process row.
pub(crate) fn first_non_blank<'a>(vals: impl IntoIterator<Item = &'a str>) -> &'a str {
    for v in vals {
        if !v.is_empty() {
            return v;
        }
    }
    ""
}

impl Manager {
    /// The scope's jobs, start order first. Table lock only for the snapshot;
    /// job state is read under each job's own lock afterwards. `bridge.rs`
    /// resolves a wait's targets over the same list.
    pub(super) fn scoped_jobs(&self, session: &str) -> Vec<Arc<Job>> {
        let inner = self.inner.lock().expect("manager lock");
        let by_id: HashMap<&str, &Arc<Job>> =
            inner.jobs.values().map(|j| (j.id.as_str(), j)).collect();
        inner
            .order
            .iter()
            .filter_map(|id| by_id.get(id.as_str()))
            .filter(|j| session_matches(session, &j.session_id))
            .map(|j| Arc::clone(*j))
            .collect()
    }

    /// `RunningForSession` (`jobs_view.go:30-52`): a requested stop keeps the
    /// row here until its tree has gone, so the status is pinned Running.
    pub fn running_for_session(&self, session: &str) -> Vec<View> {
        self.scoped_jobs(session)
            .into_iter()
            .filter(|j| !j.is_done())
            .map(|j| {
                let job = j.inner.lock().expect("job lock");
                View {
                    id: j.id.clone(),
                    kind: j.kind.clone(),
                    label: j.label.clone(),
                    description: j.presentation.description.clone(),
                    detail: j.presentation.detail.clone(),
                    status: Status::Running,
                    started_at: job.times.started,
                    ended_at: None,
                    exit_code: None,
                    tail: last_line(&job.tail),
                }
            })
            .collect()
    }

    /// `EndedForSession` (`jobs_view.go:57-80`): finished jobs with how each
    /// ended, oldest first. The tail falls back to the last line of the
    /// in-memory ring until the artifact writer records its own.
    pub fn ended_for_session(&self, session: &str) -> Vec<View> {
        self.scoped_jobs(session)
            .into_iter()
            .filter(|j| j.is_done())
            .map(|j| {
                let job = j.inner.lock().expect("job lock");
                let tail = if job.last.is_empty() {
                    last_line(&job.tail)
                } else {
                    job.last.clone()
                };
                View {
                    id: j.id.clone(),
                    kind: j.kind.clone(),
                    label: j.label.clone(),
                    description: j.presentation.description.clone(),
                    detail: j.presentation.detail.clone(),
                    status: job.status,
                    started_at: job.times.started,
                    ended_at: Some(job.times.finished),
                    exit_code: backfill_exit_code(&j.kind, job.status, job.exit_code),
                    tail,
                }
            })
            .collect()
    }

    /// `PeekForSession` (`peek.go:22-40`): the last `max` tail bytes, reading
    /// nothing away from the model's own reader. The artifact file-end branch
    /// arrives with the artifact writer; the path never lands output today.
    pub fn peek_for_session(&self, session: &str, id: &str, max: i64) -> Option<Peek> {
        let job = self.find(session, id)?;
        let inner = job.inner.lock().expect("job lock");
        Some(peek_from_tail(&inner.tail, max, inner.status))
    }

    /// The `CancelJob` + running-list pair from `jobs.go:cancelJob`, folded
    /// into one typed answer.
    pub fn request_cancel_for_session(&self, session: &str, id: &str) -> CancelOutcome {
        if self.kill_for_session(session, id) {
            return CancelOutcome::Stopped;
        }
        if self.running_for_session(session).iter().any(|v| v.id == id) {
            return CancelOutcome::StopInProgress;
        }
        CancelOutcome::NotRunning
    }

    /// The jobs half of `control.Processes` (`process_view.go:12-33`). The sub-agent
    /// rows come from the run registry and join at
    /// `reasonix_session::turns::TurnController::processes`, the owner of both.
    pub fn processes_for_session(&self, session: &str) -> Vec<Process> {
        self.running_for_session(session)
            .iter()
            .map(|v| Process {
                id: process_id(Kind::Job, &v.id),
                kind: Kind::Job,
                parent: String::new(),
                name: first_non_blank([v.description.as_str(), v.label.as_str()]).to_owned(),
                state: State::Running,
                cause: Cause::None,
                started_at_ms: v.started_at,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::jobs::{ExitInfo, Job, Presentation};
    use reasonix_contract::process::{Cause, State};

    fn manager() -> Arc<Manager> {
        Arc::new(Manager::new(None))
    }

    fn started(m: &Arc<Manager>, session: &str, kind: &str, label: &str) -> Arc<Job> {
        m.start(
            session,
            kind,
            label,
            Presentation::default(),
            1_700_000_000_000,
        )
        .expect("start validates")
    }

    #[test]
    fn running_rows_are_the_go_shape() {
        let m = manager();
        let job = m
            .start(
                "s1",
                "bash",
                " ls / ",
                Presentation {
                    description: "list files".into(),
                    detail: "ls /".into(),
                },
                1_700_000_000_000,
            )
            .expect("start validates");
        job.write(b"hello\n", 1_700_000_000_500);

        let views = m.running_for_session("s1");
        // Oracle: jobs_view.go:48 — status is pinned to the running token.
        assert_eq!(
            views,
            vec![View {
                id: "bash-1".into(),
                kind: "bash".into(),
                label: "ls /".into(),
                description: "list files".into(),
                detail: "ls /".into(),
                status: Status::Running,
                started_at: 1_700_000_000_000,
                ended_at: None,
                exit_code: None,
                tail: "hello".into(),
            }]
        );
        // session_matches: the empty scope sees every owner's jobs, a foreign
        // scope sees none (jobs_view.go:36).
        assert_eq!(m.running_for_session("").len(), 1);
        assert_eq!(m.running_for_session("s2").len(), 0);
    }

    #[test]
    fn ended_rows_carry_status_exit_and_tail() {
        let m = manager();
        let bash = started(&m, "s1", "bash", "npm test");
        bash.write(b"alpha\nbeta\n", 1_700_000_000_500);
        m.complete_job(&bash, Status::Done, None, None, String::new(), 2_000);
        let task = started(&m, "s1", "task", "digest");
        m.complete_job(
            &task,
            Status::Failed,
            Some("boom"),
            Some(ExitInfo { code: 7, signal: 0 }),
            String::new(),
            3_000,
        );

        let views = m.ended_for_session("s1");
        assert_eq!(views.len(), 2);
        // Oracle: jobs_view.go:67-77 — bash Done backfills exit 0; a recorded
        // exit stands; the tail falls back to the last line it wrote.
        assert_eq!(views[0].status, Status::Done);
        assert_eq!(views[0].ended_at, Some(2_000));
        assert_eq!(views[0].exit_code, Some(0));
        assert_eq!(views[0].tail, "beta");
        assert_eq!(views[1].status, Status::Failed);
        assert_eq!(views[1].exit_code, Some(7));
        // Ended jobs leave the running surface (jobs_view.go:39-42).
        assert!(m.running_for_session("s1").is_empty());
    }

    #[test]
    fn peek_reads_the_tail_without_consuming_it() {
        let m = manager();
        let job = started(&m, "s1", "bash", "seq");
        job.write(b"0123456789", 1_700_000_000_500);

        let peek = m.peek_for_session("s1", "bash-1", 4).expect("known job");
        // Oracle: peek.go:26-38 — last max bytes, bytes is the tail length,
        // truncated says Text is only the last part.
        assert_eq!(peek.text, "6789");
        assert_eq!(peek.bytes, 10);
        assert!(peek.truncated);
        assert_eq!(peek.status, Status::Running);
        // Looking is not reading: a second peek answers identically.
        assert_eq!(m.peek_for_session("s1", "bash-1", 4), Some(peek));
        assert_eq!(m.peek_for_session("s1", "missing", 4), None);
    }

    #[test]
    fn request_cancel_answers_the_three_states() {
        let m = manager();
        assert_eq!(
            m.request_cancel_for_session("s1", "bash-1"),
            CancelOutcome::NotRunning
        );
        let _job = started(&m, "s1", "bash", "sleep 60");
        assert_eq!(
            m.request_cancel_for_session("s1", "bash-1"),
            CancelOutcome::Stopped
        );
        // The tree is still unwinding: listed, and the kill refuses (the
        // second arm of jobs.go:cancelJob).
        assert_eq!(
            m.request_cancel_for_session("s1", "bash-1"),
            CancelOutcome::StopInProgress
        );
    }

    #[test]
    fn processes_project_running_jobs() {
        let m = manager();
        let named = m
            .start(
                "s1",
                "task",
                "digest",
                Presentation {
                    description: "Summarize the crate".into(),
                    detail: String::new(),
                },
                1_700_000_000_000,
            )
            .expect("start validates");
        let bare = started(&m, "s1", "bash", "ls /");

        let procs = m.processes_for_session("s1");
        // Oracle: process_view.go:14-23 — job:<id>, kind job, name the
        // description else the label, state running, started in ms.
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].id, "job:task-1");
        assert_eq!(procs[0].kind, Kind::Job);
        assert_eq!(procs[0].name, "Summarize the crate");
        assert_eq!(procs[0].state, State::Running);
        assert_eq!(procs[0].cause, Cause::None);
        assert!(procs[0].parent.is_empty());
        assert_eq!(procs[0].started_at_ms, 1_700_000_000_000);
        assert_eq!(procs[1].name, "ls /");
        assert_eq!(first_non_blank(["", "b", "c"]), "b");
        // The id verb is the contract's own.
        assert_eq!(process_id(Kind::Job, &named.id), "job:task-1");
        assert_eq!(process_id(Kind::Subagent, &bare.id), "subagent:bash-2");
    }
}
