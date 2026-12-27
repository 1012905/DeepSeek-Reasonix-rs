//! Plan-mode persistence across the persistence boundary (Go `branch_at.go:113`
//! writes the mode at branch time; `resume.go:155`/`hub.go:390` restore it on
//! every open). A sidecar that recorded planning must not reopen as an
//! unannounced reset, and a branch off a planning run must not record "agent".

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::plan_mode::Phase;
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::sessionstore::branch::{BranchMeta, save_branch_meta};
use reasonix_state::sessionstore::session::Session;
use reasonix_tools::Registry;

fn tempdir(tag: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("test-tmp base");
    tempfile::Builder::new()
        .prefix(&format!(".tmpphanme{tag}-"))
        .tempdir_in(&base)
        .expect("plan-mode test dir")
}

fn controller(dir: &Path) -> Arc<TurnController> {
    let mut cfg = ClientConfig::new("relay", "http://127.0.0.1:9", "m");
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
        session_dir: dir.to_string_lossy().into_owned(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

/// A four-message transcript written where a resume can find it, plus the
/// sidecar mode the test is about.
fn sidecar(dir: &Path, mode: &str) -> PathBuf {
    let path = dir.join("m-0001.md");
    let session = Session::new("test kernel");
    session.add(Message {
        role: Role::USER,
        content: "the first ask".to_owned(),
        raw_content: "the first ask".to_owned(),
        ..Message::default()
    });
    session.add(Message {
        role: Role::ASSISTANT,
        content: "the first answer".to_owned(),
        ..Message::default()
    });
    session
        .save(&path.to_string_lossy())
        .expect("transcript writes");
    save_branch_meta(
        &path,
        BranchMeta {
            mode: mode.to_owned(),
            ..BranchMeta::default()
        },
    )
    .expect("the sidecar writes");
    path
}

#[test]
fn a_sidecar_that_recorded_planning_reopens_in_the_plan_phase() {
    let hold = tempdir("restore");
    let dir = hold.path();
    let path = sidecar(dir, "plan");

    let ctrl = controller(dir);
    ctrl.resume_transcript(&path.to_string_lossy())
        .expect("the resume reads");

    assert!(
        ctrl.plan_mode(),
        "a session recorded while planning resumes planning"
    );
    assert_eq!(ctrl.plan_phase(), Phase::Planning);
    assert_eq!(ctrl.plan_phase().as_str(), "planning");
}

#[test]
fn a_sidecar_that_recorded_nothing_reopens_outside_the_workflow() {
    let hold = tempdir("agent");
    let dir = hold.path();
    let path = sidecar(dir, "agent");

    let ctrl = controller(dir);
    assert!(
        !ctrl.plan_mode(),
        "a fresh controller starts outside the workflow"
    );
    ctrl.resume_transcript(&path.to_string_lossy())
        .expect("the resume reads");
    assert!(!ctrl.plan_mode());
    assert_eq!(ctrl.plan_phase(), Phase::Inactive);
}

/// The defect this closes is silent: an unread sidecar field makes every resumed
/// session answer `plan:false`. The resume is authoritative in both directions
/// (Go runs `SetPlanMode(settings.Mode == "plan")` unconditionally), so the mode
/// a transcript carries wins over whatever the toggle did before the open.
#[test]
fn the_recorded_mode_owns_the_lifecycle_at_open() {
    let hold = tempdir("authoritative");
    let dir = hold.path();
    let path = sidecar(dir, "agent");

    let ctrl = controller(dir);
    ctrl.set_plan_mode(true);
    assert!(ctrl.plan_mode());
    ctrl.resume_transcript(&path.to_string_lossy())
        .expect("the resume reads");
    assert!(
        !ctrl.plan_mode(),
        "a transcript recorded outside the workflow does not reopen inside it"
    );

    // And the other direction: the same file recorded while planning restores it
    // onto a controller that had never been toggled.
    save_branch_meta(
        &path,
        BranchMeta {
            mode: "plan".to_owned(),
            ..BranchMeta::default()
        },
    )
    .expect("the sidecar rewrites");
    let reopened = controller(dir);
    reopened
        .resume_transcript(&path.to_string_lossy())
        .expect("the resume reads");
    assert_eq!(reopened.plan_phase(), Phase::Planning);
}
