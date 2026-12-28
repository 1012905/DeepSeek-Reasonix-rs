//! The peer panel's two spool verbs against the production router (Go
//! `serve/peers.go:29-30`, `peers` :69-81, `sendPeerMessage` :88-113, and the
//! arms of `refusePeer` :137-167).
//!
//! Two runtimes of one launch share one spool here, so the file proves the whole
//! round trip: one session's send becomes the other session's held row, and each
//! answer arrives through a route rather than through a poke at the directory.
//! The producer is the read the open started (`reasonix_session::peers`), so a
//! mount that only refused would leave these assertions red.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::census_mounts;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{BAD_BODY, METHOD_NOT_ALLOWED, PEER_EDITING_DISABLED};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use reasonix_session::peers::mail::SEND_BURST;
use reasonix_session::peers::spool::{Live, MAX_BODY_BYTES, Spool, now_rfc3339, session_peer_key};
use reasonix_session::peers::{PeerHost, PeerHub, PeerSwitches, open_spool};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "peers-panel-token";
/// Names a code the tools declare rather than `refuse.rs`, so the assertion reads
/// as the identity and not as a string copied from a comment.
const PEER_DISABLED: &str = "peer.disabled";
const PEER_SELF: &str = "peer.self";
const PEER_EMPTY: &str = "peer.empty";
const PEER_NOT_FOUND: &str = "peer.not_found";
const PEER_AMBIGUOUS: &str = "peer.ambiguous";
const PEER_REFUSED: &str = "peer.refused";
const PEER_RATE_LIMITED: &str = "peer.rate_limited";
const PEER_TOO_LARGE: &str = "peer.too_large";
const PEER_SEND_FAILED: &str = "peer.send_failed";

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct NullBroadcaster;

