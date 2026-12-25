//! The dormant-rule report at its final boundary (Go
//! `internal/assembly/boot/build.go:471` → `permission_rule_notice.go`): the
//! composition-root spec carries the configured rule text to the hub's open
//! machine, and that walk is what emits `permission_rules_dormant`. A config
//! whose rules name live cards reports nothing.

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::approval::{ApprovalConfig, mode};
use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_assembly::permissions::{RememberedRevokeRefusal, revoke_remembered_project_rule};
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::project_grants::ProjectGrantStore;
use reasonix_serve::boot::reasonix_config::provider::ProviderEntry;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_session::controller::Controller;
use reasonix_session::fanout::{Subscription, SubscriptionMode};
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

struct Kit {
    broadcaster: Arc<Broadcaster>,
    approval: Option<ApprovalConfig>,
}

impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.broadcaster.clone(),
            sink: turn_emit_pipeline(self.broadcaster.clone(), false),
            approval: self.approval.clone(),
        }
    }
}

fn config_with_rules(rules: &[(&str, &str)]) -> Config {
    let mut entry = ProviderEntry::default();
    entry.name = "vendor".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "https://vendor.example/v1".to_owned();
    entry.model = "m".to_owned();
    entry.resolved_api_key = "sk-stored".to_owned();

    let mut config = Config {
        default_model: "vendor/m".to_owned(),
        providers: vec![entry],
        ..Config::default()
    };
    for (list, rule) in rules {
        let target = match *list {
            "allow" => &mut config.permissions.allow,
            "ask" => &mut config.permissions.ask,
            _ => &mut config.permissions.deny,
        };
        target.push((*rule).to_owned());
    }
    config
}

struct Opened {
    hub: Arc<Hub>,
    runtime: RuntimeId,
    frames: Vec<serde_json::Value>,
}

/// Opens one runtime through the composition-root spec, then drains what a pane
/// attaching to that runtime's fan-out is shown — `Attached` replays the notices
/// the open itself published, so a report the person never sees fails here.
async fn open(config: &Config, approval: Option<ApprovalConfig>, name: &str) -> Opened {
    let root = std::env::temp_dir().join(format!("reasonix-dormant-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    let state_root = root.join("state");
    std::fs::create_dir_all(&state_root).expect("state root");
    let root_text = root.to_string_lossy().into_owned();

    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths { state_root },
        HubOptions {
            spec: runtime_spec(config, &root_text),
            kit: Arc::new(Kit {
                broadcaster,
                approval,
            }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: root_text,
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    let runtime = RuntimeId(summary.id.clone());
    let mut sub: Subscription = hub
        .broadcaster(runtime.clone())
        .expect("fan-out")
        .subscribe(SubscriptionMode::Attached);
    let mut frames = Vec::new();
    while let Ok(Some(frame)) = tokio::time::timeout(Duration::from_millis(500), sub.recv()).await {
        if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&frame.data) {
            frames.push(json);
        }
    }
    drop(sub);
    Opened {
        hub,
        runtime,
        frames,
    }
}

fn dormant(frames: &[serde_json::Value]) -> Vec<serde_json::Value> {
    frames
        .iter()
        .filter(|f| f.get("code").and_then(|v| v.as_str()) == Some("permission_rules_dormant"))
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dormant_configured_rule_is_reported_at_the_open() {
    let opened = open(
        &config_with_rules(&[
            ("deny", "GhostDeny"),
            ("ask", "GhostAsk"),
            ("allow", "Bash(rm -rf:*)"),
        ]),
        None,
        "dormant",
    )
    .await;
    let named = dormant(&opened.frames);
    assert_eq!(named.len(), 1, "the open reports once: {:?}", opened.frames);
    let frame = &named[0];
    assert_eq!(frame["level"], "warn");
    // The envelope is the contract's own bytes: `Event.detail` carries the
    // payload marshalled, so a reader parses it the frontend does. Decoding it
    // through `notice_payload` is session's test, held where the edge lives.
    let detail = frame["detail"].as_str().expect("a detail string");
    let payload: serde_json::Value = serde_json::from_str(detail).expect("the envelope is JSON");
    let rules = payload["rules"].as_array().expect("the envelope's rules");
    let got: Vec<(&str, &str)> = rules
        .iter()
        .map(|r| {
            (
                r["list"].as_str().unwrap_or_default(),
                r["rule"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![("deny", "GhostDeny"), ("ask", "GhostAsk")],
        "gate order, and the live Bash rule is not named"
    );
    assert_eq!(rules[0]["tool"], "GhostDeny");
    assert!(
        frame["text"]
            .as_str()
            .unwrap_or_default()
            .contains("GhostDeny"),
        "the sentence names the rule the envelope carries"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rules_the_registry_holds_report_nothing() {
    let opened = open(
        &config_with_rules(&[("deny", "Bash(rm -rf:*)"), ("allow", "use_capability")]),
        None,
        "live",
    )
    .await;
    assert!(
        dormant(&opened.frames).is_empty(),
        "nothing is dormant: {:?}",
        opened.frames
    );
}

/// The remembered half of the family (Go `Controller.RevokeRememberedProjectRule`):
/// the workspace record loses the rule and the session grant answering the same
/// call is taken back with it, through the controller the hub opened.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoking_a_remembered_rule_reaches_the_session_grant() {
    let opened = open(
        &config_with_rules(&[("deny", "Bash(rm -rf:*)")]),
        Some(ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_secs(30),
        }),
        "remembered",
    )
    .await;
    let ctrl = opened
        .hub
        .turn_controller(opened.runtime)
        .expect("the open published its controller");
    let home = std::env::temp_dir().join(format!("reasonix-dormant-home-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("home");
    let store = ProjectGrantStore::new(&home);
    let root = ctrl.workspace_root();
    store
        .update(&root, |mut grant| {
            grant.allow = vec!["Edit".to_owned(), "Bash(go test:*)".to_owned()];
            grant
        })
        .expect("the record seeds");
    assert_eq!(
        revoke_remembered_project_rule(&home, &ctrl, "Edit").expect("revoked"),
        0,
        "no session grant answers this rule yet"
    );
    assert_eq!(
        store.grant(&root).expect("record").allow,
        vec!["Bash(go test:*)".to_owned()],
        "the other remembered rule survives"
    );
    assert_eq!(
        revoke_remembered_project_rule(&home, &ctrl, "   "),
        Err(RememberedRevokeRefusal::Incomplete),
        "an unnamed rule is not a revoke"
    );
    assert_eq!(
        revoke_remembered_project_rule(&std::path::PathBuf::new(), &ctrl, "Edit")
            .expect_err("a blank home holds no record"),
        RememberedRevokeRefusal::Unavailable
    );
    std::fs::remove_dir_all(&home).ok();
}
