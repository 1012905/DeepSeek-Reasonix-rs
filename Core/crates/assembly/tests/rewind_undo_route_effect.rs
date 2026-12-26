//! The rewind-undo bind at the launch boundary: what a card offers and what the
//! route answers come from the checkpoint store the launch built, not from a
//! stand-in. Every step below crosses the assembled router — the rewind that
//! creates the offer, the read that renders it, the undo that spends it — so this
//! is the one place that says the host's runtime and the Studio's card agree.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::RootEnv;
use reasonix_serve::boot::reasonix_config::provider::ProviderEntry;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

fn host_config() -> Config {
    let mut entry = ProviderEntry::default();
    entry.name = "vendor".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "http://127.0.0.1:1/v1".to_owned();
    entry.model = "m".to_owned();
    entry.resolved_api_key = "sk-stored".to_owned();
    entry.context_window = 128_000;
    Config {
        default_model: "vendor/m".to_owned(),
        providers: vec![entry],
        ..Config::default()
    }
}

struct RealKit {
    broadcaster: Arc<Broadcaster>,
}

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.broadcaster.clone(),
            sink: turn_emit_pipeline(self.broadcaster.clone(), false),
            approval: None,
        }
    }
}

/// One raw HTTP/1.1 call over a real socket: the assembly crate wires no test
/// transport, so the surface is driven the way a pane drives it.
async fn call(addr: std::net::SocketAddr, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer tkn\r\nCookie: reasonix_token=tkn\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.expect("read");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").expect("a response head");
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .expect("a status code");
    (status, body.to_owned())
}

/// Four messages and the checkpoint turn whose boundary cuts after the second.
fn seed_conversation(hub: &Hub) -> Arc<reasonix_session::turns::TurnController> {
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");
    for (role, content) in [
        ("user", "the first ask"),
        ("assistant", "the first answer"),
        ("user", "the second ask"),
        ("assistant", "the second answer"),
    ] {
        let message =
            serde_json::from_str(&format!(r#"{{"role":"{role}","content":"{content}"}}"#))
                .expect("a stored message");
        ctrl.session().add(message);
    }
    ctrl.checkpoint_store()
        .expect("the launch pins a state root, so the runtime has a store")
        .begin(0, "the first ask", 2)
        .expect("open the checkpoint turn");
    ctrl
}

/// Everything the model has said and been answered with, in order, as the route
/// leaves it. The session's leading prompt row is kept: this compares states, not
/// roles.
fn contents(ctrl: &reasonix_session::turns::TurnController) -> Vec<String> {
    ctrl.session()
        .snapshot()
        .iter()
        .map(|message| message.content.clone())
        .collect()
}

#[tokio::test]
async fn the_undo_route_answers_the_stores_real_available_undo_state() {
    let workspace = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("state root");
    let home = tempfile::tempdir().expect("bound home");
    let root = workspace.path().to_string_lossy().into_owned();
    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state.path().to_path_buf(),
        },
        HubOptions {
            spec: runtime_spec(&host_config(), &root),
            kit: Arc::new(RealKit {
                broadcaster: broadcaster.clone(),
            }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        model: "vendor/m".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("the runtime opens");
    let ctrl = seed_conversation(&hub);
    let app = build_router(
        hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(home.path().join("config.toml")),
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            grants: HostGrants::NONE,
            ..RouterConfig::default()
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("listener address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let undo = "/rt/r1/rewind/undo";
    let (status, body) = call(addr, "GET", undo, "").await;
    assert_eq!(status, 200, "the read is mounted: {body}");
    assert_eq!(body, "null\n", "a store with no landed rewind: {body}");
    let before = contents(&ctrl);
    assert!(
        before.contains(&"the second answer".to_owned()),
        "the seeded conversation is the one the rewind will cut: {before:?}"
    );
    let (status, body) = call(addr, "POST", undo, r#"{"transactionId":"tx-never-landed"}"#).await;
    assert_eq!(
        status, 404,
        "the execution arm refuses an offer the store never held: {body}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).expect("a refusal envelope")["code"],
        "request.not_found"
    );

    let (status, body) = call(
        addr,
        "POST",
        "/rt/r1/rewind/prepare",
        r#"{"turn":0,"scope":"conversation"}"#,
    )
    .await;
    assert_eq!(status, 200, "the preview answers: {body}");
    let plan_id = serde_json::from_str::<serde_json::Value>(&body).expect("a plan")["planId"]
        .as_str()
        .expect("the plan carries its id")
        .to_owned();
    let (status, body) = call(
        addr,
        "POST",
        "/rt/r1/rewind/commit",
        &format!(r#"{{"planId":"{plan_id}"}}"#),
    )
    .await;
    assert_eq!(status, 200, "the rewind commits: {body}");
    let landed = serde_json::from_str::<serde_json::Value>(&body).expect("a result");
    let transaction_id = landed["transactionId"].as_str().expect("the id").to_owned();
    assert_eq!(
        landed["undoAvailable"],
        serde_json::json!(true),
        "body: {body}"
    );
    let cut = contents(&ctrl);
    assert!(
        cut.len() < before.len(),
        "the commit cut the tail before the undo was offered: {cut:?}"
    );
    assert_ne!(
        cut.last().expect("the cut conversation still has a head"),
        "the second answer",
        "the commit left the conversation it was meant to cut: {cut:?}"
    );

    let (status, body) = call(addr, "GET", undo, "").await;
    assert_eq!(status, 200, "body: {body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).expect("an offer")["transactionId"],
        transaction_id,
        "the card renders the offer the store retained"
    );

    let (status, body) = call(
        addr,
        "POST",
        undo,
        &format!(r#"{{"transactionId":"{transaction_id}"}}"#),
    )
    .await;
    assert_eq!(status, 200, "the execution arm ran: {body}");
    let undone = serde_json::from_str::<serde_json::Value>(&body).expect("a result");
    assert_eq!(undone["ok"], serde_json::json!(true));
    assert_eq!(
        undone["undoAvailable"],
        serde_json::json!(false),
        "an undone rewind leaves nothing further to undo: {body}"
    );

    let (status, body) = call(addr, "GET", undo, "").await;
    assert_eq!(status, 200, "body: {body}");
    assert_eq!(
        body, "null\n",
        "the read follows the store: the undone offer is retired"
    );
    assert_eq!(
        contents(&ctrl),
        before,
        "the route-level undo did not bring the conversation back"
    );
}
