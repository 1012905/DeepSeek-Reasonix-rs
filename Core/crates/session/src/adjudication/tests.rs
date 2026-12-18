//! The adjudication journal's evidence (Go: `session/control/adjudication_test.go`).

use std::collections::BTreeSet;
use std::path::Path;

use super::{
    BARRIER_CANCELLED, BARRIER_RESOLVED, BARRIER_SUPERSEDED, adjudication_history, adjudications,
    barrier_summary, close_barrier, inherit_interruptions, interrupted_adjudication_context,
    interrupted_adjudications, open_barrier,
};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpadjudication")
        .tempdir_in(&base)
        .expect("create adjudication test temp dir")
}

fn session_path(dir: &Path) -> std::path::PathBuf {
    dir.join("session.jsonl")
}

fn live(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

#[test]
fn an_opened_barrier_is_read_back_as_open() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    let entries = adjudication_history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "ask-1");
    assert_eq!(entries[0].kind, "ask");
    assert_eq!(entries[0].summary, "pick one");
    assert!(entries[0].open());
}

#[test]
fn a_closed_barrier_carries_its_disposition() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    close_barrier(&path, "ask-1", BARRIER_RESOLVED);
    let entries = adjudication_history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].disposition, BARRIER_RESOLVED);
    assert!(!entries[0].open());
}

#[test]
fn the_first_terminal_record_wins_and_a_duplicate_cannot_restate() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    close_barrier(&path, "ask-1", BARRIER_RESOLVED);
    close_barrier(&path, "ask-1", BARRIER_CANCELLED);
    let entries = adjudication_history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].disposition, BARRIER_RESOLVED);
}

#[test]
fn a_duplicate_opening_does_not_fork_an_entry() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "first").expect("open barrier");
    open_barrier(&path, "ask-1", "ask", "second").expect("open barrier");
    let entries = adjudication_history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].summary, "first");
}

#[test]
fn a_terminal_record_alone_invents_no_history() {
    let dir = tempdir();
    let path = session_path(dir.path());
    close_barrier(&path, "ask-1", BARRIER_RESOLVED);
    assert!(adjudication_history(&path).is_empty());
}

#[test]
fn an_unreadable_line_is_skipped() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    let journal = reasonix_state::store::naming::session_adjudication(&path);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&journal)
        .expect("open journal");
    use std::io::Write;
    file.write_all(b"{\"barrier\":\"ask-2\",\"stat")
        .expect("write torn line");
    drop(file);
    let entries = adjudication_history(&path);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].id, "ask-1");
}

#[test]
fn an_open_barrier_with_a_live_owner_is_not_an_interruption() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    assert!(interrupted_adjudications(&path, &live(&["ask-1"])).is_empty());
    assert_eq!(interrupted_adjudications(&path, &live(&[])).len(), 1);
}

#[test]
fn the_listing_splits_active_from_history() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    open_barrier(&path, "ask-2", "ask", "pick two").expect("open barrier");
    close_barrier(&path, "ask-2", BARRIER_RESOLVED);
    let (active, history) = adjudications(&path, &live(&[]));
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, "ask-1");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, "ask-2");
}

#[test]
fn inheriting_records_the_handover_and_names_the_successor() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    let inherited = inherit_interruptions(&path, "turn-9", &live(&[]));
    assert_eq!(inherited, 1);
    let entries = adjudication_history(&path);
    assert_eq!(entries[0].disposition, BARRIER_SUPERSEDED);
    assert_eq!(entries[0].superseded_by, "turn-9");
}

#[test]
fn the_context_block_names_every_interrupted_barrier() {
    let dir = tempdir();
    let path = session_path(dir.path());
    open_barrier(&path, "ask-1", "ask", "pick one").expect("open barrier");
    let block = interrupted_adjudication_context(&path, &live(&[]), "")
        .expect("a block for the interrupted barrier");
    assert!(block.starts_with("<interrupted-adjudication>\n"));
    assert!(block.contains("- ask: pick one"));
    assert!(block.ends_with("</interrupted-adjudication>"));
    assert!(block.contains("any action still wanted has to be proposed again"));
}

#[test]
fn no_interruption_means_no_context_block() {
    let dir = tempdir();
    let path = session_path(dir.path());
    assert!(interrupted_adjudication_context(&path, &live(&[]), "").is_none());
}

#[test]
fn the_summary_prefers_the_prompt_and_falls_back_to_the_header() {
    let summary = barrier_summary(&[
        ("  choose  ".to_string(), "header one".to_string()),
        ("".to_string(), "  header two  ".to_string()),
    ]);
    assert_eq!(summary, "choose / header two");
    assert_eq!(barrier_summary(&[]), "");
}

/// The controller-side fold must emit the invalidation even when the append
/// fails: clients re-read, and a lost event is a silent stale list (Go emits
/// unconditionally at adjudication.go:73-97).
#[test]
fn the_barrier_log_invalidates_even_when_the_append_fails() {
    use super::BarrierLog;
    use reasonix_agent::approval::BarrierEnd;
    use reasonix_agent::sink::Sink;
    use reasonix_contract::eventwire::event::Event;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Frames(Mutex<Vec<String>>);
    impl Sink for Frames {
        fn emit(&self, e: Event) {
            self.0.lock().expect("frames lock").push(e.kind.clone());
        }

        fn record_memory_recall(&self, _a: reasonix_contract::memory_recall::MemoryRecallAudit) {}
    }

    let frames = Arc::new(Frames::default());
    let missing = Arc::new(Mutex::new(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join("target")
            .join("test-tmp")
            .join(".missing-barrier-dir")
            .join("s.jsonl")
            .to_string_lossy()
            .into_owned(),
    ));
    let log = BarrierLog::new(missing, frames.clone());
    let questions = [reasonix_contract::eventwire::ask::AskQuestion {
        prompt: "pick one".to_owned(),
        header: "Pick".to_owned(),
        ..Default::default()
    }];
    assert!(
        reasonix_agent::approval::AskBarriers::opened(
            &*log,
            "ask-9",
            super::BARRIER_OPEN,
            &questions,
        )
        .is_err(),
        "an unwritable journal is reported, not swallowed"
    );
    reasonix_agent::approval::AskBarriers::closed(&*log, "ask-9", BarrierEnd::TimedOut);
    assert_eq!(
        *frames.0.lock().expect("frames lock"),
        [
            "adjudications_changed".to_owned(),
            "adjudications_changed".to_owned()
        ],
        "one payload-free frame per attempted move"
    );
}
