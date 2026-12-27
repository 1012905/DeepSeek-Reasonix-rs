//! The live-run registry at its final boundary: what a frontend polling
//! `/subagents` would read, answered by the seam a hub-opened runtime installs
//! (Go `internal/runtime/delegation/subagent_view.go` driven through `control`).
//!
//! Every assertion reads the answer the registry gives — the row, its state, the
//! page, the refusal identity — never the table's internals. The live half is
//! caught by holding the child's provider request open, because a run is only
//! ever "live" between two real transitions.

mod support;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_session::controller::{BroadcasterHandle, Controller};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::turns::TurnReceipt;
use reasonix_state::sessionstore::branch::{ensure_branch_meta, load_branch_meta};
use reasonix_state::sessionstore::subagent_records::subagents_dir;
use reasonix_tools::builtin::delegate::{
    DelegationError, OwnershipRefusal, RunState, SubagentRunRegistry, TRANSCRIPT_PAGE_DEFAULT,
    TRANSCRIPT_PAGE_MAX, run_processes,
};
use serde_json::json;
use support::{HANG_GUARD, Wake};
use tokio::io::AsyncWriteExt as _;

/// HTTP/1.1 chunked SSE response around the given data frames.
fn chunked_sse(frames: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn text_frame(t: &str) -> String {
    let escaped = t.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
}

fn tool_call_frame(index: usize, id: &str, name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":{index},"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
    format!(
        r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
        prompt + completion
    )
}

#[derive(Default)]
struct Recorder(Mutex<Vec<Event>>);

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.0.lock().expect("recorder lock").push(e);
    }

    fn record_memory_recall(&self, _a: MemoryRecallAudit) {}
}

struct TestBroadcaster;

impl BroadcasterHandle for TestBroadcaster {
    fn subscribe(
        &self,
        _mode: reasonix_session::fanout::SubscriptionMode,
    ) -> reasonix_session::fanout::Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        reasonix_session::fanout::Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct PaneKit(Arc<Recorder>);

impl RuntimeKitFactory for PaneKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(TestBroadcaster),
            sink: self.0.clone(),
            approval: None,
        }
    }
}

/// The endpoint one test drives: scripted answers until the script runs out, then
/// every connection is held with its request unread. That park is where a child
/// sits while its run is live, and no kernel seam can be asked to fabricate it.
struct Gated {
    base: String,
    script: Arc<Mutex<VecDeque<Vec<u8>>>>,
    parked: Arc<Mutex<Vec<tokio::net::TcpStream>>>,
    wake: Arc<Wake>,
}

async fn serve_gated(
    listener: tokio::net::TcpListener,
    script: Arc<Mutex<VecDeque<Vec<u8>>>>,
    parked: Arc<Mutex<Vec<tokio::net::TcpStream>>>,
    wake: Arc<Wake>,
) {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            break;
        };
        let _raw = reasonix_testkit::relay::drain_request(&mut sock).await;
        let Some(answer) = script.lock().expect("script").pop_front() else {
            parked.lock().expect("parked").push(sock);
            wake.emitted();
            continue;
        };
        let answer = reasonix_testkit::relay::declare_close(answer);
        sock.write_all(&answer).await.ok();
        sock.shutdown().await.ok();
    }
}

impl Gated {
    /// Answers the parent's first request, then parks whatever asks next.
    async fn open(first: Vec<Vec<u8>>) -> Gated {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("relay bind");
        let gated = Gated {
            base: format!("http://{}", listener.local_addr().expect("relay addr")),
            script: Arc::new(Mutex::new(first.into())),
            parked: Arc::new(Mutex::new(Vec::new())),
            wake: Arc::new(Wake::default()),
        };
        tokio::spawn(serve_gated(
            listener,
            gated.script.clone(),
            gated.parked.clone(),
            gated.wake.clone(),
        ));
        gated
    }

    /// Blocks until a request is parked — the child has started its turn.
    async fn parked(&self) {
        self.wake
            .wait_for(HANG_GUARD, || {
                (!self.parked.lock().expect("parked").is_empty()).then_some(())
            })
            .await
            .expect("a second request parks while the first is answered");
    }

    /// Answers the parked request and queues what the waiting parent asks next.
    async fn release(&self, answer: Vec<u8>, rest: Vec<Vec<u8>>) {
        self.script.lock().expect("script").extend(rest);
        let mut sock = self
            .parked
            .lock()
            .expect("parked")
            .pop()
            .expect("one parked request");
        sock.write_all(&reasonix_testkit::relay::declare_close(answer))
            .await
            .expect("the parked request is answered");
        sock.shutdown().await.ok();
    }
}

