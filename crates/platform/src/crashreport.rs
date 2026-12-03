//! Local, user-reviewed crash reports on disk (Go `internal/platform/crashreport/
//! cli.go:134-255`). The store half only: list, load by ID, remove. Capture,
//! sanitization, pruning and upload stay on the residual side.

use std::fs;
use std::path::Path;

/// Directory under the Reasonix home where pending reports live.
pub const DIR_NAME: &str = "cli-crash-reports";
/// The highest ingest schema this build can read.
pub const CURRENT_SCHEMA_VERSION: i64 = 2;

/// The subset of the shared crash ingest protocol emitted by the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Report {
    #[serde(rename = "kind")]
    pub kind: String,
    #[serde(rename = "version")]
    pub version: String,
    #[serde(rename = "os")]
    pub os: String,
    #[serde(rename = "arch")]
    pub arch: String,
    #[serde(rename = "message")]
    pub message: String,
    #[serde(rename = "schemaVersion", default)]
    pub schema_version: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(rename = "errorType", default, skip_serializing_if = "Option::is_none")]
    pub error_type: Option<String>,
    #[serde(
        rename = "errorMessage",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    #[serde(rename = "topFrame", default, skip_serializing_if = "Option::is_none")]
    pub top_frame: Option<String>,
    #[serde(
        rename = "occurredAt",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub occurred_at: Option<String>,
}

/// A locally stored report. `ID` is safe to pass back to `load` or `remove`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pending {
    pub id: String,
    pub report: Report,
}

/// Why a report lookup or removal could not be answered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReportStoreError {
    /// The store holds no pending reports.
    #[error("no pending CLI crash reports")]
    NoReports,
    /// No report matches the requested ID.
    #[error("CLI crash report {id:?} not found")]
    NotFound { id: String },
    /// The store could not be read or written.
    #[error("crash report store: {message}")]
    Unavailable { message: String },
}

impl ReportStoreError {
    /// Whether the error is the empty-store sentinel.
    pub fn is_no_reports(&self) -> bool {
        matches!(self, ReportStoreError::NoReports)
    }

    /// Whether the error names an unknown report ID.
    pub fn is_not_found(&self) -> bool {
        matches!(self, ReportStoreError::NotFound { .. })
    }
}

/// Returns valid local reports, newest first. Unknown or malformed files are
/// ignored but retained so an older binary never destroys a newer format
/// (cli.go:134-166).
pub fn list(home: &Path) -> Result<Vec<Pending>, ReportStoreError> {
    if home.as_os_str().is_empty() {
        return Err(ReportStoreError::Unavailable {
            message: "no Reasonix home".to_owned(),
        });
    }
    let dir = home.join(DIR_NAME);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(ReportStoreError::Unavailable {
                message: err.to_string(),
            });
        }
    };
    let mut out: Vec<Pending> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if entry.file_type().map_or(true, |t| t.is_dir()) || !name.ends_with(".json") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        let Ok(body) = fs::read(&path) else { continue };
        let Ok(report) = serde_json::from_slice::<Report>(&body) else {
            continue;
        };
        if !valid(&report) {
            continue;
        }
        let id = name.strip_suffix(".json").unwrap_or(name).to_owned();
        out.push(Pending { id, report });
    }
    out.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(out)
}

/// Returns one report by ID, or the newest when ID is empty (cli.go:169-190).
pub fn load(home: &Path, id: &str) -> Result<Pending, ReportStoreError> {
    let reports = list(home)?;
    let id = id.trim();
    if reports.is_empty() {
        return if id.is_empty() {
            Err(ReportStoreError::NoReports)
        } else {
            Err(ReportStoreError::NotFound { id: id.to_owned() })
        };
    }
    if id.is_empty() {
        return reports
            .into_iter()
            .next()
            .ok_or(ReportStoreError::NoReports);
    }
    reports
        .into_iter()
        .find(|report| report.id == id)
        .ok_or(ReportStoreError::NotFound { id: id.to_owned() })
}

/// Removes one report previously returned by `list` or `load`. The lookup
/// rejects unknown IDs; the unlink itself tolerates an already-absent file
/// (cli.go:249-255).
pub fn remove(home: &Path, id: &str) -> Result<(), ReportStoreError> {
    let pending = load(home, id)?;
    let path = home.join(DIR_NAME).join(format!("{}.json", pending.id));
    match fs::remove_file(&path) {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(ReportStoreError::Unavailable {
            message: err.to_string(),
        }),
    }
}

fn valid(report: &Report) -> bool {
    let schema = report.schema_version.unwrap_or(0);
    (0..=CURRENT_SCHEMA_VERSION).contains(&schema)
        && report.kind == "crash"
        && !report.version.trim().is_empty()
        && !report.os.trim().is_empty()
        && !report.arch.trim().is_empty()
        && !report.message.trim().is_empty()
}
