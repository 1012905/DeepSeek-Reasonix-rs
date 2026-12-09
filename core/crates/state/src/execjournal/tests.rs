//! The execution journal's evidence (Go: `execjournal/journal_test.go`).

use std::path::Path;

use super::journal::{
    DISPOSITION_ADOPTED, Entry, ExecJournalError, INTERRUPTED_BEFORE_START,
    INTERRUPTED_DURING_EXECUTION, Opening, WorkerSpec, disown, history, interrupted, live, open,
    queue, start,
};
use crate::store::naming::session_execution;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpexecjournal")
        .tempdir_in(&base)
        .expect("create execjournal test temp dir")
}

fn session_path(dir: &Path) -> std::path::PathBuf {
    dir.join("session.jsonl")
}

/// The whole point of the file: a turn is appended when it ends, so the
/// journal has to answer for a delegation whose turn never reached the
/// transcript.
#[test]
fn opening_survives_without_the_turn() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open(
        &path,
        &Opening {
            id: "call/item-1".into(),
            group: "call".into(),
            turn: "turn-a".into(),
            name: "research".into(),
            grant: "read".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    let entries = history(&path);
    assert_eq!(entries.len(), 1);
    let got = &entries[0];
    assert_eq!(got.id, "call/item-1");
    assert_eq!(got.group, "call");
    assert_eq!(got.turn, "turn-a");
    assert_eq!(got.grant, "read");
    assert!(got.open());
}

/// Without the live set every running item would read as interrupted in the
/// process that is running it.
#[test]
fn open_is_not_interrupted_while_this_process_owns_it() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open(
        &path,
        &Opening {
            id: "call/item-1".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    assert!(interrupted(&path).is_empty());
    disown(&path);
    assert_eq!(interrupted(&path).len(), 1);
}

/// An adopted item has no owner to go missing, so reporting it as interrupted
/// would invent work nobody did.
#[test]
fn adopted_opening_is_closed_on_arrival() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open(
        &path,
        &Opening {
            id: "call/item-1".into(),
            disposition: DISPOSITION_ADOPTED.into(),
            adopted_from: "sa_source".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    let entries = history(&path);
    assert_eq!(entries.len(), 1);
    assert!(!entries[0].open());
    disown(&path);
    assert!(interrupted(&path).is_empty());
}

/// A replayed opening must update nothing and fork nothing, or one execution
/// becomes two.
#[test]
fn duplicate_opening_does_not_fork() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open(
        &path,
        &Opening {
            id: "call/item-1".into(),
            name: "first".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    open(
        &path,
        &Opening {
            id: "call/item-1".into(),
            name: "second".into(),
            ..Opening::default()
        },
    )
    .expect("reopen");
    let entries = history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "first");
}

/// A crash mid-write is what this file exists to survive, so a partial last
/// line must not lose the records before it.
#[test]
fn torn_tail_is_skipped() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open(
        &path,
        &Opening {
            id: "call/item-1".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    let journal = session_execution(&path);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&journal)
        .expect("open journal");
    use std::io::Write;
    file.write_all(b"{\"execution\":\"call/item-2\",\"stat")
        .expect("write torn line");
    drop(file);
    let entries = history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "call/item-1");
}

/// A headless run persists nothing, so there is nowhere to record to and that
/// must not be an error.
#[test]
fn no_session_path_records_nothing() {
    open(
        Path::new(""),
        &Opening {
            id: "call/item-1".into(),
            ..Opening::default()
        },
    )
    .expect("open with no session");
    assert!(history(Path::new("")).is_empty());
}

/// Before the transition existed, an item cut mid-execution and one still
/// waiting on a dependency reached the next process as the same fact.
#[test]
fn started_tells_the_two_interruptions_apart() {
    let dir = tempdir();
    let path = session_path(dir.path());
    for id in ["call/ran", "call/waited"] {
        open(
            &path,
            &Opening {
                id: id.into(),
                ..Opening::default()
            },
        )
        .expect("open");
    }
    start(&path, "call/ran").expect("start");
    disown(&path);
    let got: std::collections::HashMap<String, String> = interrupted(&path)
        .into_iter()
        .map(|entry| {
            let kind = entry.interruption().to_string();
            (entry.id, kind)
        })
        .collect();
    assert_eq!(got["call/ran"], INTERRUPTED_DURING_EXECUTION);
    assert_eq!(got["call/waited"], INTERRUPTED_BEFORE_START);
}

/// One opening to one story: an adoption with nobody to have adopted from, or
/// a source on an item that is going to run, are two fields disagreeing.
#[test]
fn adoption_must_name_its_source() {
    let dir = tempdir();
    let cases: Vec<(Opening, bool)> = vec![
        (
            Opening {
                id: "call/a".into(),
                disposition: DISPOSITION_ADOPTED.into(),
                adopted_from: "sa_x".into(),
                ..Opening::default()
            },
            false,
        ),
        (
            Opening {
                id: "call/b".into(),
                disposition: DISPOSITION_ADOPTED.into(),
                ..Opening::default()
            },
            true,
        ),
        (
            Opening {
                id: "call/c".into(),
                adopted_from: "sa_x".into(),
                ..Opening::default()
            },
            true,
        ),
        (
            Opening {
                id: "call/d".into(),
                ..Opening::default()
            },
            false,
        ),
    ];
    for (index, (opening, want_err)) in cases.into_iter().enumerate() {
        let path = dir.path().join(format!("case-{index}.jsonl"));
        let result = open(&path, &opening);
        assert_eq!(result.is_err(), want_err, "opening {:?}", opening.id);
        if want_err {
            assert!(
                history(&path).is_empty(),
                "a refused opening must leave no record"
            );
        }
    }
}

/// An adoption recorded before the source was captured is lossy history, not
/// corruption.
#[test]
fn older_adoption_without_a_source_is_readable() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let journal = session_execution(&path);
    std::fs::write(
        &journal,
        b"{\"execution\":\"call/a\",\"status\":\"open\",\"disposition\":\"adopted\",\"at\":\"2026-01-01T00:00:00Z\"}\n",
    )
    .expect("write");
    let entries = history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].disposition, DISPOSITION_ADOPTED);
    assert_eq!(entries[0].adopted_from, "");
    assert!(!entries[0].open());
}