/// Opens a runtime whose model delegates exactly one task, and hands back the
/// registry the open installed on its controller.
struct Reader {
    hub: Hub,
    id: String,
    dir: PathBuf,
    registry: Arc<dyn SubagentRunRegistry>,
    ctrl: Arc<reasonix_session::turns::TurnController>,
}

fn reader(state_root: &Path, workspace: &Path, base: &str) -> Reader {
    let hub = Hub::with_options(
        HubPaths {
            state_root: state_root.to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                endpoint: base.to_owned(),
                api_key: "k".to_owned(),
                model: "m".to_owned(),
                system_prompt: "You are the hub kernel.".to_owned(),
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(PaneKit(Arc::new(Recorder::default()))),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opened");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("controller");
    let registry = ctrl
        .subagent_runs()
        .expect("the open binds the run reader the cards write through");
    let dir = subagents_dir(Path::new(&ctrl.session_dir()));
    Reader {
        hub,
        id: opened.id,
        dir,
        registry,
        ctrl,
    }
}

/// The parent id a turn's records are owned by: the transcript's own name.
fn parent_of(ctrl: &reasonix_session::turns::TurnController) -> String {
    std::path::Path::new(&ctrl.session_path())
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("a spawned record names its parent")
        .to_owned()
}

/// One archived record, written as the kernel writes it, at the reference, owner,
/// workspace and start instant the test names. `runs` and `transcript` read the
/// store, so a fixture decides the reader's scope rules rather than the writer's.
fn record(dir: &Path, reference: &str, parent: &str, workspace: &str, started: &str) {
    std::fs::create_dir_all(dir).expect("records dir");
    std::fs::write(
        dir.join(format!("{reference}.meta.json")),
        json!({
            "ref": reference,
            "createdAt": started,
            "updatedAt": started,
            "status": "completed",
            "kind": "task",
            "name": reference,
            "workspaceRoot": workspace,
            "parentSession": parent,
            "parentToolCallId": "p_call",
            "model": "m",
        })
        .to_string(),
    )
    .expect("record sidecar");
}

/// A session with a sidecar of its own and no ancestor: the chain runs out.
fn rooted(dir: &Path, id: &str) {
    let path = dir.join(format!("{id}.jsonl"));
    std::fs::write(&path, "").expect("transcript");
    ensure_branch_meta(&path).expect("branch sidecar");
}

fn row_line(role: &str, index: usize) -> String {
    json!({ "role": role, "content": format!("row {index}") }).to_string()
}

/// A settled child's transcript, at the row count the test asks for: alternating
/// roles, because a load normalizes the message list it replays.
fn transcript_rows(dir: &Path, reference: &str, rows: usize) {
    let mut body = String::new();
    for index in 0..rows {
        let role = if index % 2 == 0 { "user" } else { "assistant" };
        body.push_str(&row_line(role, index));
        body.push('\n');
    }
    std::fs::write(dir.join(format!("{reference}.jsonl")), body).expect("transcript");
}

/// A run is live between two real transitions: held while its thread works,
/// released and archived once it settles (Go `SubagentStore`'s `live` map, which
/// a poll catches only by racing the run).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_run_reads_running_while_the_child_works_and_settled_after() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let spawn_args = json!({
        "tasks": [{"title": "answer plainly", "task": "Say the number seven."}]
    })
    .to_string();
    let relay = Gated::open(vec![chunked_sse(&[
        &tool_call_frame(0, "p_call", "spawn_agents", &spawn_args),
        &usage_frame(20, 15, "tool_calls"),
        "[DONE]",
    ])])
    .await;
    let run = reader(tmp.path(), &workspace, &relay.base);
    let turn = tokio::spawn({
        let ctrl = run.ctrl.clone();
        async move { ctrl.submit("delegate this").await }
    });
    relay.parked().await;

    let parent = parent_of(&run.ctrl);
    let live = run
        .registry
        .live_runs(&parent, "")
        .expect("a live read never fails");
    let row = live
        .first()
        .unwrap_or_else(|| panic!("the child is running: {live:?}"));
    assert_eq!(row.state, RunState::Running, "held, so running: {row:?}");
    assert!(row.reference.starts_with("sa_"), "{row:?}");
    assert_eq!(row.name, "answer plainly");
    assert_eq!(row.kind, "task");
    assert_eq!(row.model, "m");
    assert_eq!(row.parent_session, parent);
    assert_eq!(row.parent_call, "p_call");
    assert_eq!(row.parent_workspace, workspace.to_string_lossy());
    let listed = run
        .registry
        .runs(&parent, "")
        .expect("a listing read never fails");
    assert_eq!(listed.len(), 1, "the record exists too: {listed:?}");
    assert_eq!(listed[0].state, RunState::Running);
    let page = run
        .registry
        .transcript(&row.reference, &parent, "", 0, 0)
        .expect("the run's own page reads");
    assert!(page.live, "the conversation is being written now");
    assert_eq!(page.after, 0);
    assert_eq!(page.messages.len(), page.total);
    assert!(page.total >= 2, "system and task are there: {page:?}");
    assert_eq!(page.next, page.total);
    assert_eq!(page.run.reference, row.reference);

    relay
        .release(
            chunked_sse(&[
                &text_frame("The number is seven."),
                &usage_frame(30, 5, "stop"),
                "[DONE]",
            ]),
            vec![chunked_sse(&[
                &text_frame("delegated."),
                &usage_frame(60, 4, "stop"),
                "[DONE]",
            ])],
        )
        .await;
    let receipt: TurnReceipt = turn.await.expect("turn task").expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);

    assert!(
        run.registry
            .live_runs(&parent, "")
            .expect("a settled read never fails")
            .is_empty(),
        "the run let go of its reference"
    );
    let settled = run.registry.runs(&parent, "").expect("listing reads");
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].state, RunState::Completed, "{settled:?}");
    let archived = run
        .registry
        .transcript(&settled[0].reference, &parent, "", 0, 0)
        .expect("the archived page reads");
    assert!(!archived.live, "nothing writes that transcript now");
    assert_eq!(archived.after, 0);
    assert_eq!(archived.messages.len(), archived.total);
    assert!(
        archived.total >= 3,
        "answer and result landed: {archived:?}"
    );
    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// TOOL-039's last identity column, at the boundary a frontend reads: a
