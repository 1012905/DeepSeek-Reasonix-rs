//! The rewind-undo execution seam (Go `Controller.UndoRewind`,
//! `internal/session/control/rewind.go:189-214`, served by `POST /rewind/undo`):
//! one entry point that validates the retained offer, runs the store's inverse
//! transaction against the live session, and lands the rewrite.
//!
//! The machine below this seam was ported first and reached nowhere, so what is
//! pinned here is the reach and its two hazards — re-entering an undo whose
//! inverse is still recorded, and acting on an offer the conversation has since
//! outgrown. Both must refuse by identity, with nothing on disk or in the
//! transcript changed by the refused call.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::rewind::RewindCommitRefusal;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::checkpoint::{RewindScope, StoreError, TransactionError};
use reasonix_tools::Registry;

struct RecordingSink {
    events: Mutex<Vec<Event>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
        })
    }

    fn notices(&self) -> Vec<String> {
        self.events
            .lock()
            .expect("sink lock")
            .iter()
            .filter(|event| event.kind == "notice")
            .map(|event| event.text.clone())
            .collect()
    }
}

impl Sink for RecordingSink {
    fn emit(&self, event: Event) {
        self.events.lock().expect("sink lock").push(event);
    }

    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

fn tempdir(tag: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(&format!(".tmpundobind{tag}"))
        .tempdir_in(&base)
        .expect("create undo-bind test temp dir")
}

fn controller(base: &str, session_dir: &str, sink: Arc<dyn Sink>) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", base, "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> =
        Arc::new(build_client(&cfg).expect("build client"));
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "test kernel".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: Arc::new(Registry::new()),
        sink,
        workspace_root: "C:\\work\\proj".to_owned(),
        session_dir: session_dir.to_owned(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_owned(),
        ..Message::default()
    }
}

fn assistant(content: &str) -> Message {
    Message {
        role: Role::ASSISTANT,
        content: content.to_owned(),
        ..Message::default()
    }
}

fn transcript() -> Vec<Message> {
    vec![
        user("the first ask"),
        assistant("the first answer"),
        user("the second ask"),
        assistant("the second answer"),
    ]
}

/// Four messages, one checkpoint turn opened at the boundary the second ask
/// starts, and the conversation rewind landed — the state a rewind card offers
/// `undoRewind` against.
fn landed_rewind(
    tag: &str,
) -> (
    tempfile::TempDir,
    Arc<TurnController>,
    Arc<RecordingSink>,
    String,
) {
    let dir = tempdir(tag);
    let sink = RecordingSink::new();
    let ctrl = controller(
        "http://127.0.0.1:1",
        &dir.path().to_string_lossy(),
        sink.clone(),
    );
    for message in transcript() {
        ctrl.session().add(message);
    }
    ctrl.checkpoint_store()
        .expect("the controller binds a store")
        .begin(0, "the first ask", 2)
        .expect("begin checkpoint");
    let plan = ctrl
        .rewind_prepare(0, RewindScope::Conversation)
        .expect("preview");
    let result = ctrl.rewind_commit(&plan.plan_id).expect("commit");
    assert!(result.ok && result.undo_available, "{result:?}");
    assert_eq!(
        texts(&ctrl),
        vec!["the first ask"],
        "the rewind cut the tail"
    );
    (dir, ctrl, sink, result.transaction_id)
}

/// The conversation the rewind acts on, without the system message the session
/// always carries at its head.
fn texts(ctrl: &TurnController) -> Vec<String> {
    ctrl.session()
        .snapshot()
        .iter()
        .filter(|message| message.role != Role::SYSTEM)
        .map(|message| message.content.clone())
        .collect()
}

