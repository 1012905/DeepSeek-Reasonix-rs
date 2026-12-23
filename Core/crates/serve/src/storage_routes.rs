//! The storage pane (Go `serve/storage.go`, registered by `registerStorageRoutes`
//! from `hub_settings.go:11`): what this machine keeps on disk, what a move would
//! cost, and starting one.
//!
//! Every number here is the kernel's own: the survey, the preflight and the copy
//! live in `reasonix_config::storage`, and this file only projects them onto the
//! wire. Nothing in it walks a directory or plans a move.

use std::sync::{Mutex, MutexGuard};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use reasonix_config::roots::root_ids;
use reasonix_config::storage::move_journal::Phase;
use reasonix_config::storage::{r#move, move_journal, preflight, survey};
use reasonix_config::{RootEnv, RootId};

use crate::refuse::{self, Reason, refuse_response};
use crate::router::{RouterState, method_not_allowed_response, query_value, write_json};

pub(crate) fn storage_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/storage",
            get(read_storage).fallback(method_not_allowed_response),
        )
        .route(
            "/storage/plan",
            post(plan_storage_move).fallback(method_not_allowed_response),
        )
        .route(
            "/storage/move",
            post(start_storage_move).fallback(method_not_allowed_response),
        )
}

/// One root as the panel reads it (Go `storageRoot`). `err` is the walk's first
/// refusal, a sentence; the flags beside it are what a client branches on.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageRoot {
    id: String,
    dir: String,
    bytes: i64,
    files: i64,
    relocatable: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pinned_by: String,
    #[serde(skip_serializing_if = "is_false")]
    missing: bool,
    #[serde(skip_serializing_if = "is_false")]
    truncated: bool,
    #[serde(skip_serializing_if = "is_false")]
    pending: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    err: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    volume: String,
    #[serde(skip_serializing_if = "is_zero")]
    volume_free: i64,
    #[serde(skip_serializing_if = "is_zero")]
    volume_total: i64,
}

/// A move in flight, or the one that just ended (Go `storageMove`). Polled
/// through `GET /storage` rather than pushed: a move copies gigabytes, and the
/// panel already refreshes while it runs.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageMove {
    root: String,
    to: String,
    phase: String,
    bytes: i64,
    total: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    err: String,
    done: bool,
}

/// One preflight objection (Go `storageRefusal`): the code a client branches on
/// and the sentence a person reads, always together.
#[derive(Serialize)]
struct StorageRefusal {
    code: String,
    detail: String,
}

/// What a move would do, answered before any of it is done (Go `storagePlan`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StoragePlan {
    root: String,
    from: String,
    to: String,
    bytes: i64,
    files: i64,
    need: i64,
    free: i64,
    #[serde(skip_serializing_if = "is_false")]
    adopt: bool,
    #[serde(skip_serializing_if = "is_zero")]
    stays: i64,
    ok: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    refusals: Vec<StorageRefusal>,
}

/// Entries an earlier move stranded in the previous root (Go's inline
/// `leftBehind` object), absent when nothing is there.
#[derive(Serialize)]
struct LeftBehind {
    dir: String,
    names: Vec<String>,
}

/// An unfinished move the kernel found recorded at launch.
#[derive(Serialize)]
struct StoragePending {
    root: String,
    to: String,
    phase: String,
}

/// The `GET /storage` body. Go builds it from a `map[string]any`, whose keys
/// encode sorted, so the order below is the order the shell reads.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageState {
    editable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    left_behind: Option<LeftBehind>,
    #[serde(rename = "move", skip_serializing_if = "Option::is_none")]
    running: Option<StorageMove>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pending: Option<StoragePending>,
    roots: Vec<StorageRoot>,
}

/// The one move this server may be running (Go `moveTracker`). One at a time is
/// not a simplification: two moves could name each other's targets, and the
/// journal records a single operation.
#[derive(Default)]
pub(crate) struct MoveTracker {
    held: Mutex<Tracked>,
}

#[derive(Default)]
struct Tracked {
    running: bool,
    state: Option<StorageMove>,
}

impl MoveTracker {
    fn held(&self) -> MutexGuard<'_, Tracked> {
        self.held
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// What the panel polls. `None` before the first move: Go's empty-phase
    /// sentinel, carried as a type rather than a string compare.
    fn snapshot(&self) -> Option<StorageMove> {
        self.held().state.clone()
    }