/// delegation opened mid-turn is filed under the turn that opened it, so the
/// `/processes` row's parent cell names it instead of staying empty (Go
/// `delegation.WithTurnIdentity` installed at `execution.go:20`, read at
/// `runner.go:167`, rendered at `process_view.go:43`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_live_process_row_names_the_turn_that_spawned_it() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let spawn_args = json!({
        "tasks": [{"title": "answer plainly", "task": "Say the number seven."}]
    })
    .to_string();
    let relay = Gated::open(vec![chunked_sse(&[
        &tool_call_frame(0, "p_call", "spawn_agents", &spawn_args),
        &usage_frame(20, 15, "tool_calls"),
        "[DONE]",
    ])])
    .await;
    let run = reader(tmp.path(), &workspace, &relay.base);
    let turn = tokio::spawn({
        let ctrl = run.ctrl.clone();
        async move { ctrl.submit("delegate this").await }
    });
    relay.parked().await;

    // The durable marker the turn started under, read off the state the
    // controller itself wrote — the id is minted there and nowhere else.
    let path = run.ctrl.session_path();
    let marker = load_branch_meta(Path::new(&path))
        .expect("branch meta")
        .and_then(|meta| meta.in_flight_turn)
        .expect("the in-flight turn is marked while it runs");
    assert!(!marker.id.is_empty(), "{marker:?}");

    let parent = parent_of(&run.ctrl);
    let live = run
        .registry
        .live_runs(&parent, "")
        .expect("a live read never fails");
    let row = live
        .first()
        .unwrap_or_else(|| panic!("the child is running: {live:?}"));
    assert_eq!(
        row.parent_turn, marker.id,
        "the run is filed under the turn that opened it: {row:?}"
    );

    let processes = run_processes(std::slice::from_ref(row));
    let process = processes.first().expect("a live run is a row");
    assert_eq!(
        process.parent,
        format!("turn:{}", marker.id),
        "the panel's parent cell carries the spawning turn"
    );

    relay
        .release(
            chunked_sse(&[
                &text_frame("The number is seven."),
                &usage_frame(30, 5, "stop"),
                "[DONE]",
            ]),
            vec![chunked_sse(&[
                &text_frame("delegated."),
                &usage_frame(60, 4, "stop"),
                "[DONE]",
            ])],
        )
        .await;
    let receipt: TurnReceipt = turn.await.expect("turn task").expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);

    let settled = run.registry.runs(&parent, "").expect("listing reads");
    assert_eq!(settled.len(), 1, "{settled:?}");
    assert_eq!(
        settled[0].parent_turn, marker.id,
        "the archived sidecar keeps the turn it was written with"
    );
    let stored: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(run.dir.join(format!("{}.meta.json", settled[0].reference)))
            .expect("record sidecar"),
    )
    .expect("stored json");
    assert_eq!(stored["parentTurn"], marker.id, "{stored}");

    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// The two listings share one scope rule (Go `Runs` and `LiveRuns` both call
