//! The CLI process boundary that records a panic as a local pending report
//! (CLI-040) and attributes the run's exit to the cause the host knows. Parity
//! target: `cmd/reasonix/main.go:55-69` plus
//! `internal/platform/crashreport/cli.go:106-132`.
//!
//! The store owns schema, sanitizing, atomic publish and the ten-report prune;
//! this file owns only *when* a run is recorded and which identity it carries.
//! Go also redirects the runtime's own crash output to a file a later start
//! queues (`InstallFatalOutput`/`CaptureFatalDumps`); that half needs a
//! runtime hook with no safe Rust equivalent, so a panic on a worker thread or
//! an abort before unwinding stays unrecorded.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;

use reasonix_platform::crashreport::{self, Report};
use reasonix_platform::fatallog;

use crate::build_info::BuildInfo;
use crate::host::{HostFrontend, run_with_host};

/// Which host the ingest groups this report under; Go's CLI half is `host =
/// "CLI"` at `cli.go:107`, and the ingest groups on it.
const HOST: &str = "CLI";
/// The wire identity of the emitting host. The value is the reference's, not a
/// path in this tree: the ingest groups reports on it, and schema 2 has no
/// other field saying who wrote one.
const SOURCE: &str = "cli.go";
/// Go `maxStackBytes` — the bound the caller carries because the store clips
/// nothing.
const MAX_STACK_BYTES: usize = 8 << 10;
/// Go `fatal.go:15 fatalDirName` — the home-relative directory this entry's
/// fatal logs live in, beside the report store rather than the shell's.
const FATAL_DIR_NAME: &str = "cli-crash-fatal";
/// The code the process dies with once a payload unwinds out of `main`, so the
/// record matches the status a caller sees.
const PANIC_EXIT_CODE: u8 = 101;
/// The two causes the exit path can tell apart. A returned code is the
/// frontend's answer; a resumed payload is the runtime's. The code alone cannot
/// separate them, because a frontend may answer with `PANIC_EXIT_CODE`.
const CAUSE_RETURNED: &str = "cli.exit-code";
const CAUSE_UNWOUND: &str = "cli.panic-unwound";

/// CLI entry with the capture boundary; the process binary's call site. The
/// home is the one the config chain resolves, exactly as the `report` verbs
/// read it, and the fatal log is installed into that same home.
///
/// Exactly one of the two exit outcomes runs, keyed on the code the process
/// will carry: a clean run releases the file it installed, any other keeps it
/// with the cause.
pub fn run_with_crash_capture(args: &[String], info: BuildInfo, host: &dyn HostFrontend) -> i32 {
    let home = reasonix_config::reasonix_home_dir();
    let version = info.version.clone();
    let fatal = fatallog::install(&home.join(FATAL_DIR_NAME), &version);
    let run = || with_crash_capture(&home, &version, || run_with_host(args, info, host));
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(0) => {
            fatal.release();
            0
        }
        // Clamped the way the process binary clamps, so a recorded code and the
        // status a caller observes cannot disagree.
        Ok(code) => {
            fatal.record(code.clamp(0, u8::MAX as i32) as u8, CAUSE_RETURNED);
            code
        }
        Err(payload) => {
            fatal.record(PANIC_EXIT_CODE, CAUSE_UNWOUND);
            resume_unwind(payload)
        }
    }
}

/// Runs `run`, records it when it unwinds, and re-raises the payload. A
/// returned code — however nonzero — is an answer, not a crash, so the
/// `report` verbs and every usage refusal cannot recurse into a capture.
pub fn with_crash_capture(home: &Path, version: &str, run: impl FnOnce() -> i32) -> i32 {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(code) => code,
        Err(payload) => {
            // A store that refuses the report must not change what a dying
            // process prints, so its typed error is dropped as Go drops it.
            let stack = current_stack();
            let _ = capture_panic(home, version, payload.as_ref(), stack.as_deref());
            resume_unwind(payload)
        }
    }
}

/// Records one CLI panic (Go `CapturePanic`). Only the payload's *type* is
/// read: the value can carry a prompt, a command line or a provider response,
/// so nothing of it is handed to the store.
pub fn capture_panic(
    home: &Path,
    version: &str,
    payload: &(dyn Any + Send),
    stack: Option<&str>,
) -> Result<crashreport::Pending, crashreport::ReportStoreError> {
    crashreport::capture(
        home,
        Report {
            version: version.to_owned(),
            message: message(),
            source: Some(SOURCE.to_owned()),
            label: Some("panic".to_owned()),
            error_type: Some(error_type(payload).to_owned()),
            error_message: Some(summary()),
            stack: stack.map(bound),
            // Platform facts and the capture time are the store's to default;
            // `reasonix-platform` is the only crate that may name an OS.
            ..Report::default()
        },
    )
}

/// Go `cli.go:121` — the host tag and the summary, never the payload.
fn message() -> String {
    let host = HOST.to_lowercase();
    format!("[{host} panic]\n\n{}", summary())
}

fn summary() -> String {
    format!("Unhandled {HOST} panic.")
}

/// Which panic shape unwound, read off the payload's type rather than its
/// text: `panic!` with a literal payload is `&str`, one with formatting is
/// `String`, and a caller's own error type is neither.
fn error_type(payload: &(dyn Any + Send)) -> &'static str {
    if payload.downcast_ref::<&str>().is_some() {
        "&str"
    } else if payload.downcast_ref::<String>().is_some() {
        "String"
    } else {
        "opaque panic payload"
    }
}

/// The unwinding thread's frames. Forced rather than env-gated, because a
/// report whose stack depends on `RUST_BACKTRACE` is a report that says
/// nothing in the common case.
fn current_stack() -> Option<String> {
    let text = std::backtrace::Backtrace::force_capture().to_string();
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    Some(text.to_owned())
}

/// The one bound the boundary owns: the store clips nothing, so an unbounded
/// stack would be an unbounded file. Cut at a char edge, keeping the innermost
/// frames as Go's `clip` does.
fn bound(text: &str) -> String {
    let cut = match text.char_indices().nth(MAX_STACK_BYTES) {
        Some((at, _)) => at,
        None => text.len(),
    };
    text[..cut].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error_type_of<T: Any + Send>(value: T) -> &'static str {
        error_type(&*Box::new(value))
    }

    #[test]
    fn error_type_names_the_payload_shape_without_reading_its_text() {
        assert_eq!(error_type_of("boom"), "&str");
        assert_eq!(error_type_of("boom".to_owned()), "String");
        assert_eq!(error_type_of(7u32), "opaque panic payload");
    }

    #[test]
    fn the_envelope_carries_the_host_tag_and_the_summary_only() {
        assert_eq!(message(), "[cli panic]\n\nUnhandled CLI panic.");
        assert_eq!(summary(), "Unhandled CLI panic.");
        assert_eq!(SOURCE, "cli.go");
    }

    #[test]
    fn a_stack_keeps_its_innermost_frames_and_never_splits_a_char() {
        let short = "0: one\n1: two";
        assert_eq!(bound(short), short);
        let long = "x".repeat(MAX_STACK_BYTES + 40);
        assert_eq!(bound(&long).len(), MAX_STACK_BYTES);
        let wide = "é".repeat(MAX_STACK_BYTES + 20);
        let cut = bound(&wide);
        assert!(cut.is_char_boundary(cut.len()));
        assert_eq!(cut.chars().count(), MAX_STACK_BYTES);
    }
}
