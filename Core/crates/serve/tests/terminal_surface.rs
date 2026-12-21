//! The terminals family's serve surface (`/terminals*`, Go `terminals.go`):
//! the routes a paired device never reaches, the read-only reads, and — as the
//! write verbs and the stream land — the refusal identities Go's tests pin.
//!
//! The machine's pseudo-terminals are stood in by a fake launcher implementing
//! the platform seam's public traits. There is no CI coverage of a live ConPTY:
//! what is proven here is what the HTTP face does with the seam, never that a
//! console opens. The seam's own suite carries the console behaviour.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED};
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use tempfile::TempDir;
use tower::ServiceExt as _;

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_platform::terminal::{Options, Pty, PtyLauncher, TerminalError};

/// The shell side of the seam, standing in for the machine's consoles: writes
/// land in a buffer the test reads, output rides a channel the test feeds,
/// and the exit is a scripted code. The semantics follow the platform seam's
/// own fake (`platform/src/terminal/fake.rs`), which is `cfg(test)` there and
/// cannot be shared.
struct FakePty {
    out_tx: Mutex<Option<std::sync::mpsc::Sender<Vec<u8>>>>,
    out_rx: Mutex<std::sync::mpsc::Receiver<Vec<u8>>>,
    exit_tx: Mutex<Option<std::sync::mpsc::Sender<i32>>>,
    exit_rx: Mutex<Option<std::sync::mpsc::Receiver<i32>>>,
    written: Mutex<Vec<u8>>,
    sizes: Mutex<Vec<(u16, u16)>>,
    pending: Mutex<std::collections::VecDeque<u8>>,
    closing: std::sync::atomic::AtomicBool,
    killed: std::sync::atomic::AtomicBool,
}

