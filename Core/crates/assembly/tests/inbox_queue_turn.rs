//! SESS-061 at the final boundary: the pending queue a runtime open builds
//! drives itself. A follow-up queued while a turn holds the gate is claimed by
//! the turn that closes it — no frontend push — and the durable acknowledgement
//! is already committed when that turn's `turn_done` reaches the stream, so the
//! panel that refreshes on the event reads a queue holding only real work.
//!
//! Go's authority is `internal/session/control/inbox_dispatch.go`
//! (`maybeDispatchInbox` from `finishGuardedTurn`) and `turn_cancel.go:110`
//! ("Ack active durable items before exposing TurnDone"); the queue machine
//! itself is pinned in `Core/crates/session/tests/inbox_*.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

use reasonix_agent::sink::Sink;
use reasonix_assembly::boot::{BootInput, BootProbe, plan};
use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::sink::{Event, MemoryRecallAudit};
use reasonix_session::fanout::{Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::turns::TurnController;
use reasonix_testkit::relay;

/// The endpoint a turn dials, held open until the test releases it: between a
/// dial and its release the runtime is provably mid-turn, which is the only
/// window in which a claim can be shown to wait for the closing turn.
struct Gate {
    base: String,
    /// Decoded chat-completion bodies in dial order — each turn's own request.
    dials: Arc<Mutex<Vec<String>>>,
    release: mpsc::Sender<()>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Gate {
    async fn start(answers: Vec<&str>) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("gate bind");
        let base = format!("http://{}", listener.local_addr().expect("gate addr"));
        let (release, mut releases) = mpsc::channel::<()>(8);
        let dials: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let script: Vec<Vec<u8>> = answers.iter().map(|answer| sse_body(answer)).collect();
        let served = Arc::new(AtomicUsize::new(0));
        let task_dials = Arc::clone(&dials);
        let task_served = Arc::clone(&served);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let raw = relay::drain_request(&mut sock).await;
                if !raw
                    .windows(b"chat/completions".len())
                    .any(|window| window == b"chat/completions")
                {
                    let answer = catalog_answer();
                    let _ = sock.write_all(&answer).await;
                    let _ = sock.shutdown().await;
                    continue;
                }
                let body = relay::framed_body(&raw);
                task_dials
                    .lock()
                    .expect("dial lock")
                    .push(String::from_utf8_lossy(&body).into_owned());
                releases.recv().await.expect("the test releases every dial");
                let next = task_served.fetch_add(1, Ordering::SeqCst);
                let answer = script
                    .get(next)
                    .cloned()
                    .unwrap_or_else(relay::exhausted_answer);
                let _ = sock.write_all(&relay::declare_close(answer)).await;
                let _ = sock.shutdown().await;
            }
        });
        Arc::new(Self {
            base,
            dials,
            release,
            task: Mutex::new(Some(task)),
        })
    }

    fn dial_count(&self) -> usize {
        self.dials.lock().expect("dial lock").len()
    }

    fn body(&self, index: usize) -> String {
        self.dials
            .lock()
            .expect("dial lock")
            .get(index)
            .cloned()
            .expect("that dial reached the endpoint")
    }

    /// Waits until `want` turns have dialed, so a release answers the turn the
    /// test means rather than one still on its way.
    async fn await_dials(&self, want: usize) {
        for _ in 0..400 {
            if self.dial_count() >= want {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "dial {want} never reached the endpoint: {} dialed",
            self.dial_count()
        );
    }

    async fn release(&self) {
        self.release.send(()).await.expect("the gate is listening");
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        if let Some(task) = self.task.lock().expect("task lock").take() {
            task.abort();
        }
    }
}

/// The stand-in for a catalog read: a turn's dial is the only thing the gate
/// withholds, so the rest of the endpoint keeps answering on its own.
fn catalog_answer() -> Vec<u8> {
    let body = r#"{"data":[]}"#.to_owned();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

struct RealKit {
    broadcaster: Arc<Broadcaster>,
    probe: Arc<Probe>,
}

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.broadcaster.clone(),
            sink: Arc::new(ProbeSink {
                inner: turn_emit_pipeline(self.broadcaster.clone(), false),
                probe: Arc::clone(&self.probe),
            }) as Arc<dyn Sink>,
            approval: None,
        }
    }
}

