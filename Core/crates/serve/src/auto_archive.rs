//! The idle-archiving pane (Go `serve/auto_archive_settings.go`, answered by
//! `control.AutoArchiveSettings` / `SaveAutoArchiveSettings` at
//! `session/control/auto_archive.go:20-42`): read the user's `[auto_archive]`
//! section, write it back, and run one sweep when it was turned on.
//!
//! Only the user file is read and written, because a project file cannot set
//! this (`load_project.go` holds it out of the project layer); the pane names
//! the file it answered so the repair advice has a target.
//!
//! The sweep machine is the hub's (`reasonix-session`), and this route is its
//! first production caller. It runs off the request, so a response never
//! waits on a directory walk, and a pass that moved something announces the
//! tree change the way the tree writes do.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};

use reasonix_config::auto_archive::DEFAULT_AUTO_ARCHIVE_DAYS;
use reasonix_config::{Config, MutatorError, SaveError};
use reasonix_session::hub::Hub;

use crate::refuse::{self, Reason, read_lenient_bounded, refuse_response, save_refusal};
use crate::router::{RouterState, write_json};

/// Go's own cap on this body (`http.MaxBytesReader(w, r.Body, 4<<10)`).
const BODY_LIMIT: usize = 4 << 10;

/// The pane's answer (Go `control.AutoArchiveSettings`): the switch, the
/// resolved period, the built-in it falls back to, and the file both came from.
/// All four keys always ride: the shell's mirror declares all four, and a
/// field the frontend reads that nothing sends is a parity failure.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoArchiveSettings {
    enabled: bool,
    days: i64,
    default_days: i64,
    path: String,
}

/// What the window sends. Go decodes the whole settings struct and uses two
/// of its fields; `defaultDays` and `path` are the kernel's to report, so an
/// unknown field here is the same nothing it is there.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct AutoArchiveBody {
    enabled: bool,
    days: i64,
}

/// Why a write did not land. The variant is what the mapper branches on; the
/// producer's sentence rides with it for the log and `params.detail`.
#[derive(Debug)]
enum AutoArchiveRefusal {
    /// The idle period the section does not accept
    /// (`ErrAutoArchiveOutOfRange`).
    OutOfRange(String),
    /// Any other mutator identity, which is Go's `else` arm at
    /// `auto_archive_settings.go:52`: not the user's value being wrong.
    Rejected(String),
    /// The file refused the save.
    Write(SaveError),
}

/// The pane's two verbs (Go `registerAutoArchiveRoutes`, on the kernel mux).
pub(crate) fn auto_archive_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/auto-archive",
            get(read_settings)
                .post(save_settings)
                .fallback(wrong_method),
        )
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `autoArchiveSettings`: a read of the user file alone, so the pane works
/// with no runtime open.
async fn read_settings(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&settings_at(path))
}

/// The body Go builds at `auto_archive.go:20-29`: `days` is the resolved
/// period, never the raw field, so a zero in the file reads as thirty.
fn settings_at(path: &Path) -> AutoArchiveSettings {
    settings_view(&Config::load_for_edit(path), path)
}

fn settings_view(config: &Config, path: &Path) -> AutoArchiveSettings {
    AutoArchiveSettings {
        enabled: config.auto_archive.enabled,
        days: config.auto_archive_days(),
        default_days: DEFAULT_AUTO_ARCHIVE_DAYS,
        path: path.to_string_lossy().into_owned(),
    }
}

/// Go `saveAutoArchiveSettings`. No rebuild: the sweep reads the file on each
/// pass. Turning the setting on also runs one pass, off the request.
async fn save_settings(State(state): State<RouterState>, request: Request) -> Response {
    let body: AutoArchiveBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let (saved, idle) = {
        let _guard = state.appearance.write_lock();
        let mut config = Config::load_for_edit(path);
        if let Err(refusal) = store_section(&mut config, body.enabled, body.days) {
            return refuse_for(refusal);
        }
        if let Err(error) = config.save_to_in(binding, path) {
            return refuse_for(AutoArchiveRefusal::Write(error));
        }
        // Go answers a fresh read of the file, and the sweep runs against that
        // same settled value rather than the number the request spelled.
        let settled = Config::load_for_edit(path);
        (settings_view(&settled, path), settled.auto_archive_after())
    };
    if body.enabled {
        spawn_sweep(&state.hub, idle, state.on_tree_changed.clone());
    }
    write_json(&saved)
}

/// `SetAutoArchive` (`auto_archive.go:46-52`): zero days keeps the default, so
/// a blank field cannot archive everything.
fn store_section(
    config: &mut Config,
    enabled: bool,
    days: i64,
) -> Result<(), AutoArchiveRefusal> {
    config.set_auto_archive(enabled, days).map_err(|error| {
        match error {
            MutatorError::AutoArchiveOutOfRange { .. } => {
                AutoArchiveRefusal::OutOfRange(error.to_string())
            }
            other => AutoArchiveRefusal::Rejected(other.to_string()),
        }
    })
}

/// One mapper, one code each (Go `saveFailed`'s status argument): the range is
/// the user's value and answers 400, everything else says the write failed.
fn refuse_for(refusal: AutoArchiveRefusal) -> Response {
    match refusal {
        AutoArchiveRefusal::OutOfRange(detail) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::with_detail(refuse::AUTO_ARCHIVE_OUT_OF_RANGE, detail),
        ),
        AutoArchiveRefusal::Rejected(detail) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(refuse::AUTO_ARCHIVE_SAVE_FAILED, detail),
        ),
        // A source that does not parse is its own conflict, and a save with no
        // resolved path is not a disk refusing: `save_refusal` says which.
        AutoArchiveRefusal::Write(error) => save_refusal(refuse::AUTO_ARCHIVE_SAVE_FAILED, &error),
    }
}

/// The tree-change callback a host pins, shared with the tree-write middleware.
type TreeChange = Option<Arc<dyn Fn() + Send + Sync>>;

/// Runs one idle sweep off the request, announcing the tree change when it
/// moved something (Go `sweepInactiveSessions`, `auto_archive_settings.go:19-28`).
fn spawn_sweep(hub: &Arc<Hub>, idle: Duration, announce: TreeChange) {
    let hub = hub.clone();
    tokio::spawn(async move {
        let sweep = tokio::task::spawn_blocking(move || hub.archive_inactive_sessions(idle));
        let archived = match sweep.await {
            Ok(archived) => archived,
            Err(error) => {
                tracing::warn!(%error, "serve: idle archive sweep failed");
                return;
            }
        };
        if archived > 0 {
            if let Some(announce) = announce.as_ref() {
                announce();
            }
        }
    });
}

#[cfg(test)]
#[path = "auto_archive_tests.rs"]
mod tests;
