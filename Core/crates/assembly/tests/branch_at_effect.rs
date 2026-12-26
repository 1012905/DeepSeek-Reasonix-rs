//! HOST-109 at its final boundary: the conversation a launched runtime actually
//! persisted, cut through the controller that same launch mounted, landing as a
//! session the hub's own listing shows beside its source under its own title —
//! and openable as a runtime again, with the boundary it travelled.
//!
//! The unit-level pins live in `Core/crates/session/tests/branch_at.rs`; this
//! file is the effectiveness claim: a branch that only a `TurnController` built
//! by hand can produce is not a branch a frontend can reach.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_assembly::boot::{BootInput, BootProbe, plan};
use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::controller::Controller;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId, SessionRow};
use reasonix_session::paths::session_dir_for;
use reasonix_session::turns::TurnController;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The tests arm the process-wide home root, so they take turns.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct HomeGuard {
    previous: Option<OsString>,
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

struct Kit {
    broadcaster: Arc<Broadcaster>,
}

impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            sink: turn_emit_pipeline(self.broadcaster.clone(), false),
            broadcaster: self.broadcaster.clone(),
            approval: None,
        }
    }
}

/// One canned SSE answer to one dial.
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

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "reasonix-branch-effect-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["home", "ws", "state"] {
        std::fs::create_dir_all(root.join(dir)).expect("scratch");
    }
    root
}

struct Mount {
    hub: Arc<Hub>,
    workspace: PathBuf,
    state_root: PathBuf,
    ctrl: Arc<TurnController>,
    /// Kept so the home root is restored when the test ends.
    _home: HomeGuard,
}

/// The composition root the window reaches: boot plan, hub, runtime open.
async fn mounted(name: &str, answers: Vec<&str>) -> Mount {
    let tmp = scratch(name);
    let home = tmp.join("home");
    let workspace = tmp.join("ws");
    let state_root = tmp.join("state");
    let relay =
        reasonix_testkit::relay::scripted(answers.iter().map(|a| sse_body(a)).collect()).await;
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
            kit: Some(Arc::new(Kit {
                broadcaster: broadcaster.clone(),
            })),
            ..BootInput::default()
        },
        &BootProbe::new(),
    )
    .expect("boot plans");
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: state_root.clone(),
        },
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
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("the open published its controller");
    Mount {
        hub,
        workspace,
        state_root,
        ctrl,
        _home,
    }
}

/// Two real turns through the mounted provider, so the boundaries the cut reads
/// are the ones the turn machine recorded.
async fn two_turns(name: &str) -> Mount {
    let mount = mounted(name, vec!["first answer", "second answer"]).await;
    for prompt in ["first prompt", "second prompt"] {
        mount
            .ctrl
            .submit(prompt)
            .await
            .expect("the mounted runtime takes the turn");
    }
    mount
}

fn rows(mount: &Mount) -> Vec<SessionRow> {
    mount.hub.sessions(&mount.workspace, &mut |_| {})
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("transcript reads")
}

