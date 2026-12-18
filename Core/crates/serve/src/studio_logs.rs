//! Studio logs (Go `internal/frontend/serve/studio_logs.go`): where this
//! install keeps its logs and which crash files are waiting there. The shell
//! owns the location and states it at launch, so the answer has one source for
//! the settings page and for a person asked where to look. A kernel with no
//! window around it has no such place to name, which is a refusal by name and
//! not an empty list.

use std::path::Path;
use std::time::SystemTime;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

use reasonix_platform::fatallog::{self, FatalLogInfo};
use reasonix_platform::studio_logs::studio_logs_dir_of_crash;

use crate::refuse::{Reason, refuse_response};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// Go `codeNoLogs`, the code the window maps to its own sentence.
const CODE_NO_LOGS: &str = "studio.no_logs";

/// One crash file on the wire (port/version.ts `StudioCrash`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StudioCrash {
    name: String,
    /// When the file was last written, as an RFC 3339 instant.
    at: String,
    bytes: u64,
}

/// The logs answer (port/version.ts `StudioLogs`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StudioLogs {
    dir: String,
    crash_dir: String,
    crashes: Vec<StudioCrash>,
    /// More crash files exist than are listed.
    truncated: bool,
}

pub(crate) fn studio_logs_routes() -> Router<RouterState> {
    Router::new().route(
        "/studio/logs",
        get(read_studio_logs).fallback(method_not_allowed_response),
    )
}

async fn read_studio_logs(State(state): State<RouterState>) -> Response {
    let Some(crash_dir) = state.studio_crash_dir.as_deref() else {
        return refuse_response(
            StatusCode::NOT_FOUND,
            &Reason::new(
                CODE_NO_LOGS,
                "no logs directory was declared for this kernel",
            ),
        );
    };
    let (files, truncated) = fatallog::list_fatal_logs(crash_dir);
    write_json(&StudioLogs {
        dir: path_text(&studio_logs_dir_of_crash(crash_dir)),
        crash_dir: path_text(crash_dir),
        crashes: files.into_iter().map(StudioCrash::from).collect(),
        truncated,
    })
}

impl From<FatalLogInfo> for StudioCrash {
    fn from(log: FatalLogInfo) -> Self {
        Self {
            name: log.name,
            at: rfc3339_utc(log.at),
            bytes: log.bytes,
        }
    }
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn rfc3339_utc(at: SystemTime) -> String {
    DateTime::<Utc>::from(at).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "studio_logs_tests.rs"]
mod tests;
