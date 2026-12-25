//! SESS-110's first gap: `prepare` builds the ticker's gate and nothing ever
//! ticks through it. This test boots a real supervised host through the same
//! launch path both host binaries use, seeds one due board row beforehand, and
//! reads the run record the launched tick must leave — plus the log line the
//! loop reports for it. On a launch that never spawns the loop, no record
//! appears at all.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reasonix_assembly::host_schedule::scheduler_store_dir;
use reasonix_session::schedules::{
    BoardFacts, ScheduleDraft, ScheduleModel, SchedulePolicy, ScheduleStore, Schedules,
};
use reasonix_serve::boot::reasonix_config;
use tokio::io::AsyncWriteExt;

/// The home root is process-wide, so one launch at a time.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The armed home root, restored when the run ends.
struct HomeArm {
    previous: Option<OsString>,
}

impl HomeArm {
    fn arm(home: &Path) -> Self {
        let previous = std::env::var_os("REASONIX_RS_HOME");
        unsafe { std::env::set_var("REASONIX_RS_HOME", home) };
        Self { previous }
    }
}

impl Drop for HomeArm {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("wall clock")
        .as_secs() as i64
}

/// The scripted endpoint, on its own thread: the host's turn dials it exactly
/// like the provider the person configured.
fn scripted(answer: &str) -> (String, Arc<AtomicBool>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("gate bind");
    let addr = listener.local_addr().expect("gate addr");
    listener.set_nonblocking(true).expect("nonblocking gate");
    let body = sse_body(answer);
    let stop = Arc::new(AtomicBool::new(false));
    let task_stop = Arc::clone(&stop);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("gate runtime");
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).expect("gate handoff");
            while !task_stop.load(Ordering::Relaxed) {
                tokio::select! {
                    accepted = listener.accept() => {
                        let Ok((mut sock, _)) = accepted else { break };
                        let raw = reasonix_testkit::relay::drain_request(&mut sock).await;
                        let chat = raw
                            .windows(b"chat/completions".len())
                            .any(|window| window == b"chat/completions");
                        let answer = if chat {
                            reasonix_testkit::relay::declare_close(body.clone())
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
    (addr.to_string(), stop)
}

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

impl reasonix_agent::schedule::UserModels for Models {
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

/// One human-confirmed row, due a beat after the host finishes booting, and
/// the trust record the child half reads — both written the way the board
/// writes them, through the machine itself.
fn seed_due_row(store_dir: &Path, home: &Path, workspace: &Path) -> String {
    std::fs::create_dir_all(store_dir).expect("store dir");
    let store = ScheduleStore::open(store_dir).expect("schedule store");
    let ws = workspace.to_string_lossy().into_owned();
    let board = Schedules::new(
        store,
        SchedulePolicy::default(),
        Arc::new(Facts { ws: ws.clone() }),
        Arc::new(Models),
    );
    let draft = ScheduleDraft {
        label: "launch".to_owned(),
        every_sec: 0,
        at_unix: now_unix() + 61,
        workspace: ws,
        prompt: "the launched tick's prompt".to_owned(),
        model: "vendor/m".to_owned(),
    };
    let preview = board.preview(&draft).expect("the draft previews");
    let view = board
        .create(&draft, &preview.confirm)
        .expect("the confirmed row stores");
    reasonix_config::project_grants::ProjectGrantStore::new(home)
        .set_trust(&view.workspace, reasonix_config::WorkspaceTrust::Trusted)
        .expect("the workspace is trusted");
    format!("{}/{}", view.id, view.at_unix)
}

fn run_row(store_dir: &Path, trigger_id: &str) -> Option<serde_json::Value> {
    let raw = std::fs::read_to_string(store_dir.join("schedules.json")).ok()?;
    serde_json::from_str::<serde_json::Value>(&raw).ok()?["runs"]
        .as_array()?
        .iter()
        .find(|row| row["triggerId"] == trigger_id)
        .cloned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_launch_spawns_one_tick_for_the_host_it_boots() {
    let _home_root = HOME_ROOT.lock().await;
    let tmp = std::env::temp_dir().join(format!(
        "reasonix-schedtick-launch-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("home");
    let workspace = tmp.join("ws");
    for dir in [&home, &workspace] {
        std::fs::create_dir_all(dir).expect("scratch dir");
    }
    let _arm = HomeArm::arm(&home);

    let (gate_addr, gate_stop) = scripted("the launched host's answer");
    std::fs::write(
        home.join("config.toml"),
        format!(
            "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"http://{gate_addr}/v1\"\nmodel = \"m\"\n"
        ),
    )
    .expect("config");

    let state_dir = reasonix_config::reasonix_state_dir();
    let store_dir = scheduler_store_dir(&state_dir);
    let trigger_id = seed_due_row(&store_dir, &home, &workspace);

    // The loop's cadence is the host's own (60s), and the row's lead is the
    // store's minimum: the due tick arrives at the second beat at the latest.
    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let log_sink = Arc::clone(&logs);
    let boot = reasonix_assembly::host::prepare(reasonix_assembly::host::HostBootOptions {
        page: None,
        token: String::new(),
        token_mode: false,
        listen_addr: None,
        app_exe: PathBuf::new(),
        on_phase: Arc::new(|_phase| {}),
        on_log: Arc::new(move |line| log_sink.lock().expect("log lock").push(line.to_owned())),
        cwd: workspace.clone(),
        supervised: true,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        install: None,
        studio_crash_dir: None,
        grants: reasonix_assembly::host::HostGrants::NONE,
    })
    .await
    .expect("the host boots");

    let mut record = None;
    for _ in 0..140 {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        if let Some(found) = run_row(&store_dir, &trigger_id) {
            let settled = found["state"] != "claimed" && found["state"] != "running";
            record = Some(found);
            if settled {
                break;
            }
        }
    }
    let record = record.unwrap_or_else(|| {
        panic!("the launched host never carried the due row: {trigger_id}")
    });
    assert_eq!(
        record["state"], "succeeded",
        "the launched tick settled the run: {record}"
    );
    assert_ne!(
        record["skipReason"].as_str().unwrap_or_default(),
        "schedule.build_failed",
        "the launch path still hit the unwired cause: {record}"
    );
    let logged = logs
        .lock()
        .expect("log lock")
        .iter()
        .any(|line| line.starts_with("schedule: ran ") && line.contains(&trigger_id));
    assert!(logged, "the tick reported its outcome to the host log");

    drop(boot);
    gate_stop.store(true, Ordering::Relaxed);
}
