//! EXT-016 at the final boundary: the composition root's extension provider
//! face is what a runtime open consults. A `plugin/<plugin>/<provider>/<model>`
//! reference runs its live turn on the sidecar and the configured endpoint is
//! never dialed; a host reference keeps the endpoint it was configured with.
//!
//! Go builds the merged catalog in `internal/assembly/boot/resolver.go`
//! (`mergeSidecarProviders`) and consults it wherever a model ref is selected;
//! `core/crates/ext/tests/provider_port.rs` pins the port itself.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use reasonix_assembly::boot::{BootInput, BootProbe, plan};
use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::ext_providers::ExtensionProviderSurface;
use reasonix_ext::dispatch::ClientError;
use reasonix_ext::enums::ProviderChunkType;
use reasonix_ext::provider::{
    ProviderChunk, ProviderDescriptor, StreamChunkParams, StreamEndParams, StreamOpenParams,
};
use reasonix_ext::providerext::{ProviderClient, Resolver};
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_session::fanout::SubscriptionMode;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::{ExtensionProviderSource, ProviderPort, ProviderSelection};
use reasonix_testkit::relay::Relay;

/// The sidecar a test installs: it declares one ref and answers every stream it
/// is handed, so a turn's text can only have come through this connection.
struct Sidecar {
    crashed: AtomicBool,
    opened: Mutex<Vec<StreamOpenParams>>,
    /// Set once the surface exists: inbound chunks reach a stream through
    /// `route_chunk`/`route_end` on the resolver that owns it.
    resolver: Mutex<Option<Weak<Resolver>>>,
}

impl Sidecar {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            crashed: AtomicBool::new(false),
            opened: Mutex::new(Vec::new()),
            resolver: Mutex::new(None),
        })
    }

    fn bind(&self, resolver: &Arc<Resolver>) {
        *self.resolver.lock().expect("bind lock") = Some(Arc::downgrade(resolver));
    }

    fn last_open(&self) -> StreamOpenParams {
        self.opened
            .lock()
            .expect("open lock")
            .last()
            .cloned()
            .expect("the sidecar served a stream")
    }

    fn opens(&self) -> usize {
        self.opened.lock().expect("open lock").len()
    }
}

impl ProviderClient for Sidecar {
    fn plugin_id(&self) -> &str {
        "acme"
    }

    fn crashed(&self) -> bool {
        self.crashed.load(Ordering::SeqCst)
    }

    fn handshake_providers(&self) -> Vec<ProviderDescriptor> {
        vec![sidecar_descriptor()]
    }

    fn provider_catalog(&self) -> Result<Vec<ProviderDescriptor>, ClientError> {
        Ok(vec![sidecar_descriptor()])
    }

    fn stream_open(&self, params: StreamOpenParams) -> Result<bool, ClientError> {
        let stream_id = params.stream_id.clone();
        self.opened.lock().expect("open lock").push(params);
        let resolver = self
            .resolver
            .lock()
            .expect("bind lock")
            .as_ref()
            .and_then(Weak::upgrade)
            .expect("the surface bound its resolver before any turn ran");
        resolver.route_chunk(&chunk(&stream_id, 1, text("from the sidecar")));
        resolver.route_chunk(&chunk(
            &stream_id,
            2,
            ProviderChunk {
                type_: ProviderChunkType::Done,
                ..Default::default()
            },
        ));
        resolver.route_end(&StreamEndParams {
            stream_id,
            last_seq: 2,
            error: String::new(),
            interrupted: false,
        });
        Ok(true)
    }

    fn stream_cancel(&self, _stream_id: &str) {}
}

fn sidecar_descriptor() -> ProviderDescriptor {
    ProviderDescriptor {
        ref_: "plugin/acme/fast".into(),
        display_name: "Acme".into(),
        model: "acme-1".into(),
        context_window: 200_000,
        tools: true,
        ..Default::default()
    }
}

/// The host catalog entry the configured endpoint serves.
fn host_descriptor() -> ProviderDescriptor {
    ProviderDescriptor {
        ref_: "vendor/m".into(),
        display_name: "Vendor".into(),
        model: "m".into(),
        context_window: 128_000,
        ..Default::default()
    }
}

fn chunk(stream_id: &str, seq: i64, body: ProviderChunk) -> StreamChunkParams {
    StreamChunkParams {
        stream_id: stream_id.to_owned(),
        seq,
        chunk: body,
        generation: 0,
        epoch: String::new(),
    }
}

fn text(content: &str) -> ProviderChunk {
    ProviderChunk {
        type_: ProviderChunkType::Text,
        text: content.into(),
        ..Default::default()
    }
}