/// The cut a mounted runtime makes is a session the hub lists, and it holds the
/// turn the caller named and none of the one after it.
#[tokio::test]
async fn a_launched_runtime_branches_the_turn_the_window_lists() {
    let mount = two_turns("listed").await;
    let session_dir = mount.ctrl.session_dir();
    assert_eq!(
        Path::new(&session_dir),
        session_dir_for(&mount.state_root, &mount.workspace.to_string_lossy()),
        "the mounted runtime branches into the folder the hub lists"
    );
    let store = mount
        .ctrl
        .checkpoint_store()
        .expect("the launch persists checkpoints");
    let bounds = store.bounds();
    let turns: Vec<i64> = bounds.keys().copied().collect();
    assert_eq!(turns.len(), 2, "two turns ran, so two boundaries exist");
    let source = PathBuf::from(mount.ctrl.session_path());
    let source_bytes = read(&source);
    let cut = *bounds.get(&turns[1]).expect("the second turn has a start");

    let branch = mount
        .ctrl
        .branch_at(turns[0], "  the first answer, another way  ")
        .expect("the mounted runtime can cut");
    let branch_path = PathBuf::from(&branch);
    assert_eq!(
        branch_path.parent(),
        Some(Path::new(&session_dir)),
        "the branch lands in the launch's own session folder"
    );
    assert_eq!(
        branch_path.extension().and_then(|ext| ext.to_str()),
        Some("jsonl"),
        "the branch is a session transcript"
    );
    let carried = read(&branch_path);
    assert_eq!(
        carried.lines().count() as i64,
        cut,
        "the branch holds the first turn whole and none of the second"
    );
    assert!(carried.contains("first prompt"), "{carried}");
    assert!(
        !carried.contains("second prompt"),
        "the cut let the later turn travel: {carried}"
    );

    // The read model a frontend drives: both sessions listed, each under its own
    // title, and the branch counted as the one turn it holds.
    let listed = rows(&mount);
    let branch_row = listed
        .iter()
        .find(|row| row.path == branch)
        .expect("the branch is listed beside its source");
    assert_eq!(branch_row.title, "the first answer, another way");
    assert_eq!(branch_row.turns, 1, "{branch_row:?}");
    let source_row = listed
        .iter()
        .find(|row| row.path == mount.ctrl.session_path())
        .expect("the source is still listed");
    assert_ne!(
        source_row.title, branch_row.title,
        "the branch title did not land on its source"
    );

    assert_eq!(
        read(&source),
        source_bytes,
        "the cut left the source transcript byte-identical"
    );
    assert_eq!(
        mount.ctrl.session_path(),
        source.to_string_lossy(),
        "a cut does not move the runtime off its own conversation"
    );
}

