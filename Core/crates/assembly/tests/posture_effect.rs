//! The preset/effort writes at their final boundary (HOST-087): what a
//! session-state write owes is a changed provider request, asserted through
//! the real assembly resolver, hub, and serve router onto the relay's
//! captured request bodies.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_serve::boot::Config;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{Frame, Subscription, SubscriptionMode};
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

const PROVIDER_SEED: &str = "default_model = \"deepseek/chat\"\n[[providers]]\nname = \"deepseek\"\nkind = \"openai\"\nmodels = [\"chat\"]\nreasoning_protocol = \"openai\"\nsupported_efforts = [\"low\", \"high\"]\n";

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

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("reasonix-posture-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

/// A profile whose roots are the scratch dir, so the pane's write lands where
/// the test can read it back instead of in the developer's real user config.
fn binding(home: &Path) -> reasonix_serve::boot::reasonix_config::RootEnv {
    use reasonix_serve::boot::reasonix_config::paths::DirEnv;
    let mut vars = std::collections::BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    reasonix_serve::boot::reasonix_config::RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

struct Surface {
    hub: Arc<Hub>,
    relay: reasonix_testkit::relay::Relay,
    addr: std::net::SocketAddr,
    config: PathBuf,
    _scratch: PathBuf,
}

async fn surface(name: &str) -> Surface {
    let relay = reasonix_testkit::relay::repeating(sse_body("posture answer")).await;
    let root_dir = scratch(name);
    let home = root_dir.join("home");
    std::fs::create_dir_all(&home).expect("home");
    let bind = binding(&home);
    let config = bind.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("config dir");
    let seed = PROVIDER_SEED.replace(
        "name = \"deepseek\"",
        &format!("name = \"deepseek\"\nbase_url = \"{}\"", relay.base),
    );
    std::fs::write(&config, seed).expect("seed the config");

    let workspace = root_dir.join("ws");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let root = workspace.to_string_lossy().into_owned();
    let model_config = Config::load_for_edit(&config);
    let spec = runtime_spec(&model_config, &root);
    assert_eq!(
        spec.provider_posture,
        reasonix_session::hub::ProviderPosture::Configured,
        "the seeded source opens configured, not on the placeholder"
    );

    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: root_dir.join("state"),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime open");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let app = build_router(
        hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(config.clone()),
            config_binding: Some(bind),
            grants: HostGrants::NONE,
            ..RouterConfig::default()
        },
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Surface {
        hub,
        relay,
        addr,
        config,
        _scratch: root_dir,
    }
}

async fn next_frame(sub: &mut Subscription) -> Frame {
    tokio::time::timeout(std::time::Duration::from_secs(20), sub.recv())
        .await
        .expect("frame before timeout")
        .expect("subscription open")
}

/// Runs one turn on the open runtime and waits for its terminal frame.
async fn run_turn(s: &Surface, text: &str) {
    let ctrl = s
        .hub
        .turn_controller(RuntimeId("r1".to_owned()))
        .expect("ctrl");
    let broadcaster = s
        .hub
        .broadcaster(RuntimeId("r1".to_owned()))
        .expect("fan-out");
    let mut sub = broadcaster.subscribe(SubscriptionMode::From(0));
    ctrl.submit(text).await.expect("turn admitted");
    loop {
        let frame = next_frame(&mut sub).await;
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "turn_done" {
            break;
        }
    }
}

/// The captured provider request whose last message is this turn's marker.
fn request_for(s: &Surface, marker: &str) -> serde_json::Value {
    let bodies = s.relay.bodies.lock().expect("relay bodies");
    for body in bodies.iter() {
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) else {
            continue;
        };
        let last = json["messages"].as_array().and_then(|m| m.last());
        if let Some(last) = last
            && last["content"].as_str().is_some_and(|c| c.contains(marker))
        {
            return json;
        }
    }
    panic!("no captured request ends with the marker {marker:?}");
}

/// A saved preset must move what the next request actually carries: the
/// transient execution-policy block rides the turn tail, and the cache-stable
/// prefix (tools) does not move.
#[tokio::test]
async fn a_saved_preset_changes_the_next_request_bytes() {
    let s = surface("preset-bytes").await;
    run_turn(&s, "posture one marker").await;
    let before = request_for(&s, "posture one marker");
    let text = std::fs::read_to_string(&s.config).expect("config reads back");

    let (status, body) = post(s.addr, "/preset", r#"{"preset":"delivery"}"#).await;
    assert_eq!(status, 204, "the write answers 204: {body}");
    assert_eq!(
        std::fs::read_to_string(&s.config).expect("config reads back"),
        text,
        "a posture write touches no file"
    );

    run_turn(&s, "posture two marker").await;
    let after = request_for(&s, "posture two marker");

    let tail = after["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_str())
        .expect("a user tail");
    assert!(
        tail.contains("<execution-policy preset=\"delivery\"") && tail.contains("verify=full"),
        "the written posture never reached the request tail: {tail}"
    );
    let head = before["messages"]
        .as_array()
        .and_then(|m| m.last())
        .and_then(|m| m["content"].as_str())
        .expect("a user head");
    assert!(
        head.contains("<execution-policy preset=\"balanced\"") && head.contains("verify=targeted"),
        "the default posture never reached the request tail: {head}"
    );
    assert_eq!(
        before["tools"], after["tools"],
        "a posture write must not move the cache-stable tool prefix"
    );
    let carried = after["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .filter(|m| {
            m["content"]
                .as_str()
                .is_some_and(|c| c.contains("posture one marker"))
        })
        .count();
    assert_eq!(
        carried, 1,
        "the earlier turn replays its frozen tail bytes once"
    );
}

/// A saved effort must move the wire depth on the running session's next
/// request, not only the config file the open will read at the next start.
#[tokio::test]
async fn a_saved_effort_changes_the_next_request_bytes() {
    let s = surface("effort-bytes").await;
    run_turn(&s, "effort one marker").await;
    let before = request_for(&s, "effort one marker");
    assert!(
        before.get("reasoning_effort").is_none(),
        "a session nobody switched carries no per-request depth: {before}"
    );

    let (status, body) = post(s.addr, "/effort", r#"{"effort":"high"}"#).await;
    assert_eq!(status, 204, "the write answers 204: {body}");
    let text = std::fs::read_to_string(&s.config).expect("config reads back");
    assert!(
        text.contains("effort = \"high\""),
        "the level never persisted: {text}"
    );

    run_turn(&s, "effort two marker").await;
    let after = request_for(&s, "effort two marker");
    assert_eq!(
        after["reasoning_effort"], "high",
        "the persisted level never reached the provider request"
    );
    assert_eq!(
        before["tools"], after["tools"],
        "a depth write must not move the cache-stable tool prefix"
    );
}
