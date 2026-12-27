//! SUBREG at its final boundary: the composition root publishes one live-run table
//! for the launch, the runtime it opens fills that table as its model delegates, and
//! the runtime a re-resolve builds reads the same one — so a child a provider switch
//! left behind is still a running child to the pane that follows it. Nothing here
//! assigns run state by hand: the spec, the hub, the cards and the table all come
//! from the load, the publish and the open.
//!
//! Go's authority is `boot.newSubagentStore` (one store per controller build,
//! `internal/assembly/boot/build.go:388`) and `delegation.SubagentStore`'s `live` map
//! (`subagent_store.go`), which this port spans the launch because a child runs on its
//! own thread and outlives the runtime that started it.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::{HostProviderSpec, runtime_spec};
use reasonix_assembly::subagents::publish_subagent_runs;
use reasonix_serve::boot::{FlagOverrides, load_config_with_flags};
use reasonix_session::controller::Controller;
use reasonix_session::delegation::SubagentRunTable;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_session::seams::JobTablePort;
use serde_json::json;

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

/// The tests arm the process-wide home root, so they take turns.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Hosts {
    home: PathBuf,
    cwd: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
}

fn scratch(name: &str) -> Hosts {
    let root = std::env::temp_dir().join(format!(
        "reasonix-subreg-effect-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let hosts = Hosts {
        home: root.join("home"),
        cwd: root.join("cwd"),
        workspace: root.join("ws"),
        state: root.join("state"),
    };
    for dir in [&hosts.home, &hosts.cwd, &hosts.workspace, &hosts.state] {
        std::fs::create_dir_all(dir).expect("scratch");
    }
    hosts
}

fn profile(cwd: &Path) -> reasonix_serve::boot::Config {
    load_config_with_flags(cwd, &FlagOverrides::default()).expect("the profile loads")
}

fn hub_over(hosts: &Hosts, spec: reasonix_session::hub::RuntimeSpec) -> Arc<Hub> {
    Arc::new(Hub::with_options(
        HubPaths {
            state_root: hosts.state.clone(),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ))
}

fn open(
    hub: &Arc<Hub>,
    hosts: &Hosts,
    name: &str,
) -> (String, Arc<reasonix_session::turns::TurnController>) {
    let session_path = hosts.state.join(format!("{name}.jsonl"));
    let summary = hub
        .open_runtime(OpenRuntimeRequest {
            root: hosts.workspace.to_string_lossy().into_owned(),
            session_path: session_path.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the pane opens");
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id.clone()))
        .expect("the published runtime answers");
    (summary.id, ctrl)
}

fn root_of(hosts: &Hosts) -> String {
    hosts.workspace.to_string_lossy().into_owned()
}

fn restore_home(previous: Option<std::ffi::OsString>) {
    match previous {
        Some(previous) => unsafe { std::env::set_var("REASONIX_RS_HOME", previous) },
        None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
    }
}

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

/// The endpoint one launch drives: scripted answers until the script runs out, then
/// every connection is held with its request unread, which is where a child sits
/// while its run is live.
struct Gated {
    base: String,
    script: Arc<Mutex<VecDeque<Vec<u8>>>>,
    parked: Arc<Mutex<Vec<tokio::net::TcpStream>>>,
    woke: tokio::sync::Semaphore,
}

async fn serve_gated(gated: Arc<Gated>, listener: tokio::net::TcpListener) {
    use tokio::io::AsyncWriteExt;

    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            break;
        };
        let _raw = reasonix_testkit::relay::drain_request(&mut sock).await;
        let Some(answer) = gated.script.lock().expect("script").pop_front() else {
            gated.parked.lock().expect("parked").push(sock);
            gated.woke.add_permits(1);
            continue;
        };
        let answer = reasonix_testkit::relay::declare_close(answer);
        sock.write_all(&answer).await.ok();
        sock.shutdown().await.ok();
    }
}