/// The queue's depth recorded at the instant each `turn_done` was published.
///
/// A later reader — over the wire or off the stream — sees whichever of the
/// acknowledgement and the event happened first, so only the emit site can tell
/// an acknowledgement committed before the event from one that trails it.
struct Probe {
    ctrl: Mutex<Option<Arc<TurnController>>>,
    seen: Mutex<Vec<i64>>,
}

impl Probe {
    fn depths(&self) -> Vec<i64> {
        self.seen.lock().expect("probe lock").clone()
    }
}

struct ProbeSink {
    inner: Arc<dyn Sink>,
    probe: Arc<Probe>,
}

impl Sink for ProbeSink {
    fn emit(&self, event: Event) {
        if event.kind == "turn_done" {
            let ctrl = self.probe.ctrl.lock().expect("probe lock").clone();
            if let Some(ctrl) = ctrl {
                let depth = ctrl.inbox_snapshot().capacity.items;
                self.probe.seen.lock().expect("probe lock").push(depth);
            }
        }
        self.inner.emit(event);
    }

    fn record_memory_recall(&self, audit: MemoryRecallAudit) {
        self.inner.record_memory_recall(audit);
    }
}

/// Every run arms the process-wide home root, so they take turns.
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
        "reasonix-inbox-queue-{name}-{}",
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

/// One runtime, its queue's HTTP face, and the fan-out its turns publish on.
struct Harness {
    ctrl: Arc<TurnController>,
    addr: std::net::SocketAddr,
    id: String,
    sub: Subscription,
    gate: Arc<Gate>,
    probe: Arc<Probe>,
    _home: HomeGuard,
}

