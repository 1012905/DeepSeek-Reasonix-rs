//! PATHS-022 at the boot boundary: `[secrets] filter_subprocess_env` is a real
//! setting, so the single `arm_secrets` call reaches every child builder. The
//! ambient names are placed on a re-executed child process — a test never
//! mutates its own environment — and the asserted vectors are the ones handed
//! to a real spawn, through `git_env` and the bash tool's `command_env`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A credential-shaped name the user inherited: stripped only once armed.
const AMBIENT_KEY: &str = "REASONIX_LANE_TEST_API_KEY";
/// A store-shaped name that is not credential-shaped by name: always stripped.
const STORE_KEY: &str = "REASONIX_LANE_STORED_VALUE";
const CHILD_GUARD: &str = "REASONIX_LANE_CHILD";
const CHILD_CWD: &str = "REASONIX_LANE_CHILD_CWD";
const CHILD_TEST: &str = "the_boot_armed_child_reports_both_vectors";

fn scratch(name: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create secrets-arm test temp dir")
}

/// Boots in a child process whose environment carries the probe names, and
/// returns the facts it printed about the vectors it built.
fn booted_facts(user_text: &str, project_text: &str) -> Vec<(String, String)> {
    let home = scratch("secrets-arm-home");
    let ws = scratch("secrets-arm-ws");
    if !user_text.is_empty() {
        fs::write(home.path().join("config.toml"), user_text).expect("write user config");
    }
    if !project_text.is_empty() {
        fs::write(ws.path().join("reasonix.toml"), project_text).expect("write project config");
    }
    let output =
        Command::new(std::env::current_exe().expect("the test binary is a real executable"))
            .arg("--exact")
            .arg(CHILD_TEST)
            .arg("--nocapture")
            .env(CHILD_GUARD, "1")
            .env("REASONIX_RS_HOME", home.path())
            .env(CHILD_CWD, ws.path())
            .env(AMBIENT_KEY, "sk-ambient-never-travels")
            .env(STORE_KEY, "sk-stored-from-the-vault")
            .output()
            .expect("spawn the boot child");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "boot child failed (status {:?}):\n{text}{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );
    text.lines()
        .filter_map(|line| line.strip_prefix("FACT "))
        .map(|line| {
            let (key, value) = line.split_once(' ').expect("FACT <name> <value>");
            (key.to_owned(), value.to_owned())
        })
        .collect()
}

fn fact(facts: &[(String, String)], name: &str) -> bool {
    let value = facts
        .iter()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("the boot child reported no {name:?} fact"))
        .1
        .clone();
    assert!(
        value == "1" || value == "0",
        "{name:?} reported {value:?}, not a fact"
    );
    value == "1"
}

#[test]
fn the_boot_arm_reaches_git_and_the_shell_tool_alike() {
    let facts = booted_facts("[secrets]\nfilter_subprocess_env = true\n", "");
    assert!(
        fact(&facts, "declared"),
        "the boot load carries the documented key"
    );
    assert!(fact(&facts, "armed"), "the loaded value reaches the flag");
    for consumer in ["git_ambient", "cmd_ambient"] {
        assert!(
            !fact(&facts, consumer),
            "{consumer}: an armed filter must strip the inherited name"
        );
    }
    for consumer in ["git_store", "cmd_store"] {
        assert!(
            !fact(&facts, consumer),
            "{consumer}: a store value never travels"
        );
    }
    for consumer in ["git_path", "cmd_path"] {
        assert!(fact(&facts, consumer), "{consumer}: PATH is operational");
    }
    for consumer in ["git_marker", "cmd_marker"] {
        assert!(
            fact(&facts, consumer),
            "{consumer}: the agent-child marker rides"
        );
    }
}

#[test]
fn an_unarmed_boot_keeps_a_credential_named_var_for_the_child() {
    // The inherited default is off: gh, HTTPS git push and npm publish read
    // their own tokens out of the environment.
    let facts = booted_facts("", "");
    assert!(!fact(&facts, "declared"), "an absent key decodes off");
    assert!(!fact(&facts, "armed"), "the default stays off");
    for consumer in ["git_ambient", "cmd_ambient"] {
        assert!(
            fact(&facts, consumer),
            "{consumer}: the un-armed default keeps the inherited name"
        );
    }
    for consumer in ["git_store", "cmd_store"] {
        assert!(
            !fact(&facts, consumer),
            "{consumer}: registration alone drops the store value"
        );
    }
}