impl BroadcasterHandle for NullBroadcaster {
    fn subscribe(&self, _mode: SubscriptionMode) -> Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct TestKit;

impl RuntimeKitFactory for TestKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(NullBroadcaster),
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

fn live_switches() -> PeerSwitches {
    PeerSwitches {
        enabled: true,
        dispatch: true,
        release_projects: Vec::new(),
        max_dispatch_depth: 1,
        max_dispatched_sessions: 8,
        open_nested: false,
    }
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create peers panel temp dir")
}

struct Panel {
    app: Router,
    /// The runtime that sends, and the one that receives — the spool both address.
    sender: String,
    receiver: String,
    sender_key: String,
    receiver_key: String,
    /// The launch, so a test can add a runtime to it rather than build a second one.
    hub: Arc<Hub>,
    /// A second handle on the machine's spool: what another process files there.
    spool: Arc<Spool>,
    dir: PathBuf,
    state: PathBuf,
    _scratch: TempDir,
}

impl Panel {
    /// Opens one more runtime on this launch and answers with the address it
    /// publishes. `session_file` may name a subdirectory of the state root, which
    /// is how two sessions share a title (`branch_id` is the file stem) while
    /// keeping distinct addresses.
    fn open_extra(&self, folder: &str, session_file: &str) -> String {
        let root = self.dir.join(folder);
        let session = self.state.join(session_file);
        std::fs::create_dir_all(&root).expect("create runtime folder");
        std::fs::create_dir_all(session.parent().expect("session has a folder"))
            .expect("create session folder");
        let path = session.to_string_lossy().into_owned();
        self.hub
            .open_runtime(OpenRuntimeRequest {
                root: root.to_string_lossy().into_owned(),
                session_path: path.clone(),
                ..OpenRuntimeRequest::default()
            })
            .expect("the runtime opens");
        session_peer_key(&path)
    }
}

/// A launch with two runtimes over one peer spool (`RouterConfig::peers` is the
/// machine-level host; each runtime takes its own address on it). `None` switches
/// stand in for a launch that left messaging off, where no hub is bound at all.
fn panel(name: &str, switches: Option<PeerSwitches>, grants: HostGrants) -> Panel {
    let scratch = scratch(name);
    let state = scratch.path().join("state");
    let spool = open_spool(&PeerHub::root(&state)).expect("the spool opens");
    let peers = switches.map(|switches| Arc::new(PeerHost::new(spool.clone(), switches)));
    let folder = |name: &str| {
        let path = scratch.path().join(name);
        std::fs::create_dir_all(&path).expect("create runtime folder");
        path.to_string_lossy().into_owned()
    };
    let sender_root = folder("sender");
    let receiver_root = folder("receiver");
    let sender_path = state
        .join("20261227-100000-sender.jsonl")
        .to_string_lossy()
        .into_owned();
    let receiver_path = state
        .join("20261227-110000-receiver.jsonl")
        .to_string_lossy()
        .into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state.clone(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: sender_root.clone(),
                peers,
                ..RuntimeSpec::default()
            },
            kit: Arc::new(TestKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let open = |root: String, session_path: String| {
        hub.open_runtime(OpenRuntimeRequest {
            root,
            session_path,
            ..OpenRuntimeRequest::default()
        })
        .expect("the runtime opens")
        .id
    };
    let sender = open(sender_root, sender_path.clone());
    let receiver = open(receiver_root, receiver_path.clone());
    Panel {
        app: build_router(
            hub.clone(),
            RouterConfig {
                token: TOKEN.to_owned(),
                grants,
                ..RouterConfig::default()
            },
        ),
        sender,
        receiver,
        sender_key: session_peer_key(&sender_path),
        receiver_key: session_peer_key(&receiver_path),
        hub,
        spool,
        dir: scratch.path().to_path_buf(),
        state,
        _scratch: scratch,
    }
}

async fn ask(app: &Router, method: Method, path: &str, body: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(app: &Router, path: &str) -> (StatusCode, Value) {
    ask(app, Method::GET, path, "").await
}

/// The panel's rows arrive on the ingest cadence, not on the request, so a read
/// that has to see a peer or a held message waits out that tick.
const SETTLE: Duration = Duration::from_secs(9);

async fn settle(app: &Router, path: &str, want: impl Fn(&Value) -> bool) -> Value {
    let deadline = tokio::time::Instant::now() + SETTLE;
    loop {
        let (status, body) = get(app, path).await;
        assert_eq!(status, StatusCode::OK, "{path} -> {body}");
        if want(&body) {
            return body;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{path} never reached the stated shape: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect()
}

/// Go `peers` (peers.go:69-81): the four keys, each array present even when empty,
/// and the open flag from this session's own switches. The unprefixed face answers
/// the same list Go's default mux serves.
#[tokio::test]
async fn the_list_names_the_peers_this_launch_published() {
    let panel = panel(
        "peers-list",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    let path = format!("/rt/{}/peers", panel.sender);
    let body = settle(&panel.app, &path, |body| {
        body["peers"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["key"] == panel.receiver_key))
    })
    .await;
    assert_eq!(
        keys(&body),
        ["enabled", "held", "peers", "threads"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(body["enabled"], Value::Bool(true), "the switches bind");
    assert_eq!(body["held"], Value::Array(Vec::new()), "nothing sent yet");
    assert!(body["threads"].is_array());
    let row = body["peers"]
        .as_array()
        .expect("peers is a list")
        .iter()
        .find(|row| row["key"] == panel.receiver_key)
        .expect("the other runtime published");
    assert_eq!(
        keys(row),
        ["key", "project", "title"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<_>>()
    );
    let (bare_status, bare) = get(&panel.app, "/peers").await;
    assert_eq!(bare_status, StatusCode::OK, "{bare}");
    assert_eq!(bare, body, "the default face serves the first runtime");
}

/// The round trip the family exists for: `POST /peers/send` on one runtime writes
/// the other runtime's spool, and that runtime's own read puts the row in front of
/// its user with Go's field names (`port/boundary.ts`'s `PeerHeld`).
#[tokio::test]
async fn one_sessions_send_lands_on_the_others_list() {
    let panel = panel(
        "peers-round-trip",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    let sender = format!("/rt/{}/peers", panel.sender);
    settle(&panel.app, &sender, |body| {
        body["peers"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["key"] == panel.receiver_key))
    })
    .await;
    let (status, receipt) = ask(
        &panel.app,
        Method::POST,
        &format!("/rt/{}/peers/send", panel.sender),
        &format!(
            r#"{{"to":"{}","text":"the build is red"}}"#,
            panel.receiver_key
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(
        keys(&receipt),
        ["id", "to"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<_>>()
    );
    assert_eq!(receipt["to"]["key"], panel.receiver_key);
    let id = receipt["id"]
        .as_str()
        .expect("a receipt names the row")
        .to_owned();
    assert!(id.starts_with("m-"), "{id}");

    let held = settle(
        &panel.app,
        &format!("/rt/{}/peers", panel.receiver),
        |body| body["held"].as_array().is_some_and(|rows| !rows.is_empty()),
    )
    .await;
    let row = held["held"].get(0).expect("the sent message waits");
    assert_eq!(
        keys(row),
        [
            "id",
            "fromSession",
            "fromTitle",
            "fromProject",
            "sentAt",
            "body"
        ]
        .iter()
        .map(|k| (*k).to_owned())
        .collect::<BTreeSet<_>>()
    );
    assert_eq!(row["id"], id);
    assert_eq!(row["body"], "the build is red");
}

/// A switch the user left off binds no directory, and Go answers that state as an
/// empty list rather than an error (`peers.go:70-81` folds each nil to `[]`, and
/// `SendPeerMessage` opens with `ErrPeersDisabled`, `peer_mail_send.go:90-94`).
#[tokio::test]
async fn a_launch_that_bound_no_spool_answers_the_empty_list_and_refuses_the_send() {
    let panel = panel(
        "peers-standby",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );
    let path = format!("/rt/{}/peers", panel.sender);
    let (status, body) = get(&panel.app, &path).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], Value::Bool(false));
    assert_eq!(body["peers"], Value::Array(Vec::new()));
    assert_eq!(body["held"], Value::Array(Vec::new()));
    assert_eq!(body["threads"], Value::Array(Vec::new()));

    let (status, refused) = ask(
        &panel.app,
        Method::POST,
        &format!("/rt/{}/peers/send", panel.sender),
        r#"{"to":"s-any","text":"hello"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert_eq!(refused["code"], PEER_DISABLED);
}

/// `peers.go:89-92`: a held message becomes input to a model, so the write rides
/// the provider-edit grant, and the grant site speaks its own code.
#[tokio::test]
async fn a_client_without_the_edit_grant_is_turned_away_before_the_spool() {
    let panel = panel("peers-grant", Some(live_switches()), HostGrants::NONE);
    let (status, body) = ask(
        &panel.app,
        Method::POST,
        &format!("/rt/{}/peers/send", panel.sender),
        r#"{"to":"s-any","text":"hello"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], PEER_EDITING_DISABLED);
}

/// Three arms of `refusePeer` that the mounted path can reach without a second
/// process, each with the status and the dotted code Go sends (`peers.go:141-155`),
/// plus Go's `badBody` for a body that will not decode (`peers.go:96-99`).
#[tokio::test]
async fn every_send_failure_speaks_its_own_code() {
    let panel = panel(
        "peers-refusals",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    let send = format!("/rt/{}/peers/send", panel.sender);
    let cases = [
        (
            r#"{"to":"s-nobody","text":"hi"}"#,
            StatusCode::NOT_FOUND,
            PEER_NOT_FOUND,
        ),
        (
            r#"{"to":"s-any","text":"  "}"#,
            StatusCode::BAD_REQUEST,
            PEER_EMPTY,
        ),
        (
            r#"{"to":"","text":"hi"}"#,
            StatusCode::NOT_FOUND,
            PEER_NOT_FOUND,
        ),
        ("not json", StatusCode::BAD_REQUEST, BAD_BODY),
        ("{}", StatusCode::BAD_REQUEST, PEER_EMPTY),
    ];
    for (body, want_status, want_code) in cases {
        let (status, json) = ask(&panel.app, Method::POST, &send, body).await;
        assert_eq!(status, want_status, "{body} -> {json}");
        assert_eq!(json["code"], want_code, "{body} -> {json}");
    }
    // A send addressed to the sender itself (peers.go:145-146): the live record
    // this session published is the one the name resolves to.
    settle(&panel.app, &format!("/rt/{}/peers", panel.sender), |body| {
        body["peers"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["key"] == panel.receiver_key))
    })
    .await;
    let (status, json) = ask(
        &panel.app,
        Method::POST,
        &send,
        &format!(r#"{{"to":"{}","text":"to myself"}}"#, panel.sender_key),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PEER_SELF);
}

/// The mount covers the list and the send, and the held card stays out of the
/// census with its mechanism named. Every verb answers a
/// wrong method with the typed 405 envelope, as the family's other panes do.
#[tokio::test]
async fn the_mount_covers_the_list_and_send_but_not_the_held_card() {
    assert!(census_mounts("GET", "/peers"));
    assert!(census_mounts("POST", "/peers/send"));
    assert!(
        !census_mounts("POST", "/peers/held/{id}"),
        "an approval has no queue to go to yet"
    );

    let panel = panel(
        "peers-methods",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    let list = format!("/rt/{}/peers", panel.sender);
    let send = format!("/rt/{}/peers/send", panel.sender);
    let reply = format!("/rt/{}/peers/send", panel.receiver);
    for (method, path) in [
        (Method::POST, "/peers"),
        (Method::PUT, list.as_str()),
        (Method::GET, send.as_str()),
        (Method::PUT, reply.as_str()),
    ] {
        let (status, json) = ask(&panel.app, method.clone(), path, "{}").await;
        assert_eq!(
            status,
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path} -> {json}"
        );
        assert_eq!(
            json["code"], METHOD_NOT_ALLOWED,
            "{method} {path} -> {json}"
        );
    }
}

/// Posts one send body through the mounted verb on the sender's runtime.
async fn send(panel: &Panel, body: &str) -> (StatusCode, Value) {
    ask(
        &panel.app,
        Method::POST,
        &format!("/rt/{}/peers/send", panel.sender),
        body,
    )
    .await
}

/// Waits out the ingest tick until the sender lists `key` as a peer it can address.
async fn listed(panel: &Panel, key: &str) -> Value {
    settle(&panel.app, &format!("/rt/{}/peers", panel.sender), |body| {
        body["peers"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["key"] == key))
    })
    .await
}

/// Files one live record the way the session it describes would. The spool is the
/// machine's and `live_is_valid` admits exactly `hold` and `refuse`, so a receiver's
/// own answer to a send reaches the sender as a record rather than as a call.
fn published_live(spool: &Spool, session_id: &str, title: &str, inbound: &str) {
    let beat = now_rfc3339();
    spool
        .publish_live(&Live {
            session_id: session_id.to_owned(),
            instance: "i-foreign".to_owned(),
            writer_id: String::new(),
            session_path: format!("/state/sessions/{session_id}.jsonl"),
            pid: std::process::id() as i32,
            hostname: String::new(),
            title: title.to_owned(),
            project: "foreign".to_owned(),
            started_at: beat.clone(),
            beat_at: beat,
            inbound: inbound.to_owned(),
        })
        .expect("the record files");
}

/// `refusePeer`'s ambiguous arm (`peers.go:143-144`): a name more than one live
/// session answers to is refused, never guessed. Both records come from runtimes of
/// this launch, so no fixture stands in for a peer.
#[tokio::test]
async fn a_name_two_sessions_answer_to_is_refused_not_guessed() {
    let panel = panel(
        "peers-ambiguous",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    let twin_key = panel.open_extra("twin", "nested/20261227-110000-receiver.jsonl");
    let listing = settle(&panel.app, &format!("/rt/{}/peers", panel.sender), |body| {
        body["peers"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["key"] == twin_key))
            && body["peers"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| row["key"] == panel.receiver_key))
    })
    .await;
    let titles = listing["peers"]
        .as_array()
        .expect("peers is a list")
        .iter()
        .filter(|row| row["key"] == twin_key || row["key"] == panel.receiver_key)
        .map(|row| row["title"].as_str().unwrap_or_default().to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(titles.len(), 1, "two addresses under one name: {listing}");

    let (status, json) = send(
        &panel,
        r#"{"to":"20261227-110000-receiver","text":"which one?"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], PEER_AMBIGUOUS);
    assert_eq!(json["error"], "more than one session answers to that name");
    assert!(json.get("params").is_none(), "{json}");
}

/// `refusePeer`'s refused arm (`peers.go:151-152`): the target's own live record
/// says it does not accept messages, and the sender answers its status and sentence
/// without reading the receiver's switches — which it cannot, across a process.
#[tokio::test]
async fn a_session_that_files_refuse_answers_the_conflict() {
    let panel = panel(
        "peers-refused",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    published_live(&panel.spool, "s-refuser", "refuser", "refuse");
    let (status, json) = send(&panel, r#"{"to":"s-refuser","text":"hello"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], PEER_REFUSED);
    assert_eq!(json["error"], "that session does not accept messages");
    assert!(json.get("params").is_none(), "{json}");
}

/// `refusePeer`'s rate-limited arm (`peers.go:153-154`): the window is spent by the
/// sender's own directory, so `SEND_BURST` sends go out and the next one answers 429.
#[tokio::test]
async fn the_send_after_the_burst_is_spent_answers_too_many_requests() {
    let panel = panel(
        "peers-rate-limit",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    listed(&panel, &panel.receiver_key).await;
    let body = format!(r#"{{"to":"{}","text":"ping"}}"#, panel.receiver_key);
    for _ in 0..SEND_BURST {
        let (status, json) = send(&panel, &body).await;
        assert_eq!(status, StatusCode::OK, "{json}");
    }
    let (status, json) = send(&panel, &body).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{json}");
    assert_eq!(json["code"], PEER_RATE_LIMITED);
    assert_eq!(json["error"], "too many messages sent in a short time");
    assert!(json.get("params").is_none(), "{json}");
}

/// The two size caps are two answers. A body past the spool's own bound is
/// `refusePeer`'s too_large arm (`peers.go:157-158`, `MAX_BODY_BYTES`), while a body
/// past the route's read limit never reaches the directory at all and refuses as a
/// bad body (`peers.go:96-99`, `SEND_BODY_LIMIT` at `Core/crates/serve/src/peers.rs:31`).
#[tokio::test]
async fn a_body_over_the_spools_cap_answers_too_large() {
    let panel = panel(
        "peers-too-large",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    listed(&panel, &panel.receiver_key).await;
    let (status, json) = send(
        &panel,
        &format!(
            r#"{{"to":"{}","text":"{}"}}"#,
            panel.receiver_key,
            "x".repeat(MAX_BODY_BYTES + 1)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{json}");
    assert_eq!(json["code"], PEER_TOO_LARGE);
    assert_eq!(json["error"], "that message is too long");
    assert!(json.get("params").is_none(), "{json}");

    let (status, json) = send(
        &panel,
        &format!(
            r#"{{"to":"{}","text":"{}"}}"#,
            panel.receiver_key,
            "y".repeat(256 * 1024 + 1)
        ),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
}

/// `send_refusal`'s last arm is the only one whose body carries the cause: the
/// spool's `Io` names the path it tried, and the handler writes that text as both
/// `error` and `params.detail`, so a shell and a log cannot drift (`peers.go:165-166`).
#[tokio::test]
async fn a_spool_that_will_not_take_the_file_answers_with_the_cause() {
    let panel = panel(
        "peers-send-failed",
        Some(live_switches()),
        HostGrants::NONE.allow_provider_edit(),
    );
    listed(&panel, &panel.receiver_key).await;
    let occupied = panel.spool.root().join("spool").join(&panel.receiver_key);
    assert!(
        !occupied.exists(),
        "the receiver files nothing before a send arrives"
    );
    std::fs::write(&occupied, b"occupied").expect("occupy the spool name");

    let (status, json) = send(
        &panel,
        &format!(r#"{{"to":"{}","text":"hello"}}"#, panel.receiver_key),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(json["code"], PEER_SEND_FAILED);
    let detail = json["params"]["detail"]
        .as_str()
        .expect("the 500 carries the cause as detail");
    assert!(detail.contains("could not spool the message"), "{detail}");
    assert!(
        detail.contains(&occupied.to_string_lossy().into_owned()),
        "the cause names the path that failed: {detail}"
    );
    assert_eq!(json["error"], detail, "one text, two fields: {json}");
}