fn surface(sidecar: Arc<Sidecar>) -> Arc<dyn ExtensionProviderSource> {
    let held = Arc::clone(&sidecar);
    let clients = Arc::new(move || vec![Arc::clone(&held) as Arc<dyn ProviderClient>]);
    let built = Arc::new(
        ExtensionProviderSurface::new(vec![host_descriptor()], clients, &BTreeMap::new())
            .expect("no conflicting provider refs"),
    );
    sidecar.bind(built.port().resolver());
    built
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

/// Every test arms the process-wide home root, so they take turns.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The armed home root, restored when the run ends.
struct HomeGuard {
    previous: Option<std::ffi::OsString>,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!(
        "reasonix-ext-provider-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch");
    root
}

fn sse_body(content: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in [
        format!(r#"{{"choices":[{{"delta":{{"content":"{content}"}}}}]}}"#),
        r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}""#.to_owned(),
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

/// The real composition root for one run: the boot plan, the hub it assembles,
/// and the workspace the runtime opens on.
struct Harness {
    hub: Hub,
    root: String,
    broadcaster: Arc<Broadcaster>,
    dials: Arc<AtomicUsize>,
    relay: Relay,
    _home: HomeGuard,
}

async fn harness(name: &str) -> Harness {
    let tmp = scratch(name);
    let home = tmp.join("home");
    let workspace = tmp.join("ws");
    let state_root = tmp.join("state");
    for dir in [&home, &workspace, &state_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let relay = reasonix_testkit::relay::repeating(sse_body("from the endpoint")).await;
    std::fs::write(
        home.join("config.toml"),
        format!(
            "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"{}/v1\"\nmodel = \"m\"\n",
            relay.base
        ),
    )
    .expect("config");

    let _home = HomeGuard {
        previous: std::env::var_os("REASONIX_RS_HOME"),
        _lock: HOME_ROOT.lock().await,
    };
    unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };

    let root = workspace.to_string_lossy().into_owned();
    let broadcaster = Arc::new(Broadcaster::new());
    let outcome = plan(
        BootInput {
            workspace_root: root.clone(),
            spec: RuntimeSpec {
                endpoint: format!("{}/v1", relay.base),
                api_key: "k".to_owned(),
                model: "vendor/m".to_owned(),
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Some(Arc::new(RealKit {
                broadcaster: broadcaster.clone(),
            })),
            ..BootInput::default()
        },
        &BootProbe::new(),
    )
    .expect("boot plans");
    let hub = Hub::with_options(
        HubPaths { state_root },
        HubOptions {
            spec: outcome.hub_options.spec,
            kit: outcome.hub_options.kit,
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    Harness {
        hub,
        root,
        broadcaster,
        dials: relay.count.clone(),
        relay,
        _home,
    }
}

/// Runs one live turn on `model` and returns the assistant text it emitted.
async fn run_turn(harness: &Harness, model: &str, prompt: &str) -> String {
    harness
        .hub
        .open_runtime(OpenRuntimeRequest {
            root: harness.root.clone(),
            model: model.to_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    let ctrl = harness
        .hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");
    let mut sub = harness.broadcaster.subscribe(SubscriptionMode::From(0));
    ctrl.submit(prompt).await.expect("the turn is admitted");
    let mut answer = String::new();
    loop {
        let frame = tokio::time::timeout(std::time::Duration::from_secs(20), sub.recv())
            .await
            .expect("a frame before the timeout")
            .expect("the subscription stays open");
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "text" {
            answer.push_str(json["text"].as_str().unwrap_or_default());
        }
        if json["kind"] == "turn_done" {
            return answer;
        }
    }
}

#[tokio::test]
async fn a_plugin_reference_turn_runs_on_the_sidecar_and_never_dials_the_endpoint() {
    let sidecar = Sidecar::new();
    let harness = harness("plugin-turn").await;
    harness
        .hub
        .set_extension_providers(surface(sidecar.clone()));

    let answer = run_turn(&harness, "plugin/acme/fast", "hello sidecar").await;

    assert_eq!(answer, "from the sidecar", "only the sidecar wrote it");
    assert_eq!(
        harness.dials.load(Ordering::SeqCst),
        0,
        "the configured endpoint served nothing for a plugin reference"
    );
    let opened = sidecar.last_open();
    assert_eq!(opened.provider_ref, "plugin/acme/fast");
    assert_eq!(opened.model, "acme-1", "the sidecar's own model ran");
    assert!(
        opened
            .request
            .messages
            .iter()
            .any(|message| message.content.contains("hello sidecar")),
        "the live turn's prompt crossed the wire: {:?}",
        opened.request.messages
    );
}

#[tokio::test]
async fn a_host_reference_keeps_the_configured_endpoint_and_the_face_yields_it() {
    let sidecar = Sidecar::new();
    let harness = harness("host-ref").await;
    harness
        .hub
        .set_extension_providers(surface(sidecar.clone()));

    let answer = run_turn(&harness, "vendor/m", "hello endpoint").await;

    assert_eq!(answer, "from the endpoint");
    assert!(
        harness.dials.load(Ordering::SeqCst) > 0,
        "the configured endpoint served the host reference"
    );
    assert_eq!(sidecar.opens(), 0, "no sidecar was asked about it");
}

#[test]
fn the_installed_face_holds_a_host_reference_for_the_endpoint() {
    let surface = ExtensionProviderSurface::new(
        vec![host_descriptor()],
        Arc::new(|| -> Vec<Arc<dyn ProviderClient>> { Vec::new() }),
        &BTreeMap::new(),
    )
    .expect("a surface with no sidecar running");

    assert!(
        surface
            .hosted_provider("vendor/m", "")
            .expect("a host reference is not an extension failure")
            .is_none(),
        "the face leaves the host catalog's own ref to the configured endpoint"
    );
    let refused = ProviderPort::resolve(
        &**surface.port(),
        &ProviderSelection {
            reference: "vendor/m".into(),
            effort: None,
        },
    )
    .err()
    .expect("no base resolver is wired onto the extension port");
    assert!(
        refused.to_string().contains("host catalog ref"),
        "{refused}"
    );
}

#[tokio::test]
async fn a_host_without_an_installed_surface_runs_the_reference_on_the_endpoint() {
    let harness = harness("no-surface").await;

    let answer = run_turn(&harness, "plugin/acme/fast", "hello nowhere").await;

    assert_eq!(
        answer, "from the endpoint",
        "with no source installed every reference keeps the configured endpoint"
    );
    assert!(harness.relay.count.load(Ordering::SeqCst) > 0);
}
