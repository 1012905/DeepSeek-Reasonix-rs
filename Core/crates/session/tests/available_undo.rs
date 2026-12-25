//! The retained rewind-undo offer at the controller seam (Go
//! `Controller.AvailableUndo`, internal/session/control/rewind_available.go,
//! served by `GET /rewind/undo`): the typed identity the shell reads to decide
//! whether an undo button exists, never a sentence.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Discard;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_state::checkpoint::RewindScope;
use reasonix_tools::Registry;

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(".tmpundo")
        .tempdir_in(&base)
        .expect("create undo test temp dir")
}

fn controller(base: &str, session_dir: &str) -> Arc<TurnController> {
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
        sink: Arc::new(Discard),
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
        content: content.to_string(),
        ..Message::default()
    }
}

#[test]
fn a_session_that_never_rewound_has_no_undo_offer() {
    let dir = tempdir();
    let ctrl = controller("http://127.0.0.1:1", &dir.path().to_string_lossy());

    assert_eq!(ctrl.available_undo(), None);
    assert_eq!(
        ctrl.available_undo(),
        ctrl.checkpoint_store().expect("store").available_undo(),
        "the seam surfaces the store's own Option, neither a copy of its fields \
         nor a sentence"
    );
}

#[test]
fn a_landed_rewind_surfaces_the_retained_offer_through_the_controller() {
    let dir = tempdir();
    let ctrl = controller("http://127.0.0.1:1", &dir.path().to_string_lossy());
    for index in 0..4 {
        ctrl.session().add(user(&format!("turn message {index}")));
    }
    let store = ctrl
        .checkpoint_store()
        .expect("the controller binds a store");
    store.begin(0, "first", 2).expect("begin checkpoint");

    let plan = ctrl
        .rewind_prepare(0, RewindScope::Conversation)
        .expect("preview");
    assert!(plan.can_conversation, "{plan:?}");
    let result = ctrl
        .rewind_commit(&plan.plan_id)
        .expect("the conversation rewind lands");
    assert!(result.ok, "{result:?}");
    assert!(
        result.undo_available,
        "a landed rewind leaves something to undo"
    );

    let offer = ctrl.available_undo().expect("the retained offer");
    assert_eq!(offer.transaction_id, result.transaction_id);
    assert_eq!(offer.turn, 0);
    assert_eq!(
        ctrl.available_undo(),
        store.available_undo(),
        "the controller and the store answer the same question the same way"
    );
    assert_eq!(
        serde_json::to_value(&offer).expect("serialize")["transactionId"],
        result.transaction_id,
        "the identity that crosses the wire is the transaction id, not a label"
    );
}
