//! The controller-side tail fork (Go `internal/session/control/session_tail.go`).
//!
//! These fail without the fork: the store could already read a tail, but
//! nothing turned one into a session, so a history too large to open had no way
//! to carry on and `/session/tail` had no kernel operation to mount.

use std::fs;
use std::path::{Path, PathBuf};

use reasonix_contract::provider::{Message, Role};
use reasonix_session::session_tail::{
    BranchUnavailable, ForkOrigin, ForkSessionTailError, fork_session_tail,
    fork_session_tail_with_limits,
};
use reasonix_state::sessionstore::branch::{
    BRANCH_META_COUNTS_VERSION, BranchMeta, branch_id, load_branch_meta, save_branch_meta,
};
use reasonix_state::sessionstore::eventlog::SessionReplayLimits;
use reasonix_state::sessionstore::session::{Session, load_session};
use reasonix_state::sessionstore::session_tail::{
    load_session_tail, load_session_tail_with_limits,
};
use reasonix_state::store::naming;

/// The session folder a fork writes into, kept alive for one test.
struct Harness {
    dir: tempfile::TempDir,
    folder: String,
}

impl Harness {
    fn new() -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/test-tmp")
            .join("session-tail-fork");
        fs::create_dir_all(&base).unwrap();
        let dir = tempfile::Builder::new()
            .prefix(".tmpfork")
            .tempdir_in(&base)
            .unwrap();
        let folder = dir.path().to_string_lossy().into_owned();
        Self { dir, folder }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The five controller facts Go's `ForkSessionTail` reads off a runtime.
    fn origin(&self) -> ForkOrigin<'_> {
        ForkOrigin {
            session_dir: &self.folder,
            label: "mimo-pro",
            workspace_root: "C:/work/site",
            model: "deepseek/mimo-pro",
            agent_preset: "balanced",
        }
    }
}

fn message(role: Role, content: &str) -> Message {
    Message {
        role,
        content: content.to_owned(),
        ..Message::default()
    }
}

/// A source whose replayed transcript is `[sys, user, assistant, user,
/// assistant]` — the shape the store's own tail test cuts a budget on.
fn source_session(dir: &Path) -> PathBuf {
    let path = dir.join("source.jsonl");
    let session = Session::new("sys");
    session.add(message(Role::USER, "one"));
    session.add(message(Role::ASSISTANT, "mid"));
    session.add(message(Role::USER, "two"));
    session.add(message(Role::ASSISTANT, "end"));
    session.save(&path.to_string_lossy()).expect("write source");
    path
}

/// A transcript whose branch sidecar is gone — what a session predating it, or
/// one whose marker the cleanup sweep withdrew, reads as.
fn unmetad_source(dir: &Path) -> PathBuf {
    let source = source_session(dir);
    fs::remove_file(naming::session_meta(&source)).expect("withdraw the sidecar");
    assert!(
        load_branch_meta(&source).expect("sidecar reads").is_none(),
        "the defaults are only owed to a source with no sidecar"
    );
    source
}

fn source_meta(fields: BranchMeta) -> BranchMeta {
    BranchMeta {
        parent_id: "earlier".to_owned(),
        ..fields
    }
}

fn contents(session_path: &Path) -> Vec<String> {
    load_session(&session_path.to_string_lossy())
        .expect("read back")
        .snapshot()
        .into_iter()
        .map(|message| message.content)
        .collect()
}

fn forked_meta(path: &Path) -> BranchMeta {
    load_branch_meta(path)
        .expect("sidecar reads")
        .expect("the fork carries a branch sidecar")
}

fn user_turns(messages: &[Message]) -> i64 {
    messages
        .iter()
        .filter(|message| message.role == Role::USER && !message.host_authored)
        .count() as i64
}

#[test]
fn the_fork_leaves_the_source_and_its_sidecars_byte_identical() {
    let h = Harness::new();
    let source = source_session(h.path());
    save_branch_meta(&source, source_meta(BranchMeta::default())).expect("source sidecar");
    let transcript = fs::read(&source).expect("source transcript");
    let event_log =
        fs::read(reasonix_state::store::session_event_log(&source)).expect("source log");
    let sidecar = fs::read(naming::session_meta(&source)).expect("source sidecar");

    let (text, dropped) = fork_session_tail(&h.origin(), &source).expect("fork");
    assert_eq!(dropped, 0);
    assert_ne!(Path::new(&text), source);

    assert_eq!(fs::read(&source).expect("source after"), transcript);
    assert_eq!(
        fs::read(reasonix_state::store::session_event_log(&source)).expect("log after"),
        event_log
    );
    assert_eq!(
        fs::read(naming::session_meta(&source)).expect("sidecar after"),
        sidecar
    );
    assert!(
        !naming::session_cleanup_pending(Path::new(&text)).exists(),
        "a landed fork is not pending cleanup"
    );
}

#[test]
fn the_fork_lands_at_the_new_session_pattern_and_replays_the_tail() {
    let h = Harness::new();
    let source = source_session(h.path());
    let tail = load_session_tail(&source).expect("tail reads");

    let (text, dropped) = fork_session_tail(&h.origin(), &source).expect("fork");
    let path = PathBuf::from(&text);
    assert_eq!(dropped, tail.dropped);
    assert_eq!(path.parent(), Some(h.path()));
    assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("jsonl"));
    let stem = path
        .file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned();
    assert!(stem.ends_with("-mimo-pro"), "the label is the slug: {stem}");

    let expected: Vec<String> = tail
        .messages
        .iter()
        .map(|message| message.content.clone())
        .collect();
    assert_eq!(contents(&path), expected);
}

