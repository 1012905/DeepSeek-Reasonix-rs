//! HOST-104 at the launch boundary: a runtime opened on the spec the host
//! builds from stored config carries an installed window machine, so the
//! controller — and every read that goes through it — answers the assembled
//! numbers instead of zeros (Go `build.go:530-531`,
//! `context_window_host.go:41`). The route's own arms — a window whose ratio
//! contradicts its config file, and the verb set — are pinned in
//! `reasonix-serve`'s read-model tests; here the window comes from the launch.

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

fn config_with_window() -> Config {
    let mut entry = ProviderEntry::default();
    entry.name = "vendor".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "http://127.0.0.1:1/v1".to_owned();
    entry.model = "m".to_owned();
    entry.resolved_api_key = "sk-stored".to_owned();
    entry.context_window = 128_000;
    let mut config = Config {
        default_model: "vendor/m".to_owned(),
        providers: vec![entry],
        ..Config::default()
    };
    config.agent.compact_ratio = 0.5;
    config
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

/// One raw HTTP/1.1 GET over a real socket: the assembly crate wires no test
/// transport, so the read model is driven the way a pane drives it.
async fn get(addr: std::net::SocketAddr, path: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer tkn\r\nCookie: reasonix_token=tkn\r\nConnection: close\r\n\r\n"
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

#[test]
fn a_launched_runtime_answers_the_assembled_window_not_zeros() {
    let root = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("state root");
    let root = root.path().to_string_lossy().into_owned();
    let spec = runtime_spec(&config_with_window(), &root);
    assert_eq!(spec.context_window, 128_000);
    assert_eq!(spec.compact_ratio, 0.5);

    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Hub::with_options(
        HubPaths {
            state_root: state.path().to_path_buf(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit { broadcaster }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root,
        model: "vendor/m".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("the runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");

    let window = ctrl
        .agent()
        .window()
        .expect("the launch installs the window machine");
    assert_eq!(window.compact_ratio(), 0.5);
    assert_eq!(window.effective_context_window(), 128_000);
    assert_eq!(window.compact_trigger(), 64_000);
}

/// The zeros stay reachable through the config's own silence, so the bind is
/// a carry-over of declared state and not a second default invented at the
/// hub: an undeclared entry answers the config-normalized ratio against a
/// window of none.
#[test]
fn an_undeclared_entry_still_installs_a_window_of_silence() {
    let root = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("state root");
    let root = root.path().to_string_lossy().into_owned();
    let mut config = config_with_window();
    config.providers[0].context_window = 0;
    config.agent.compact_ratio = 0.0;
    let spec = runtime_spec(&config, &root);
    assert_eq!(
        spec.context_window, 0,
        "the silence is carried, not refilled"
    );

    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Hub::with_options(
        HubPaths {
            state_root: state.path().to_path_buf(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit { broadcaster }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root,
        model: "vendor/m".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("the runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");
    let window = ctrl.agent().window().expect("the window is installed");
    assert_eq!(window.effective_context_window(), 0);
    assert_eq!(window.compact_trigger(), 0);
}

/// The same launch read through the mounted route: the three bytes `/compaction`
/// answers are the assembled ones — not the share `capacity_compact_trigger`
/// substitutes when a ratio is missing, and not the zeros of a launch that
/// installed nothing. The serve pins stand their window in by hand, so only this
/// one says the launch and the pane agree on the number a user reads.
#[tokio::test]
async fn compaction_answers_the_ratio_the_assembly_installed() {
    let workspace = tempfile::tempdir().expect("workspace");
    let state = tempfile::tempdir().expect("state root");
    let home = tempfile::tempdir().expect("bound home");
    let root = workspace.path().to_string_lossy().into_owned();
    let spec = runtime_spec(&config_with_window(), &root);

    let broadcaster = Arc::new(Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state.path().to_path_buf(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit { broadcaster }),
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

    let app = build_router(
        hub,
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

    let (status, body) = get(addr, "/rt/r1/compaction").await;
    assert_eq!(status, 200, "the mounted route answers: {body}");
    let view: serde_json::Value = serde_json::from_str(&body).expect("a compaction body");
    assert_eq!(
        view["ratio"], 0.5,
        "the pane reads the assembled share: {body}"
    );
    assert_eq!(view["context_window"], 128_000, "body: {body}");
    assert_eq!(view["trigger"], 64_000, "body: {body}");
}