impl Gated {
    async fn open(first: Vec<Vec<u8>>) -> Arc<Gated> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("relay bind");
        let gated = Arc::new(Gated {
            base: format!("http://{}", listener.local_addr().expect("relay addr")),
            script: Arc::new(Mutex::new(first.into())),
            parked: Arc::new(Mutex::new(Vec::new())),
            woke: tokio::sync::Semaphore::new(0),
        });
        tokio::spawn(serve_gated(gated.clone(), listener));
        gated
    }

    /// Blocks until a request is parked, i.e. the child has asked its provider.
    async fn parked(&self) {
        let _permit = tokio::time::timeout(std::time::Duration::from_secs(30), self.woke.acquire())
            .await
            .expect("a child request parks while the parent waits")
            .expect("the relay stays open");
    }

    /// Answers the parked request and queues what the waiting parent asks next.
    async fn release(&self, answer: Vec<u8>, rest: Vec<Vec<u8>>) {
        use tokio::io::AsyncWriteExt;

        self.script.lock().expect("script").extend(rest);
        let mut sock = self
            .parked
            .lock()
            .expect("parked")
            .pop()
            .expect("one parked request");
        sock.write_all(&reasonix_testkit::relay::declare_close(answer))
            .await
            .ok();
        sock.shutdown().await.ok();
    }
}

/// Writes the profile the launch loads, pointed at this relay, and opens its hub.
fn launch(hosts: &Hosts, relay: &Gated) -> reasonix_session::hub::RuntimeSpec {
    std::fs::write(
        hosts.home.join("config.toml"),
        format!(
            "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"{}/v1\"\nmodel = \"m\"\n",
            relay.base
        ),
    )
    .expect("config");
    runtime_spec(&profile(&hosts.cwd), &root_of(hosts))
}

/// The `spawn_agents` answer one turn is scripted with.
fn spawn_call() -> Vec<u8> {
    let args = json!({
        "tasks": [{"title": "answer plainly", "task": "Say the number seven."}]
    })
    .to_string();
    chunked_sse(&[
        &tool_call_frame(0, "p_call", "spawn_agents", &args),
        &usage_frame(20, 15, "tool_calls"),
        "[DONE]",
    ])
}

/// A launched host whose model delegates: the run reads live while its child works,
/// on the very table the composition root published, and reads settled once it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_delegated_run_lands_on_the_table_the_launch_published() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = scratch("delegated");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };

    let relay = Gated::open(vec![spawn_call()]).await;
    let table = Arc::new(SubagentRunTable::default());
    let mut spec = launch(&hosts, &relay);
    assert!(
        !Arc::ptr_eq(&spec.subagent_runs, &table),
        "the composition root's own spec already carries a table"
    );
    publish_subagent_runs(&mut spec, &table);
    let hub = hub_over(&hosts, spec);
    let (_id, ctrl) = open(&hub, &hosts, "launch");
    let registry = ctrl
        .subagent_runs()
        .expect("the host-opened runtime binds the run reader");

    let turn = tokio::spawn({
        let ctrl = ctrl.clone();
        async move { ctrl.submit("delegate this").await }
    });
    relay.parked().await;

    let parent = Path::new(&ctrl.session_path())
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("a spawned record names its parent")
        .to_owned();
    let live = registry
        .live_runs(&parent, "")
        .expect("a live read never fails");
    let row = live
        .first()
        .unwrap_or_else(|| panic!("the host's child is not live: {live:?}"));
    assert_eq!(row.state.as_str(), "running");
    assert_eq!(row.parent_session, parent);
    assert_eq!(row.parent_call, "p_call");
    assert!(
        table.holds(&row.reference),
        "the run filled a table other than the launch's"
    );
    assert_eq!(
        registry.runs(&parent, "").expect("listing reads")[0],
        *row,
        "the stored listing and the live listing disagree about one run"
    );

    // The merge `GET /processes` answers, over the launch's own producers: the
    // child this turn spawned is running work of this session, and its parent
    // names the turn that spawned it (Go `process_view.go:31-45`).
    let processes = ctrl
        .processes()
        .expect("the running-work merge reads in-memory state");
    let child = processes
        .iter()
        .find(|p| p.id == format!("subagent:{}", row.reference))
        .unwrap_or_else(|| panic!("the live child is not this session's work: {processes:?}"));
    assert_eq!(child.kind.as_str(), "subagent");
    assert_eq!(child.state.as_str(), "running");
    assert_eq!(child.name, "answer plainly");
    assert!(
        !row.parent_turn.is_empty(),
        "the record does not say who spawned it: {row:?}"
    );
    assert_eq!(child.parent, format!("turn:{}", row.parent_turn));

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
    let receipt = turn.await.expect("turn task").expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);

    assert!(
        !table.holds(&row.reference),
        "the run never let go of its ref"
    );
    assert!(
        registry
            .live_runs(&parent, "")
            .expect("a settled read never fails")
            .is_empty()
    );
    let settled = registry.runs(&parent, "").expect("settled listing reads");
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0].state.as_str(), "completed");
    let page = registry
        .transcript(&settled[0].reference, &parent, "", 0, 0)
        .expect("the archived page reads");
    assert!(!page.live);
    assert!(
        page.messages
            .iter()
            .any(|row| row.content == "The number is seven."),
        "the child's answer is not in its own transcript: {:?}",
        page.messages
    );

    restore_home(previous);
}