/// An entry that recorded the worker layer and one written before it existed
/// both read back with empty fields, and they mean different things.
#[test]
fn worker_spec_keeps_its_presence() {
    let dir = tempdir();
    let path = dir.path().join("empty.jsonl");
    open(
        &path,
        &Opening {
            id: "call/a".into(),
            worker: Some(WorkerSpec::default()),
            ..Opening::default()
        },
    )
    .expect("open");
    let got = &history(&path)[0];
    let worker = got.worker.as_ref().expect("worker spec lost its presence");
    assert!(worker.model.is_empty());
    assert!(worker.effort.is_empty());
    disown(&path);

    let path = dir.path().join("effort.jsonl");
    open(
        &path,
        &Opening {
            id: "call/a".into(),
            worker: Some(WorkerSpec {
                model: String::new(),
                effort: "low".into(),
            }),
            ..Opening::default()
        },
    )
    .expect("open");
    let got = &history(&path)[0];
    let worker = got.worker.as_ref().expect("worker spec lost its presence");
    assert!(worker.model.is_empty());
    assert_eq!(worker.effort, "low");
    disown(&path);

    let path = session_path(dir.path());
    let journal = session_execution(&path);
    std::fs::write(
        &journal,
        b"{\"execution\":\"call/a\",\"status\":\"open\",\"at\":\"2026-01-01T00:00:00Z\"}\n",
    )
    .expect("write");
    let got = &history(&path)[0];
    assert!(got.worker.is_none(), "this entry predates the record");
}

/// The first scheduler refusal is recorded once and never rewritten.
#[test]
fn queue_records_the_first_refusal_only() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open(
        &path,
        &Opening {
            id: "call/a".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    queue(&path, "call/a", "slots").expect("queue");
    queue(&path, "call/a", "writers").expect("queue again");
    let entries = history(&path);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].queued());
    assert_eq!(entries[0].cause, "slots");
}

/// A live claim is process-wide and keyed by session, so nothing leaks
/// between conversations.
#[test]
fn live_claims_are_scoped_to_the_session() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let other = dir.path().join("other.jsonl");
    open(
        &path,
        &Opening {
            id: "call/a".into(),
            ..Opening::default()
        },
    )
    .expect("open");
    assert!(live(&path, "call/a"));
    assert!(!live(&other, "call/a"));
    disown(&path);
    assert!(!live(&path, "call/a"));
}

/// A refused opening must not have claimed the execution.
#[test]
fn refused_adoption_leaves_no_claim() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let result = open(
        &path,
        &Opening {
            id: "call/a".into(),
            disposition: DISPOSITION_ADOPTED.into(),
            ..Opening::default()
        },
    );
    assert_eq!(result, Err(ExecJournalError::AdoptedWithoutSource));
    assert!(!live(&path, "call/a"));
}

/// The fold ignores a status it does not name rather than folding it into the
/// nearest one it resembles.
#[test]
fn unknown_statuses_are_ignored() {
    let dir = tempdir();
    let path = session_path(dir.path());
    let journal = session_execution(&path);
    std::fs::write(
        &journal,
        b"{\"execution\":\"call/a\",\"status\":\"open\",\"at\":\"2026-01-01T00:00:00Z\"}\n{\"execution\":\"call/a\",\"status\":\"weird\",\"at\":\"2026-01-02T00:00:00Z\"}\n",
    )
    .expect("write");
    let entries: Vec<Entry> = history(&path);
    assert_eq!(entries.len(), 1);
    assert!(entries[0].open());
}
