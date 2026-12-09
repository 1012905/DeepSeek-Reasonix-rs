//! Controller save/flush seam (Go `internal/session/control/rewind.go`:
//! `keepSupersededVersion`, `RevalidateProjection`, `SnapshotRewrite`,
//! `DropVersionMatching`, and the post-commit `rewound code` /
//! `rewound conversation` notices).
//!
//! These tests fail without the seam: before it the applier moved the
//! in-memory log only, retained no superseded version, never flushed a
//! rewrite, and never re-validated the projection.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::controller::Controller;
use reasonix_session::recovery_applier::SessionRewindApplier;
use reasonix_session::seams::{ProjectionRevalidator, RewindSaveSeam};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::checkpoint::ConversationApplier;
use reasonix_state::sessionstore::Session;
use reasonix_tools::Registry;

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_owned(),
        ..Default::default()
    }
}

fn assistant(content: &str) -> Message {
    Message {
        role: Role::ASSISTANT,
        content: content.to_owned(),
        ..Default::default()
    }
}

#[derive(Default)]
struct FakeSeam {
    retained: Mutex<Vec<Vec<Message>>>,
    flushed: Mutex<u32>,
    revalidated: Mutex<u32>,
    dropped: Mutex<Vec<Vec<Message>>>,
    flush_fail: Mutex<Option<String>>,
}

impl RewindSaveSeam for FakeSeam {
    fn keep_superseded(&self, msgs: &[Message]) {
        self.retained.lock().unwrap().push(msgs.to_vec());
    }

    fn revalidate_and_flush(&self) -> Result<(), String> {
        *self.revalidated.lock().unwrap() += 1;
        if let Some(err) = self.flush_fail.lock().unwrap().clone() {
            return Err(err);
        }
        *self.flushed.lock().unwrap() += 1;
        Ok(())
    }

    fn drop_restored_version(&self, msgs: &[Message]) {
        self.dropped.lock().unwrap().push(msgs.to_vec());
    }
}

#[derive(Default)]
struct FakeProjection {
    calls: Mutex<u32>,
}

impl ProjectionRevalidator for FakeProjection {
    fn revalidate_projection(&self) {
        *self.calls.lock().unwrap() += 1;
    }
}

fn seeded_session() -> Arc<Session> {
    let session = Arc::new(Session::new("system"));
    session.rewrite(vec![user("u1"), assistant("a1"), user("u2")], "seed");
    session
}

#[test]
fn truncate_retains_the_superseded_log_revalidates_and_flushes() {
    let session = seeded_session();
    let seam = Arc::new(FakeSeam::default());
    let applier = SessionRewindApplier::with_save(session.clone(), None, Some(seam.clone()));

    let forward = serde_json::to_vec(&session.snapshot()).unwrap();
    applier
        .apply_conversation_truncate(1, &forward)
        .expect("truncate to the first message");

    // The cut log was retained before the prefix replaced it.
    let retained = seam.retained.lock().unwrap();
    assert_eq!(retained.len(), 1);
    assert_eq!(retained[0].len(), 3);
    // Projection was re-validated and the rewrite flushed.
    assert_eq!(*seam.revalidated.lock().unwrap(), 1);
    assert_eq!(*seam.flushed.lock().unwrap(), 1);
    assert_eq!(session.snapshot().len(), 1);
}

#[test]
fn restore_revalidates_flushes_and_drops_the_redundant_version() {
    let session = seeded_session();
    let seam = Arc::new(FakeSeam::default());
    let applier = SessionRewindApplier::with_save(session.clone(), None, Some(seam.clone()));

    let forward = serde_json::to_vec(&session.snapshot()).unwrap();
    applier
        .apply_conversation_truncate(1, &forward)
        .expect("truncate");
    applier.restore_conversation(&forward).expect("restore");

    let dropped = seam.dropped.lock().unwrap();
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].len(), 3);
    assert_eq!(*seam.revalidated.lock().unwrap(), 2);
    assert_eq!(*seam.flushed.lock().unwrap(), 2);
    assert_eq!(session.snapshot().len(), 3);
}

#[test]
fn flush_failure_restores_the_pre_truncate_log() {
    let session = seeded_session();
    let seam = Arc::new(FakeSeam::default());
    *seam.flush_fail.lock().unwrap() = Some("disk full".to_owned());
    let applier = SessionRewindApplier::with_save(session.clone(), None, Some(seam));

    let forward = serde_json::to_vec(&session.snapshot()).unwrap();
    let err = applier
        .apply_conversation_truncate(1, &forward)
        .expect_err("the persist failure propagates");
    assert!(err.to_string().contains("disk full"));
    // Compensation restored the pre-truncate conversation.
    assert_eq!(session.snapshot().len(), 3);
}

#[test]
fn projection_seam_is_invoked_through_the_controller_accessor() {
    let projection = Arc::new(FakeProjection::default());
    let tmp = tempfile::tempdir().expect("tmp");
    let ctrl = build_controller(tmp.path().to_str().unwrap());
    ctrl.set_projection_revalidator(projection.clone());

    ctrl.revalidate_projection();
    assert_eq!(*projection.calls.lock().unwrap(), 1);

    // Re-validation reaches the seam exactly once per call, not per message.
    ctrl.revalidate_projection();
    assert_eq!(*projection.calls.lock().unwrap(), 2);
}

fn build_controller(session_dir: &str) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", "http://127.0.0.1:0", "m");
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
        sink: Arc::new(Discard),
        workspace_root: "C:\\work\\proj".to_owned(),
        session_dir: session_dir.to_owned(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

#[test]
fn persist_rewrite_flushes_a_pinned_transcript() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ctrl = build_controller(tmp.path().to_str().unwrap());
    ctrl.ensure_session_path();
    ctrl.session()
        .rewrite(vec![user("remember the milk")], "test");

    ctrl.persist_rewrite().expect("rewrite flush");
    let path = ctrl.session_path();
    assert!(!path.is_empty());
    assert!(std::path::Path::new(&path).exists());
}

#[test]
fn file_revert_commit_rejects_an_unknown_plan_before_flushing() {
    let tmp = tempfile::tempdir().expect("tmp");
    let ctrl = build_controller(tmp.path().to_str().unwrap());

    let refusal = ctrl
        .commit_file_revert("plan-missing", Default::default())
        .expect_err("an unknown plan must refuse");
    assert!(matches!(
        refusal,
        reasonix_session::rewind::RewindCommitRefusal::UnknownOrExpiredPlan
    ));
}
