//! Local, user-reviewed crash reports on disk (Go `internal/platform/crashreport/
//! cli.go:134-255`). A capture sanitizes, publishes atomically and keeps the
//! newest ten; list, load and remove read the same store. Transmission is
//! retired, so there is no upload half here.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;

/// Directory under the Reasonix home where pending reports live.
pub const DIR_NAME: &str = "cli-crash-reports";
/// The highest ingest schema this build can read.
pub const CURRENT_SCHEMA_VERSION: i64 = 2;
/// Pending reports kept on disk; a capture past this drops the oldest.
pub const MAX_REPORTS: usize = 10;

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

/// Why a report lookup, capture or removal could not be answered.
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
    /// The report handed in is not a report this store can publish.
    #[error("invalid CLI crash report: {message}")]
    Invalid { message: String },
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

/// Stores one sanitized report at `<home>/cli-crash-reports/<id>.json`, then
/// drops the oldest reports past [`MAX_REPORTS`]. The caller renders the
/// panic value itself: a payload is never handed to this store or serialized.
pub fn capture(home: &Path, report: Report) -> Result<Pending, ReportStoreError> {
    if home.as_os_str().is_empty() {
        return Err(ReportStoreError::Unavailable {
            message: "no Reasonix home".to_owned(),
        });
    }
    let report = prepare(report)?;
    let id = report_id(next_stamp());
    let mut body =
        serde_json::to_vec_pretty(&report).map_err(|err| ReportStoreError::Unavailable {
            message: err.to_string(),
        })?;
    body.push(b'\n');
    let path = report_path(home, &id);
    reasonix_core::fileutil::atomic_write_file(&path, &body, 0o600).map_err(|err| {
        ReportStoreError::Unavailable {
            message: err.to_string(),
        }
    })?;
    prune(home);
    Ok(Pending { id, report })
}

/// Removes one report previously returned by `list` or `load`, answering the
/// removed row. The lookup rejects unknown IDs; the unlink itself tolerates an
/// already-absent file (cli.go:249-255).
pub fn remove(home: &Path, id: &str) -> Result<Pending, ReportStoreError> {
    let pending = load(home, id)?;
    match fs::remove_file(report_path(home, &pending.id)) {
        Ok(_) => Ok(pending),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(pending),
        Err(err) => Err(ReportStoreError::Unavailable {
            message: err.to_string(),
        }),
    }
}

fn report_path(home: &Path, id: &str) -> PathBuf {
    home.join(DIR_NAME).join(format!("{id}.json"))
}

/// Fills the ingest envelope, defaults the platform facts and scrubs every
/// free-text field. An empty message or version is not a report.
fn prepare(mut report: Report) -> Result<Report, ReportStoreError> {
    report.kind = "crash".to_owned();
    report.schema_version = Some(CURRENT_SCHEMA_VERSION);
    report.version = report.version.trim().to_owned();
    if report.version.is_empty() {
        return Err(ReportStoreError::Invalid {
            message: "version is required".to_owned(),
        });
    }
    if report.os.trim().is_empty() || report.arch.trim().is_empty() {
        let (os, arch) = default_platform();
        if report.os.trim().is_empty() {
            report.os = os;
        }
        if report.arch.trim().is_empty() {
            report.arch = arch;
        }
    }
    report.os = report.os.trim().to_owned();
    report.arch = report.arch.trim().to_owned();
    report.message = report.message.trim().to_owned();
    if report.message.is_empty() {
        return Err(ReportStoreError::Invalid {
            message: "message is required".to_owned(),
        });
    }
    report.message = scrub(&report.message);
    report.error_message = report.error_message.map(|text| scrub(&text));
    report.stack = report.stack.map(|text| scrub(&text));
    report.top_frame = report.top_frame.map(|text| scrub(&text));
    report.source = report.source.map(|text| scrub(&text));
    report.label = report.label.map(|text| text.trim().to_owned());
    report.error_type = report.error_type.map(|text| text.trim().to_owned());
    report.occurred_at = Some(
        report
            .occurred_at
            .filter(|at| !at.trim().is_empty())
            .unwrap_or_else(|| chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()),
    );
    Ok(report)
}

fn default_platform() -> (String, String) {
    let combined = crate::probe::default_os_name();
    match combined.split_once('/') {
        Some((os, arch)) => (os.to_owned(), arch.to_owned()),
        None => (combined, "unknown".to_owned()),
    }
}

/// The report ID carries a fixed-width nanosecond stamp, so lexicographic
/// order is capture order even when two captures land in one clock tick.
fn report_id(stamp: u64) -> String {
    format!("{stamp:020}-{CURRENT_SCHEMA_VERSION}-{:016x}", random_u64())
}

fn next_stamp() -> u64 {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    let mut previous = LAST.load(Ordering::Relaxed);
    loop {
        let next = if previous >= now {
            previous.saturating_add(1)
        } else {
            now
        };
        match LAST.compare_exchange_weak(previous, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(actual) => previous = actual,
        }
    }
}

fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// Drops the oldest recognized reports past the bound. Malformed or
/// future-schema files stay untouched for the same reason `list` keeps them.
fn prune(home: &Path) {
    let Ok(reports) = list(home) else {
        return;
    };
    for report in reports.into_iter().skip(MAX_REPORTS) {
        let _ = fs::remove_file(report_path(home, &report.id));
    }
}

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[A-Za-z0-9.!#$%&'*+/=?^_`{|}~-]+@[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+")
        .expect("valid email pattern")
});

static ABSOLUTE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)(^|[\s(\["'])((?:[A-Za-z]:\\|/)[^\s"'<>|,;]+)"#).expect("valid path pattern")
});

/// The scrub both the save and any outbound copy run: credentials, known key
/// shapes, email addresses, opaque long identifiers, and absolute paths cut to
/// `<path>/<file>`.
fn scrub(text: &str) -> String {
    let text = reasonix_core::secrets::redact_credentials(text);
    let text = EMAIL.replace_all(&text, "<email>").into_owned();
    ABSOLUTE_PATH
        .replace_all(&text, |caps: &regex::Captures| {
            let boundary = &caps[1];
            let path = caps[2].trim_end_matches([')', ']', '.']);
            let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
            format!("{boundary}<path>/{file}")
        })
        .into_owned()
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
