//! `report` execution over the local crash-report store (CLI-040).
//!
//! Parity target: `internal/frontend/cli/report.go:20-99`. The store lives in
//! `reasonix-platform::crashreport`; transmission is retired, so `send`
//! answers a typed refusal and the report stays on disk.

use std::fmt;
use std::io::{IsTerminal as _, Write as _};
use std::path::Path;

use reasonix_platform::crashreport::{self, Pending, ReportStoreError};

use crate::report_review_setup::{
    PendingReport, ReportAction, render_report_list, render_report_preview, report_preview_only,
};
use crate::text::*;

/// Why a send did not transmit anything. The contract names no endpoint and
/// the final release sends nothing, so every send answers this one identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportSendError {
    /// This build transmits no crash report.
    Unavailable,
}

impl fmt::Display for ReportSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReportSendError::Unavailable => f.write_str(REPORT_SEND_UNAVAILABLE),
        }
    }
}

impl std::error::Error for ReportSendError {}

/// Where an action's stdout goes. The bare command must show its preview and
/// question before it reads the answer, so actions stream instead of buffering.
pub trait ReportSink {
    /// Writes one piece of user-facing text.
    fn write(&mut self, text: &str);
}

impl ReportSink for String {
    fn write(&mut self, text: &str) {
        self.push_str(text);
    }
}

struct StdoutSink;

impl ReportSink for StdoutSink {
    fn write(&mut self, text: &str) {
        print!("{text}");
        let _ = std::io::stdout().flush();
    }
}

impl From<&Pending> for PendingReport {
    fn from(pending: &Pending) -> Self {
        let report = &pending.report;
        Self {
            id: pending.id.clone(),
            captured_at: report.occurred_at.clone().unwrap_or_default(),
            os: report.os.clone(),
            arch: report.arch.clone(),
            version: report.version.clone(),
        }
    }
}

/// Runs one report action against the process Reasonix home, streaming stdout.
/// Returns `(stdout, stderr, exit code)`; stdout is already on the terminal.
pub fn execute(action: &ReportAction) -> (String, String, i32) {
    let home = reasonix_config::reasonix_home_dir();
    let mut sink = StdoutSink;
    let (stderr, code) = execute_with(
        action,
        &home,
        std::io::stdin().is_terminal(),
        &mut sink,
        &mut confirm_from_stdin,
    );
    (String::new(), stderr, code)
}

/// Runs one report action against an explicit home. `confirm` is the y/N
/// answer the bare command asks for; it is consulted only when `interactive`.
pub fn execute_with(
    action: &ReportAction,
    home: &Path,
    interactive: bool,
    sink: &mut dyn ReportSink,
    confirm: &mut dyn FnMut() -> bool,
) -> (String, i32) {
    match action {
        ReportAction::List => match crashreport::list(home) {
            Ok(reports) => {
                sink.write(&render_report_list(
                    &reports.iter().map(PendingReport::from).collect::<Vec<_>>(),
                ));
                (String::new(), 0)
            }
            Err(err) => load_failure(sink, err),
        },
        ReportAction::Show { id } => match crashreport::load(home, id) {
            Ok(pending) => {
                sink.write(&render_report_preview(
                    &PendingReport::from(&pending),
                    &preview_body(&pending.report),
                ));
                (String::new(), 0)
            }
            Err(err) => load_failure(sink, err),
        },
        ReportAction::Delete { id } => match crashreport::remove(home, id) {
            Ok(pending) => {
                sink.write(&format!(
                    "{}\n",
                    REPORT_DELETED_FMT.replace("%s", &pending.id)
                ));
                (String::new(), 0)
            }
            Err(err) => load_failure(sink, err),
        },
        ReportAction::Send { id } => match crashreport::load(home, id) {
            Ok(_) => send_refusal(),
            Err(err) => load_failure(sink, err),
        },
        ReportAction::Preview => preview(home, interactive, sink, confirm),
    }
}

fn preview(
    home: &Path,
    interactive: bool,
    sink: &mut dyn ReportSink,
    confirm: &mut dyn FnMut() -> bool,
) -> (String, i32) {
    let pending = match crashreport::load(home, "") {
        Ok(pending) => pending,
        Err(err) => return load_failure(sink, err),
    };
    sink.write(&render_report_preview(
        &PendingReport::from(&pending),
        &preview_body(&pending.report),
    ));
    if !interactive {
        sink.write(&report_preview_only(&pending.id));
        return (String::new(), 0);
    }
    sink.write(REPORT_SEND_PROMPT);
    sink.write(REPORT_PROMPT_SUFFIX);
    if confirm() {
        send_refusal()
    } else {
        sink.write(REPORT_KEPT);
        sink.write("\n");
        (String::new(), 0)
    }
}

fn send_refusal() -> (String, i32) {
    let refusal = ReportSendError::Unavailable;
    (format!("{refusal}\n"), 1)
}

/// `reportLoadResult`: an empty store is an answer, not a failure; every other
/// lookup or store failure is a runtime failure.
fn load_failure(sink: &mut dyn ReportSink, err: ReportStoreError) -> (String, i32) {
    if err.is_no_reports() {
        sink.write(&format!("{REPORT_NO_PENDING}\n"));
        return (String::new(), 0);
    }
    (format!("{ERROR_PREFIX} {err}\n"), 1)
}

/// `printCLIReport`'s body: the stored, already-redacted report itself.
fn preview_body(report: &crashreport::Report) -> String {
    serde_json::to_string_pretty(report).unwrap_or_default()
}

fn confirm_from_stdin() -> bool {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes")
}
