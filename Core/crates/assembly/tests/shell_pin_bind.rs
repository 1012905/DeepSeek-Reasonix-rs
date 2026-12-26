//! HOST-103 at the host boundary: the launch reads the stored `[tools.shell]`
//! pin onto the construction spec (Go `build.go:284-304` binds the resolved
//! interpreter before the shell tool is built), and the pin resolves against
//! this machine to the bash tool's argv — while an undeclared pin asks
//! nothing and leaves the tool on lazy host detection.

use reasonix_assembly::host::runtime_spec;
use reasonix_serve::boot::Config;
use reasonix_serve::boot::reasonix_config::provider::ProviderEntry;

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