    /// Claims the single slot, false when a move already holds it.
    fn begin(&self, state: StorageMove) -> bool {
        let mut held = self.held();
        if held.running {
            return false;
        }
        held.running = true;
        held.state = Some(state);
        true
    }

    fn update(&self, apply: impl FnOnce(&mut StorageMove)) {
        if let Some(state) = self.held().state.as_mut() {
            apply(state);
        }
    }

    fn finish(&self, apply: impl FnOnce(&mut StorageMove)) {
        let mut held = self.held();
        held.running = false;
        if let Some(state) = held.state.as_mut() {
            apply(state);
            state.done = true;
        }
    }
}

/// The walk's own stop flag. Nothing sets it here: Go ties it to the request
/// context, which a detached blocking task outlives by design (HOST-098).
fn cancel() -> survey::Cancel {
    survey::Cancel::new()
}

/// The declared ids, so an undeclared one answers with the list the read side
/// publishes instead of an empty survey.
fn root_names() -> Vec<&'static str> {
    root_ids().iter().map(|id| id.as_str()).collect()
}

async fn read_storage(State(state): State<RouterState>, request: Request) -> Response {
    let editable = state.grants.at(&request).provider_edit;
    let query = request.uri().query().map(str::to_owned);
    // Go refuses the pair rather than answering a layout that was asked for by
    // the name of one root (`storage.go:128-131`).
    let layout = query_value(query.as_deref(), "layout") == "1";
    let only = query_value(query.as_deref(), "root");
    if layout && !only.is_empty() {
        return refuse::bad_value("layout", &["1 (without root)"]);
    }
    if !only.is_empty() && RootId::parse(&only).is_none() {
        return refuse::bad_value("root", &root_names());
    }
    let binding = state.config_binding.clone();
    let read = if layout {
        Read::Layout
    } else if only.is_empty() {
        Read::All
    } else {
        Read::One(only)
    };
    let measured = tokio::task::spawn_blocking(move || measure(&binding, read)).await;
    let Measured {
        roots,
        left_behind,
        pending,
    } = match measured {
        Ok(measured) => measured,
        Err(_) => return failed("the storage roots could not be measured"),
    };
    write_json(&StorageState {
        editable,
        left_behind,
        running: state.moves.snapshot(),
        pending,
        roots,
    })
}

enum Read {
    Layout,
    One(String),
    All,
}

struct Measured {
    roots: Vec<StorageRoot>,
    left_behind: Option<LeftBehind>,
    pending: Option<StoragePending>,
}

/// The whole blocking read, off the request's thread: each walk is bounded by
/// the survey's own budget and a volume probe is an OS call.
fn measure(binding: &RootEnv, read: Read) -> Measured {
    let stop = cancel();
    let roots: Vec<survey::Root> = match read {
        Read::Layout => survey::layout(binding),
        Read::All => survey::survey(binding, &stop),
        Read::One(id) => survey::survey_root(binding, &id, &stop)
            .into_iter()
            .collect(),
    };
    Measured {
        roots: roots.iter().map(project_root).collect(),
        left_behind: survey::left_behind(binding)
            .filter(|left| !left.names.is_empty())
            .map(|left| LeftBehind {
                dir: left.dir.to_string_lossy().into_owned(),
                names: left.names,
            }),
        pending: move_journal::pending_move(binding).map(|journal| StoragePending {
            root: journal.root.as_str().to_owned(),
            to: journal.to.to_string_lossy().into_owned(),
            phase: journal.phase.as_str().to_owned(),
        }),
    }
}

fn project_root(root: &survey::Root) -> StorageRoot {
    let volume = root.volume.as_ref();
    StorageRoot {
        id: root.id.as_str().to_owned(),
        dir: root.dir.to_string_lossy().into_owned(),
        bytes: root.bytes,
        files: root.files,
        relocatable: root.relocatable,
        pinned_by: root.pinned_by.to_owned(),
        missing: root.missing,
        truncated: root.truncated,
        pending: root.pending,
        err: root
            .fault
            .as_ref()
            .map(|fault| match fault {
                survey::SurveyFault::Cancelled => "the wait was given up".to_owned(),
                survey::SurveyFault::Unreachable { kind } => kind.to_string(),
                // A fault this build does not name still says the count fell short.
                _ => "the walk stopped early".to_owned(),
            })
            .unwrap_or_default(),
        volume: volume
            .map(|read| read.path.to_string_lossy().into_owned())
            .unwrap_or_default(),
        volume_free: volume.map_or(0, |read| read.free),
        volume_total: volume.map_or(0, |read| read.total),
    }
}

