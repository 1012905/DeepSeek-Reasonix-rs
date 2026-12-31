//! HOST-103 at the host boundary: the launch reads the stored `[tools.shell]`
//! pin onto the construction spec (Go `assembly/boot/build.go:284-304` binds the resolved
//! interpreter before the shell tool is built), and the pin resolves against
//! this machine to the bash tool's argv — while an undeclared pin asks
//! nothing and leaves the tool on lazy host detection.

use std::sync::Arc;

use reasonix_assembly::emit::turn_emit_pipeline;
use reasonix_assembly::host::runtime_spec;
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::provider::ProviderEntry;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_session::hub::{Hub, HubOptions, HubPaths, RuntimeKit, RuntimeKitFactory};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

fn config_with_pin(prefer: &str, path: &str, args: Vec<String>) -> Config {
    let mut entry = ProviderEntry::default();
    entry.name = "vendor".to_owned();
    entry.kind = "openai".to_owned();
    entry.base_url = "http://127.0.0.1:1/v1".to_owned();
    entry.model = "m".to_owned();
    entry.resolved_api_key = "sk-stored".to_owned();
    let mut config = Config {
        default_model: "vendor/m".to_owned(),
        providers: vec![entry],
        ..Config::default()
    };
    config.tools.shell.prefer = prefer.to_owned();
    config.tools.shell.path = path.to_owned();
    config.tools.shell.args = args;
    config
}

#[test]
fn the_stored_bash_pin_reaches_the_spec_and_the_constructed_argv() {
    let exe = std::env::current_exe()
        .expect("the test binary is a real absolute local file")
        .to_string_lossy()
        .into_owned();
    let spec = runtime_spec(&config_with_pin("bash", &exe, Vec::new()), "/tmp/ws");
    let pin = spec.shell_pin.expect("the stored pin crosses the boundary");
    assert_eq!(pin.prefer, "bash");
    assert_eq!(pin.path, exe);

    let bound = pin.resolve().expect("a usable pin resolves");
    assert_eq!(bound.path, exe);
    assert_eq!(bound.kind.as_str(), "bash");
}

#[test]
fn an_undeclared_pin_asks_nothing_of_the_launch() {
    let spec = runtime_spec(&config_with_pin("auto", "", Vec::new()), "/tmp/ws");
    assert!(
        spec.shell_pin.is_none(),
        "auto leaves the tool's lazy detection untouched"
    );
}

#[test]
fn a_missing_pin_path_never_binds_the_missing_file() {
    let spec = runtime_spec(
        &config_with_pin("bash", "D:\\no-such-dir\\nope.exe", Vec::new()),
        "/tmp/ws",
    );
    let pin = spec.shell_pin.expect("the declared pin is still carried");
    let bound = pin.resolve();
    if let Some(shell) = &bound {
        // A machine really running the pinned executable may keep it; nothing
        // here does, so the fall-through must land on a detected bash, never
        // on the missing path itself.
        assert_ne!(shell.path, "D:\\no-such-dir\\nope.exe");
    }
}

struct RealKit;

impl RuntimeKitFactory for RealKit {
    fn kit(&self) -> RuntimeKit {
        let broadcaster = Arc::new(Broadcaster::new());
        RuntimeKit {
            broadcaster: broadcaster.clone(),
            sink: turn_emit_pipeline(broadcaster, false),
            approval: None,
        }
    }
}

