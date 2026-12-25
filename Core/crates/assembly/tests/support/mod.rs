// Shared harness for the SESS-110 tick tests: a scripted provider endpoint on
// its own thread, a hub reached through the real boot plan, a board row, and
// readers for the records a tick leaves on disk. The process-wide home arm
// belongs to the caller: every hub-driven run must arm it before `board`.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

use reasonix_agent::schedule::UserModels;
use reasonix_assembly::boot::{BootInput, BootProbe, plan};
use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host_schedule::scheduler_store_dir;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory, RuntimeSpec};
use reasonix_session::schedules::{
    BoardFacts, RunStore, ScheduleDraft, ScheduleModel, SchedulePolicy, ScheduleStore, Schedules,
};
use reasonix_testkit::relay;

pub fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("wall clock")
        .as_secs() as i64
}

/// A due slot needs the one-shot lead the board itself enforces; tests wait it
/// out rather than reaching around the store's own validity rules.
pub const LEAD_SECONDS: i64 = 61;

pub fn scratch(name: &str) -> Hosts {
    let tmp = std::env::temp_dir().join(format!(
        "reasonix-schedtick-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let state_dir = tmp.join("state");
    let hosts = Hosts {
        store_dir: scheduler_store_dir(&state_dir),
        tmp: tmp.clone(),
        home: tmp.join("home"),
        workspace: tmp.join("ws"),
        state_dir,
    };
    for dir in [&hosts.home, &hosts.workspace, &hosts.state_dir] {
        std::fs::create_dir_all(dir).expect("scratch dir");
    }
    hosts
}

/// The directories one host test owns. The caller arms `REASONIX_RS_HOME` at
/// `home` before anything reads through the composition root.
pub struct Hosts {
    pub tmp: PathBuf,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub state_dir: PathBuf,
    pub store_dir: PathBuf,
}

pub struct Board {
    pub hub: std::sync::Arc<Hub>,
    _gate: Scripted,
}

/// The scripted endpoint plus the hub booted over it, the way the host boots:
/// the boot plan assembles the options and the hub owns the runtimes a tick
/// opens and closes.
pub fn board(hosts: &Hosts, answer: &str) -> Board {
    std::fs::create_dir_all(&hosts.store_dir).expect("store dir");
    let gate = Scripted::start(answer);
    std::fs::write(
        hosts.home.join("config.toml"),
        format!(
            "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"http://{}/v1\"\nmodel = \"m\"\n",
            gate.base
        ),
    )
    .expect("config");
    let root = hosts.workspace.to_string_lossy().into_owned();
    let outcome = plan(
        BootInput {
            workspace_root: root.clone(),
            spec: RuntimeSpec {
                endpoint: format!("{}/v1", gate.base),
                api_key: "k".to_owned(),
                model: "vendor/m".to_owned(),
                workspace_root: root,
                ..RuntimeSpec::default()
            },
            kit: Some(std::sync::Arc::new(FreshKit)),
            ..BootInput::default()
        },
        &BootProbe::new(),
    )
    .expect("boot plans");
    let hub = std::sync::Arc::new(Hub::with_options(
        HubPaths {
            state_root: hosts.state_dir.clone(),
        },
        HubOptions {
            spec: outcome.hub_options.spec,
            kit: outcome.hub_options.kit,
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    Board {
        hub,
        _gate: gate,
    }
}

/// A fresh broadcaster per runtime: a later run's subscribe window must not
/// replay an earlier run's frames into it.
struct FreshKit;

impl RuntimeKitFactory for FreshKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = std::sync::Arc::new(Broadcaster::new());
        RuntimeKit {
            broadcaster: broadcaster.clone(),
            sink: turn_emit_pipeline(broadcaster, false),
            approval: None,
        }
    }
}

pub struct Row {
    pub trigger_id: String,
    pub at_unix: i64,
    pub workspace: String,
    pub model: String,
}

/// One human-confirmed board row, trusted exactly as the board's own trust
/// seam reads it. `lead_seconds` is the gap the store demands before a
/// one-shot fires; `LEAD_SECONDS` makes the row due one beat later.
pub fn seed(hosts: &Hosts, label: &str, prompt: &str, lead_seconds: i64) -> Row {
    let store = ScheduleStore::open(&hosts.store_dir).expect("schedule store");
    let ws = hosts.workspace.to_string_lossy().into_owned();
    let board = Schedules::new(
        store,
        SchedulePolicy::default(),
        std::sync::Arc::new(Facts { ws: ws.clone() }),
        std::sync::Arc::new(Models),
    );
    let draft = ScheduleDraft {
        label: label.to_owned(),
        every_sec: 0,
        at_unix: now_unix() + lead_seconds,
        workspace: ws,
        prompt: prompt.to_owned(),
        model: "vendor/m".to_owned(),
    };
    let preview = board.preview(&draft).expect("the draft previews");
    let view = board
        .create(&draft, &preview.confirm)
        .expect("the confirmed row stores");
    reasonix_serve::boot::reasonix_config::project_grants::ProjectGrantStore::new(&hosts.home)
        .set_trust(
            &view.workspace,
            reasonix_serve::boot::reasonix_config::WorkspaceTrust::Trusted,
        )
        .expect("the workspace is trusted");
    Row {
        trigger_id: format!("{}/{}", view.id, view.at_unix),
        at_unix: view.at_unix,
        workspace: view.workspace,
        model: view.model,
    }
}

struct Facts {
    ws: String,
}

impl BoardFacts for Facts {
    fn workspace_root(&self) -> String {
        self.ws.clone()
    }

    fn workspace_list_path(&self) -> Option<PathBuf> {
        None
    }

    fn is_folder_trusted(&self, path: &str) -> bool {
        reasonix_agent::folders::same_path(path, &self.ws)
    }

    fn workspace_trust(&self) -> String {
        "trusted".to_owned()
    }

    fn trustable_folder(&self, _path: &str) -> bool {
        true
    }
}

struct Models;

impl UserModels for Models {
    fn default_reference(&self, _workspace: &str) -> Result<String, String> {
        Ok("vendor/m".to_owned())
    }

    fn resolve_reference(
        &self,
        _workspace: &str,
        reference: &str,
    ) -> Result<Option<ScheduleModel>, String> {
        Ok((reference == "vendor/m").then(|| ScheduleModel {
            provider: "vendor".to_owned(),
            model: "m".to_owned(),
            effort: String::new(),
        }))
    }
}

/// The run store every tick and child reaches: the same directory, the wall
/// clock, exactly what `HostTicker::tick` opens.
pub fn run_store(hosts: &Hosts) -> RunStore {
    RunStore::open(scheduler_store_dir(&hosts.state_dir)).expect("run store opens")
}

/// The trust answer `reasonix-assembly`'s child half reads from the same
/// record: a run admitted to a workspace the person never trusted is refused.
pub fn trusted(home: &Path) -> impl Fn(&str) -> bool + Send + Sync {
    let grants = reasonix_serve::boot::reasonix_config::project_grants::ProjectGrantStore::new(home);
    move |path| {
        grants.workspace_trust(path)
            == reasonix_serve::boot::reasonix_config::WorkspaceTrust::Trusted
    }
}

pub async fn wait_until_due(row: &Row) {
    while now_unix() < row.at_unix {
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub fn manifest(store_dir: &Path) -> serde_json::Value {
    std::fs::read_to_string(store_dir.join("schedules.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| serde_json::json!({ "runs": [] }))
}

pub fn run_rows(store_dir: &Path) -> Vec<serde_json::Value> {
    manifest(store_dir)["runs"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

pub fn run_row(store_dir: &Path, trigger_id: &str) -> Option<serde_json::Value> {
    run_rows(store_dir).into_iter().find(|row| row["triggerId"] == trigger_id)
}

/// The settled run's result file, read back the way the board renders it.
pub fn result(store_dir: &Path, trigger_id: &str) -> Option<serde_json::Value> {
    for entry in std::fs::read_dir(store_dir.join("results")).ok()? {
        let path = entry.ok()?.path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        if json["triggerId"] == trigger_id {
            return Some(json);
        }
    }
    None
}

/// The stand-in provider: one scripted answer per chat dial, a catalog read
/// for everything else, served on its own thread so the tick's synchronous
/// seam and the test's runtime can both wait on it.
pub struct Scripted {
    pub base: String,
    stop: std::sync::Arc<AtomicBool>,
}

impl Scripted {
    fn start(answer: &str) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("gate bind");
        let addr = listener.local_addr().expect("gate addr");
        listener.set_nonblocking(true).expect("nonblocking gate");
        let body = sse_body(answer);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let task_stop = std::sync::Arc::clone(&stop);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("gate runtime");
            rt.block_on(async move {
                let listener = TcpListener::from_std(listener).expect("gate handoff");
                while !task_stop.load(Ordering::Relaxed) {
                    tokio::select! {
                        accepted = listener.accept() => {
                            let Ok((mut sock, _)) = accepted else { break };
                            let raw = relay::drain_request(&mut sock).await;
                            let chat = raw
                                .windows(b"chat/completions".len())
                                .any(|window| window == b"chat/completions");
                            let answer = if chat {
                                relay::declare_close(body.clone())
                            } else {
                                catalog_answer()
                            };
                            let _ = sock.write_all(&answer).await;
                            let _ = sock.shutdown().await;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                    }
                }
            });
        });
        Self {
            base: addr.to_string(),
            stop,
        }
    }
}

impl Drop for Scripted {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::net::TcpStream::connect(&self.base);
    }
}

/// The stand-in for a catalog read (Go fixtures answer `{"data":[]}`).
fn catalog_answer() -> Vec<u8> {
    let body = r#"{"data":[]}"#.to_owned();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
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