/// `listRuns`): no parent names no rows, a named workspace excludes runs that
/// worked elsewhere, and the newest start answers first.
#[tokio::test]
async fn the_listings_answer_for_the_parent_and_workspace_named() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let run = reader(tmp.path(), &workspace, "http://127.0.0.1:1");
    let dir = &run.dir;
    record(
        dir,
        "sa_older000000",
        "p_one",
        "C:/first",
        "2026-12-01T10:00:00Z",
    );
    record(
        dir,
        "sa_newer000000",
        "p_one",
        "C:/second",
        "2026-12-05T10:00:00Z",
    );
    record(
        dir,
        "sa_other00000",
        "p_two",
        "C:/first",
        "2026-12-07T10:00:00Z",
    );

    let listed = run.registry.runs("p_one", "").expect("listing reads");
    assert_eq!(
        listed
            .iter()
            .map(|row| row.reference.as_str())
            .collect::<Vec<_>>(),
        vec!["sa_newer000000", "sa_older000000"],
        "newest first, this parent only"
    );
    assert_eq!(listed[0].started_at_ms, listed[0].updated_at_ms);
    assert_eq!(
        run.registry
            .runs("p_one", "C:/second")
            .expect("scoped listing reads")
            .len(),
        1,
        "a named workspace drops the run that worked elsewhere"
    );
    assert!(
        run.registry
            .runs("p_one", "C:/nowhere")
            .expect("empty scoped listing reads")
            .is_empty()
    );
    assert!(
        run.registry
            .runs("", "")
            .expect("no parent is not an error")
            .is_empty(),
        "Go's scope rule answers no rows, never a refusal"
    );
    assert!(
        run.registry
            .live_runs("p_one", "")
            .expect("a live read with no run answers")
            .is_empty(),
        "nothing in this process is running a stored record"
    );
    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// The page is the port's own window, applied by the reader: the default, the
/// ceiling no request raises, and a start the transcript has already passed.
#[tokio::test]
async fn the_page_default_ceiling_and_start_reach_the_reader() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let run = reader(tmp.path(), &workspace, "http://127.0.0.1:1");
    record(
        &run.dir,
        "sa_paged000000",
        "p_one",
        "",
        "2026-12-01T10:00:00Z",
    );
    transcript_rows(&run.dir, "sa_paged000000", TRANSCRIPT_PAGE_MAX + 100);

    let rows = reasonix_state::sessionstore::session::load_session(
        &run.dir.join("sa_paged000000.jsonl").to_string_lossy(),
    )
    .expect("the fixture loads")
    .len();
    assert_eq!(rows, TRANSCRIPT_PAGE_MAX + 100, "fixture shape");

    let default_page = run
        .registry
        .transcript("sa_paged000000", "p_one", "", 0, 0)
        .expect("default page reads");
    assert_eq!(default_page.messages.len(), TRANSCRIPT_PAGE_DEFAULT);
    assert_eq!(default_page.next, TRANSCRIPT_PAGE_DEFAULT);
    assert_eq!(default_page.total, rows);
    assert!(!default_page.live);

    let over = run
        .registry
        .transcript(
            "sa_paged000000",
            "p_one",
            "",
            -50,
            (TRANSCRIPT_PAGE_MAX + 500) as i64,
        )
        .expect("a raised limit reads");
    assert_eq!(
        over.messages.len(),
        TRANSCRIPT_PAGE_MAX,
        "the ceiling holds whatever the caller asks for"
    );
    assert_eq!(over.after, 0, "a negative start is the beginning");

    let tail = run
        .registry
        .transcript("sa_paged000000", "p_one", "", (rows - 3) as i64, 50)
        .expect("the last page reads");
    assert_eq!(tail.messages.len(), 3);
    assert_eq!(tail.next, rows);
    assert_eq!(tail.messages[0].content, format!("row {}", rows - 3));

    let past = run
        .registry
        .transcript("sa_paged000000", "p_one", "", (rows + 40) as i64, 50)
        .expect("a start past the end reads");
    assert!(past.messages.is_empty(), "no rows past the end");
    assert_eq!(past.next, rows + 40, "Go reports the requested start");
    assert_eq!(past.total, rows);
    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// What the mount maps to a status code is the variant, so each failure of this