/// The real composition root, reached the way the window reaches it: the boot
/// plan, the hub it assembles, the runtime open, and the serve router over it.
async fn harness(name: &str, answers: Vec<&str>) -> Harness {
    let tmp = scratch(name);
    let home = tmp.join("home");
    let workspace = tmp.join("ws");
    let state_root = tmp.join("state");
    for dir in [&home, &workspace, &state_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let gate = Gate::start(answers).await;
    std::fs::write(
        home.join("config.toml"),
        format!(
            "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"{}/v1\"\nmodel = \"m\"\n",
            gate.base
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
    let probe = Arc::new(Probe {
        ctrl: Mutex::new(None),
        seen: Mutex::new(Vec::new()),
    });
    let outcome = plan(
        BootInput {
            workspace_root: root.clone(),
            spec: RuntimeSpec {
                endpoint: format!("{}/v1", gate.base),
                api_key: "k".to_owned(),
                model: "vendor/m".to_owned(),
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Some(Arc::new(RealKit {
                broadcaster: broadcaster.clone(),
                probe: Arc::clone(&probe),
            })),
            ..BootInput::default()
        },
        &BootProbe::new(),
    )
    .expect("boot plans");
    let hub = Arc::new(Hub::with_options(
        HubPaths { state_root },
        HubOptions {
            spec: outcome.hub_options.spec,
            kit: outcome.hub_options.kit,
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root,
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens");
    let id = summary.id.clone();
    let ctrl = hub
        .turn_controller(RuntimeId(id.clone()))
        .expect("the open published its controller");
    *probe.ctrl.lock().expect("probe lock") = Some(Arc::clone(&ctrl));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("router bind");
    let addr = listener.local_addr().unwrap();
    let router = reasonix_serve::router::build_router(
        hub,
        reasonix_serve::router::RouterConfig {
            token: "tkn".to_owned(),
            ..reasonix_serve::router::RouterConfig::default()
        },
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    Harness {
        ctrl,
        addr,
        id,
        sub: broadcaster.subscribe(SubscriptionMode::From(0)),
        gate,
        probe,
        _home,
    }
}

/// One raw HTTP/1.1 exchange over a real socket, because the assembly crate
/// wires no test transport of its own.
async fn exchange(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer tkn\r\nCookie: reasonix_token=tkn\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.expect("write");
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

/// What the panel reads at `/rt/{id}/inbox`: the queue's durable items.
async fn manifest(harness: &Harness) -> serde_json::Value {
    let path = format!("/rt/{}/inbox", harness.id);
    let (status, body) = exchange(harness.addr, "GET", &path, "").await;
    assert_eq!(status, 200, "the manifest route answers: {body}");
    serde_json::from_str(&body).expect("a snapshot body")
}

/// Queues one follow-up line through the route the composer posts to.
async fn enqueue(harness: &Harness, line: &str) {
    let path = format!("/rt/{}/inbox/items", harness.id);
    let body = format!(r#"{{"input":"{line}","intent":"followup"}}"#);
    let (status, reply) = exchange(harness.addr, "POST", &path, &body).await;
    assert_eq!(status, 202, "the line was queued: {reply}");
}

/// Drives frames until the next `turn_done`, returning the text it carried.
async fn next_turn(sub: &mut Subscription) -> (String, serde_json::Value) {
    let mut text = String::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(20), sub.recv())
            .await
            .expect("a frame before the timeout")
            .expect("the subscription stays open");
        let json: serde_json::Value = serde_json::from_slice(&frame.data).expect("event json");
        if json["kind"] == "text" {
            text.push_str(json["text"].as_str().unwrap_or_default());
        }
        if json["kind"] == "turn_done" {
            return (text, json);
        }
    }
}

#[tokio::test]
async fn a_followup_queued_mid_turn_is_claimed_by_the_turn_that_closes_it() {
    let mut harness = harness("one-followup", vec!["first answer", "follow-up answer"]).await;
    let gate = Arc::clone(&harness.gate);
    let ctrl = Arc::clone(&harness.ctrl);
    let turn = tokio::spawn(async move { ctrl.submit("write the parser").await.is_ok() });
    gate.await_dials(1).await;

    // The line arrives while the turn holds the gate, so the queue — not a
    // frontend — has to be what runs it.
    enqueue(&harness, "then run the tests").await;
    let waiting = manifest(&harness).await;
    assert_eq!(
        waiting["capacity"]["items"], 1,
        "a busy runtime queues the line instead of claiming it: {waiting}"
    );
    assert_eq!(waiting["items"][0]["state"], "queued");
    assert_eq!(waiting["items"][0]["intent"], "followup");

    gate.release().await;
    let (answer, done) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "first answer");
    assert_eq!(done["kind"], "turn_done");

    // The closing turn took the queue itself: a second dial carrying the
    // follow-up's text, on a runtime no frontend asked again.
    gate.await_dials(2).await;
    assert!(
        gate.body(1).contains("then run the tests"),
        "the queued line reached the provider as its own turn: {}",
        gate.body(1)
    );
    let claimed = manifest(&harness).await;
    assert_eq!(
        claimed["items"][0]["state"], "running",
        "the claim is durable while its turn runs: {claimed}"
    );

    gate.release().await;
    let (answer, _) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "follow-up answer");
    assert!(turn.await.expect("the first turn task ran"));

    // The acknowledgement is durable before the completion event is published:
    // at turn one's publish site the line still waited (that turn consumed
    // nothing), and at its own publish site the queue was already empty.
    assert_eq!(
        harness.probe.depths(),
        vec![1, 0],
        "a refresh taken from the event sees no consumed line"
    );
    let acked = manifest(&harness).await;
    assert_eq!(
        acked["capacity"]["items"], 0,
        "the consumed line is gone by the time its own TurnDone is visible: {acked}"
    );
    assert!(
        harness.ctrl.active_inbox_items().is_empty(),
        "the runtime holds no active item once the queue drained"
    );
    assert_eq!(gate.dial_count(), 2, "one turn per queued line");
}

#[tokio::test]
async fn a_queue_the_open_drove_drains_in_fifo_order_without_a_frontend_push() {
    let mut harness = harness("two-followups", vec!["turn one", "turn two", "turn three"]).await;
    let gate = Arc::clone(&harness.gate);
    let ctrl = Arc::clone(&harness.ctrl);
    let turn = tokio::spawn(async move { ctrl.submit("first prompt").await.is_ok() });
    gate.await_dials(1).await;

    enqueue(&harness, "second prompt").await;
    enqueue(&harness, "third prompt").await;
    let waiting = manifest(&harness).await;
    assert_eq!(waiting["capacity"]["items"], 2, "{waiting}");
    assert_eq!(waiting["items"][0]["preview"], "second prompt");
    assert_eq!(waiting["items"][1]["preview"], "third prompt");

    gate.release().await;
    let (answer, _) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "turn one");
    // One item per kick, in the order the queue froze: the closing turn took the
    // head and left the rest pending for the turn after it.
    gate.await_dials(2).await;
    assert!(gate.body(1).contains("second prompt"), "{}", gate.body(1));
    let mid = manifest(&harness).await;
    assert_eq!(mid["capacity"]["items"], 2, "{mid}");
    assert_eq!(mid["items"][0]["state"], "running");
    assert_eq!(mid["items"][1]["state"], "queued");

    gate.release().await;
    let (answer, _) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "turn two");
    gate.await_dials(3).await;
    assert!(gate.body(2).contains("third prompt"), "{}", gate.body(2));
    // "second prompt" is acked and out; only the line now running remains.
    let later = manifest(&harness).await;
    assert_eq!(later["capacity"]["items"], 1, "{later}");
    assert_eq!(later["items"][0]["preview"], "third prompt");
    assert_eq!(later["items"][0]["state"], "running");

    gate.release().await;
    let (answer, _) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "turn three");
    assert!(turn.await.expect("the first turn task ran"));
    // Each publish site reports the queue after that turn's own acknowledgement:
    // two lines waiting, then the one still owed, then nothing.
    assert_eq!(harness.probe.depths(), vec![2, 1, 0], "one claim per close");
    assert_eq!(manifest(&harness).await["capacity"]["items"], 0);
    assert_eq!(
        gate.dial_count(),
        3,
        "the queue ran each line once, in order"
    );
}

/// The other half of the handoff: a queue the panel held keeps its line across
/// the turn that could not take it, and releasing the hold is itself the kick.
#[tokio::test]
async fn a_resumed_queue_runs_the_line_it_held_without_a_new_prompt() {
    let mut harness = harness("resume", vec!["first answer", "held answer"]).await;
    let gate = Arc::clone(&harness.gate);
    let ctrl = Arc::clone(&harness.ctrl);
    let turn = tokio::spawn(async move { ctrl.submit("write the parser").await.is_ok() });
    gate.await_dials(1).await;

    let hold = format!("/rt/{}/inbox/pause", harness.id);
    let (status, reply) = exchange(harness.addr, "POST", &hold, "").await;
    assert_eq!(status, 204, "the hold answers without a body: {reply}");
    enqueue(&harness, "then run the tests").await;

    gate.release().await;
    let (answer, _) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "first answer");
    let held = manifest(&harness).await;
    assert_eq!(held["paused"], true, "{held}");
    assert_eq!(
        held["capacity"]["items"], 1,
        "the closing turn left a held line queued: {held}"
    );
    assert_eq!(held["items"][0]["state"], "queued");
    assert_eq!(gate.dial_count(), 1, "a held queue claims nothing");

    let free = format!("/rt/{}/inbox/resume", harness.id);
    let (status, reply) = exchange(harness.addr, "POST", &free, "").await;
    assert_eq!(status, 204, "the release answers without a body: {reply}");
    gate.await_dials(2).await;
    assert!(
        gate.body(1).contains("then run the tests"),
        "the resumed line reached the provider as its own turn: {}",
        gate.body(1)
    );

    gate.release().await;
    let (answer, _) = next_turn(&mut harness.sub).await;
    assert_eq!(answer, "held answer");
    assert!(turn.await.expect("the first turn task ran"));
    assert_eq!(
        harness.probe.depths(),
        vec![1, 0],
        "acked at its own TurnDone"
    );
    assert_eq!(manifest(&harness).await["capacity"]["items"], 0);
}