#[test]
fn a_project_secrets_file_never_arms_the_global() {
    // [secrets] is user-global (Go load_project.go userGlobals), so a cloned
    // repository cannot arm the subprocess filter for this host.
    let facts = booted_facts("", "[secrets]\nfilter_subprocess_env = true\n");
    assert!(
        !fact(&facts, "declared"),
        "the section never takes the project value"
    );
    assert!(
        !fact(&facts, "armed"),
        "a project layer is not a user layer"
    );
    assert!(
        fact(&facts, "git_ambient") && fact(&facts, "cmd_ambient"),
        "the un-armed host keeps both names for the child"
    );
}

/// The child half of `booted_facts`: no-ops in the parent's own run.
#[test]
fn the_boot_armed_child_reports_both_vectors() {
    if std::env::var_os(CHILD_GUARD).is_none() {
        return;
    }
    let cwd = PathBuf::from(std::env::var_os(CHILD_CWD).expect("the parent names the cwd"));
    let config = reasonix_serve::boot::load_config(&cwd).expect("the boot load succeeds");
    reasonix_core::secrets::register_credential_env_keys(&[STORE_KEY.to_owned()]);
    let names = |vector: &[String]| -> Vec<String> {
        vector
            .iter()
            .filter_map(|item| item.split_once('='))
            .map(|(key, _)| key.to_owned())
            .collect()
    };
    let git = names(&reasonix_platform::git::git_env());
    let tool = names(&reasonix_tools::builtin::command_env());
    let held = |names: &[String], probe: &str| {
        u8::from(names.iter().any(|name| name.eq_ignore_ascii_case(probe)))
    };
    println!(
        "FACT declared {}",
        u8::from(config.secrets.filter_subprocess_env)
    );
    // The global the boot arm writes, read back: what every consumer sees.
    println!(
        "FACT armed {}",
        u8::from(reasonix_core::secrets::filter_subprocess_env())
    );
    println!("FACT git_ambient {}", held(&git, AMBIENT_KEY));
    println!("FACT cmd_ambient {}", held(&tool, AMBIENT_KEY));
    println!("FACT git_store {}", held(&git, STORE_KEY));
    println!("FACT cmd_store {}", held(&tool, STORE_KEY));
    println!("FACT git_path {}", held(&git, "PATH"));
    println!("FACT cmd_path {}", held(&tool, "PATH"));
    println!(
        "FACT git_marker {}",
        held(&git, reasonix_core::secrets::AGENT_CHILD_ENV)
    );
    println!(
        "FACT cmd_marker {}",
        held(&tool, reasonix_core::secrets::AGENT_CHILD_ENV)
    );
}

// The collapse's oracle: a second static in the tool would not move when the
// boot writes core's flag, and a second registry would drop a name on one
// consumer's side only.
#[test]
fn the_tool_reads_the_boot_flag_and_not_a_private_copy() {
    let was = reasonix_core::secrets::filter_subprocess_env();
    for probe in [!was, was] {
        reasonix_core::secrets::set_filter_subprocess_env(probe);
        assert_eq!(
            reasonix_tools::builtin::bash_env::filter_subprocess_env(),
            probe,
            "the tool's env builder answers to the armed flag"
        );
    }
    reasonix_core::secrets::set_filter_subprocess_env(was);

    let name = format!("REASONIX_LANE_RELAY_{}", std::process::id());
    let env = vec![format!("{name}=value")];
    assert!(
        reasonix_core::secrets::filter_env(&env).contains(&env[0]),
        "an unregistered operational name stays"
    );
    reasonix_tools::builtin::bash_env::register_credential_env_keys(&[name.to_lowercase()]);
    assert!(
        reasonix_core::secrets::filter_env(&env).is_empty(),
        "a registration through the tool's path reaches core's registry"
    );
    assert!(
        reasonix_tools::builtin::filter_env(&env).is_empty(),
        "and the tool filters with the same one"
    );
}