/// read answers with its own identity and not with a symptom.
#[tokio::test]
async fn every_failure_of_a_run_read_carries_its_own_identity() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let run = reader(tmp.path(), &workspace, "http://127.0.0.1:1");
    record(
        &run.dir,
        "sa_owned000000",
        "p_one",
        "C:/work",
        "2026-12-01T10:00:00Z",
    );
    transcript_rows(&run.dir, "sa_owned000000", 4);
    rooted(&PathBuf::from(&run.ctrl.session_dir()), "p_stranger");

    let outside = run
        .registry
        .transcript("sa_owned000000", "p_stranger", "", 0, 0)
        .expect_err("a session outside the lineage does not own the run");
    assert!(
        matches!(
            outside,
            DelegationError::NotOwned {
                refusal: OwnershipRefusal::OutsideLineage,
                ..
            }
        ),
        "{outside}"
    );
    let unproven = run
        .registry
        .transcript("sa_owned000000", "p_nosidecar", "", 0, 0)
        .expect_err("a chain that cannot be followed proves nothing");
    assert!(
        matches!(
            unproven,
            DelegationError::NotOwned {
                refusal: OwnershipRefusal::LineageUnproven,
                ..
            }
        ),
        "{unproven}"
    );
    let other_workspace = run
        .registry
        .transcript("sa_owned000000", "p_one", "C:/elsewhere", 0, 0)
        .expect_err("the record ran in another workspace");
    assert!(
        matches!(
            other_workspace,
            DelegationError::NotOwned {
                refusal: OwnershipRefusal::OtherWorkspace,
                ..
            }
        ),
        "{other_workspace}"
    );
    let missing = run
        .registry
        .transcript("sa_nothin00000", "p_one", "", 0, 0)
        .expect_err("no record owns that reference");
    assert!(
        matches!(missing, DelegationError::NotFound { ref reference } if reference == "sa_nothin00000"),
        "{missing}"
    );
    // Go's `Transcript` answers not-found for a name outside the record grammar,
    // so a mount maps it to the same status an unknown reference gets.
    let malformed = run
        .registry
        .transcript("not-a-record-key", "p_one", "", 0, 0)
        .expect_err("grammar is checked before the disk is read");
    assert!(
        matches!(malformed, DelegationError::NotFound { .. }),
        "{malformed}"
    );
    let empty_answer = run
        .registry
        .runs("p_missing", "")
        .expect("an unknown parent is an empty listing");
    assert!(empty_answer.is_empty());
    run.hub.close_runtime(&run.id).expect("runtime closed");
}

/// A runtime with no state root has written no records: Go's nil store answers an
/// empty listing rather than an error, because a frontend polls this read, and an
/// unreadable reference still refuses with its own identity.
#[tokio::test]
async fn a_runtime_with_no_state_root_says_nothing_ran() {
    let tmp = tempfile::tempdir().expect("tmp");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).unwrap();
    let hub = Hub::with_options(
        HubPaths {
            state_root: PathBuf::new(),
        },
        HubOptions {
            spec: RuntimeSpec {
                endpoint: "http://127.0.0.1:1".to_owned(),
                api_key: "k".to_owned(),
                model: "m".to_owned(),
                system_prompt: "s".to_owned(),
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(PaneKit(Arc::new(Recorder::default()))),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opened");
    let registry = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("controller")
        .subagent_runs()
        .expect("the open binds the run reader");
    assert!(
        registry
            .runs("p_one", "")
            .expect("no root is not a failure")
            .is_empty()
    );
    assert!(
        registry
            .live_runs("p_one", "")
            .expect("no root is not a failure")
            .is_empty()
    );
    let refusal = registry
        .transcript("sa_owned000000", "p_one", "", 0, 0)
        .expect_err("nothing was archived to read");
    assert!(
        matches!(refusal, DelegationError::NotFound { .. }),
        "{refusal}"
    );
}
