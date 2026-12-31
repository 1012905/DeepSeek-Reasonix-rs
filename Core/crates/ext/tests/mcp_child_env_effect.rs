//! PATHS-023 at the MCP stdio launcher boundary: a server the user installed is
//! a third-party process, so a registered credential name must not reach it even
//! with the opt-in `[secrets]` pattern filtering off. The ambient names ride a
//! re-executed child process — a test never mutates its own environment — and
//! that child launches through the real `StdioTransport`, whose peer reports the
//! environment the launch actually handed it.

use std::process::Command;
use std::time::Duration;

use serde_json::json;

use reasonix_ext::mcp::stdio::{AGENT_CHILD_ENV, StdioOptions, StdioTransport};
use support::{ENV_MODES, ENV_PROTOCOL, helper_args, helper_exe};

mod support;

/// A declared credential slot: not credential-*shaped*, so with the pattern half
/// off only the registry can take it out of a child.
const CREDENTIAL_SLOT: &str = "REASONIX_TEST_CREDENTIAL_SLOT";
/// An operational name no layer declares, which must still travel.
const OPERATIONAL_NAME: &str = "REASONIX_TEST_KEEP_OPERATIONAL";
const CHILD_GUARD: &str = "REASONIX_EXT_MCP_CHILD_PROBE";
const PROBE_TEST: &str = "the_stdio_launcher_probe_reports_the_child_environment";

/// Runs the launcher in a child whose environment carries the probe names, and
/// returns the facts it printed about the environment its own child reported.
fn probe_facts() -> Vec<(String, String)> {
    let output =
        Command::new(std::env::current_exe().expect("the test binary is a real executable"))
            .arg("--exact")
            .arg(PROBE_TEST)
            .arg("--nocapture")
            .env(CHILD_GUARD, "1")
            .env(CREDENTIAL_SLOT, "sk-registered-never-travels")
            .env(OPERATIONAL_NAME, "operational-value")
            .output()
            .expect("spawn the launcher probe child");
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "probe child failed (status {:?}):\n{text}{}",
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
        .unwrap_or_else(|| panic!("the probe child reported no {name:?} fact"))
        .1
        .clone();
    assert!(value == "1" || value == "0", "{name:?} reported {value:?}");
    value == "1"
}

#[test]
fn an_mcp_stdio_child_never_inherits_a_registered_credential_name() {
    let facts = probe_facts();
    assert!(
        fact(&facts, "registered"),
        "the probe armed the name registry before it launched"
    );
    assert!(
        !fact(&facts, "filter_on"),
        "the opt-in pattern half stays off, so only the registry can strip"
    );
    assert!(
        !fact(&facts, "slot"),
        "a registered credential name must not reach an installed MCP server"
    );
    for carrier in ["operational", "path"] {
        assert!(
            fact(&facts, carrier),
            "{carrier}: operational state travels"
        );
    }
    assert!(
        fact(&facts, "marker"),
        "the agent-child marker rides the filtered base"
    );
}

/// The child half of `probe_facts`: launches the peer through the production
/// stdio launcher and prints what that process reported of its own environment.
#[test]
fn the_stdio_launcher_probe_reports_the_child_environment() {
    if std::env::var_os(CHILD_GUARD).is_none() {
        return;
    }
    reasonix_core::secrets::register_credential_env_keys(&[CREDENTIAL_SLOT.to_owned()]);
    let root = tempfile::tempdir().expect("temp workspace");
    let transport = StdioTransport::spawn(StdioOptions {
        name: "mcp-peer".into(),
        command: helper_exe().display().to_string(),
        args: helper_args(),
        env: vec![
            (ENV_PROTOCOL.to_string(), "mcp".to_string()),
            (ENV_MODES.to_string(), "legacy_only".to_string()),
        ],
        dir: String::new(),
        workspace_root: root.path().display().to_string(),
        require_launch_approval: false,
        default_call_timeout: Duration::from_secs(10),
    })
    .expect("spawn the peer through the real launcher");
    transport.connect().expect("handshake");
    let inspect = transport
        .call_result(
            "tools/call",
            Some(&json!({"name": "inspect_env", "arguments": {}})),
        )
        .expect("inspect_env reply");
    let reported = inspect["structuredContent"]["env"]
        .as_object()
        .expect("env object");
    let child_env: Vec<(String, String)> = reported
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_owned()))
        .collect();
    let held = |name: &str, want: Option<&str>| {
        u8::from(child_env.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case(name) && want.is_none_or(|want| value == want)
        }))
    };
    println!(
        "FACT filter_on {}",
        u8::from(reasonix_core::secrets::filter_subprocess_env())
    );
    println!(
        "FACT registered {}",
        u8::from(reasonix_core::secrets::registered_credential_env_key(
            CREDENTIAL_SLOT
        ))
    );
    println!("FACT slot {}", held(CREDENTIAL_SLOT, None));
    println!("FACT operational {}", held(OPERATIONAL_NAME, None));
    println!("FACT path {}", held("PATH", None));
    println!("FACT marker {}", held(AGENT_CHILD_ENV, Some("1")));
    transport.close();
    support::wait_until("peer process exits", Duration::from_secs(5), || {
        transport.has_exited()
    });
}

/// The harness serves the peer protocol from one named test per test binary.
#[test]
fn helper_peer() {
    let _ = support::run_peer_from_env();
}
