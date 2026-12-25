//! The newest part of a history too large to replay whole (Go:
//! `session_tail.go`).
//!
//! `dropped` is what makes a tail distinguishable from a whole transcript: a
//! read that left messages out says so, and one that could not read the log
//! at all refuses with its own identity instead of reporting a shorter
//! history.

use std::io;
use std::path::{Path, PathBuf};

use reasonix_contract::provider::{Message, Role};

use super::dag::{DagError, load_session_dag_tail_with_limits};
use super::eventlog::SessionReplayLimits;
use super::eventlog::probe::probe_session_event_log_with_limits;
use super::eventlog::replay::{ReplayError, replay_session_event_log_with_limits};
use super::eventlog::{SESSION_EVENT_IMAGE_BLOBS_SCHEMA_VERSION, SESSION_TAIL_BUDGET_BYTES};
use crate::store::session_event_log;

/// The newest messages of a history (Go: `SessionTail`). `messages` starts
/// with the system prompt when the history had one; `dropped` counts what
/// after it was left out.
#[derive(Debug, Clone, Default)]
pub struct SessionTail {
    pub messages: Vec<Message>,
    pub dropped: usize,
}

/// Why a tail could not be read (Go: the errors of `loadSessionTailWithLimits`).
#[derive(Debug, thiserror::Error)]
pub enum SessionTailError {
    #[error("session event log for {path} uses schema {version}; this build supports up to {max}")]
    FutureSchema {
        path: String,
        version: i64,
        max: i64,
    },
    #[error("session event log is damaged; its tail cannot be read safely")]
    Damaged,
    #[error("session event log for {path} could not be read: {source}")]
    Log {
        path: PathBuf,
        #[source]
        source: DagError,
    },
    #[error(transparent)]
    Replay(#[from] ReplayError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads the newest `SESSION_TAIL_BUDGET_BYTES` of the history at
/// `session_path` without changing any file (Go: `LoadSessionTail`).
pub fn load_session_tail(session_path: &Path) -> Result<SessionTail, SessionTailError> {
    load_session_tail_with_limits(
        session_path,
        &SessionReplayLimits::default(),
        SESSION_TAIL_BUDGET_BYTES,
    )
}

/// Reads a tail under explicit replay limits and byte budget (Go:
/// `loadSessionTailWithLimits`).
pub fn load_session_tail_with_limits(
    session_path: &Path,
    limits: &SessionReplayLimits,
    budget: i64,
) -> Result<SessionTail, SessionTailError> {
    let limits = SessionReplayLimits {
        tail_budget: budget,
        ..*limits
    };
    let probe = probe_session_event_log_with_limits(session_path, &limits)?;
    if probe.future_schema {
        return Err(SessionTailError::FutureSchema {
            path: session_path.to_string_lossy().into_owned(),
            version: probe.schema_version,
            max: SESSION_EVENT_IMAGE_BLOBS_SCHEMA_VERSION,
        });
    }
    if probe.dag {
        return load_session_dag_tail_with_limits(session_path, &limits)
            .map(|tail| SessionTail {
                messages: tail.messages,
                dropped: tail.dropped,
            })
            .map_err(|err| SessionTailError::Log {
                path: session_event_log(session_path),
                source: err,
            });
    }
    if probe.native && probe.size > 0 {
        let replay =
            replay_session_event_log_with_limits(&session_event_log(session_path), &limits)?;
        if replay.damaged {
            return Err(SessionTailError::Damaged);
        }
        return Ok(SessionTail {
            messages: replay.msgs,
            dropped: replay.dropped,
        });
    }
    Err(io::Error::from(io::ErrorKind::NotFound).into())
}

/// Tells the model, in the first user message it will see, that earlier turns
/// were not carried over (Go `noteOmittedHistory`). The bracketed sentence
/// persists inside the transcript, so it is copied byte for byte.
pub fn note_omitted_history(messages: &mut [Message], dropped: usize) {
    let Some(message) = messages
        .iter_mut()
        .find(|message| message.role == Role::USER)
    else {
        return;
    };
    message.content = format!(
        "[Host note: this conversation continues from its most recent part; {dropped} earlier \
         messages were too large to carry over and are not shown to you.]\n\n{}",
        message.content
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessionstore::eventlog::test_support::tempdir;
    use std::fs;

    fn message(role: Role, content: &str) -> Message {
        Message {
            role,
            content: content.to_owned(),
            ..Message::default()
        }
    }

    #[test]
    fn the_host_note_prefixes_the_first_user_message_with_the_exact_bytes() {
        let mut msgs = vec![
            message(Role::SYSTEM, "sys"),
            message(Role::USER, "first"),
            message(Role::ASSISTANT, "mid"),
            message(Role::USER, "second"),
        ];
        note_omitted_history(&mut msgs, 7);
        assert_eq!(
            msgs[1].content,
            "[Host note: this conversation continues from its most recent part; 7 earlier \
             messages were too large to carry over and are not shown to you.]\n\nfirst"
        );
        assert_eq!(msgs[0].content, "sys");
        assert_eq!(msgs[2].content, "mid");
        assert_eq!(msgs[3].content, "second");
        let noted = msgs
            .iter()
            .filter(|msg| msg.content.starts_with("[Host note:"))
            .count();
        assert_eq!(noted, 1, "the note is written exactly once");
    }

    #[test]
    fn a_tail_without_a_user_message_carries_no_note() {
        let mut msgs = vec![message(Role::SYSTEM, "sys"), message(Role::ASSISTANT, "a")];
        note_omitted_history(&mut msgs, 3);
        assert_eq!(msgs[0].content, "sys");
        assert_eq!(msgs[1].content, "a");
    }

    fn transcript(dir: &Path) -> PathBuf {
        let path = dir.join("s.jsonl");
        fs::write(&path, "").expect("write transcript placeholder");
        path
    }

    fn write_log(session_path: &Path, body: &str) {
        fs::write(session_event_log(session_path), body.as_bytes()).expect("write event log");
    }

    fn replace_line(messages_json: &str) -> String {
        format!(
            r#"{{"schema_version":1,"type":"replace","messages":{messages_json},"created_at":"2026-01-01T00:00:00Z"}}"#
        )
    }

    #[test]
    fn the_default_budget_is_sixteen_mebibytes() {
        assert_eq!(SESSION_TAIL_BUDGET_BYTES, 16 << 20);
    }

    #[test]
    fn a_tail_that_left_messages_out_says_how_many() {
        let dir = tempdir();
        let path = transcript(dir.path());
        write_log(
            &path,
            &replace_line(
                r#"[{"role":"system","content":"sys"},{"role":"user","content":"one"},{"role":"assistant","content":"mid"},{"role":"user","content":"two"},{"role":"assistant","content":"end"}]"#,
            ),
        );
        let full = load_session_tail_with_limits(&path, &SessionReplayLimits::default(), 1 << 20)
            .expect("whole tail");
        assert_eq!(full.dropped, 0);
        assert_eq!(full.messages.len(), 5);

        let cut = load_session_tail_with_limits(&path, &SessionReplayLimits::default(), 90)
            .expect("cut tail");
        assert!(cut.dropped > 0, "a budget that binds must report it");
        assert_eq!(
            cut.messages[0].role,
            reasonix_contract::provider::Role::SYSTEM
        );
        assert_eq!(
            cut.messages.last().expect("tail keeps the newest").content,
            "end"
        );
        assert!(cut.messages.len() + cut.dropped == 5);
    }

    #[test]
    fn a_newer_schema_refuses_rather_than_reading_a_partial_tail() {
        let dir = tempdir();
        let path = transcript(dir.path());
        write_log(
            &path,
            r#"{"schema_version":99,"type":"replace","messages":[]}"#,
        );
        match load_session_tail(&path) {
            Err(SessionTailError::FutureSchema { version, max, .. }) => {
                assert_eq!(version, 99);
                assert_eq!(max, SESSION_EVENT_IMAGE_BLOBS_SCHEMA_VERSION);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_damaged_log_refuses_instead_of_reporting_a_shorter_history() {
        let dir = tempdir();
        let path = transcript(dir.path());
        write_log(
            &path,
            &format!(
                "{}\nnot-json\n",
                replace_line(r#"[{"role":"user","content":"one"}]"#)
            ),
        );
        let err = load_session_tail(&path).expect_err("a damaged tail cannot be read");
        assert!(matches!(err, SessionTailError::Damaged));
    }

    #[test]
    fn a_session_with_no_event_log_is_absent_not_empty() {
        let dir = tempdir();
        let path = transcript(dir.path());
        let err = load_session_tail(&path).expect_err("no log to read");
        match err {
            SessionTailError::Io(io_err) => {
                assert_eq!(io_err.kind(), io::ErrorKind::NotFound)
            }
            other => panic!("{other:?}"),
        }
    }
}
