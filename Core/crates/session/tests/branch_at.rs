//! The branch cut at the controller seam (Go `internal/session/control/branch_at.go`
//! and its tests). Each arm here is a cut the conversation can or cannot make,
//! asserted against the bytes that land on disk, because a branch that silently
//! copied the wrong prefix looks identical to a correct one until someone opens
//! it and finds the future in it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::branch_at::BranchAtError;
use reasonix_session::controller::Controller;
use reasonix_session::session_tail::BranchUnavailable;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::checkpoint::Store;
use reasonix_state::sessionstore::branch::{BranchMeta, branch_id};
use reasonix_state::sessionstore::session::load_session;
use reasonix_state::store::naming;
use reasonix_tools::Registry;
use reasonix_tools::builtin::jobs::Manager as JobManager;

/// Canned SSE answer carrying one text delta.
fn answer(text: &str) -> Vec<u8> {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    let frame = format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#);
    let usage = r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}}"#;
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for payload in [&frame, usage, "[DONE]"] {
        let line = format!("data: {payload}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).as_bytes());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

/// The scratch folder one branch test writes into. The tree's own test-tmp base
/// keeps these off the OS temp store the way the sibling suites do.
fn folder(name: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("test-tmp base");
    tempfile::Builder::new()
        .prefix(&format!(".tmpbranch{name}-"))
        .tempdir_in(&base)
        .expect("branch test dir")
}

struct Harness {
    dir: tempfile::TempDir,
    ctrl: Arc<TurnController>,
}

impl Harness {
    /// A runtime that persists, over `answers`' worth of provider turns.
    async fn new(name: &str, answers: Vec<Vec<u8>>) -> Self {
        let dir = folder(name);
        let base = reasonix_testkit::relay::scripted(answers).await.base;
        let mut cfg = ClientConfig::new("relay", &base, "m");
        cfg.api_key = "k".to_owned();
        let provider: Arc<dyn reasonix_provider::Provider> =
            Arc::new(build_client(&cfg).expect("build client"));
        let ctrl = TurnController::new(TurnControllerParts {
            config: AgentConfig {
                model_ref: "relay/m".to_owned(),
                system_prompt: "You are the test kernel.".to_owned(),
                retry_backoff: Some(Duration::ZERO),
                ..AgentConfig::default()
            },
            provider,
            registry: Arc::new(Registry::new()),
            sink: Arc::new(Discard),
            workspace_root: "C:\\work\\proj".to_owned(),
            session_dir: dir.path().to_string_lossy().into_owned(),
            label: "m".to_owned(),
            approval: None,
            policy: Policy::default(),
            memory: None,
        });
        Self { dir, ctrl }
    }

    /// Two real turns, so both boundaries come from the checkpoint opening a
    /// production turn makes rather than from a fixture.
    async fn two_turns(name: &str) -> Self {
        let h = Self::new(name, vec![answer("first answer"), answer("second answer")]).await;
        for prompt in ["first prompt", "second prompt"] {
            let receipt = h.ctrl.submit(prompt).await.expect("the turn is admitted");
            assert!(
                !receipt.cancelled,
                "the scripted answer ended in a cancellation"
            );
        }
        h
    }

    fn bounds(&self) -> BTreeMap<i64, i64> {
        self.ctrl
            .checkpoint_store()
            .expect("the runtime persists checkpoints")
            .bounds()
    }

    /// The recorded turns, oldest first.
    fn turns(&self) -> Vec<i64> {
        self.bounds().keys().copied().collect()
    }

    fn source(&self) -> PathBuf {
        PathBuf::from(self.ctrl.session_path())
    }
}

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_owned(),
        raw_content: content.to_owned(),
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

fn saved(path: &Path) -> Vec<Message> {
    load_session(&path.to_string_lossy())
        .expect("the branch reads back")
        .snapshot()
}

fn contents(path: &Path) -> Vec<String> {
    saved(path).into_iter().map(|m| m.content).collect()
}

fn branch_meta(path: &Path) -> BranchMeta {
    reasonix_state::sessionstore::branch::load_branch_meta(path)
        .expect("sidecar reads")
        .expect("a branch carries a sidecar")
}

/// Go `TestBranchAtKeepsTheChosenTurnAndNothingAfterIt`: the cut is exactly the
/// turns before the next recorded one, and the source is left whole.
#[tokio::test]
async fn a_cut_keeps_the_chosen_turn_and_nothing_after_it() {
    let h = Harness::two_turns("cut").await;
    let turns = h.turns();
    assert_eq!(turns.len(), 2, "two turns ran, so two boundaries exist");
    let second_start = *h.bounds().get(&turns[1]).expect("turn 2 has a start");
    let parent = h.source();
    let total = h.ctrl.session().len();

    let path = h
        .ctrl
        .branch_at(turns[0], "first answer, another way")
        .expect("the first turn branches");
    assert!(!path.is_empty());
    let branch = PathBuf::from(&path);
    assert_ne!(branch, parent, "the branch is a new session file");
    assert_eq!(
        branch.parent(),
        parent.parent(),
        "the branch lands beside its source"
    );

    let msgs = saved(&branch);
    assert_eq!(
        msgs.len() as i64,
        second_start,
        "the branch holds the first turn whole and none of the second"
    );
    assert_eq!(
        h.ctrl.session_path(),
        parent.to_string_lossy(),
        "the source keeps its own transcript"
    );
    assert_eq!(h.ctrl.session().len(), total, "the source kept its turns");

    let meta = branch_meta(&branch);
    assert_eq!(meta.parent_id, branch_id(&parent.to_string_lossy()));
    assert_eq!(meta.custom_title, "first answer, another way");
    assert_eq!(meta.name, "first answer, another way");
    assert_eq!(meta.mode, "agent");
    assert_eq!(
        meta.model,
        h.ctrl.model_ref(),
        "the branch carries the ref the runtime runs on"
    );
}

/// Go `TestBranchAtTheLastTurnTakesTheWholeConversation`: the newest recorded
/// turn has no later boundary, so its end is the tip.
#[tokio::test]
async fn a_cut_at_the_newest_turn_takes_the_whole_conversation() {
    let h = Harness::two_turns("tip").await;
    let newest = *h.turns().last().expect("a turn was recorded");
    let total = h.ctrl.session().len();

    let path = h
        .ctrl
        .branch_at(newest, "")
        .expect("the newest turn branches");
    assert_eq!(
        saved(Path::new(&path)).len(),
        total,
        "the branch is the whole conversation"
    );
}

/// Go `TestBranchAtAnUnknownTurnIsRefusedWithAnIdentity`: a turn the store never
/// recorded is a refusal, not a cut at the tip.
#[tokio::test]
async fn a_turn_no_boundary_names_is_refused_with_an_identity() {
    let h = Harness::two_turns("unknown").await;
    let before = std::fs::read_dir(h.dir.path()).expect("dir").count();

    let err = h
        .ctrl
        .branch_at(99, "x")
        .expect_err("nothing was recorded for that turn");
    assert!(
        matches!(
            err,
            BranchAtError::Unavailable {
                turn: 99,
                reason: BranchUnavailable::NoLiveBoundary
            }
        ),
        "an unrecorded turn is the no-boundary identity: {err:?}"
    );
    assert_eq!(
        std::fs::read_dir(h.dir.path()).expect("dir after").count(),
        before,
        "a refused cut writes no session"
    );
}

/// Go's `c.sessionDir == ""` guard: with nowhere to put a new transcript the
/// refusal is typed, and the branch is not half-built somewhere else.
#[tokio::test]
async fn a_runtime_that_persists_nothing_refuses_the_cut() {
    let dir = folder("unpersisted");
    let base = reasonix_testkit::relay::scripted(vec![answer("only answer")])
        .await
        .base;
    let mut cfg = ClientConfig::new("relay", &base, "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> =
        Arc::new(build_client(&cfg).expect("build client"));
    let ctrl = TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry: Arc::new(Registry::new()),
        sink: Arc::new(Discard),
        workspace_root: dir.path().join("ws").to_string_lossy().into_owned(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    });
    ctrl.submit("a prompt").await.expect("the turn runs");
    let turn = ctrl
        .checkpoint_store()
        .expect("store")
        .bounds()
        .keys()
        .copied()
        .next()
        .expect("the turn recorded a boundary");

    let err = ctrl
        .branch_at(turn, "x")
        .expect_err("no folder was given for a branch");
    assert!(
        matches!(
            err,
            BranchAtError::Unavailable {
                reason: BranchUnavailable::NotPersisted,
                ..
            }
        ),
        "an unpersisted runtime is its own refusal: {err:?}"
    );
}

/// Go `TestBranchAtClosedTurnWhileALaterTurnRuns`: while a later turn runs, an
/// earlier closed turn still branches, the newest closed turn branches to its
/// own start, and the running turn — whose end is still moving — does not.
#[tokio::test]
async fn a_closed_turn_branches_while_a_later_turn_runs() {
    let h = Harness::two_turns("running").await;
    let turns = h.turns();
    let (first, second) = (turns[0], turns[1]);
    let second_start = *h.bounds().get(&second).expect("turn 2 has a start");

    // The turn a frontend is mid-way through: admitted through the same gate
    // `submit` takes, with the boundary and the prompt a production turn
    // records, and no answer yet.
    let store = h.ctrl.checkpoint_store().expect("store");
    let before = h.ctrl.session().len();
    let third = store.next_turn();
    let (start, total) = {
        h.ctrl.session().add(user("third prompt"));
        store
            .begin(third, "third prompt", i64::try_from(before).unwrap_or(0))
            .expect("the boundary opens");
        (i64::try_from(before).unwrap_or(0), h.ctrl.session().len())
    };
    assert!(h.ctrl.try_admit(), "the later turn is admitted");
    assert!(h.ctrl.running(), "the controller reads as mid-turn");
    assert_eq!(start, i64::try_from(total - 1).unwrap_or(0));

    let path = h
        .ctrl
        .branch_at(first, "")
        .expect("a closed turn branches mid-run");
    assert_eq!(
        saved(Path::new(&path)).len() as i64,
        second_start,
        "the cut is the first turn only"
    );

    let path = h
        .ctrl
        .branch_at(second, "")
        .expect("the newest closed turn branches too");
    assert_eq!(
        saved(Path::new(&path)).len() as i64,
        start,
        "the second turn's cut is where the third prompt starts"
    );

    let err = h
        .ctrl
        .branch_at(third, "")
        .expect_err("the running turn's end is still moving");
    assert!(
        matches!(err, BranchAtError::TurnRunning),
        "a cut inside the running turn is a busy answer: {err:?}"
    );
    assert_eq!(
        h.ctrl.session().len(),
        total,
        "branching a closed turn left the running conversation alone"
    );
}

/// Go `TestBranchAtClosedTurnRefusesABoundaryThatNamesAnotherMessage`, both of
/// its shapes: a boundary whose message was replaced, and one an earlier rewrite
/// shifted off its prompt.
#[tokio::test]
async fn a_boundary_that_names_another_prompt_is_stale() {
    let h = Harness::two_turns("stale").await;
    let turns = h.turns();
    let store = h.ctrl.checkpoint_store().expect("store");
    let before = h.ctrl.session().len();
    let third = store.next_turn();
    h.ctrl.session().add(user("third prompt"));
    store
        .begin(third, "third prompt", i64::try_from(before).unwrap_or(0))
        .expect("the boundary opens");
    let at = i64::try_from(before).unwrap_or(0);
    assert!(h.ctrl.try_admit(), "the later turn is admitted");

    // The recorded boundary now holds somebody else's prompt.
    let mut msgs = h.ctrl.session().snapshot();
    msgs[at as usize] = user("someone else's prompt");
    h.ctrl.session().replace(msgs);
    let err = h
        .ctrl
        .branch_at(turns[1], "")
        .expect_err("a boundary over a foreign prompt cannot cut");
    assert!(
        matches!(
            err,
            BranchAtError::Unavailable {
                turn,
                reason: BranchUnavailable::Stale
            } if turn == turns[1]
        ),
        "a mismatched boundary is its own identity: {err:?}"
    );

    // The prompt is back where it belongs, then an earlier insert shifts every
    // recorded index off its message.
    let mut msgs = h.ctrl.session().snapshot();
    msgs[at as usize] = user("third prompt");
    msgs.insert(0, user("inserted"));
    h.ctrl.session().replace(msgs);
    let err = h
        .ctrl
        .branch_at(turns[0], "")
        .expect_err("a shifted boundary cannot cut either");
    assert!(
        matches!(
            err,
            BranchAtError::Unavailable {
                reason: BranchUnavailable::Stale,
                ..
            }
        ),
        "a boundary an earlier rewrite moved is stale: {err:?}"
    );
}

/// A turn the transcript no longer reaches — the condition the rewind side
/// already refuses a plan against — answers `CompactedPast` rather than copying
/// the whole remaining log under the name of an older turn.
#[tokio::test]
async fn a_turn_the_transcript_no_longer_reaches_is_not_cut_at_the_tip() {
    let h = Harness::two_turns("compacted").await;
    let turns = h.turns();
    let second_start = *h.bounds().get(&turns[1]).expect("turn 2 has a start");

    // A transcript shrunk below the recorded boundary, which is what a fold that
    // rewrote the log leaves behind.
    let kept: Vec<Message> = h
        .ctrl
        .session()
        .snapshot()
        .into_iter()
        .take(second_start as usize - 1)
        .collect();
    assert!((second_start as usize - 1) < h.ctrl.session().len());
    h.ctrl.session().replace(kept);

    let err = h
        .ctrl
        .branch_at(turns[1], "")
        .expect_err("that turn is no longer in the conversation");
    assert!(
        matches!(
            err,
            BranchAtError::Unavailable {
                reason: BranchUnavailable::CompactedPast,
                ..
            }
        ),
        "a boundary past the log is its own identity: {err:?}"
    );
}

/// The cut leaves the source's own artifacts untouched — the branch is a copy,
/// not a move, and nothing rewinds the session it was taken from.
#[tokio::test]
async fn the_cut_leaves_the_source_transcript_and_boundaries_byte_identical() {
    let h = Harness::two_turns("untouched").await;
    let source = h.source();
    let transcript = std::fs::read(&source).expect("source transcript");
    let sidecar = std::fs::read(naming::session_meta(&source)).expect("source sidecar");
    let checkpoints = h
        .ctrl
        .checkpoint_store()
        .expect("store")
        .list()
        .into_iter()
        .map(|meta| (meta.turn, meta.msg_index, meta.prompt))
        .collect::<Vec<_>>();
    let turns = h.turns();

    let path = h.ctrl.branch_at(turns[0], "sibling").expect("branch");
    let branch = Path::new(&path);

    assert_eq!(std::fs::read(&source).expect("source after"), transcript);
    assert_eq!(
        std::fs::read(naming::session_meta(&source)).expect("sidecar after"),
        sidecar
    );
    assert_eq!(
        h.ctrl
            .checkpoint_store()
            .expect("store")
            .list()
            .into_iter()
            .map(|meta| (meta.turn, meta.msg_index, meta.prompt))
            .collect::<Vec<_>>(),
        checkpoints,
        "the source's boundaries are the branch's, not moved out of it"
    );
    assert_ne!(contents(branch), contents(&source));
    assert!(
        !naming::session_cleanup_pending(branch).exists(),
        "a landed branch is not pending cleanup"
    );
}

/// Go `TestABranchIsListedBesideItsSourceUnderItsOwnTitle`: the name is the
/// branch's own, trimmed, and never the source's; a blank one titles nothing.
#[tokio::test]
async fn a_branch_carries_its_own_trimmed_title_and_not_its_sources() {
    let h = Harness::two_turns("title").await;
    let turns = h.turns();
    let source = h.source();
    reasonix_state::sessionstore::branch::rename_session(&source, "the source")
        .expect("source titled");

    let path = h
        .ctrl
        .branch_at(turns[0], "  the other way  ")
        .expect("branch");
    let meta = branch_meta(Path::new(&path));
    assert_eq!(meta.custom_title, "the other way");
    assert_eq!(meta.name, "the other way");
    assert_ne!(
        meta.custom_title,
        branch_meta(&source).custom_title,
        "a branch does not borrow its source's title"
    );

    let unnamed = h.ctrl.branch_at(turns[0], "   ").expect("an unnamed cut");
    assert!(
        branch_meta(Path::new(&unnamed)).custom_title.is_empty(),
        "a name that is only whitespace titles nothing"
    );
}

/// A second cut of the same turn is another session, not a collision: paths are
/// allocated per branch, so two siblings of one source both land.
#[tokio::test]
async fn two_cuts_of_one_turn_are_two_sessions() {
    let h = Harness::two_turns("siblings").await;
    let turns = h.turns();
    let expected = *h.bounds().get(&turns[1]).expect("turn 2 has a start");

    let first = h.ctrl.branch_at(turns[0], "one").expect("first branch");
    let second = h.ctrl.branch_at(turns[0], "two").expect("second branch");
    assert_ne!(first, second);
    for path in [&first, &second] {
        assert_eq!(
            saved(Path::new(path)).len() as i64,
            expected,
            "{path} holds the same prefix"
        );
    }
    assert_eq!(
        branch_meta(Path::new(&first)).custom_title,
        "one",
        "the second cut did not overwrite the first"
    );
}

/// Go's `hasUnfinishedSessionJobs` arm: a session whose background work is still
/// running is busy even though no turn owns the transcript, because the job's
/// output would land after the cut.
#[tokio::test]
async fn unfinished_session_jobs_refuse_the_cut_as_running() {
    let h = Harness::two_turns("jobs").await;
    let turns = h.turns();
    let table = Arc::new(JobManager::default());
    table
        .start(
            &branch_id(&h.ctrl.session_path()),
            "bash",
            "npm test",
            Default::default(),
            1_700_000_000_000,
        )
        .expect("the row validates");
    h.ctrl
        .bind_job_table(reasonix_session::seams::JobTablePort::new(table));
    assert!(
        h.ctrl
            .job_table()
            .expect("table")
            .has_unfinished_for_session(&branch_id(&h.ctrl.session_path())),
        "the fixture left a job unfinished"
    );

    let err = h
        .ctrl
        .branch_at(turns[0], "")
        .expect_err("the session still has work running");
    assert!(
        matches!(err, BranchAtError::TurnRunning),
        "unfinished jobs answer busy: {err:?}"
    );
}

/// A branch carries the boundaries inside its own cut, so reopening it can
/// still rewind, and carries none of what came after (Go
/// `TestBranchAtClosedTurnCopiesCheckpointsAndSettings` and the copy's own
/// `ForkCopied` marker).
#[tokio::test]
async fn the_cut_carries_only_the_boundaries_inside_it() {
    let h = Harness::two_turns("copied").await;
    let turns = h.turns();
    let second_start = *h.bounds().get(&turns[1]).expect("turn 2 has a start");

    let path = h.ctrl.branch_at(turns[0], "").expect("branch");
    let branch = Path::new(&path);
    let checkpoints = naming::session_checkpoint_dir(branch);
    let copied = Store::new(Some(&checkpoints), Path::new(&h.ctrl.workspace_root())).list();

    let source_start = *h.bounds().get(&turns[0]).expect("turn 1 has a start");
    assert_eq!(
        copied
            .iter()
            .map(|meta| (meta.turn, meta.msg_index))
            .collect::<Vec<_>>(),
        vec![(turns[0], source_start)],
        "the branch holds the turns inside its cut and nothing past them"
    );
    assert!(
        copied.iter().all(|meta| meta.fork_copied),
        "a copied boundary is marked as one, so the branch's own turns continue past it"
    );
    assert_eq!(saved(branch).len() as i64, second_start);
    assert_eq!(
        h.ctrl
            .checkpoint_store()
            .expect("store")
            .bounds()
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        turns,
        "the source still owns every boundary"
    );
}

/// What the cut guarantees about the projection fold, and what it does not:
/// the branch carries the source's compaction sidecar only while its own
/// messages still cover the recorded prefix, and a fold that reaches past the
/// cut is dropped rather than guessed at. The carry-over is best-effort by
/// construction — a branch whose fold could not travel still lands.
#[tokio::test]
async fn a_fold_travels_only_while_the_cut_still_covers_it() {
    use reasonix_state::sessionstore::compaction_state::{
        CompactionState, covered_prefix_hash, load_compaction_state, save_compaction_state,
    };

    let h = Harness::two_turns("fold").await;
    let turns = h.turns();
    let source = h.source();
    let msgs = h.ctrl.session().snapshot();

    // A fold over the whole transcript, so only a cut that takes everything
    // still covers it.
    let n = i64::try_from(msgs.len()).expect("count fits");
    let mut state = CompactionState::default();
    state.projection.covered_count = n;
    state.projection.messages = vec![assistant("the folded conversation")];
    state.projection.covered_prefix_hash = covered_prefix_hash(&msgs, n);
    save_compaction_state(&source, state).expect("source sidecar");

    let newest = *turns.last().expect("a turn was recorded");
    let whole = h.ctrl.branch_at(newest, "").expect("a tip cut");
    let carried = load_compaction_state(Path::new(&whole)).expect("sidecar reads");
    assert!(
        carried.is_some(),
        "a branch holding the whole covered prefix carries the fold"
    );
    assert_eq!(
        carried.expect("just asserted").projection.covered_count,
        n,
        "the fold is carried as recorded, not restated"
    );

    let inside = h
        .ctrl
        .branch_at(turns[0], "")
        .expect("a cut inside the fold still lands");
    assert!(
        load_compaction_state(Path::new(&inside))
            .expect("sidecar reads")
            .is_none(),
        "a fold the cut does not cover is dropped, not carried as a claim"
    );
    assert_eq!(
        contents(Path::new(&inside)).len(),
        *h.bounds().get(&turns[1]).expect("turn 2") as usize,
        "the dropped fold left the cut itself intact"
    );
}

/// Go `branch_at.go:113-116` writes `"agent"` then overrides it under
/// `PlanMode()`: a branch taken while planning carries the mode, or the resumed
/// child silently opens outside the workflow its parent was in.
#[tokio::test]
async fn a_branch_taken_while_planning_records_the_plan_mode() {
    use reasonix_session::plan_mode::{Action, Phase};

    let h = Harness::two_turns("plan-mode").await;
    let turn = h.turns()[0];
    let outside = h.ctrl.branch_at(turn, "outside").expect("an idle cut");
    assert_eq!(
        branch_meta(&PathBuf::from(&outside)).mode,
        "agent",
        "an idle branch off an unopened run records the agent mode"
    );

    h.ctrl.set_plan_mode(true);
    let inside = h
        .ctrl
        .branch_at(turn, "inside")
        .expect("an idle cut while planning");
    assert_eq!(branch_meta(&PathBuf::from(&inside)).mode, "plan");

    // Executing is inside the workflow but past the marker, so the branch an
    // approved run takes records the legacy projection, not the phase.
    let plan = h.ctrl.plan_runtime().clone();
    assert!(plan.apply(Action::Submit).1, "planning submits");
    assert!(plan.apply(Action::Start).1, "an approved plan starts");
    assert_eq!(h.ctrl.plan_phase(), Phase::Executing);
    let executing = h.ctrl.branch_at(turn, "executing").expect("a cut");
    assert_eq!(
        branch_meta(&PathBuf::from(&executing)).mode,
        "agent",
        "the approved run is past the plan marker"
    );
}