/// Reopening what the cut wrote is the whole point of a branch: a runtime opened
/// on the branch file resumes exactly the prefix the cut took. Its boundary map is
/// the folder's though — `turns.rs` builds the store at `<session_dir>/session.ckpt`
/// while the branch's own copy travels to the per-session `<stem>.ckpt` the state
/// layer reads — so a resumed branch reads its parent's turns. Pinned as the gap
/// it is: a lane that makes the store path-derived has to change this row.
#[tokio::test]
async fn the_branch_reopens_as_a_runtime_over_the_prefix_it_took() {
    let mount = two_turns("reopen").await;
    let store = mount
        .ctrl
        .checkpoint_store()
        .expect("the launch persists checkpoints");
    let bounds = store.bounds();
    let turns: Vec<i64> = bounds.keys().copied().collect();
    let first = turns[0];
    let cut = *bounds.get(&turns[1]).expect("the second turn has a start");

    let branch = mount.ctrl.branch_at(first, "reopened").expect("cut");
    let summary = mount
        .hub
        .open_runtime(OpenRuntimeRequest {
            root: mount.workspace.to_string_lossy().into_owned(),
            session_path: branch.clone(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the branch opens as a runtime");
    let ctrl = mount
        .hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("the reopened runtime answers");

    assert_eq!(
        ctrl.session_path(),
        branch,
        "the reopened runtime is the branch, not its source"
    );
    assert_eq!(
        ctrl.session().snapshot().len() as i64,
        cut,
        "the branch resumes exactly the prefix the cut took"
    );
    let carried = ctrl
        .checkpoint_store()
        .expect("the branch runtime has a boundary map")
        .list();
    assert_eq!(
        carried
            .iter()
            .map(|meta| (meta.turn, meta.fork_copied))
            .collect::<Vec<_>>(),
        vec![(first, false), (turns[1], false)],
        "the resumed runtime's map is the folder's, not the branch's copy"
    );
}

/// The refusals a frontend has to answer for are the ones the mounted runtime
/// gives, and an unanswered cut writes nothing at all.
#[tokio::test]
async fn a_mounted_runtime_refuses_a_cut_it_cannot_stand_behind() {
    use reasonix_session::branch_at::BranchAtError;
    use reasonix_session::session_tail::BranchUnavailable;

    let mount = two_turns("refused").await;
    let files = std::fs::read_dir(mount.ctrl.session_dir())
        .expect("session folder")
        .count();

    let err = mount
        .ctrl
        .branch_at(99, "never recorded")
        .expect_err("no boundary names that turn");
    assert!(
        matches!(
            err,
            BranchAtError::Unavailable {
                turn: 99,
                reason: BranchUnavailable::NoLiveBoundary
            }
        ),
        "the mounted runtime answers the typed refusal: {err:?}"
    );
    assert_eq!(
        std::fs::read_dir(mount.ctrl.session_dir())
            .expect("folder after")
            .count(),
        files,
        "a refused cut left no session behind"
    );
    assert_eq!(rows(&mount).len(), 1, "only the source is listed");
}

/// The launch's hub behind the production router on an ephemeral port: the route,
/// not the method, is the boundary the frontend meets.
async fn served(mount: &Mount) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let app = build_router(
        mount.hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            grants: HostGrants::default(),
            ..RouterConfig::default()
        },
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

/// One raw HTTP/1.1 POST over a real socket, answered as status plus JSON.
async fn post(addr: std::net::SocketAddr, path: &str, body: &str) -> (u16, Value) {
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nCookie: reasonix_token=tkn\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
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
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// The route's answer is the cut the launch's own controller made: the path it
/// names is a transcript in that runtime's folder, holding the turn it was given
/// and none of the one after, and the runtime stays on its own conversation.
#[tokio::test]
async fn the_route_answers_with_the_launch_own_cut() {
    let mount = two_turns("route").await;
    let store = mount
        .ctrl
        .checkpoint_store()
        .expect("the launch persists checkpoints");
    let turns: Vec<i64> = store.bounds().keys().copied().collect();
    let cut = *store
        .bounds()
        .get(&turns[1])
        .expect("the second turn has a start");
    let source = PathBuf::from(mount.ctrl.session_path());
    let source_bytes = read(&source);
    let runtime = mount
        .hub
        .runtimes()
        .into_iter()
        .next()
        .expect("the open runtime")
        .id;

    let (status, json) = post(
        served(&mount).await,
        &format!("/rt/{runtime}/branch/at"),
        &format!(r#"{{"turn":{},"name":"cut by the route"}}"#, turns[0]),
    )
    .await;
    assert_eq!(status, 200, "the mounted route answers: {json}");
    let branch = json
        .get("path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| panic!("the answer names the branch's path: {json}"));
    let branch_path = PathBuf::from(branch);
    assert_eq!(
        branch_path.parent(),
        Some(Path::new(&mount.ctrl.session_dir())),
        "the route wrote into the runtime it addressed"
    );
    let carried = read(&branch_path);
    assert_eq!(carried.lines().count() as i64, cut, "{carried}");
    assert!(carried.contains("first prompt"), "{carried}");
    assert!(
        !carried.contains("second prompt"),
        "the route's cut let the later turn travel: {carried}"
    );
    assert_eq!(
        mount.ctrl.session_path(),
        source.to_string_lossy(),
        "the route left the runtime on its own conversation"
    );
    assert_eq!(
        read(&source),
        source_bytes,
        "the cut left the source transcript byte-identical"
    );
}

/// The refusals cross the same boundary with their own identities: a turn nobody
/// recorded is `conversation_branch.unavailable`, and the socket answer is the
/// key the shell already words, not the router's 404.
#[tokio::test]
async fn the_route_refuses_a_cut_the_conversation_cannot_stand_behind() {
    let mount = two_turns("route-refused").await;
    let runtime = mount
        .hub
        .runtimes()
        .into_iter()
        .next()
        .expect("the open runtime")
        .id;
    let addr = served(&mount).await;
    let files = std::fs::read_dir(mount.ctrl.session_dir())
        .expect("session folder")
        .count();
    let (status, json) = post(
        addr,
        &format!("/rt/{runtime}/branch/at"),
        r#"{"turn":99,"name":"never recorded"}"#,
    )
    .await;
    assert_eq!(status, 409, "the producer refused on the wire: {json}");
    assert_eq!(json["code"], "conversation_branch.unavailable", "{json}");
    assert_eq!(
        std::fs::read_dir(mount.ctrl.session_dir())
            .expect("folder after")
            .count(),
        files,
        "the refused route call wrote a transcript"
    );
}