#[test]
fn the_controller_executes_the_retained_undo_and_brings_the_cut_back() {
    let (_dir, ctrl, sink, transaction_id) = landed_rewind("land");

    let result = ctrl
        .rewind_undo(&transaction_id)
        .expect("the undo of a landed rewind runs");
    assert!(result.ok, "{result:?}");
    assert!(
        !result.undo_available,
        "an undone rewind leaves nothing further to undo: {result:?}"
    );
    assert_eq!(
        texts(&ctrl),
        transcript()
            .iter()
            .map(|message| message.content.clone())
            .collect::<Vec<_>>(),
        "the undo restored the conversation the rewind cut"
    );
    assert_eq!(
        ctrl.available_undo(),
        None,
        "the retired offer is gone from the read the card renders"
    );
    assert!(
        sink.notices()
            .iter()
            .any(|notice| notice == "undid last rewind"),
        "the shell renders this undo off the notice it names: {:?}",
        sink.notices()
    );
}

/// The crash-reentry question at the boundary the route can actually reach: a
/// second `POST /rewind/undo` for a transaction whose inverse already landed.
/// Re-entering it must not rewrite the transcript twice or restore files that are
/// already right, so the store retires the offer as it commits the inverse
/// (`undo_execute.rs::finish_undo`) and the second call is refused by identity.
#[test]
fn replaying_the_same_undo_is_refused_and_changes_nothing() {
    let (_dir, ctrl, _sink, transaction_id) = landed_rewind("replay");
    let landed = ctrl
        .rewind_undo(&transaction_id)
        .expect("the first undo lands")
        .transaction_id;
    let after_undo = texts(&ctrl);

    let refusal = ctrl
        .rewind_undo(&transaction_id)
        .expect_err("an offer that was consumed is not live");
    assert_eq!(
        refusal,
        RewindCommitRefusal::UndoNotAvailable {
            transaction_id: transaction_id.clone()
        }
    );
    assert_eq!(
        texts(&ctrl),
        after_undo,
        "the refused replay rewrote the transcript again"
    );
    assert!(
        !landed.is_empty(),
        "the executed inverse names its own transaction"
    );
}

/// An offer goes stale by the store's own rule, not by a revision guess: opening
/// the next checkpoint turn (`Store::begin`, the first thing
/// `TurnController::open_checkpoint_turn` does for a submitted turn) marks the
/// recorded rewind `Invalidated` and drops the slot. The undo must then refuse by
/// the transaction id it was handed, because restoring that offer's forward
/// conversation would silently discard what the newer turn added.
#[test]
fn a_newer_checkpoint_turn_invalidates_the_offer_by_identity() {
    let (_dir, ctrl, _sink, transaction_id) = landed_rewind("turn");
    let store = ctrl.checkpoint_store().expect("store");
    store
        .begin(1, "the turn after the rewind", 2)
        .expect("begin");
    ctrl.session().add(user("what the newer turn added"));

    let refusal = ctrl
        .rewind_undo(&transaction_id)
        .expect_err("the offer died with the turn that followed it");
    assert_eq!(
        refusal,
        RewindCommitRefusal::UndoNotAvailable { transaction_id }
    );
    assert_eq!(
        texts(&ctrl).last().expect("the newer message"),
        "what the newer turn added",
        "a refused undo must not reach the conversation"
    );
}

/// A resumed transcript replaces the conversation without a turn running, so the
/// checkpoint turn lifecycle never fires. The offer it leaves behind names a
/// conversation this session no longer has, and executing it would overwrite the
/// resumed transcript — so the swap invalidates the offer, the same way a turn and
/// every admitted file write do.
#[test]
fn a_resumed_transcript_invalidates_the_undo_offer() {
    let dir = tempdir("resume");
    let sink = RecordingSink::new();
    let ctrl = controller(
        "http://127.0.0.1:1",
        &dir.path().to_string_lossy(),
        sink.clone(),
    );
    for message in transcript() {
        ctrl.session().add(message);
    }
    ctrl.checkpoint_store()
        .expect("store")
        .begin(0, "the first ask", 2)
        .expect("begin checkpoint");
    let plan = ctrl
        .rewind_prepare(0, RewindScope::Conversation)
        .expect("preview");
    let transaction_id = ctrl
        .rewind_commit(&plan.plan_id)
        .expect("commit")
        .transaction_id;

    let other = dir.path().join("resumed.jsonl");
    let source = reasonix_state::sessionstore::Session::new("system");
    for message in [user("a different conversation"), assistant("its answer")] {
        source.add(message);
    }
    source
        .save(other.to_string_lossy().as_ref())
        .expect("save the resumed transcript");
    ctrl.resume_transcript(other.to_string_lossy().as_ref())
        .expect("resume");
    assert_eq!(texts(&ctrl), vec!["a different conversation", "its answer"]);

    let refusal = ctrl
        .rewind_undo(&transaction_id)
        .expect_err("the resumed transcript is not the one the offer restores");
    assert_eq!(
        refusal,
        RewindCommitRefusal::UndoNotAvailable { transaction_id }
    );
    assert_eq!(
        texts(&ctrl),
        vec!["a different conversation", "its answer"],
        "a refused undo restored the pre-resume conversation"
    );
}

