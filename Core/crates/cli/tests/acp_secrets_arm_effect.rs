//! PATHS-037 at the ACP boot boundary: `reasonix acp` loads its own config and
//! must arm the same `[secrets]` globals the run one-shot and the host boot arm,
//! or an ACP session's children inherit what the user asked to keep back. The
//! probe names ride a re-executed child process — a test never mutates its own
//! environment — and the asserted vectors are the ones handed to a real spawn,
//! through `git_env` and the bash tool's `command_env`.

#![forbid(unsafe_code)]

use std::fs;
use std::path::Path;
use std::process::Command;

/// A credential-shaped name the user inherited: stripped only once armed.
const AMBIENT_KEY: &str = "REASONIX_LANE_ACP_ACCESS_TOKEN";
const CHILD_GUARD: &str = "REASONIX_LANE_ACP_CHILD";
const CHILD_TEST: &str = "the_acp_boot_child_reports_the_vectors_it_hands_a_spawn";

fn scratch(name: &str) -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target")
        .join("test-tmp");
    fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create acp-arm test temp dir")
}

/// Boots the ACP load in a child whose environment carries the probe name, and
/// returns the facts it printed about the vectors a spawn was handed.
fn booted_facts(user_text: &str) -> Vec<(String, String)> {
    let home = scratch("acp-arm-home");
    if !user_text.is_empty() {
        fs::write(home.path().join("config.toml"), user_text).expect("write user config");
    }
    let output =
        Command::new(std::env::current_exe().expect("the test binary is a real executable"))
            .arg("--exact")
            .arg(CHILD_TEST)
            .arg("--nocapture")
            .env(CHILD_GUARD, "1")
            .env("REASONIX_RS_HOME", home.path())
            .env(AMBIENT_KEY, "sk-ambient-never-travels")
            .output()
            .expect("spawn the acp boot child");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "acp boot child failed (status {:?}):\n{text}{}",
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
        .unwrap_or_else(|| panic!("the acp boot child reported no {name:?} fact"))
        .1
        .clone();
    assert!(
        value == "1" || value == "0",
        "{name:?} reported {value:?}, not a fact"
    );
    value == "1"
}

#[test]
fn the_acp_boot_arm_reaches_git_and_the_shell_tool_alike() {
    let facts =
        booted_facts("[secrets]\nfilter_subprocess_env = true\nprotect_sensitive_files = true\n");
    assert!(fact(&facts, "declared_filter"), "the boot reads the key");
    assert!(
        fact(&facts, "declared_protect"),
        "the boot reads the read-deny-list key"
    );
    assert!(
        fact(&facts, "armed"),
        "the acp boot writes the process-global filter flag"
    );
    assert!(
        fact(&facts, "protected"),
        "the acp boot writes the process-global read deny-list flag"
    );
    for consumer in ["git_ambient", "cmd_ambient"] {
        assert!(
            !fact(&facts, consumer),
            "{consumer}: an armed filter must strip the inherited name"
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
fn an_unarmed_acp_declaration_leaves_the_name_for_the_child() {
    // The default is off: gh, HTTPS git push and npm publish read their own
    // token out of the environment, so the strip is the declaration's doing.
    let facts = booted_facts("");
    assert!(
        !fact(&facts, "declared_filter"),
        "an absent key decodes off"
    );
    assert!(!fact(&facts, "armed"), "the default stays off");
    for consumer in ["git_ambient", "cmd_ambient"] {
        assert!(
            fact(&facts, consumer),
            "{consumer}: the un-armed default keeps the inherited name"
        );
    }
}

/// The child half of `booted_facts`: no-ops in the parent's own run.
#[test]
fn the_acp_boot_child_reports_the_vectors_it_hands_a_spawn() {
    if std::env::var_os(CHILD_GUARD).is_none() {
        return;
    }
    let config = reasonix_cli::acp::load_config();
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
        "FACT declared_filter {}",
        u8::from(config.secrets.filter_subprocess_env)
    );
    println!(
        "FACT declared_protect {}",
        u8::from(config.secrets.protect_sensitive_files)
    );
    println!(
        "FACT armed {}",
        u8::from(reasonix_core::secrets::filter_subprocess_env())
    );
    println!(
        "FACT protected {}",
        u8::from(reasonix_tools::builtin::protect_sensitive_files())
    );
    println!("FACT git_ambient {}", held(&git, AMBIENT_KEY));
    println!("FACT cmd_ambient {}", held(&tool, AMBIENT_KEY));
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
