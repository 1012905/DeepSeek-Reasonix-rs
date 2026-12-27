//! HOST-103 at the CLI's own launch boundary: a one-shot composes its spec in
//! `run_cmd::boot_spec`, so a stored `[tools.shell]` pin has to reach the bash
//! card the opened runtime executes with instead of staying in the file. The
//! host's composition is proven in `Core/crates/assembly/tests/shell_pin_bind.rs`;
//! this is the CLI's, read back off the registry a turn actually runs (Go
//! `assembly/boot/build.go:284-304` binds the interpreter before the shell tool is built).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_cli::run_cmd;
use reasonix_config::RootEnv;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::sink;
use reasonix_session::controller::BroadcasterHandle;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use reasonix_tools::builtin::BashTool;

/// The config file a CLI boot loads: a usable provider, plus the `[tools.shell]`
/// declaration under test when one is given.
fn seed_home(home: &Path, shell_path: Option<&str>) {
    std::fs::create_dir_all(home).expect("home");
    let mut text = String::from(
        "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\napi_key = \"sk-stored\"\ncontext_window = 128000\n",
    );
    if let Some(path) = shell_path {
        let escaped = path.replace('\\', "\\\\");
        text.push_str(&format!(
            "\n[tools.shell]\nprefer = \"bash\"\npath = \"{escaped}\"\n"
        ));
    }
    std::fs::write(home.join("config.toml"), text).expect("config");
}

struct Scratch {
    workspace: PathBuf,
    root_env: RootEnv,
    state_root: PathBuf,
}

impl Scratch {
    fn new(dir: &Path, shell_path: Option<&str>) -> Self {
        let home = dir.join("home");
        let workspace = dir.join("ws");
        let state_root = dir.join("state");
        for path in [&home, &workspace, &state_root] {
            std::fs::create_dir_all(path).expect("scratch dir");
        }
        seed_home(&home, shell_path);
        Self {
            workspace,
            root_env: RootEnv::for_home(&home.to_string_lossy()),
            state_root,
        }
    }
}

/// The kit the hub opens a runtime with, on the same emit chain `reasonix run`
/// builds (`run_cmd::emit_pipeline`): no turn runs here, but the registry the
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

/// The bash card the CLI-launched runtime executes, with the interpreter it
/// carries: `TurnController::registry` is the handle a turn runs tool calls
/// against, so this is the bound shell rather than a construction input.
fn executed_bash(scratch: &Scratch) -> (Arc<Hub>, BashTool) {
    let options = boot_options(scratch);
    let mut stderr = Vec::new();
    let spec = run_cmd::boot_spec(
        &options,
        &scratch.root_env,
        &scratch.workspace.to_string_lossy(),
        &mut stderr,
    );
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
    let ctrl = hub
        .turn_controller(RuntimeId(summary.id))
        .expect("the runtime published a controller");
    let bash = ctrl
        .registry()
        .get("bash")
        .expect("bash is registered in the CLI runtime");
    let tool = bash
        .as_any()
        .downcast_ref::<BashTool>()
        .expect("the bash card is the concrete tool")
        .clone();
    (hub, tool)
}

/// The pinned executable is what the CLI runtime hands a command to: the stored
/// declaration crosses the spec, the hub open, and the assembled card.
#[test]
fn a_cli_runtime_runs_bash_under_the_pinned_interpreter() {
    let exe = std::env::current_exe()
        .expect("the test binary is a real absolute local file")
        .to_string_lossy()
        .into_owned();
    let tmp = tempfile::tempdir().expect("scratch");
    let scratch = Scratch::new(tmp.path(), Some(&exe));
    let (_hub, tool) = executed_bash(&scratch);
    let shell = tool
        .shell
        .as_ref()
        .expect("a declared pin binds the executed bash card");
    assert_eq!(shell.path, exe, "the CLI left the stored pin in the file");
}

/// The other arm: a file that pins nothing asks nothing of the launch, so the
/// card stays on the tool's lazy host detection rather than inventing a default.
#[test]
fn a_cli_runtime_without_a_pin_leaves_bash_on_lazy_detection() {
    let tmp = tempfile::tempdir().expect("scratch");
    let scratch = Scratch::new(tmp.path(), None);
    let (_hub, tool) = executed_bash(&scratch);
    assert!(
        tool.shell.is_none(),
        "an undeclared pin must not bind an interpreter: {:?}",
        tool.shell
    );
}
