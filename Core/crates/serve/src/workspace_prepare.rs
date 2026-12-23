//! Preparing an isolated workspace out of band (`POST /workspace/prepare`,
//! `GET /workspace/prepare/{operation}`, `POST /workspace/prepare/{operation}/cancel`,
//! Go `workspace_prepare.go` over `control/workspace_preparation.go`).
//!
//! The trio exists because a worktree checkout outruns a request. One operation
//! carries the branch choice, its own status, and the commit boundary: a
//! preparation that reaches `ready` has repointed the runtime and cannot be
//! rolled back, and one cancelled before that lock is taken never publishes.
//! Every other outcome removes what it made.
//!
//! Go keys the registry, its window, and the bind lock on one `Server`. This
//! kernel serves many runtimes from one hub, so the state is per pane, keyed by
//! runtime id, and retired with the pane — the shape `terminals::PaneTerminals`
//! gives a pane's shells. A pane with no runtime answers Go's closed-registry
//! refusal, and a pane that closes cancels what it was preparing.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use reasonix_config::RootEnv;
use reasonix_platform::worktree::{CreateError, Progress, WorktreeError};
use reasonix_session::controller::Controller;
use reasonix_session::hub::Hub;
use reasonix_session::model::RuntimeId;
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use crate::host_grants::HostGrants;
use crate::refuse::{self, Reason};
use crate::router::write_json;
use crate::workspace_list::WorkspaceListContext;
use crate::workspace_source::{WorktreeSelection, active_runtime_work, empty_conversation};
use crate::workspace_switch::{self, Stop, SwitchContext, SwitchFailure, managed_root, repo_for};

/// Go's FIFO bound: the newest 32 attempts stay reconcilable.
const PREPARATION_LIMIT: usize = 32;
/// Go's `context.WithTimeout(WithoutCancel(r.Context()), 10*time.Minute)`.
const OPERATION_WINDOW: Duration = Duration::from_secs(10 * 60);
/// Go's cleanup arm's own minute, bounded under `WithoutCancel`.
const CLEANUP_WINDOW: Duration = Duration::from_secs(60);

/// The phases that end an operation, so nothing later rewrites them (Go
/// `preparationTerminal`).
const TERMINAL_PHASES: &[&str] = &["ready", "failed", "cancelled", "cleanup_failed"];
/// The phases the start route treats as settled enough to allow another
/// attempt. Go's busy scan names three, not four: a `cleanup_failed` operation
/// still holds a directory on disk, so reconciling it comes before starting over.
const SETTLED_PHASES: &[&str] = &["ready", "failed", "cancelled"];

/// One pane's worktree state: the lock a switch and a preparation serialize on,
/// and the operations that pane has started.
pub(crate) struct Worktrees {
    panes: Mutex<HashMap<String, Arc<PaneWorktrees>>>,
}

impl Default for Worktrees {
    fn default() -> Self {
        Self {
            panes: Mutex::new(HashMap::new()),
        }
    }
}

/// Go `Server.bindMu` and `Server.preparations`, per pane.
pub(crate) struct PaneWorktrees {
    /// Held across a switch and across a preparation's whole run, so one pane
    /// never builds two replacement runtimes or rolls back one it published.
    pub(crate) bind: Mutex<()>,
    entries: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    items: HashMap<String, Entry>,
    order: Vec<String>,
}

#[derive(Clone)]
struct Entry {
    selection: WorktreeSelection,
    op: Arc<Preparation>,
}

impl Worktrees {
    /// The pane's state, built on first touch like the pane's terminals: a pane
    /// that never isolates holds nothing.
    pub(crate) fn pane(&self, runtime: &str) -> Arc<PaneWorktrees> {
        let mut panes = self.panes.lock().unwrap_or_else(|err| err.into_inner());
        Arc::clone(
            panes
                .entry(runtime.to_owned())
                .or_insert_with(|| Arc::new(PaneWorktrees::new())),
        )
    }

    /// Go `hub_close.go:28` (`preparations.close()`): a runtime that goes away
    /// cancels the preparations it was running, and the registry leaves with it,
    /// so no later request can address an outcome nobody can publish.
    pub(crate) fn close_pane(&self, runtime: &str) {
        let pane = self
            .panes
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(runtime);
        if let Some(pane) = pane {
            for entry in pane.snapshot() {
                entry.op.cancel();
            }
        }
    }
}

impl PaneWorktrees {
    fn new() -> Self {
        Self {
            bind: Mutex::new(()),
            entries: Mutex::new(Registry::default()),
        }
    }