/// A run the first runtime started is a running child to the runtime the resolver
/// rebuilds, because the table spans the launch: this is what keeps a pane from
/// telling the person that a working sub-agent was interrupted by a switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replacement_runtime_reads_the_run_the_first_one_started() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = scratch("rebind");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };

    let relay = Gated::open(vec![spawn_call()]).await;
    let table = Arc::new(SubagentRunTable::default());
    let spec = launch(&hosts, &relay);
    let hub = hub_over(&hosts, spec);
    hub.set_provider_spec_resolver(Arc::new(HostProviderSpec::new(
        hosts.cwd.clone(),
        root_of(&hosts),
        None,
        None,
        JobTablePort::default(),
        table.clone(),
    )));

    let (_first_id, first) = open(&hub, &hosts, "first");
    let turn = tokio::spawn({
        let ctrl = first.clone();
        async move { ctrl.submit("delegate this").await }
    });
    relay.parked().await;
    let parent = Path::new(&first.session_path())
        .file_stem()
        .and_then(|stem| stem.to_str())
        .expect("a spawned record names its parent")
        .to_owned();

    // The replacement opens while that child is mid-turn, on the resolver's spec.
    let (_second_id, second) = open(&hub, &hosts, "second");
    let adopted = second
        .subagent_runs()
        .expect("the replacement binds a reader too");
    let rows = adopted
        .live_runs(&parent, "")
        .expect("the replacement's read never fails");
    assert_eq!(
        rows.len(),
        1,
        "the replacement lost the child the first runtime started"
    );
    assert_eq!(rows[0].state.as_str(), "running");
    assert!(
        adopted
            .live_runs("a-sibling-session", "")
            .expect("an unknown parent is an empty listing")
            .is_empty(),
        "a run is reported to a parent that never spawned it"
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
    let receipt = turn.await.expect("turn task").expect("turn admitted");
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
    assert!(
        adopted
            .live_runs(&parent, "")
            .expect("a settled read never fails")
            .is_empty()
    );
    assert_eq!(
        adopted.runs(&parent, "").expect("settled listing reads")[0]
            .state
            .as_str(),
        "completed"
    );

    restore_home(previous);
}

/// A host that publishes nothing leaves its runtime with a table of its own and no
/// runs in it: the reader answers no rows rather than inventing a shared state.
#[tokio::test]
async fn an_unpublished_launch_still_reads_no_runs() {
    let _home_root = HOME_ROOT.lock().await;
    let hosts = scratch("unbound");
    let previous = std::env::var_os("REASONIX_RS_HOME");
    unsafe { std::env::set_var("REASONIX_RS_HOME", &hosts.home) };
    std::fs::write(hosts.home.join("config.toml"), "").expect("config");

    let spec = runtime_spec(&profile(&hosts.cwd), &root_of(&hosts));
    let hub = hub_over(&hosts, spec);
    let (_id, ctrl) = open(&hub, &hosts, "unbound");
    let registry = ctrl
        .subagent_runs()
        .expect("every bound delegation carries its reader");
    assert!(
        registry
            .runs("any-parent", "")
            .expect("empty is not a failure")
            .is_empty(),
        "a runtime with no records invented rows"
    );
    assert!(
        registry
            .live_runs("any-parent", "")
            .expect("empty is not a failure")
            .is_empty()
    );

    restore_home(previous);
}