impl FakePty {
    fn new() -> Arc<Self> {
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let (exit_tx, exit_rx) = std::sync::mpsc::channel();
        Arc::new(Self {
            out_tx: Mutex::new(Some(out_tx)),
            out_rx: Mutex::new(out_rx),
            exit_tx: Mutex::new(Some(exit_tx)),
            exit_rx: Mutex::new(Some(exit_rx)),
            written: Mutex::new(Vec::new()),
            sizes: Mutex::new(Vec::new()),
            pending: Mutex::new(std::collections::VecDeque::new()),
            closing: std::sync::atomic::AtomicBool::new(false),
            killed: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// The shell prints this.
    fn feed(&self, chunk: &[u8]) {
        if let Some(tx) = self.out_tx.lock().expect("fake mutex").as_ref() {
            let _ = tx.send(chunk.to_vec());
        }
    }

    /// The shell ends with this code.
    fn exit(&self, code: i32) {
        if let Some(tx) = self.exit_tx.lock().expect("fake mutex").take() {
            let _ = tx.send(code);
        }
    }

    fn is_killed(&self) -> bool {
        self.killed.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn written(&self) -> Vec<u8> {
        self.written.lock().expect("fake mutex").clone()
    }

    fn sizes(&self) -> Vec<(u16, u16)> {
        self.sizes.lock().expect("fake mutex").clone()
    }
}

impl Pty for FakePty {
    fn read(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            {
                let mut pending = self.pending.lock().expect("fake mutex");
                if !pending.is_empty() {
                    let mut took = 0usize;
                    for slot in buf.iter_mut() {
                        match pending.pop_front() {
                            Some(byte) => {
                                *slot = byte;
                                took += 1;
                            }
                            None => break,
                        }
                    }
                    return Ok(took);
                }
            }
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
            }
            let rx = self.out_rx.lock().expect("fake mutex");
            match rx.recv_timeout(std::time::Duration::from_millis(20)) {
                Ok(chunk) => {
                    let take = chunk.len().min(buf.len());
                    buf[..take].copy_from_slice(&chunk[..take]);
                    if take < chunk.len() {
                        self.pending
                            .lock()
                            .expect("fake mutex")
                            .extend(chunk[take..].iter().copied());
                    }
                    return Ok(take);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    }

    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        }
        self.written
            .lock()
            .expect("fake mutex")
            .extend_from_slice(data);
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        self.sizes.lock().expect("fake mutex").push((cols, rows));
        Ok(())
    }

    fn wait(&self) -> std::io::Result<i32> {
        let rx = self
            .exit_rx
            .lock()
            .expect("fake mutex")
            .take()
            .ok_or_else(|| std::io::Error::other("already waited"))?;
        rx.recv().map_err(|_| std::io::Error::other("no exit"))
    }

    fn kill(&self) -> std::io::Result<()> {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(tx) = self.exit_tx.lock().expect("fake mutex").take() {
            let _ = tx.send(130);
        }
        Ok(())
    }

    fn busy(&self) -> bool {
        false
    }

    fn close(&self) -> std::io::Result<()> {
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        drop(self.out_tx.lock().expect("fake mutex").take());
        Ok(())
    }
}

/// Hands out fake shells, recording every spec it was given and failing on
/// demand so the start-failure refusals can be driven.
#[derive(Clone)]
struct FakeLauncher {
    spawned: Arc<Mutex<Vec<Arc<FakePty>>>>,
    specs: Arc<Mutex<Vec<Options>>>,
    failures: Arc<Mutex<std::collections::VecDeque<TerminalError>>>,
}

impl FakeLauncher {
    fn new() -> Self {
        Self {
            spawned: Arc::new(Mutex::new(Vec::new())),
            specs: Arc::new(Mutex::new(Vec::new())),
            failures: Arc::new(Mutex::new(std::collections::VecDeque::new())),
        }
    }

    fn count(&self) -> usize {
        self.spawned.lock().expect("fake mutex").len()
    }

    /// Every shell this launcher handed out, in spawn order.
    fn ptys(&self) -> Vec<Arc<FakePty>> {
        self.spawned.lock().expect("fake mutex").clone()
    }

    fn last(&self) -> Arc<FakePty> {
        self.spawned
            .lock()
            .expect("fake mutex")
            .last()
            .expect("a shell was spawned")
            .clone()
    }

    fn last_spec(&self) -> Options {
        self.specs
            .lock()
            .expect("fake mutex")
            .last()
            .expect("spawned")
            .clone()
    }

    fn fail_next(&self, err: TerminalError) {
        self.failures.lock().expect("fake mutex").push_back(err);
    }
}

impl PtyLauncher for FakeLauncher {
    fn spawn(&self, opts: &Options) -> Result<Box<dyn Pty>, TerminalError> {
        if let Some(err) = self.failures.lock().expect("fake mutex").pop_front() {
            return Err(err);
        }
        let pty = FakePty::new();
        self.spawned
            .lock()
            .expect("fake mutex")
            .push(Arc::clone(&pty));
        self.specs.lock().expect("fake mutex").push(opts.clone());
        Ok(Box::new(FakeHandle(pty)))
    }
}

/// Boxes the shared fake without moving the `Arc` the test holds.
struct FakeHandle(Arc<FakePty>);

impl Pty for FakeHandle {
    fn read(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
    fn write(&self, data: &[u8]) -> std::io::Result<()> {
        self.0.write(data)
    }
    fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        self.0.resize(cols, rows)
    }
    fn wait(&self) -> std::io::Result<i32> {
        self.0.wait()
    }
    fn kill(&self) -> std::io::Result<()> {
        self.0.kill()
    }
    fn busy(&self) -> bool {
        self.0.busy()
    }
    fn close(&self) -> std::io::Result<()> {
        self.0.close()
    }
}

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct Kit {
    bc: Arc<reasonix_serve::broadcaster::Broadcaster>,
}

impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.bc.clone() as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create terminals test temp dir")
}

fn binding(home: &Path) -> RootEnv {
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
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

struct Surface {
    app: Router,
    /// The workspace folder the runtime opened with — the directory a terminal
    /// starts in.
    workspace: PathBuf,
    _scratch: TempDir,
}

/// The surface under `reasonix serve --auth token` (`serve_host.rs:64`), which
/// is the boot where a device-marked request and a host request differ. A
/// launcher that is passed in is what the pane's shells spawn through.
fn surface(name: &str) -> Surface {
    surface_with(name, None)
}

fn surface_with(name: &str, launcher: Option<FakeLauncher>) -> Surface {
    let tmp = scratch(name);
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let binding = binding(&home);
    let bc = Arc::new(reasonix_serve::broadcaster::Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: tmp.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(Kit { bc }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root: root.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    Surface {
        app: build_router_with_token_mode(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(binding),
                config_path: Some(home.join("reasonix.toml")),
                terminals_launcher: launcher.map(|fake| Arc::new(fake) as Arc<dyn PtyLauncher>),
                ..RouterConfig::default()
            },
            true,
        ),
        workspace,
        _scratch: tmp,
    }
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    device: bool,
) -> (StatusCode, Vec<u8>, serde_json::Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, bytes.into(), json)
}

/// Every registration Go's `host_routes.go:29-37` carries is host-only: a
/// device-marked request answers `device.host_only` before any pane dispatch,
/// whatever the path's mount state.
#[tokio::test]
async fn a_paired_device_never_reaches_a_terminal_route() {
    let surface = surface("terminals-device");
    let routes = [
        (Method::GET, "/rt/r1/terminals/shells"),
        (Method::GET, "/rt/r1/terminals"),
        (Method::POST, "/rt/r1/terminals"),
        (Method::DELETE, "/rt/r1/terminals/t1"),
        (Method::POST, "/rt/r1/terminals/t1/restart"),
        (Method::POST, "/rt/r1/terminals/t1/resize"),
        (Method::POST, "/rt/r1/terminals/t1/input"),
        (Method::GET, "/rt/r1/terminals/t1/stream"),
    ];
    for (method, path) in routes {
        let (status, _, json) = send(&surface.app, method.clone(), path, "", true).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {json}");
        assert_eq!(json["code"], DEVICE_HOST_ONLY, "{method} {path}: {json}");
    }
}

/// The window's own shape: the pane mux is served unprefixed for the first
/// local runtime (Go `routeDefault`), so the shell's `port/sse_terminal.ts`
/// reaches the same handlers without the runtime prefix.
#[tokio::test]
async fn the_window_reads_the_terminal_list_on_the_bare_path() {
    let surface = surface("terminals-bare");
    let (status, _, json) = send(&surface.app, Method::GET, "/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("a terminal list").len(), 0, "{json}");
}

/// The pane-prefixed shape a forwarded device's host credential would drive.
#[tokio::test]
async fn the_host_reads_an_empty_terminal_list_through_the_pane() {
    let surface = surface("terminals-list");
    assert!(surface.workspace.is_dir(), "the runtime's workspace opened");
    let (status, _, json) = send(&surface.app, Method::GET, "/rt/r1/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("a terminal list").len(), 0, "{json}");
}

/// The shell list the settings pane draws its picker from — only shells the
/// machine really has, in the camelCase wire the shell reads.
#[tokio::test]
async fn the_host_reads_the_machine_shell_list_through_the_pane() {
    let surface = surface("terminals-shells");
    let (status, _, json) = send(
        &surface.app,
        Method::GET,
        "/rt/r1/terminals/shells",
        "",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    for row in json.as_array().expect("shell rows") {
        let row = row.as_object().expect("a shell row object");
        assert!(
            row.contains_key("name") && row.contains_key("kind") && row.contains_key("path"),
            "{row:?}"
        );
    }
}

/// A wrong method through the full pane dispatch answers the typed envelope,
/// not an axum default.
#[tokio::test]
async fn a_wrong_method_on_a_terminal_route_answers_the_envelope() {
    let surface = surface("terminals-405");
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/rt/r1/terminals/shells",
        "",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{json}");
}

/// Go `TestAPairedDeviceCannotUseTheHostsTerminals`' tail: the refusals left
/// no terminal behind — the manager the host reads is still empty.
#[tokio::test]
async fn a_device_refusal_opens_no_terminal() {
    let surface = surface("terminals-device-clean");
    for path in ["/rt/r1/terminals", "/rt/r1/terminals/shells"] {
        send(&surface.app, Method::POST, path, "{}", true).await;
    }
    let (status, _, json) = send(&surface.app, Method::GET, "/rt/r1/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("a terminal list").len(), 0, "{json}");
}

/// Go `TestAnUnknownTerminalIsRefusedByCode`: every per-terminal verb answers
/// a 404 `terminal.not_found` for an id the pane does not hold.
#[tokio::test]
async fn an_unknown_terminal_is_refused_by_code() {
    let surface = surface("terminals-unknown");
    let cases = [
        (Method::DELETE, "/rt/r1/terminals/nope", "{}"),
        (
            Method::POST,
            "/rt/r1/terminals/nope/input",
            r#"{"data":"x"}"#,
        ),
        (
            Method::POST,
            "/rt/r1/terminals/nope/resize",
            r#"{"cols":80,"rows":24}"#,
        ),
        (
            Method::POST,
            "/rt/r1/terminals/nope/restart",
            r#"{"data":"x"}"#,
        ),
    ];
    for (method, path, body) in cases {
        let (status, _, json) = send(&surface.app, method.clone(), path, body, false).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}: {json}");
        assert_eq!(
            json["code"], "terminal.not_found",
            "{method} {path}: {json}"
        );
    }
}

/// The open verb of Go's round-trip test: the best shell the machine has
/// starts in the runtime's workspace folder, and the input verb hands the
/// keystrokes to the seam exactly as typed.
#[tokio::test]
async fn a_terminal_opens_in_the_workspace_and_takes_input() {
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-open", Some(launcher.clone()));
    let (status, _, json) = send(&surface.app, Method::POST, "/rt/r1/terminals", "{}", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let info = json.as_object().expect("terminal info");
    let id = info["id"].as_str().expect("an id").to_owned();
    assert!(!id.is_empty(), "{json}");
    assert_eq!(info["running"], serde_json::Value::Bool(true), "{json}");
    let spec = launcher.last_spec();
    // The hub's `open_root` hands the runtime its absolute (verbatim on
    // Windows) form; the seam receives the folder the runtime holds.
    assert!(
        Path::new(&spec.dir).is_absolute() && spec.dir.ends_with("proj"),
        "the shell starts in the runtime's workspace folder: {}",
        spec.dir
    );
    assert!(!spec.shell.is_empty(), "the best shell the machine has");
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        &format!("/rt/r1/terminals/{id}/input"),
        r#"{"data":"echo served-probe\n"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ok"], serde_json::Value::Bool(true), "{json}");
    assert_eq!(
        launcher.last().written(),
        b"echo served-probe\n".to_vec(),
        "the keystrokes reach the seam as typed"
    );
}

/// Go's open decode tolerates an empty stream (`!errors.Is(err, io.EOF)`) and
/// opens the best shell.
#[tokio::test]
async fn an_empty_open_body_opens_the_best_shell() {
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-open-eof", Some(launcher.clone()));
    let (status, _, json) = send(&surface.app, Method::POST, "/rt/r1/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(!json["id"].as_str().expect("an id").is_empty(), "{json}");
    assert!(launcher.count() == 1, "one shell spawned");
}

/// A shell kind the machine does not have is the producer's
/// `terminal.shell_missing`, not a system sentence.
#[tokio::test]
async fn a_shell_the_machine_lacks_is_refused_by_code() {
    let surface = surface_with("terminals-shell-missing", Some(FakeLauncher::new()));
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/rt/r1/terminals",
        r#"{"shell":"no-such-shell-kind"}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "terminal.shell_missing", "{json}");
}

/// A spawn the seam refuses carries the producer's code — here the
/// unsupported arm Go's refusal test pins (501) and the start-failure
/// default (500).
#[tokio::test]
async fn a_terminal_that_cannot_start_carries_the_producer_code() {
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-start", Some(launcher.clone()));
    launcher.fail_next(TerminalError::Unsupported {
        detail: "no pseudoconsole".to_owned(),
    });
    let (status, _, json) = send(&surface.app, Method::POST, "/rt/r1/terminals", "{}", false).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{json}");
    assert_eq!(json["code"], "terminal.unsupported", "{json}");
    launcher.fail_next(TerminalError::StartFailed {
        detail: "the folder is gone".to_owned(),
    });
    let (status, _, json) = send(&surface.app, Method::POST, "/rt/r1/terminals", "{}", false).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(json["code"], "terminal.start_failed", "{json}");
}

/// Go's caps: an open body past 64KiB and a resize body past 1KiB are bad
/// bodies — the resize one before the terminal is even looked up.
#[tokio::test]
async fn bodies_past_their_cap_are_bad_bodies() {
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-caps", Some(launcher));
    let open_big = format!("{{\"shell\":\"{}\"}}", "x".repeat(1 << 16));
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/rt/r1/terminals",
        &open_big,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "request.bad_body", "{json}");
    let resize_big = format!("{{\"cols\":{},\"rows\":24}}", "9".repeat(1 << 10));
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/rt/r1/terminals/nope/resize",
        &resize_big,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "request.bad_body", "{json}");
}

/// A known terminal resizes through the seam, restarts on a fresh shell under
/// the same id, and a close forgets it.
#[tokio::test]
async fn a_known_terminal_resizes_restarts_and_closes() {
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-write", Some(launcher.clone()));
    let (status, _, json) = send(&surface.app, Method::POST, "/rt/r1/terminals", "{}", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let id = json["id"].as_str().expect("an id").to_owned();

    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        &format!("/rt/r1/terminals/{id}/resize"),
        r#"{"cols":120,"rows":40}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ok"], serde_json::Value::Bool(true), "{json}");
    assert_eq!(launcher.last().sizes(), vec![(120, 40)]);

    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        &format!("/rt/r1/terminals/{id}/restart"),
        "{}",
        false,
    )
    .await;
    // The seam starts a shell again only once it has ended, so a restart on a
    // running terminal is a success that keeps the id and spawns nothing.
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["id"], serde_json::Value::String(id.clone()), "{json}");
    assert_eq!(json["running"], serde_json::Value::Bool(true), "{json}");
    assert_eq!(launcher.count(), 1, "a running terminal spawns nothing");

    let (status, _, json) = send(
        &surface.app,
        Method::DELETE,
        &format!("/rt/r1/terminals/{id}"),
        "",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["ok"], serde_json::Value::Bool(true), "{json}");
    let (status, _, json) = send(&surface.app, Method::GET, "/rt/r1/terminals", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json.as_array().expect("a terminal list").len(), 0, "{json}");
}

/// Go's round-trip stream leg: the SSE frames carry what the shell wrote —
/// before and after the subscription — as base64, and the last frame is the
/// exit code.
#[tokio::test]
async fn the_stream_replays_then_carries_output_and_ends_with_the_exit_code() {
    use base64::Engine as _;
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-stream", Some(launcher.clone()));
    let (status, _, json) = send(&surface.app, Method::POST, "/rt/r1/terminals", "{}", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let id = json["id"].as_str().expect("an id").to_owned();

    launcher.last().feed(b"served-probe\r\n");
    let response = surface
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/rt/r1/terminals/{id}/stream"))
                .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
                .body(Body::empty())
                .expect("static request"),
        )
        .await
        .expect("stream call");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["content-type"],
        "text/event-stream",
        "the shell reads SSE"
    );
    // The subscription registered before the response resolved, so the
    // chunk below reaches it live; the exit ends the stream.
    launcher.last().feed(b"second-marker\r\n");
    launcher.last().exit(0);

    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("the stream ends at the exit");
    let text = String::from_utf8_lossy(&body);
    let mut out = Vec::new();
    let mut last: Option<(String, Option<i32>)> = None;
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data: ") else {
            continue;
        };
        let frame: serde_json::Value = serde_json::from_str(data).expect("frame json");
        if let Some(encoded) = frame["data"].as_str() {
            out.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .expect("frame payload is base64"),
            );
        }
        last = Some((
            frame["kind"].as_str().expect("a kind").to_owned(),
            frame["code"].as_i64().map(|code| code as i32),
        ));
    }
    let out = String::from_utf8_lossy(&out).into_owned();
    assert!(out.contains("served-probe"), "{text}");
    assert!(out.contains("second-marker"), "{text}");
    let (kind, code) = last.expect("frames were read");
    assert_eq!(kind, "exit", "the stream ends with the exit frame: {text}");
    assert_eq!(code, Some(0), "{text}");
}

/// An unknown id refuses before any stream header.
#[tokio::test]
async fn an_unknown_terminal_stream_is_refused_by_code() {
    let surface = surface_with("terminals-stream-404", Some(FakeLauncher::new()));
    let (status, _, json) = send(
        &surface.app,
        Method::GET,
        "/rt/r1/terminals/nope/stream",
        "",
        false,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], "terminal.not_found", "{json}");
}

/// Go `hub_close.go:29`: a local pane's shells die when its runtime closes.
#[tokio::test]
async fn closing_the_runtime_kills_its_shells() {
    let launcher = FakeLauncher::new();
    let surface = surface_with("terminals-teardown", Some(launcher.clone()));
    for _ in 0..2 {
        let (status, _, json) =
            send(&surface.app, Method::POST, "/rt/r1/terminals", "{}", false).await;
        assert_eq!(status, StatusCode::OK, "{json}");
    }
    assert_eq!(launcher.count(), 2);
    assert!(
        launcher.ptys().iter().all(|pty| !pty.is_killed()),
        "open shells run"
    );
    let (status, _, json) = send(&surface.app, Method::POST, "/runtimes/r1/close", "", false).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(
        launcher.ptys().iter().all(|pty| pty.is_killed()),
        "the pane's shells died with its runtime"
    );
}
