//! TOOL-053 the destructive-delete guard and the command-line ceiling
//! (Go `internal/tools/builtin/bash_delete.go`, `bash_delete_interpreter.go`,
//! `internal/base/shellparse/delete.go`, `bash_cmdline.go`).
//!
//! The guard refuses a recursive delete whose target it cannot bound, and it
//! refuses before the process starts: the call is recorded as not run.

#![forbid(unsafe_code)]

use reasonix_safety::sandbox::shell::ShellKind;
use reasonix_tools::abi::CallContext;
use reasonix_tools::builtin::bash::BashTool;
use reasonix_tools::builtin::bash_delete::{DeleteGuard, refuse_destructive_delete};
use reasonix_tools::builtin::bash_tool::{
    CODE_ANALYSIS_UNKNOWN, CODE_DELETE_NONLITERAL, CODE_DELETE_OPTION, CODE_DELETE_SEQUENCE,
    CODE_DESTRUCTIVE_TARGET, CODE_SYNTAX_ERROR,
};
use reasonix_tools::refusal::Refusal;
use reasonix_tools::shell::DetailedExecutor;

fn workspace() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

fn guard_for(root: &str) -> DeleteGuard<'_> {
    DeleteGuard {
        work_dir: root,
        write_roots: &[],
        session_temp: None,
        shell_kind: ShellKind::Bash,
    }
}

fn refusal_code(result: Result<(), Refusal>) -> String {
    result.expect_err("want a refusal").code
}

#[test]
fn a_bounded_cleanup_is_allowed() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    assert!(refuse_destructive_delete(&guard_for(&root), "rm -rf child").is_ok());
}

#[test]
fn an_expanding_target_is_refused() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    for command in [
        "rm -rf \"$HOME\"",
        "rm -rf ~",
        "rm -rf \"$target\"",
        "rm -rf \"${target}/child\"",
        "command rm -rf \"$target\"",
        "env rm -rf \"$target\"",
    ] {
        assert_eq!(
            refusal_code(refuse_destructive_delete(&guard_for(&root), command)),
            CODE_DELETE_NONLITERAL,
            "{command}"
        );
    }
}

#[test]
fn an_out_of_scope_target_is_refused() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    for command in ["rm -rf /", "rm -rf ..", "rm -rf .", "cd ..; rm -rf child"] {
        assert_eq!(
            refusal_code(refuse_destructive_delete(&guard_for(&root), command)),
            CODE_DESTRUCTIVE_TARGET,
            "{command}"
        );
    }
}

#[test]
fn a_nested_delete_is_refused() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    assert_eq!(
        refusal_code(refuse_destructive_delete(
            &guard_for(&root),
            "echo \"$(cd ..; rm -rf child)\""
        )),
        CODE_DELETE_SEQUENCE
    );
}

#[test]
fn an_unreadable_command_is_refused() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    assert_eq!(
        refusal_code(refuse_destructive_delete(
            &guard_for(&root),
            "rm -rf 'unclosed"
        )),
        CODE_SYNTAX_ERROR
    );
}

#[test]
fn an_unknown_delete_option_is_refused() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().replace('\\', "/");
    assert_eq!(
        refusal_code(refuse_destructive_delete(&guard_for(&root), "rm -rz child")),
        CODE_DELETE_OPTION
    );
}

#[test]
fn a_granted_write_root_outside_the_workspace_is_deletable() {
    let dir = workspace();
    let extra = workspace();
    let root = dir.path().to_string_lossy().replace('\\', "/");
    let granted = extra.path().to_string_lossy().replace('\\', "/");
    let target = format!("{granted}/tree");
    let roots = [granted.clone()];
    let guard = DeleteGuard {
        work_dir: &root,
        write_roots: &roots,
        session_temp: None,
        shell_kind: ShellKind::Bash,
    };
    assert!(refuse_destructive_delete(&guard, &format!("rm -rf {target}")).is_ok());
    assert_eq!(
        refusal_code(refuse_destructive_delete(&guard, "rm -rf outside")),
        CODE_DESTRUCTIVE_TARGET,
        "a grant widens reach, it does not license the workspace-relative spelling"
    );
}

#[test]
fn the_session_temp_directory_is_deletable() {
    let dir = workspace();
    let temp = workspace();
    let root = dir.path().to_string_lossy().replace('\\', "/");
    let temp_root = temp.path().to_string_lossy().replace('\\', "/");
    let guard = DeleteGuard {
        work_dir: &root,
        write_roots: &[],
        session_temp: Some(temp_root.as_str()),
        shell_kind: ShellKind::Bash,
    };
    assert!(
        refuse_destructive_delete(&guard, &format!("rm -rf {temp_root}/spill")).is_ok(),
        "the guard binds what the run spilled"
    );
}

#[test]
fn the_bash_tool_refuses_before_the_process_starts() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().into_owned();
    let tool = BashTool {
        work_dir: root.clone(),
        ..Default::default()
    };
    let err = tool
        .execute_detailed(
            &CallContext::new(),
            &serde_json::json!({"command": "rm -rf \"$HOME\""}),
        )
        .expect_err("want a refusal")
        .expect_err("want a failed call");
    let bash = reasonix_tools::builtin::bash::bash_error(&*err).expect("a bash error");
    assert_eq!(
        bash.refusal.as_ref().map(|r| r.code.as_str()),
        Some(CODE_DELETE_NONLITERAL)
    );
    let execution = bash.execution.clone();
    assert_eq!(
        execution.state,
        Some(reasonix_tools::shell::ShellState::NotRun),
        "the call must be recorded as not run"
    );
}

#[test]
fn a_dynamic_executable_carrying_delete_arguments_is_refused() {
    let dir = workspace();
    let root = dir.path().to_string_lossy().replace('\\', "/");
    assert_eq!(
        refusal_code(refuse_destructive_delete(
            &guard_for(&root),
            "\"$exe\" -rf child"
        )),
        CODE_ANALYSIS_UNKNOWN,
        "the guard reads the arguments a dynamic command name still carries"
    );
    assert!(
        refuse_destructive_delete(&guard_for(&root), "\"$exe\" --help").is_ok(),
        "a dynamic command that names no recursive delete is not a delete"
    );
}
