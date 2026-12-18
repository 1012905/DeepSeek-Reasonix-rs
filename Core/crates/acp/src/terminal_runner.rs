//! Client-owned terminal execution over the ACP connection (clientio.go:
//! 95-191).
//!
//! The flow is `terminal/create` → `terminal/wait_for_exit` → `terminal/output`
//! → `terminal/release`, with `terminal/kill` when the wait budget expires.
//! Every failure of the client degrades to "not handled" so the shell tool
//! falls back to a local run; a command that did run reports its exit state.

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::client_io::{ClientError, ClientErrorKind, ClientRequester};
use crate::terminal::{
    TERMINAL_OUTPUT_BYTE_LIMIT, TerminalCreateParams, TerminalCreateResult, TerminalExitStatus,
    TerminalIdParams, TerminalOutputResult, assemble_output, env_map_to_variables, terminal_id_ok,
};

/// Why a command that ran in the client terminal did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalRunError {
    /// The caller's context ended before the command finished.
    Cancelled,
    /// The wait budget expired; the terminal was killed.
    Timeout { timeout: Option<Duration> },
    /// The client request failed.
    Client(String),
    /// The command exited with a nonzero status.
    ExitCode(i32),
    /// The command was terminated by a signal.
    Signal(String),
}

/// The outcome of one client-terminal run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRun {
    /// What the terminal printed.
    pub output: String,
    /// Whether a client terminal handled the command. `false` means the caller
    /// must run it locally.
    pub handled: bool,
    /// Why the handled run did not succeed.
    pub error: Option<TerminalRunError>,
}

impl TerminalRun {
    fn unhandled() -> Self {
        Self {
            output: String::new(),
            handled: false,
            error: None,
        }
    }

    fn failed(output: String, error: TerminalRunError) -> Self {
        Self {
            output,
            handled: true,
            error: Some(error),
        }
    }
}

/// Runs a command in a client-owned terminal.
///
/// `env_overrides` carries the session's temporary-directory variables and the
/// user's shell env; the full host environment is never sent.
pub fn run_command(
    requester: &dyn ClientRequester,
    session_id: &str,
    command: &str,
    cwd: &str,
    timeout: Option<Duration>,
    env_overrides: &BTreeMap<String, String>,
) -> TerminalRun {
    let create = TerminalCreateParams {
        session_id: session_id.to_owned(),
        command: command.to_owned(),
        args: None,
        cwd: Some(cwd.to_owned()),
        env: env_map_to_variables(env_overrides),
        output_byte_limit: Some(TERMINAL_OUTPUT_BYTE_LIMIT as i32),
    };
    let created = match requester.request(
        "terminal/create",
        serde_json::to_value(&create).expect("create params serialize"),
        None,
    ) {
        Ok(value) => value,
        Err(_) => return TerminalRun::unhandled(),
    };
    let created: TerminalCreateResult = match serde_json::from_value(created) {
        Ok(result) => result,
        Err(_) => return TerminalRun::unhandled(),
    };
    if !terminal_id_ok(&created.terminal_id) {
        return TerminalRun::unhandled();
    }

    let id = TerminalIdParams {
        session_id: session_id.to_owned(),
        terminal_id: created.terminal_id.clone(),
    };
    let id_value = serde_json::to_value(&id).expect("terminal id params serialize");

    let wait = requester.request("terminal/wait_for_exit", id_value.clone(), timeout);
    let timed_out = matches!(&wait, Err(err) if err.kind == ClientErrorKind::Timeout);
    if timed_out {
        let _ = requester.request("terminal/kill", id_value.clone(), None);
    }

    let output = requester.request("terminal/output", id_value.clone(), None);
    let (output_text, exit) = match output {
        Ok(value) => match serde_json::from_value::<TerminalOutputResult>(value) {
            Ok(result) => {
                let assembled =
                    assemble_output(result.output, result.truncated, result.exit_status);
                (assembled.output, assembled.exit_status)
            }
            Err(_) => (String::new(), None),
        },
        Err(_) => (String::new(), None),
    };

    let _ = requester.request("terminal/release", id_value, None);

    match wait {
        Err(err) if err.kind == ClientErrorKind::Cancelled => {
            TerminalRun::failed(output_text, TerminalRunError::Cancelled)
        }
        Err(_) if timed_out => {
            TerminalRun::failed(output_text, TerminalRunError::Timeout { timeout })
        }
        Err(err) => TerminalRun::failed(output_text, TerminalRunError::Client(err.message)),
        Ok(_) => {
            if let Some(status) = exit.as_ref() {
                if let Some(code) = status.exit_code
                    && code != 0
                {
                    return TerminalRun::failed(output_text, TerminalRunError::ExitCode(code));
                }
                if let Some(signal) = status.signal.as_deref()
                    && !signal.is_empty()
                {
                    return TerminalRun::failed(
                        output_text,
                        TerminalRunError::Signal(signal.to_owned()),
                    );
                }
            }
            TerminalRun {
                output: output_text,
                handled: true,
                error: None,
            }
        }
    }
}

