//! The provider re-point at its final boundary: a runtime opened on the
//! unconfigured placeholder is moved onto a source the person saves through
//! the real `/providers` route, and the next turn reaches the provider the
//! save wrote — through the real assembly resolver, hub and serve router.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::{HostProviderSpec, runtime_spec};
use reasonix_session::fanout::{Frame, Subscription, SubscriptionMode};
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

struct RealKit;

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
        RuntimeKit {
            sink: turn_emit_pipeline(broadcaster.clone(), false),
            broadcaster,
            approval: None,
        }
    }
}

fn sse_body(content: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in [
        format!(r#"{{"choices":[{{"delta":{{"content":"{content}"}}}}]}}"#),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}"#.to_owned(),
        "[DONE]".to_owned(),
    ] {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

/// A canned provider answering every accepted connection with the same body.
async fn serve_forever(body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 65536];
            let _ = sock.read(&mut buf).await;
            sock.write_all(&body).await.ok();
            sock.shutdown().await.ok();
        }
    });
    format!("http://{addr}")
}

async fn next_frame(sub: &mut Subscription) -> Frame {
    tokio::time::timeout(std::time::Duration::from_secs(20), sub.recv())
        .await
        .expect("frame before timeout")
        .expect("subscription open")
}

/// One raw HTTP/1.1 POST over a real socket, because the assembly crate wires
/// no test transport of its own.
async fn post(addr: std::net::SocketAddr, path: &str, body: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer tkn\r\nCookie: reasonix_token=tkn\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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

fn scratch(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "reasonix-provider-repoint-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

/// Both tests arm the process-wide home root, so they take turns.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn a_source_saved_through_the_route_moves_an_open_placeholder_onto_the_provider() {
    let tmp = scratch("repoint");
    let home = tmp.join("home");
    let cwd = tmp.join("cwd");
    let workspace = tmp.join("ws");
    let state_root = tmp.join("state");
    for dir in [&home, &cwd, &workspace, &state_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    // A profile that names no source: the pane opens on the placeholder.
    std::fs::write(home.join("config.toml"), "").expect("config");

    let base = serve_forever(sse_body("migrated answer")).await;
    let _home_root = HOME_ROOT.lock().await;
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };

    let root = workspace.to_string_lossy().into_owned();
    let config = reasonix_serve::boot::load_config_with_flags(
        &cwd,
        &reasonix_serve::boot::FlagOverrides::default(),
    )
    .expect("the empty profile loads");
    let spec = runtime_spec(&config, &root);
    assert_eq!(
        spec.provider_posture,
        reasonix_session::hub::ProviderPosture::Unconfigured
    );

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state_root.clone(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.set_provider_spec_resolver(Arc::new(HostProviderSpec::new(
        cwd.clone(),
        root.clone(),
        None,
    )));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: root.clone(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the placeholder pane opens");
    let id = RuntimeId(summary.id.clone());
    let before = hub.turn_controller(id.clone()).expect("turn controller");
    assert!(!before.provider_configured());

    // The person adds a model through the window's own route.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let router = reasonix_serve::router::build_router(
        hub.clone(),
        reasonix_serve::router::RouterConfig {
            token: "tkn".to_owned(),
            // The repoint is a window action: the host it stands for opened
            // the provider surface the save rides.
            grants: reasonix_serve::host_grants::HostGrants::NONE.allow_provider_edit(),
            ..reasonix_serve::router::RouterConfig::default()
        },
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let draft = format!(
        r#"{{"name":"deepseek","kind":"openai","baseUrl":"{base}","models":["flash","pro"],"default":"pro"}}"#
    );
    let (status, body) = post(addr, "/providers", &draft).await;
    assert_eq!(
        status, 200,
        "the save answers with the saved source: {body}"
    );
    assert!(body.contains("\"deepseek\""), "body = {body}");

    let after = hub.turn_controller(id.clone()).expect("turn controller");
    assert!(
        after.provider_configured(),
        "the already-open runtime left the placeholder without a restart"
    );
    assert_eq!(hub.runtimes().len(), 1, "the pane keeps its one runtime");

    // What actually reaches the provider through the migrated runtime.
    let broadcaster = hub.broadcaster(id).expect("the migrated runtime's fan-out");
    let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
    after.submit("hello").await.expect("turn admitted");
    let mut answer = String::new();
    loop {
        let frame = next_frame(&mut sub).await;
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "text" {
            answer.push_str(json["text"].as_str().unwrap_or_default());
        }
        if json["kind"] == "turn_done" {
            break;
        }
    }
    assert_eq!(answer, "migrated answer");

    match previous {
        Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
        None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
    }
}

/// The order a first-time user follows: add a model in settings, then open a
/// session. The session has to land on the source that was just saved.
#[tokio::test]
async fn a_session_opened_after_the_save_lands_on_the_saved_source() {
    let tmp = scratch("open-after-save");
    let home = tmp.join("home");
    let cwd = tmp.join("cwd");
    let workspace = tmp.join("ws");
    let state_root = tmp.join("state");
    for dir in [&home, &cwd, &workspace, &state_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(home.join("config.toml"), "").expect("config");

    let base = serve_forever(sse_body("saved answer")).await;
    let _home_root = HOME_ROOT.lock().await;
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };

    let root = workspace.to_string_lossy().into_owned();
    let config = reasonix_serve::boot::load_config_with_flags(
        &cwd,
        &reasonix_serve::boot::FlagOverrides::default(),
    )
    .expect("the empty profile loads");
    let spec = runtime_spec(&config, &root);

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state_root.clone(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.set_provider_spec_resolver(Arc::new(HostProviderSpec::new(
        cwd.clone(),
        root.clone(),
        None,
    )));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let router = reasonix_serve::router::build_router(
        hub.clone(),
        reasonix_serve::router::RouterConfig {
            token: "tkn".to_owned(),
            // The repoint is a window action: the host it stands for opened
            // the provider surface the save rides.
            grants: reasonix_serve::host_grants::HostGrants::NONE.allow_provider_edit(),
            ..reasonix_serve::router::RouterConfig::default()
        },
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let draft = format!(
        r#"{{"name":"deepseek","kind":"openai","baseUrl":"{base}","models":["flash","pro"],"default":"pro"}}"#
    );
    let (status, body) = post(addr, "/providers", &draft).await;
    assert_eq!(
        status, 200,
        "the save answers with the saved source: {body}"
    );

    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: root.clone(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the session opens");
    let id = RuntimeId(summary.id.clone());
    let ctrl = hub.turn_controller(id.clone()).expect("turn controller");
    assert!(
        ctrl.provider_configured(),
        "a session opened after the save is still on the placeholder"
    );

    let broadcaster = hub.broadcaster(id).expect("the runtime's fan-out");
    let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
    ctrl.submit("hello").await.expect("turn admitted");
    let mut answer = String::new();
    loop {
        let frame = next_frame(&mut sub).await;
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "text" {
            answer.push_str(json["text"].as_str().unwrap_or_default());
        }
        if json["kind"] == "turn_done" {
            break;
        }
    }
    assert_eq!(answer, "saved answer");

    match previous {
        Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
        None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
    }
}