/// While a turn owns the session its transcript is still growing, so no boundary
/// is stable to restore to — the same reason `available_undo` answers the absence.
#[test]
fn an_undo_is_refused_while_a_turn_owns_the_session() {
    let (_dir, ctrl, _sink, transaction_id) = landed_rewind("running");
    assert!(ctrl.try_admit(), "the turn is admitted");

    assert_eq!(
        ctrl.available_undo(),
        None,
        "the read offers nothing while a turn owns the session"
    );
    let refusal = ctrl
        .rewind_undo(&transaction_id)
        .expect_err("the write refuses the same question");
    assert_eq!(refusal, RewindCommitRefusal::TurnRunning);
    assert_eq!(
        texts(&ctrl),
        vec!["the first ask"],
        "the refused undo rewrote the transcript under the running turn"
    );
}

/// What an undo of a rewind that never happened, or one whose inverse is still
/// recorded and awaiting recovery, answers with: two identities a caller must tell
/// apart, because a consumed offer is nothing left to do while a recorded inverse
/// means the boundary is frozen until recovery settles it.
#[test]
fn the_store_identities_reach_the_controller_as_their_own_refusals() {
    let cases: Vec<(TransactionError, RewindCommitRefusal)> = vec![
        (
            TransactionError::UndoNotAvailable {
                transaction_id: "tx-gone".to_owned(),
            },
            RewindCommitRefusal::UndoNotAvailable {
                transaction_id: "tx-gone".to_owned(),
            },
        ),
        (
            TransactionError::Store(StoreError::UndoRecoveryPending),
            RewindCommitRefusal::UndoRecoveryPending,
        ),
        (
            TransactionError::UndoFileConflicts(Vec::new()),
            RewindCommitRefusal::FileConflicts,
        ),
    ];
    for (error, expected) in cases {
        assert_eq!(RewindCommitRefusal::from(error), expected);
    }
}

/// A session with no landed rewind has nothing to undo, and the answer is the
/// typed absence rather than an empty success the shell would read as a landed
/// undo.
#[test]
fn an_undo_of_a_transaction_no_rewind_left_behind_is_refused_by_identity() {
    let dir = tempdir("nothing");
    let ctrl = controller(
        "http://127.0.0.1:1",
        &dir.path().to_string_lossy(),
        Arc::new(reasonix_agent::sink::Discard),
    );

    let refusal = ctrl
        .rewind_undo("tx-never-committed")
        .expect_err("no offer exists to execute");
    assert_eq!(
        refusal,
        RewindCommitRefusal::UndoNotAvailable {
            transaction_id: "tx-never-committed".to_owned(),
        }
    );
}

/// The revision discipline the sibling commit arms keep: a rewind plan previewed
/// before the undo is measured against a conversation the undo moved, so it cannot
/// be committed afterwards. A landed undo that left the counter alone would let a
/// stale plan apply to the restored transcript.
#[test]
fn a_landed_undo_moves_the_revision_the_next_plan_is_validated_against() {
    let (_dir, ctrl, _sink, transaction_id) = landed_rewind("revision");
    let stale = ctrl
        .rewind_prepare(0, RewindScope::Conversation)
        .expect("preview");

    ctrl.rewind_undo(&transaction_id).expect("undo lands");

    let refusal = ctrl
        .rewind_commit(&stale.plan_id)
        .expect_err("the plan was previewed before the undo moved the conversation");
    assert_eq!(refusal, RewindCommitRefusal::SessionRevisionMismatch);
}