/// The body Go decodes with `DisallowUnknownFields` (`storage.go:251-265`).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct StorageTarget {
    root: String,
    dir: String,
}

async fn plan_storage_move(State(state): State<RouterState>, request: Request) -> Response {
    let (root, dir) = match target(request).await {
        Ok(target) => target,
        Err(refusal) => return refusal,
    };
    let binding = state.config_binding;
    let planned =
        tokio::task::spawn_blocking(move || preflight::plan_move(&binding, root, &dir, &cancel()))
            .await;
    match planned {
        Ok(plan) => write_json(&plan_payload(&plan)),
        Err(_) => failed("the move could not be planned"),
    }
}

async fn start_storage_move(State(state): State<RouterState>, request: Request) -> Response {
    // The grant gate (`host_grants::GRANT_ROUTES`) has already refused a host
    // that never opened moving, ahead of any read of the body, as Go's handler
    // ordering does.
    let (root, dir) = match target(request).await {
        Ok(target) => target,
        Err(refusal) => return refusal,
    };
    let probe = state.config_binding.clone();
    let binding = state.config_binding;
    let planned =
        tokio::task::spawn_blocking(move || preflight::plan_move(&probe, root, &dir, &cancel()))
            .await;
    let plan = match planned {
        Ok(plan) => plan,
        Err(_) => return failed("the move could not be planned"),
    };
    // A refused plan is the answer, not a failure: the panel shows the cost and
    // every objection it carries (`storage.go:199-202`).
    if !plan.ok() {
        return write_json(&plan_payload(&plan));
    }
    let payload = plan_payload(&plan);
    let opening = StorageMove {
        root: plan.root.as_str().to_owned(),
        to: plan.to.to_string_lossy().into_owned(),
        phase: opening_phase(&plan).to_owned(),
        bytes: 0,
        total: plan.bytes,
        detail: String::new(),
        err: String::new(),
        done: false,
    };
    if !state.moves.begin(opening) {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(refuse::STORAGE_MOVE_RUNNING, "a move is already running"),
        );
    }
    // Detached from the request, as Go's goroutine is: the copy outlives the
    // client that asked for it, and an abandoned copy is resumable where a
    // half-cancelled one is a surprise.
    let tracker = state.moves.clone();
    let running = tokio::task::spawn_blocking(move || {
        let outcome = r#move::move_root(&binding, &plan, &cancel(), &mut |progress| {
            tracker.update(|state| apply_progress(state, progress));
        });
        tracker.finish(|state| match outcome {
            Err(error) => state.err = error.to_string(),
            Ok(()) => state.phase = Phase::Done.as_str().to_owned(),
        });
    })
    .await;
    if running.is_err() {
        state.moves.finish(|state| {
            state.err = "the move stopped before it reported".to_owned();
        });
    }
    write_json(&payload)
}

/// What the tracker starts on, so a polling panel is never told a pointer change
/// is a copy (`storage.go:232-237`).
fn opening_phase(plan: &preflight::Plan) -> &'static str {
    if plan.adopt {
        Phase::Adopting
    } else {
        Phase::Copying
    }
    .as_str()
}

/// What a polling panel is told next about the move in flight (Go's update
/// closure, `storage.go:212-217`): an empty detail keeps the sentence already
/// reported rather than blanking it.
fn apply_progress(state: &mut StorageMove, progress: &r#move::Progress) {
    state.phase = progress.phase.as_str().to_owned();
    state.bytes = progress.bytes;
    state.total = progress.total;
    if !progress.detail.is_empty() {
        state.detail = progress.detail.clone();
    }
}

