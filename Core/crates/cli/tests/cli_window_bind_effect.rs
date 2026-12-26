//! HOST-104 at the CLI's own launch boundary: the one-shot composes its spec
//! in `run_cmd::boot_spec`, so the numbers a CLI run folds at are the ones that
//! file declares — not the spec default's zeros. The assembly suite proves the
//! same chain for the host (`Core/crates/assembly/tests/window_bind_effect.rs`);
//! this one is the CLI's composition, read back through the mounted
//! `/compaction` the pane drives (Go `control/compaction_settings.go:20-31`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use reasonix_cli::run_cmd;
use reasonix_config::RootEnv;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_serve::sink;
use reasonix_session::controller::BroadcasterHandle;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

/// A declared window and a declared share, in the file the CLI's boot loads.
fn seed_home(home: &Path) {
    std::fs::create_dir_all(home).expect("home");
    std::fs::write(
        home.join("config.toml"),
        "default_model = \"vendor/m\"\n\n[agent]\ncompact_ratio = 0.5\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\napi_key = \"sk-stored\"\ncontext_window = 128000\n",
    )
    .expect("config");
}

struct Scratch {
    workspace: PathBuf,
    root_env: RootEnv,
    state_root: PathBuf,
}

impl Scratch {
    fn new(dir: &Path) -> Self {
        let home = dir.join("home");
        let workspace = dir.join("ws");
        let state_root = dir.join("state");
        for path in [&home, &workspace, &state_root] {
            std::fs::create_dir_all(path).expect("scratch dir");
        }
        seed_home(&home);
        Self {
            workspace,
            root_env: RootEnv::for_home(&home.to_string_lossy()),
            state_root,
        }
    }

    fn home(&self) -> PathBuf {
        self.root_env.dir(reasonix_config::RootId::Home)
    }
}

/// The kit the hub opens a runtime with, on the same emit chain `reasonix run`
/// builds (`run_cmd::emit_pipeline`): no turn runs here, but the sink the
/// runtime installs is the real one.
struct ProbeKit;

fn emit_chain(broadcaster: Arc<Broadcaster>) -> Arc<dyn reasonix_agent::sink::Sink> {
    let terminal: Arc<dyn sink::Sink> = broadcaster;
    let terminal = sink::cost_quote_sink(terminal, None);
    let pipeline = sink::coalesce(sink::sync_sink(terminal), sink::DEFAULT_STREAM_DELTA_WINDOW);
    let pipeline = sink::mark_embedded_diffs(pipeline, false);
    Arc::new(sink::PipelineSink::new(pipeline))
}

impl RuntimeKitFactory for ProbeKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(Broadcaster::new());
        let handle: Arc<dyn BroadcasterHandle> = broadcaster.clone();
        RuntimeKit {
            broadcaster: handle,
            sink: emit_chain(broadcaster),
            approval: None,
        }
    }
}

fn boot_options(scratch: &Scratch) -> run_cmd::RunOptions {
    let argv: Vec<String> = ["run", "hello"]
        .iter()
        .map(|arg| (*arg).to_owned())
        .collect();
    let mut options =
        run_cmd::options_from_args(&argv).expect("the matrix accepts this invocation");
    options.dir = Some(scratch.workspace.to_string_lossy().into_owned());
    options
}

/// The spec one `reasonix run` hands the hub, composed by the CLI itself.
fn cli_spec(
    scratch: &Scratch,
    options: &run_cmd::RunOptions,
) -> reasonix_session::hub::RuntimeSpec {
    let mut stderr = Vec::new();
    run_cmd::boot_spec(
        options,
        &scratch.root_env,
        &scratch.workspace.to_string_lossy(),
        &mut stderr,
    )
}

fn open_cli_runtime(scratch: &Scratch) -> (Arc<Hub>, String) {
    let options = boot_options(scratch);
    let spec = cli_spec(&scratch, &options);
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.state_root.clone(),
        },
        HubOptions {
            spec,
            kit: Arc::new(ProbeKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: scratch.workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    (hub, summary.id)
}

/// One raw HTTP/1.1 GET over a real socket: the cli crate wires no test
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

/// The CLI's composition carries the declared window and share onto the spec,
/// the same two bytes the host's composition publishes (Go `build.go:530-531`).
#[test]
fn a_cli_launch_publishes_the_declared_window_on_its_spec() {
    let tmp = tempfile::tempdir().expect("scratch");
    let scratch = Scratch::new(tmp.path());
    let spec = cli_spec(&scratch, &boot_options(&scratch));
    assert_eq!(
        spec.context_window, 128_000,
        "the CLI left the declared capacity unpublished"
    );
    assert_eq!(
        spec.compact_ratio, 0.5,
        "the CLI left the declared share unpublished"
    );
}

/// The runtime that spec opens answers the numbers through its installed window
/// machine: a CLI run folds at 64 000 tokens, not never.
#[test]
fn a_cli_runtime_installs_the_window_its_config_declares() {
    let tmp = tempfile::tempdir().expect("scratch");
    let scratch = Scratch::new(tmp.path());
    let (hub, id) = open_cli_runtime(&scratch);
    let ctrl = hub
        .turn_controller(RuntimeId(id))
        .expect("the runtime published a controller");
    let window = ctrl
        .agent()
        .window()
        .expect("the launch installs the window machine");
    assert_eq!(window.compact_ratio(), 0.5, "the live share is the file's");
    assert_eq!(window.effective_context_window(), 128_000);
    assert_eq!(
        window.compact_trigger(),
        64_000,
        "a CLI run with a declared window folds; a zero window folds never"
    );
}

/// The whole chain at its final boundary: the number `/compaction` answers for a
/// CLI-launched runtime is the one that agent runs under, and `path` is the
/// bound home's config (Go `config.UserConfigPath()`, `paths.go:230`) rather
/// than the file the launch was handed.
#[tokio::test]
async fn compaction_answers_the_number_the_cli_runtime_runs_under() {
    let tmp = tempfile::tempdir().expect("scratch");
    let scratch = Scratch::new(tmp.path());
    let (hub, id) = open_cli_runtime(&scratch);
    let handed = tmp.path().join("handed.toml");
    let app = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(handed.clone()),
            config_binding: Some(scratch.root_env.clone()),
            grants: HostGrants::NONE,
            ..RouterConfig::default()
        },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("listener address");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let (status, body) = get(addr, &format!("/rt/{id}/compaction")).await;
    assert_eq!(status, 200, "the mounted route answers: {body}");
    let view: serde_json::Value = serde_json::from_str(&body).expect("a compaction body");
    assert_eq!(view["ratio"], 0.5, "the pane reads the live share: {body}");
    assert_eq!(view["context_window"], 128_000, "body: {body}");
    assert_eq!(view["trigger"], 64_000, "body: {body}");
    let expected = scratch
        .home()
        .join("config.toml")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        view["path"].as_str(),
        Some(expected.as_str()),
        "Go names the resolved user config, not the handed file: {body}"
    );
    assert_ne!(
        view["path"].as_str().unwrap_or_default(),
        handed.to_string_lossy().as_ref(),
        "the launch's file is not the answer: {body}"
    );
}