#[test]
fn a_dropped_tail_notates_the_first_user_message_exactly_once() {
    let h = Harness::new();
    let source = source_session(h.path());
    let limits = SessionReplayLimits::default();
    // A budget that cuts inside the newest turn pair keeps a user turn: the note
    // has nowhere to go in a tail made only of a system prompt and an answer.
    let cut = load_session_tail_with_limits(&source, &limits, 135).expect("the budget cuts");
    assert!(cut.dropped > 0, "a budget that binds must report it");
    let first_user = cut
        .messages
        .iter()
        .position(|message| message.role == Role::USER)
        .expect("a user turn survives the cut");

    let (text, dropped) = fork_session_tail_with_limits(&h.origin(), &source, &limits, 135)
        .expect("a cut tail still forks");
    assert_eq!(dropped, cut.dropped);

    let note = format!(
        "[Host note: this conversation continues from its most recent part; {dropped} earlier \
         messages were too large to carry over and are not shown to you.]\n\n"
    );
    let messages = contents(Path::new(&text));
    assert_eq!(messages.len(), cut.messages.len());
    for (index, content) in messages.iter().enumerate() {
        let original = &cut.messages[index].content;
        if index == first_user {
            assert_eq!(
                content,
                &format!("{note}{original}"),
                "the note is prefixed"
            );
        } else {
            assert_eq!(content, original, "message {index} carries no note");
        }
    }
}

#[test]
fn a_source_without_meta_forks_under_the_agent_defaults() {
    let h = Harness::new();
    let source = unmetad_source(h.path());
    let tail = load_session_tail(&source).expect("tail reads");

    let (text, _) = fork_session_tail(&h.origin(), &source).expect("fork");
    let meta = forked_meta(Path::new(&text));
    assert_eq!(meta.parent_id, branch_id(&source.to_string_lossy()));
    assert_eq!(meta.mode, "agent");
    assert_eq!(meta.model, "deepseek/mimo-pro");
    assert_eq!(meta.agent_preset, "balanced");
    assert_eq!(meta.workspace_root, "C:/work/site");
    assert_eq!(meta.schema_version, BRANCH_META_COUNTS_VERSION);
    assert!(meta.name.is_empty(), "an unnamed source names nothing");
    assert_eq!(meta.turns, user_turns(&tail.messages));
    assert!(!meta.preview.is_empty());
}

#[test]
fn a_source_meta_carries_its_labels_and_model_into_the_fork() {
    let h = Harness::new();
    let source = source_session(h.path());
    save_branch_meta(
        &source,
        source_meta(BranchMeta {
            name: "carry-on".to_owned(),
            workspace_root: "D:/other/site".to_owned(),
            model: "deepseek/other".to_owned(),
            agent_preset: "delivery".to_owned(),
            mode: "plan".to_owned(),
            ..BranchMeta::default()
        }),
    )
    .expect("source sidecar");

    let (text, _) = fork_session_tail(&h.origin(), &source).expect("fork");
    let meta = forked_meta(Path::new(&text));
    assert_eq!(meta.name, "carry-on");
    assert_eq!(meta.workspace_root, "D:/other/site");
    assert_eq!(meta.model, "deepseek/other");
    assert_eq!(meta.agent_preset, "delivery");
    assert_eq!(meta.mode, "plan");
    assert_eq!(meta.parent_id, branch_id(&source.to_string_lossy()));
}

#[test]
fn a_source_meta_without_a_model_leaves_the_running_one() {
    let h = Harness::new();
    let source = source_session(h.path());
    save_branch_meta(
        &source,
        source_meta(BranchMeta {
            name: "titled".to_owned(),
            workspace_root: "D:/other/site".to_owned(),
            mode: "plan".to_owned(),
            ..BranchMeta::default()
        }),
    )
    .expect("source sidecar");

    let (text, _) = fork_session_tail(&h.origin(), &source).expect("fork");
    let meta = forked_meta(Path::new(&text));
    assert_eq!(meta.name, "titled");
    assert_eq!(meta.workspace_root, "D:/other/site");
    assert_eq!(meta.model, "deepseek/mimo-pro");
    assert_eq!(meta.agent_preset, "balanced");
    assert_eq!(meta.mode, "agent");
}

#[test]
fn a_folder_that_persists_nothing_refuses_with_the_typed_identity() {
    let h = Harness::new();
    let source = source_session(h.path());
    let before = fs::read_dir(h.path()).expect("dir").count();
    let blank = ForkOrigin {
        session_dir: "",
        label: "mimo-pro",
        workspace_root: "C:/work/site",
        model: "deepseek/mimo-pro",
        agent_preset: "balanced",
    };

    let err = fork_session_tail(&blank, &source).expect_err("nothing persists here");
    assert!(
        matches!(
            err,
            ForkSessionTailError::BranchUnavailable(BranchUnavailable::NotPersisted)
        ),
        "the refusal is the branch-unavailable identity: {err:?}"
    );
    assert_eq!(fs::read_dir(h.path()).expect("dir after").count(), before);
}

#[test]
fn a_history_beyond_the_replay_budget_keeps_the_limit_identity() {
    let h = Harness::new();
    let source = source_session(h.path());
    let limits = SessionReplayLimits {
        max_records: 0,
        ..SessionReplayLimits::default()
    };

    let err = fork_session_tail_with_limits(&h.origin(), &source, &limits, 1 << 20)
        .expect_err("the log is over budget");
    match &err {
        ForkSessionTailError::ReplayLimit(limit) => assert_eq!(limit.resource, "event_records"),
        other => panic!("a budget breach is not {other:?}"),
    }
    assert!(!matches!(err, ForkSessionTailError::Tail(_)));
}
