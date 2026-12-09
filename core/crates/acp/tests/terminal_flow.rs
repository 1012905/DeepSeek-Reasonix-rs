//! Client-terminal flow over the ACP connection (ACP-007).
//!
//! The reference drives `terminal/create` → `terminal/wait_for_exit` →
//! `terminal/output` → `terminal/release`, and asks for a 1 MiB output
//! budget.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use reasonix_acp::client_io::{ClientError, ClientErrorKind, ClientRequester};
use reasonix_acp::terminal_runner::{TerminalRunError, run_command};
use serde_json::Value;

#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<(String, Value, Option<Duration>)>>,
    replies: RefCell<HashMap<String, Vec<Result<Value, ClientError>>>>,
}

impl Fake {
    fn with(replies: Vec<(&str, Result<Value, ClientError>)>) -> Self {
        let mut map: HashMap<String, Vec<Result<Value, ClientError>>> = HashMap::new();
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
fn the_terminal_sequence_is_create_wait_output_release() {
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
    assert!(run.handled);
    assert_eq!(run.output, "hello");
    assert!(run.error.is_none());
    assert_eq!(
        fake.methods(),
        [
            "terminal/create",
            "terminal/wait_for_exit",
            "terminal/output",
            "terminal/release"
        ]
    );
}

#[test]
fn the_create_request_asks_for_one_mebibyte_and_carries_the_session_env() {
    let fake = Fake::with(vec![("terminal/create", Ok(created()))]);
    let mut env = BTreeMap::new();
    env.insert("TMPDIR".to_owned(), "/tmp/sess".to_owned());
    run_command(&fake, "s1", "ls", "/tmp", None, &env);
    let create = &fake.calls.borrow()[0].1;
    assert_eq!(create["outputByteLimit"], 1_048_576);
    assert_eq!(create["sessionId"], "s1");
    assert_eq!(create["command"], "ls");
    assert_eq!(create["cwd"], "/tmp");
    assert_eq!(create["env"][0]["name"], "TMPDIR");
}

#[test]
fn a_client_that_cannot_create_a_terminal_leaves_the_call_to_the_host() {
    let fake = Fake::with(vec![(
        "terminal/create",
        Err(ClientError::transport("client rejected")),
    )]);
    let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
    assert!(!run.handled);
    assert!(run.error.is_none());
    assert_eq!(fake.methods(), ["terminal/create"]);
}

#[test]
fn a_blank_terminal_id_is_not_a_terminal() {
    let fake = Fake::with(vec![(
        "terminal/create",
        Ok(serde_json::json!({"terminalId": "   "})),
    )]);
    let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
    assert!(!run.handled);
}

#[test]
fn a_timed_out_wait_kills_the_terminal_and_reports_the_deadline() {
    let fake = Fake::with(vec![
        ("terminal/create", Ok(created())),
        ("terminal/wait_for_exit", Err(ClientError::timeout("late"))),
        (
            "terminal/output",
            Ok(serde_json::json!({"output": "partial"})),
        ),
    ]);
    let run = run_command(
        &fake,
        "s1",
        "sleep",
        "/tmp",
        Some(Duration::from_secs(5)),
        &BTreeMap::new(),
    );
    assert!(run.handled);
    assert_eq!(run.output, "partial");
    assert_eq!(
        run.error,
        Some(TerminalRunError::Timeout {
            timeout: Some(Duration::from_secs(5))
        })
    );
    assert!(fake.methods().contains(&"terminal/kill".to_owned()));
}

#[test]
fn a_cancelled_call_outranks_the_timeout_branch() {
    let fake = Fake::with(vec![
        ("terminal/create", Ok(created())),
        ("terminal/wait_for_exit", Err(ClientError::cancelled())),
    ]);
    let run = run_command(&fake, "s1", "ls", "/tmp", None, &BTreeMap::new());
    assert_eq!(run.error, Some(TerminalRunError::Cancelled));
    assert!(!fake.methods().contains(&"terminal/kill".to_owned()));
}

#[test]
fn the_exit_state_of_the_command_becomes_the_run_error() {
    let fake = Fake::with(vec![
        ("terminal/create", Ok(created())),
        (
            "terminal/output",
            Ok(serde_json::json!({"output": "boom", "exitStatus": {"exitCode": 3}})),
        ),
    ]);
    let run = run_command(&fake, "s1", "false", "/tmp", None, &BTreeMap::new());
    assert_eq!(run.error, Some(TerminalRunError::ExitCode(3)));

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
fn a_client_truncated_output_carries_the_fixed_note() {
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
fn a_failed_wait_still_releases_the_terminal() {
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

#[test]
fn the_error_kinds_stay_distinguishable_at_the_boundary() {
    assert_ne!(
        ClientError::transport("x").kind,
        ClientError::cancelled().kind
    );
    assert_ne!(ClientError::timeout("x").kind, ClientErrorKind::Transport);
}