/// Classifies a client reply's exit status into the run error, for callers
/// that read the status directly (clientio.go:137-151).
pub fn exit_status_error(status: Option<&TerminalExitStatus>) -> Option<TerminalRunError> {
    let status = status?;
    if let Some(code) = status.exit_code
        && code != 0
    {
        return Some(TerminalRunError::ExitCode(code));
    }
    match status.signal.as_deref() {
        Some(signal) if !signal.is_empty() => Some(TerminalRunError::Signal(signal.to_owned())),
        _ => None,
    }
}

/// Turns a client request failure into the run error the shell tool expects.
pub fn client_error(err: &ClientError) -> TerminalRunError {
    match err.kind {
        ClientErrorKind::Cancelled => TerminalRunError::Cancelled,
        ClientErrorKind::Timeout => TerminalRunError::Timeout { timeout: None },
        ClientErrorKind::Transport => TerminalRunError::Client(err.message.clone()),
    }
}

/// The create params the runner sends, exposed for callers that preflight the
/// request before a terminal is available.
pub fn create_params(
    session_id: &str,
    command: &str,
    cwd: &str,
    env_overrides: &BTreeMap<String, String>,
) -> Value {
    serde_json::to_value(TerminalCreateParams {
        session_id: session_id.to_owned(),
        command: command.to_owned(),
        args: None,
        cwd: Some(cwd.to_owned()),
        env: env_map_to_variables(env_overrides),
        output_byte_limit: Some(TERMINAL_OUTPUT_BYTE_LIMIT as i32),
    })
    .expect("create params serialize")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<(String, Value, Option<Duration>)>>,
        replies: RefCell<std::collections::HashMap<String, Vec<Result<Value, ClientError>>>>,
    }

    impl Fake {
        fn with(replies: Vec<(&str, Result<Value, ClientError>)>) -> Self {
            let mut map: std::collections::HashMap<String, Vec<Result<Value, ClientError>>> =
                std::collections::HashMap::new();
            for (method, reply) in replies {
                map.entry(method.to_owned()).or_default().push(reply);
            }
            Self {
                calls: RefCell::new(Vec::new()),
                replies: RefCell::new(map),
            }
        }

        fn methods(&self) -> Vec<String> {
            self.calls
                .borrow()
                .iter()
                .map(|(method, _, _)| method.clone())
                .collect()
        }
    }

    impl ClientRequester for Fake {
        fn request(
            &self,
            method: &str,
            params: Value,
            timeout: Option<Duration>,
        ) -> Result<Value, ClientError> {
            self.calls
                .borrow_mut()
                .push((method.to_owned(), params, timeout));
            let mut replies = self.replies.borrow_mut();
            match replies.get_mut(method) {
                Some(queue) if !queue.is_empty() => queue.remove(0),
                _ => Ok(Value::Null),
            }
        }
    }

    fn created() -> Value {
        serde_json::json!({"terminalId": "term-1"})
    }

    #[test]
    fn happy_path_runs_the_four_step_sequence_with_the_mebibyte_cap() {
        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            (
                "terminal/wait_for_exit",
                Ok(serde_json::json!({"exitCode": 0})),
            ),
            (
                "terminal/output",
                Ok(serde_json::json!({"output": "hello", "truncated": false})),
            ),
        ]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert_eq!(
            fake.methods(),
            [
                "terminal/create",
                "terminal/wait_for_exit",
                "terminal/output",
                "terminal/release"
            ]
        );
        assert!(run.handled);
        assert_eq!(run.output, "hello");
        assert!(run.error.is_none());

        let create_params = &fake.calls.borrow()[0].1;
        assert_eq!(create_params["outputByteLimit"], 1_048_576);
        assert_eq!(create_params["sessionId"], "s1");
    }

    #[test]
    fn create_failure_degrades_to_unhandled() {
        let fake = Fake::with(vec![(
            "terminal/create",
            Err(ClientError::transport("client rejected")),
        )]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert!(!run.handled);
        assert_eq!(fake.methods(), ["terminal/create"]);
    }

    #[test]
    fn blank_terminal_id_degrades_to_unhandled() {
        let fake = Fake::with(vec![(
            "terminal/create",
            Ok(serde_json::json!({"terminalId": "  "})),
        )]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert!(!run.handled);
    }

    #[test]
    fn timeout_kills_the_terminal_and_reports_the_deadline() {
        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            ("terminal/wait_for_exit", Err(ClientError::timeout("late"))),
            (
                "terminal/output",
                Ok(serde_json::json!({"output": "partial", "truncated": false})),
            ),
        ]);
        let run = run_command(
            &fake,
            "s1",
            "ls",
            "/tmp",
            Some(Duration::from_secs(5)),
            &BTreeMap::new(),
        );
        assert_eq!(
            fake.methods(),
            [
                "terminal/create",
                "terminal/wait_for_exit",
                "terminal/kill",
                "terminal/output",
                "terminal/release"
            ]
        );
        assert!(run.handled);
        assert_eq!(run.output, "partial");
        assert_eq!(
            run.error,
            Some(TerminalRunError::Timeout {
                timeout: Some(Duration::from_secs(5))
            })
        );
    }

    #[test]
    fn cancellation_outranks_the_timeout_branch() {
        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            ("terminal/wait_for_exit", Err(ClientError::cancelled())),
            (
                "terminal/output",
                Ok(serde_json::json!({"output": "partial"})),
            ),
        ]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert_eq!(run.error, Some(TerminalRunError::Cancelled));
        assert!(!fake.methods().contains(&"terminal/kill".to_owned()));
    }

    #[test]
    fn nonzero_exit_and_signal_become_run_errors() {
        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            (
                "terminal/output",
                Ok(serde_json::json!({"output": "boom", "exitStatus": {"exitCode": 3}})),
            ),
        ]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert_eq!(run.error, Some(TerminalRunError::ExitCode(3)));
        assert_eq!(run.output, "boom");

        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            (
                "terminal/output",
                Ok(serde_json::json!({"output": "boom", "exitStatus": {"signal": "SIGTERM"}})),
            ),
        ]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert_eq!(
            run.error,
            Some(TerminalRunError::Signal("SIGTERM".to_owned()))
        );
    }

    #[test]
    fn client_truncation_appends_the_fixed_note() {
        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            (
                "terminal/output",
                Ok(serde_json::json!({"output": "cut", "truncated": true})),
            ),
        ]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert!(
            run.output
                .ends_with("\n…(output truncated by the client terminal)")
        );
    }

    #[test]
    fn wait_failure_reports_the_client_error_and_still_releases() {
        let fake = Fake::with(vec![
            ("terminal/create", Ok(created())),
            (
                "terminal/wait_for_exit",
                Err(ClientError::transport("socket closed")),
            ),
        ]);
        let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
        assert_eq!(
            run.error,
            Some(TerminalRunError::Client("socket closed".to_owned()))
        );
        assert!(fake.methods().contains(&"terminal/release".to_owned()));
    }
}