/// The bash card the launched runtime executes, as the model sees it.
/// `TurnController::registry` is the handle a turn runs tool calls against, and
/// the card's description resolves from the interpreter bound on it. The
/// composition root may not name `reasonix-tools` (ADR-0001), so the bound
/// family is read off that surface rather than off the struct's field.
fn executed_bash_description(config: &Config, root: &str) -> String {
    let spec = runtime_spec(config, root);
    let hub = Hub::with_options(
        HubPaths {
            state_root: std::path::PathBuf::from(root).join("state"),
        },
        HubOptions {
            spec,
            kit: Arc::new(RealKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    );
    hub.open_runtime(OpenRuntimeRequest {
        root: root.to_owned(),
        model: "vendor/m".to_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("the runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId("r1".into()))
        .expect("the runtime published a controller");
    let bash = ctrl
        .registry()
        .get("bash")
        .expect("bash is registered in the launched runtime");
    bash.description().to_owned()
}

/// The pin crosses the hub open into the assembled card: a declared PowerShell
/// interpreter makes the tool speak PowerShell, which is the surface the model
/// writes its commands against.
#[test]
fn a_pinned_family_reaches_the_card_the_host_runtime_executes() {
    let exe = std::env::current_exe()
        .expect("the test binary is a real absolute local file")
        .to_string_lossy()
        .into_owned();
    let workspace = tempfile::tempdir().expect("workspace");
    let root = workspace.path().to_string_lossy().into_owned();
    let text = executed_bash_description(&config_with_pin("powershell", &exe, Vec::new()), &root);
    assert!(
        text.contains("PowerShell"),
        "the pinned family never reached the executed card: {text}"
    );
}

/// A disposable directory's own name: the spelling a resolved root still ends
/// with, whatever the loader did to its separators.
fn tail(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The host's launch projection (HOST-103): the stored `[sandbox]` section and
/// `[tools.shell.env]` reach the construction spec the hub opens from, in the
/// normalized mode rather than the stored word. The CLI's own composition is
/// proven in `Core/crates/cli/tests/cli_shell_pin_bind_effect.rs`.
#[test]
fn the_stored_sandbox_reaches_the_spec_the_host_opens_from() {
    let workspace = tempfile::tempdir().expect("workspace");
    let denied = workspace.path().join("vault");
    std::fs::create_dir_all(&denied).expect("denied root");
    let mut config = config_with_pin("auto", "", Vec::new());
    config.sandbox.bash = "enforce".to_owned();
    config.sandbox.windows_integrity = true;
    config.sandbox.network = false;
    config.sandbox.allow_devices = vec!["/dev/null".to_owned()];
    config
        .sandbox
        .forbid_read
        .push(denied.to_string_lossy().into_owned());
    config
        .tools
        .shell
        .env
        .insert("REASONIX_L7_PROBE".to_owned(), "projected".to_owned());

    let spec = runtime_spec(&config, &workspace.path().to_string_lossy());
    assert_eq!(spec.bash_spec.mode, "enforce");
    assert!(!spec.bash_spec.network);
    assert_eq!(spec.bash_spec.allow_devices, vec!["/dev/null".to_owned()]);
    assert_eq!(
        spec.bash_spec
            .shell_env
            .get("REASONIX_L7_PROBE")
            .map(String::as_str),
        Some("projected")
    );
    assert!(
        spec.bash_spec
            .write_roots
            .iter()
            .any(|root| root.ends_with(&tail(workspace.path()))),
        "the session root is a bindable write root: {:?}",
        spec.bash_spec.write_roots
    );
    assert!(
        spec.bash_spec
            .forbid_read_roots
            .iter()
            .any(|root| root.ends_with("vault")),
        "the declared deny entry joins the composition: {:?}",
        spec.bash_spec.forbid_read_roots
    );
}

/// The default a host gets when nobody writes `[sandbox]`: the mode the platform
/// normalizes to, and no roots beyond the workspace. An empty section is a
/// silent configuration, not a request to confine nothing.
#[test]
fn a_silent_sandbox_section_still_carries_the_platform_mode() {
    let workspace = tempfile::tempdir().expect("workspace");
    let spec = runtime_spec(
        &config_with_pin("auto", "", Vec::new()),
        &workspace.path().to_string_lossy(),
    );
    assert_eq!(
        spec.bash_spec.mode,
        if cfg!(windows) { "off" } else { "enforce" },
        "Windows enforces only under windows_integrity; elsewhere an absent key is enforce"
    );
    assert!(
        spec.bash_spec
            .write_roots
            .iter()
            .any(|root| root.ends_with(&tail(workspace.path()))),
        "an empty [sandbox] still roots the session workspace: {:?}",
        spec.bash_spec.write_roots
    );
    assert!(spec.bash_spec.allow_devices.is_empty());
    assert!(spec.bash_spec.shell_env.is_empty());
}
