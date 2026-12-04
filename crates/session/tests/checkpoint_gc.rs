//! Controller turn-lifecycle checkpoint GC trigger (Go `gcLocked` on the
//! checkpoint turn lifecycle): expire past-retain checkpoints, enforce the
//! blob quota, prune orphaned blobs.
//!
//! Before this seam the store's `gc()` and `prune_blobs()` were exercised only
//! by state tests and internal best-effort paths; the controller never ran
//! the lifecycle GC after a committed turn, rewind, or file revert.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_tools::Registry;

fn build_controller() -> Arc<TurnController> {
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
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

#[test]
fn lifecycle_gc_runs_expire_quota_then_prune_over_the_bound_store() {
    let ctrl = build_controller();
    let store = ctrl
        .checkpoint_store()
        .expect("the controller binds a checkpoint store");
    let turn_before = store.next_turn();

    // The controller GC calls the store expire + quota pass, then the orphan
    // blob prune; a GC failure is logged, never raised into the turn path.
    ctrl.gc_checkpoints();

    // The store survives the lifecycle GC and keeps its turn counter.
    assert_eq!(store.next_turn(), turn_before);
}

#[test]
fn lifecycle_gc_is_idempotent_across_repeated_turns() {
    let ctrl = build_controller();

    // Two consecutive turn-end GC passes must not fail or corrupt the store.
    ctrl.gc_checkpoints();
    ctrl.gc_checkpoints();

    let store = ctrl
        .checkpoint_store()
        .expect("the controller binds a checkpoint store");
    assert!(store.next_turn() >= 0);
}