    /// The operations this pane started, oldest first.
    fn snapshot(&self) -> Vec<Entry> {
        let entries = self.entries.lock().unwrap_or_else(|err| err.into_inner());
        entries
            .order
            .iter()
            .filter_map(|id| entries.items.get(id))
            .cloned()
            .collect()
    }
}

/// One preparation: its wire status, the window it runs inside, and whether a
/// cancel has been observed. Every transition takes this one lock, which is
/// what makes a cancel either stop the publication or lose to it (Go
/// `WorkspacePreparation`).
pub(crate) struct Preparation {
    state: Mutex<PreparationState>,
}

struct PreparationState {
    status: WorktreePreparation,
    deadline: Instant,
    cancelled: bool,
}

/// The status one operation answers with (Go `WorkspacePreparationStatus`, the
/// shell's `WorktreePreparation`). `code` and `detail` say why a non-ready
/// outcome happened, which is what tells a pane whether retrying is safe.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorktreePreparation {
    id: String,
    phase: String,
    source_root: String,
    r#ref: String,
    started_at: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    workspace_root: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
}

/// What `Finish` asks an error, in Go by three `errors.Is` calls against the
/// cause and one against the operation's context. The answers are fields here
/// because this kernel's worktree machine reports a stopped deadline as git's own
/// sentence, and re-deriving a class from that prose is the thing the identity
/// rules forbid.
pub(crate) struct Cause {
    detail: String,
    cancelled: bool,
    expired: bool,
    source_missing: bool,
}

impl Cause {
    fn sentence(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
            cancelled: false,
            expired: false,
            source_missing: false,
        }
    }

    fn stopped(stop: Stop) -> Self {
        Self {
            detail: stop.sentence().to_owned(),
            cancelled: matches!(stop, Stop::Cancelled),
            expired: matches!(stop, Stop::Expired),
            source_missing: false,
        }
    }

    fn machine(error: &WorktreeError) -> Self {
        Self {
            detail: error.to_string(),
            cancelled: false,
            expired: false,
            source_missing: names_source_unknown(error),
        }
    }

    /// Go `errors.Join(err, fmt.Errorf("worktree cleanup: %w", cleanupErr))`:
    /// the two sentences, and the joined error keeps asking true of whatever the
    /// first member was.
    fn cleanup(mut self, error: &WorktreeError) -> Self {
        let joined = format!("worktree cleanup: {error}");
        self.detail = if self.detail.is_empty() {
            joined
        } else {
            format!("{}\n{joined}", self.detail)
        };
        self
    }
}

fn names_source_unknown(error: &WorktreeError) -> bool {
    match error {
        WorktreeError::SourceUnknown(_) => true,
        WorktreeError::WithRollback { cause, .. } => names_source_unknown(cause),
        _ => false,
    }
}

impl Preparation {
    fn new(id: &str, source_root: &str, ref_: &str) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(PreparationState {
                status: WorktreePreparation {
                    id: id.to_owned(),
                    phase: "validating".to_owned(),
                    source_root: source_root.to_owned(),
                    r#ref: ref_.to_owned(),
                    started_at: chrono::Utc::now().timestamp_millis(),
                    branch: String::new(),
                    workspace_root: String::new(),
                    code: String::new(),
                    detail: String::new(),
                },
                deadline: Instant::now() + OPERATION_WINDOW,
                cancelled: false,
            }),
        })
    }

    fn status(&self) -> WorktreePreparation {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .status
            .clone()
    }

    fn phase(&self) -> String {
        self.status().phase
    }

    /// The instant the operation's window closes, which is the deadline the
    /// worktree machine is told to bound its own git calls by.
    fn deadline(&self) -> Instant {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .deadline
    }

    /// Go's `ctx.Err()` on the operation's own context: a cancel first, then the
    /// window, because which one arrived decides what a retry may assume.
    fn stopped(&self) -> Option<Stop> {
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        stopped(&state)
    }

    /// Go `Update`: a terminal phase is never rewritten; once the operation is
    /// stopped the phase freezes where the stop left it while the branch and
    /// folder the machine found still land.
    fn update(&self, progress: &Progress) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if is_terminal(&state.status.phase) {
            return;
        }
        if stopped(&state).is_none() {
            state.status.phase = progress.phase.clone();
        }
        if !progress.branch.is_empty() {
            state.status.branch = progress.branch.clone();
        }
        if !progress.workspace_root.is_empty() {
            state.status.workspace_root = progress.workspace_root.clone();
        }
    }

    /// Go `Cancel`: a terminal operation has already answered; anything else moves
    /// to `cancelling`, which is what a reader sees while the cleanup runs.
    fn cancel(&self) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if !is_terminal(&state.status.phase) {
            state.status.phase = "cancelling".to_owned();
            state.cancelled = true;
        }
    }

    /// Go `Publish`: the commit boundary. A cancellation that loses this lock
    /// observes `ready`; one that wins prevents the runtime swap.
    fn publish(
        &self,
        publish: impl FnOnce() -> Result<(), SwitchFailure>,
    ) -> Result<(), SwitchFailure> {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(stop) = stopped(&state) {
            return Err(SwitchFailure::Stopped(stop));
        }
        let outcome = publish();
        if outcome.is_ok() {
            state.status.phase = "ready".to_owned();
        }
        outcome
    }

    /// Go `Finish`: the outcome, in the order the next action differs. A cleanup
    /// that failed outranks everything because a directory is still on disk;
    /// then the cancel; then the window; then the machine's own classes.
    fn finish(&self, cause: Option<Cause>, cleanup_failed: bool) {
        let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        if is_terminal(&state.status.phase) {
            return;
        }
        let stop = stopped(&state);
        let cancelled =
            stop == Some(Stop::Cancelled) || cause.as_ref().is_some_and(|c| c.cancelled);
        let expired = stop == Some(Stop::Expired) || cause.as_ref().is_some_and(|c| c.expired);
        let source_missing = cause.as_ref().is_some_and(|c| c.source_missing);
        let (phase, code) = if cleanup_failed {
            ("cleanup_failed", refuse::WORKTREE_CLEANUP_FAILED)
        } else if cancelled {
            ("cancelled", refuse::WORKTREE_CANCELLED)
        } else if expired {
            ("failed", refuse::WORKTREE_TIMEOUT)
        } else if source_missing {
            ("failed", refuse::WORKTREE_SOURCE_MISSING)
        } else {
            ("failed", refuse::WORKTREE_FAILED)
        };
        state.status.phase = phase.to_owned();
        state.status.code = code.to_owned();
        if let Some(cause) = cause {
            state.status.detail = cause.detail;
        }
    }
}

