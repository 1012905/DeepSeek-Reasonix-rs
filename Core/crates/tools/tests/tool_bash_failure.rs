//! Failure-path wiring for the bash tool: a non-zero exit, a launch failure,
//! and a timeout each carry a deterministic model-visible shape (Go
//! `bash.go` returns the `(DetailedResult, err)` pair; the Rust error carries
//! the collected output beside the typed message).
//!
//! The exit and timeout cases drive the real [`BashTool::execute_detailed`] path
//! against a local subprocess; the renderer shapes and the enforce-mode refusal of
//! an unconfined launch are pinned without spawning one.

#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use reasonix_safety::sandbox::seatbelt::{Fault, SeatbeltHost, SeatbeltSandbox};
use reasonix_safety::sandbox::{MODE_ENFORCE, Shell, ShellKind, Spec, unavailable_message};
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::bash::{BashError, BashTool, bash_error, confine_bash};
use reasonix_tools::shell::{DetailedExecutor, ShellExecution, ShellPhase, ShellState};

fn workspace() -> tempfile::TempDir {
    tempfile::tempdir().expect("temp workspace")
}

fn exit_with_output() -> String {
    if cfg!(windows) {
        String::from("echo reasonix-out-31415 & echo reasonix-err-27182 1>&2 & exit 3")
    } else {
        String::from("echo reasonix-out-31415; echo reasonix-err-27182 >&2; exit 3")
    }
}

fn partial_output_then_sleep() -> String {
    if cfg!(windows) {
        String::from("echo reasonix-partial-90210 & ping -n 6 127.0.0.1 >nul")
    } else {
        String::from("echo reasonix-partial-90210; sleep 5")
    }
}

#[test]
fn a_failed_command_still_shows_its_output() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    let tool = BashTool {
        work_dir: root,
        ..BashTool::default()
    };

    let Err(Err(boxed)) =
        tool.execute_detailed(&CallContext::new(), &json!({"command": exit_with_output()}))
    else {
        panic!("want a failed bash call");
    };
    let bash = bash_error(&*boxed).expect("a typed bash error");

    assert_eq!(
        bash.execution.exit_code,
        Some(3),
        "exit code rides the record"
    );
    let body = bash.failure_body();
    assert!(body.contains("3"), "body names the exit code: {body}");
    assert!(
        body.contains("reasonix-out-31415"),
        "stdout tail reaches the model: {body}"
    );
    assert!(
        body.contains("reasonix-err-27182"),
        "stderr tail reaches the model: {body}"
    );
}

#[test]
fn timeout_retains_the_partial_output_written_before_the_deadline() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    let tool = BashTool {
        work_dir: root,
        timeout: Duration::from_secs(1),
        ..BashTool::default()
    };

    let Err(Err(boxed)) = tool.execute_detailed(
        &CallContext::new(),
        &json!({"command": partial_output_then_sleep()}),
    ) else {
        panic!("want a timed-out bash call");
    };
    let bash = bash_error(&*boxed).expect("a typed bash error");

    assert_eq!(bash.execution.state, Some(ShellState::TimedOut));
    let body = bash.failure_body();
    assert!(
        body.contains("reasonix-partial-90210"),
        "partial output reaches the model: {body}"
    );
}

#[test]
fn launch_failure_body_is_the_message_with_no_output_section() {
    let bash = BashError {
        message: String::from("spawn: interpreter not found"),
        output: String::new(),
        execution: ShellExecution::default(),
        refusal: None,
    };
    let body = bash.failure_body();
    assert_eq!(body, bash.message);
    assert!(!body.contains("captured output"), "no output was collected");
}

#[test]
fn partial_output_body_separates_the_message_from_the_tail() {
    let bash = BashError {
        message: String::from("command timed out (> 1s)"),
        output: String::from("reasonix-partial-90210\n"),
        execution: ShellExecution::default(),
        refusal: None,
    };
    let body = bash.failure_body();
    assert!(body.starts_with("command timed out (> 1s)"));
    assert!(body.contains("--- captured output ---"));
    assert!(body.contains("reasonix-partial-90210"));
}

/// The caller's half of the seam (Go `bash.go`'s `AvailableFor` arm, ported at
/// `bash.rs`'s `spec.enforce() && !prepared.wrapped`): an engine that cannot
/// confine refuses the launch instead of running it bare.
#[test]
fn an_unconfined_enforcing_launch_is_refused_before_any_process() {
    struct Unconfined;
    impl SeatbeltHost for Unconfined {
        fn usable(&self) -> Result<(), Fault> {
            Err(Fault::Denied)
        }
    }
    let sh = Shell {
        kind: ShellKind::Bash,
        path: String::from("bash"),
        ..Shell::default()
    };
    let with_engine = Spec {
        mode: String::from(MODE_ENFORCE),
        shell: sh.clone(),
        engine: Some(Arc::new(SeatbeltSandbox::with_host(Arc::new(Unconfined)))),
        ..Spec::default()
    };
    let without_engine = Spec {
        engine: None,
        ..with_engine.clone()
    };
    for (label, spec) in [
        ("an unusable engine", with_engine),
        ("no engine", without_engine),
    ] {
        let tool = confine_bash(spec, None, Duration::from_secs(30));
        let Err(Err(boxed)) =
            tool.execute_detailed(&CallContext::new(), &json!({"command": "echo hi"}))
        else {
            panic!("want {label} to refuse the call");
        };
        let bash = bash_error(&*boxed).expect("a typed bash error");
        assert_eq!(
            bash.message,
            unavailable_message(),
            "{label}: the refusal names the seam's own claim"
        );
        assert_eq!(bash.execution.state, Some(ShellState::NotRun), "{label}");
        assert_eq!(
            bash.execution.failure_phase,
            Some(ShellPhase::Preflight),
            "{label}: stopped before the process"
        );
        assert!(bash.output.is_empty(), "{label}: nothing was collected");
    }
}