fn plan_payload(plan: &preflight::Plan) -> StoragePlan {
    StoragePlan {
        root: plan.root.as_str().to_owned(),
        from: plan.from.to_string_lossy().into_owned(),
        to: plan.to.to_string_lossy().into_owned(),
        bytes: plan.bytes,
        files: plan.files,
        need: plan.need,
        free: plan.free,
        adopt: plan.adopt,
        stays: plan.stays,
        ok: plan.ok(),
        refusals: plan
            .refusals
            .iter()
            .map(|refusal| StorageRefusal {
                code: refusal.code.as_str().to_owned(),
                detail: refusal.detail.clone(),
            })
            .collect(),
    }
}

/// The shared decode: an unreadable body is Go's `badBody`, a blank root its
/// `missingField`, and an id the root table does not declare the same
/// `bad_value` the read side answers for it.
#[allow(clippy::result_large_err)] // the refusal is a response, not a boxed error
async fn target(request: Request) -> Result<(RootId, String), Response> {
    let body = match refuse::decode_body::<StorageTarget>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return Err(refuse::bad_body()),
    };
    let raw = body.root.trim();
    if raw.is_empty() {
        return Err(refuse::missing_field("root"));
    }
    let Some(root) = RootId::parse(raw) else {
        return Err(refuse::bad_value("root", &root_names()));
    };
    Ok((root, body.dir.trim().to_owned()))
}

fn failed(message: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(refuse::INTERNAL_FAILED, message),
    )
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn plan(adopt: bool) -> preflight::Plan {
        preflight::Plan {
            root: RootId::State,
            from: PathBuf::from("/old"),
            to: PathBuf::from("/new"),
            bytes: 4096,
            files: 2,
            need: 4096,
            free: 1 << 30,
            adopt,
            stays: 0,
            refusals: Vec::new(),
        }
    }

    /// An adopt is the pointer alone, so the tracker must never open on a copy.
    #[test]
    fn an_adopting_plan_opens_on_the_adopting_phase() {
        assert_eq!(opening_phase(&plan(true)), "adopting");
        assert_eq!(opening_phase(&plan(false)), "copying");
    }

    /// Go's `snapshot` reports nothing until a move has begun, and its slot is
    /// free again once the move is done.
    #[test]
    fn the_tracker_holds_one_move_at_a_time() {
        let tracker = MoveTracker::default();
        assert!(tracker.snapshot().is_none());
        let opening = StorageMove {
            root: "state".to_owned(),
            to: "/new".to_owned(),
            phase: Phase::Copying.as_str().to_owned(),
            bytes: 0,
            total: 10,
            detail: String::new(),
            err: String::new(),
            done: false,
        };
        assert!(tracker.begin(opening.clone()));
        assert!(!tracker.begin(opening.clone()), "a second move is refused");
        tracker.update(|state| state.bytes = 4);
        tracker.update(|state| state.detail = "/new".to_owned());
        tracker.finish(|state| state.phase = Phase::Done.as_str().to_owned());
        let done = tracker.snapshot().expect("a finished move is reportable");
        assert_eq!(done.phase, "done");
        assert_eq!((done.bytes, done.total, done.done), (4, 10, true));
        assert!(tracker.begin(opening), "the slot frees once the move ends");
    }

    /// `detail` only travels when the copy has something to say: a progress
    /// frame with an empty one leaves the earlier sentence standing.
    #[test]
    fn an_empty_progress_detail_leaves_the_reported_one_standing() {
        let mut state = StorageMove {
            root: "state".to_owned(),
            to: "/new".to_owned(),
            phase: Phase::Copying.as_str().to_owned(),
            bytes: 0,
            total: 0,
            detail: "3 of 9 files".to_owned(),
            err: String::new(),
            done: false,
        };
        apply_progress(
            &mut state,
            &r#move::Progress {
                phase: Phase::Verifying,
                bytes: 9,
                total: 9,
                files: 9,
                detail: String::new(),
            },
        );
        assert_eq!(state.phase, "verifying");
        assert_eq!((state.bytes, state.total), (9, 9));
        assert_eq!(state.detail, "3 of 9 files");
        apply_progress(
            &mut state,
            &r#move::Progress {
                detail: "4 of 9 files".to_owned(),
                ..Default::default()
            },
        );
        assert_eq!(state.detail, "4 of 9 files");
    }
}