fn stopped(state: &PreparationState) -> Option<Stop> {
    if state.cancelled {
        Some(Stop::Cancelled)
    } else if Instant::now() >= state.deadline {
        Some(Stop::Expired)
    } else {
        None
    }
}

/// Go `switchWorkspaceCommit`'s `commit func(func() error) error` parameter: the
/// request path runs the publish block as-is, a preparation runs it inside its own
/// lock, which is where a cancel either stops the swap or loses to it.
pub(crate) enum PublishGate {
    Direct,
    Preparation(Arc<Preparation>),
}

impl PublishGate {
    pub(crate) fn run(
        &self,
        publish: impl FnOnce() -> Result<(), SwitchFailure>,
    ) -> Result<(), SwitchFailure> {
        match self {
            PublishGate::Direct => publish(),
            PublishGate::Preparation(op) => op.publish(publish),
        }
    }
}

fn is_terminal(phase: &str) -> bool {
    TERMINAL_PHASES.contains(&phase)
}

/// What the trio's routes look at: the pane they serve and the roots its
/// preparation resolves through.
#[derive(Clone)]
pub(crate) struct PrepareTarget {
    pub(crate) hub: Arc<Hub>,
    pub(crate) runtime: String,
    pub(crate) grants: HostGrants,
    pub(crate) binding: RootEnv,
    pub(crate) workspaces: WorkspaceListContext,
    pub(crate) worktrees: Arc<Worktrees>,
}

