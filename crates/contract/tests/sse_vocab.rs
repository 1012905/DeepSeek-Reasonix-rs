//! Parity between the Rust event vocabularies and the `vocab` section of
//! `eventwire_manifest.json`, which `go run ./tools/wiremanifest` reads off
//! the kernel's own constant declarations. Both directions, as for the wire
//! types: a value the kernel emits and Rust has not ported is a frontend that
//! renders nothing, and a value Rust carries that the kernel no longer emits
//! is a branch no request can ever take.

use std::collections::HashSet;

use reasonix_contract::eventwire;
use reasonix_contract::eventwire::vocab;

fn manifest() -> &'static serde_json::Value {
    use std::sync::OnceLock;
    static M: OnceLock<serde_json::Value> = OnceLock::new();
    M.get_or_init(|| serde_json::from_str(eventwire::MANIFEST).expect("manifest parses as JSON"))
}

fn check(name: &str, rust: &[&str]) {
    let entries = manifest()["vocab"][name]
        .as_array()
        .unwrap_or_else(|| panic!("manifest carries no vocabulary {name}"));
    let go: HashSet<&str> = entries
        .iter()
        .map(|v| v.as_str().expect("vocabulary values are strings"))
        .collect();
    let held: HashSet<&str> = rust.iter().copied().collect();
    assert_eq!(
        held.len(),
        rust.len(),
        "{name}: a Rust constant repeats a wire value"
    );
    assert_eq!(
        go, held,
        "{name}: the ported vocabulary and the kernel's do not agree"
    );
}

#[test]
fn turn_phases_match_the_kernel() {
    check("turn_phase", vocab::turn_phase::ALL);
}

#[test]
fn stream_attempt_actions_and_reasons_match_the_kernel() {
    check("stream_attempt_action", vocab::stream_attempt::ALL);
    check("stream_attempt_reason", vocab::stream_attempt::reason::ALL);
}

#[test]
fn retry_scopes_match_the_kernel() {
    check("retry_scope", vocab::retry_scope::ALL);
}

#[test]
fn notice_levels_match_the_rendered_wire() {
    check("notice_level", vocab::level::ALL);
}

#[test]
fn notice_audiences_match_the_rendered_wire() {
    check("notice_audience", vocab::audience::ALL);
}

#[test]
fn tool_issuers_match_the_kernel() {
    check("tool_issuer", vocab::issuer::ALL);
}

#[test]
fn subagent_channels_match_the_kernel() {
    check("subagent_channel", vocab::subagent_channel::ALL);
    check(
        "subagent_prefix",
        std::slice::from_ref(&vocab::subagent_channel::PREFIX),
    );
    assert!(
        vocab::subagent_channel::ALL
            .iter()
            .all(|c| c.starts_with(vocab::subagent_channel::PREFIX)),
        "every reserved channel is the prefix plus one suffix"
    );
}