/// Go registers the read on `GET /workspace/prepare/{id}` and the cancel on
/// `POST /workspace/prepare/{id}/cancel` against one handler that branches on the
/// method; the two mounts decide it, so each names its verb and both share the
/// reconcile path. The segment is `{operation}` because the pane dispatch keeps
/// the runtime's own `{id}` in the matched-parameter map.
pub(crate) fn prepare_routes(target: PrepareTarget) -> Router {
    Router::new()
        .route("/workspace/prepare", post(start).fallback(wrong_method))
        .route(
            "/workspace/prepare/{operation}",
            get(read_one).fallback(wrong_method),
        )
        .route(
            "/workspace/prepare/{operation}/cancel",
            post(cancel_one).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct PrepareBody {
    id: String,
    selection: WorktreeSelection,
}

#[derive(Debug, Deserialize)]
struct PreparePath {
    operation: String,
}

async fn start(State(target): State<PrepareTarget>, request: Request) -> Response {
    if let Err(response) = authorized(&target, &request) {
        return response;
    }
    let body: PrepareBody = match refuse::read_lenient(request).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.id.is_empty()
        || body.id.len() > 80
        || body.id.contains(['/', '\\', '\0', '\r', '\n'])
        || body.selection.r#ref.is_empty()
        || body.selection.source_root.is_empty()
    {
        return request_invalid("an operation id and source selection are required");
    }
    let pane = target.worktrees.pane(&target.runtime);
    let replay = {
        let mut registry = pane.entries.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(old) = registry.items.get(&body.id) {
            // The same id under the same selection is a read of the same attempt,
            // never a second one; under a different selection it is a client that
            // lost the first answer and is guessing at an id.
            if old.selection != body.selection {
                return request_conflict("operation id belongs to another selection");
            }
            return write_json(&old.op.status());
        }
        if !runtime_open(&target.hub, &target.runtime) {
            return closed();
        }
        let busy = registry.items.values().any(|entry| {
            let phase = entry.op.phase();
            !SETTLED_PHASES.contains(&phase.as_str())
        });
        if busy {
            return preparation_busy();
        }
        while registry.order.len() >= PREPARATION_LIMIT {
            let oldest = registry.order.remove(0);
            registry.items.remove(&oldest);
        }
        let op = Preparation::new(&body.id, &body.selection.source_root, &body.selection.r#ref);
        registry.items.insert(
            body.id.clone(),
            Entry {
                selection: body.selection.clone(),
                op: Arc::clone(&op),
            },
        );
        registry.order.push(body.id.clone());
        // Go reads the controller it is preparing *from* under the registry lock
        // and the run holds that handle as its source: any change to it by the
        // time the checkout finishes is the staleness the guard reports.
        let previous = target
            .hub
            .turn_controller(RuntimeId(target.runtime.clone()));
        (op, previous)
    };
    let (op, previous) = replay;
    spawn_run(RunTask {
        pane,
        op: Arc::clone(&op),
        hub: Arc::clone(&target.hub),
        runtime: target.runtime.clone(),
        binding: target.binding.clone(),
        workspaces: target.workspaces.clone(),
        previous,
        selection: body.selection,
    });
    write_json(&op.status())
}

async fn read_one(
    State(target): State<PrepareTarget>,
    Path(path): Path<PreparePath>,
    request: Request,
) -> Response {
    reconcile(&target, &path.operation, &request, false)
}

async fn cancel_one(
    State(target): State<PrepareTarget>,
    Path(path): Path<PreparePath>,
    request: Request,
) -> Response {
    reconcile(&target, &path.operation, &request, true)
}

/// Go `readWorkspacePreparation`, shared by the read and the cancel: the answer
/// is the operation's status either way, and the cancel only asks it to stop.
fn reconcile(target: &PrepareTarget, id: &str, request: &Request, cancel: bool) -> Response {
    if let Err(response) = authorized(target, request) {
        return response;
    }
    let entry = target
        .worktrees
        .pane(&target.runtime)
        .entries
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .items
        .get(id)
        .cloned();
    let Some(entry) = entry else {
        // Go's wording is an instruction to the caller and it is the contract: an
        // unknown id is never answered by quietly starting over.
        return refuse::refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(
                refuse::WORKTREE_OPERATION_UNKNOWN,
                "the operation cannot be reconciled; do not create a replacement automatically",
            ),
        );
    };
    if cancel {
        entry.op.cancel();
    }
    write_json(&entry.op.status())
}

/// Go's `workspacePreparationAllowed`: the same grant the switch needs, read at
/// the same place — inside the handler, so a pane that may not switch is still
/// allowed to read the sources it is offered.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
fn authorized(target: &PrepareTarget, request: &Request) -> Result<(), Response> {
    if target.grants.at(request).workspace_switch {
        return Ok(());
    }
    Err(refuse::refuse_response(
        StatusCode::FORBIDDEN,
        &Reason::new(
            refuse::WORKSPACE_CHANGING_DISABLED,
            "this server may not change its workspace",
        ),
    ))
}

fn runtime_open(hub: &Hub, id: &str) -> bool {
    hub.runtimes().iter().any(|runtime| runtime.id == id)
}

/// What one background run needs: the operation's status, the source controller
/// it was registered against, and the pane whose lock it serializes on.
struct RunTask {
    pane: Arc<PaneWorktrees>,
    op: Arc<Preparation>,
    hub: Arc<Hub>,
    runtime: String,
    binding: RootEnv,
    workspaces: WorkspaceListContext,
    previous: Option<Arc<TurnController>>,
    selection: WorktreeSelection,
}

fn spawn_run(task: RunTask) {
    let watched = Arc::clone(&task.op);
    let launched = tokio::task::spawn_blocking(move || run(task));
    // A run that dies with a panic would otherwise leave the operation reading
    // `validating` forever; Go's goroutine panic takes the process down instead.
    tokio::spawn(async move {
        if let Err(err) = launched.await {
            tracing::warn!("serve: worktree preparation run ended: {err}");
            watched.finish(Some(Cause::sentence("the preparation run stopped")), false);
        }
    });
}

/// Go `runWorkspacePreparation`: the checkout, the carry, the binding, and the
/// cleanup of anything that did not publish — all under the pane's bind lock.
fn run(task: RunTask) {
    let _bind = task.pane.bind.lock().unwrap_or_else(|err| err.into_inner());
    if let Some(stop) = task.op.stopped() {
        task.op.finish(Some(Cause::stopped(stop)), false);
        return;
    }
    let current = task.hub.turn_controller(RuntimeId(task.runtime.clone()));
    let same = match (&current, &task.previous) {
        (Some(current), Some(previous)) => Arc::ptr_eq(current, previous),
        (None, None) => true,
        _ => false,
    };
    let stale = !same
        || task
            .previous
            .as_ref()
            .map(|ctrl| ctrl.workspace_root())
            .unwrap_or_default()
            != task.selection.source_root
        || !empty_conversation(task.previous.as_ref())
        || active_runtime_work(task.previous.as_ref());
    if stale {
        task.op.finish(
            Some(Cause::sentence(
                "the source workspace or session has changed",
            )),
            false,
        );
        return;
    }
    let managed = managed_root(&task.binding);
    let source = task
        .previous
        .as_ref()
        .map(|ctrl| ctrl.workspace_root())
        .unwrap_or_default();
    let repo = repo_for(task.previous.as_ref(), &source);
    let reporter = {
        let op = Arc::clone(&task.op);
        move |progress: Progress| op.update(&progress)
    };
    let deadline = task.op.deadline();
    let (result, mut cause) = match reasonix_platform::worktree::create_from_progress(
        &repo,
        &managed,
        &task.selection.r#ref,
        Some(&reporter),
        Some(deadline),
    ) {
        Ok(result) => (result, None),
        Err(CreateError { cause, partial }) => (
            partial.map(|partial| *partial).unwrap_or_default(),
            Some(Cause::machine(&cause)),
        ),
    };
    if cause.is_none() {
        // Go carries the selection's draft attachments here; this kernel has no
        // draft-attachment store, so the phase is reported and nothing moves
        // (the same divergence `workspace_switch` records for the request path).
        task.op.update(&Progress {
            phase: "copying_attachments".to_owned(),
            branch: result.branch.clone(),
            workspace_root: result.workspace_root.clone(),
        });
    }
    if cause.is_none() {
        task.op.update(&Progress {
            phase: "binding".to_owned(),
            branch: String::new(),
            workspace_root: String::new(),
        });
        let context = SwitchContext {
            hub: Arc::clone(&task.hub),
            runtime: task.runtime.clone(),
            workspaces: task.workspaces.clone(),
        };
        let gate = PublishGate::Preparation(Arc::clone(&task.op));
        if let Err(err) = workspace_switch::commit(&context, &result.workspace_root, &gate) {
            cause = Some(match err {
                SwitchFailure::Stopped(stop) => Cause::stopped(stop),
                other => Cause::sentence(other.detail()),
            });
        }
    }
    let mut cleanup_failed = false;
    if task.op.phase() != "ready" && !result.worktree_root.is_empty() {
        task.op.update(&Progress {
            phase: "cleaning".to_owned(),
            branch: String::new(),
            workspace_root: String::new(),
        });
        if let Err(error) = reasonix_platform::worktree::discard_unpublished(
            &repo,
            &managed,
            &result,
            Some(Instant::now() + CLEANUP_WINDOW),
        ) {
            cleanup_failed = true;
            cause = Some(match cause {
                Some(cause) => cause.cleanup(&error),
                None => Cause::sentence(format!("worktree cleanup: {error}")),
            });
        }
    }
    task.op.finish(cause, cleanup_failed);
}

fn request_invalid(detail: &str) -> Response {
    refuse::refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::WORKTREE_REQUEST_INVALID, detail),
    )
}

fn request_conflict(detail: &str) -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(refuse::WORKTREE_REQUEST_INVALID, detail),
    )
}

fn preparation_busy() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::WORKTREE_BUSY,
            "reconcile the existing preparation before starting another",
        ),
    )
}

/// Go's closed-registry arm: the runtime this preparation addressed is gone, so
/// its outcome can no longer be published anywhere.
fn closed() -> Response {
    refuse::refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(refuse::WORKTREE_STALE, "the runtime has closed"),
    )
}

#[cfg(test)]
#[path = "workspace_prepare_tests.rs"]
mod tests;
