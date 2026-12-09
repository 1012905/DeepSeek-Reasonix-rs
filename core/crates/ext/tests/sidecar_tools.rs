//! Extension tool calls over a real process boundary (contract §7).
//!
//! The peer is this test binary re-executed through the shared support
//! harness, so the call runs against the same NDJSON transport a sidecar uses.

mod support;

use std::time::Duration;

use reasonix_ext::error::ErrorReason;
use reasonix_ext::sidecar::{ClientError, ClientOptions, Manager};
use serde_json::json;

#[test]
fn helper_peer() {
    let _ = support::run_peer_from_env();
}

fn started(modes: &[&str]) -> (support::Home, Manager) {
    let home = support::Home::new();
    let init = support::init_result("alpha", "");
    home.install("alpha", &init, modes);
    let outcome = Manager::start_packages(
        home.path(),
        support::session(&home),
        &ClientOptions::default(),
    )
    .expect("the enabled helper runtime starts");
    (home, outcome.manager)
}

#[test]
fn tool_calls_round_trip_through_the_sidecar() {
    let (_home, mut manager) = started(&[]);
    let client = manager.client("alpha").expect("alpha client");
    let result = client
        .call_tool("lookup", &json!({"q": "rust"}), Duration::from_secs(5))
        .expect("the call answers");
    assert!(!result.failed());
    assert!(result.content.starts_with("lookup:"), "{}", result.content);
    manager.close();
}

#[test]
fn tool_reported_failures_are_results_not_protocol_errors() {
    let (_home, mut manager) = started(&[]);
    let client = manager.client("alpha").expect("alpha client");
    let result = client
        .call_tool("fail", &json!({}), Duration::from_secs(5))
        .expect("a self-reported failure is still an answer");
    assert!(result.failed());
    assert_eq!(result.content, "the tool refused");
    manager.close();
}

#[test]
fn malformed_tool_results_are_protocol_errors() {
    let (_home, mut manager) = started(&["tool_malformed"]);
    let client = manager.client("alpha").expect("alpha client");
    let err = client
        .call_tool("lookup", &json!({}), Duration::from_secs(5))
        .expect_err("a malformed result is not a tool verdict");
    assert_eq!(err.reason(), Some(ErrorReason::ProtocolError), "{err:?}");
    assert!(matches!(err, ClientError::Protocol { .. }), "{err:?}");
    manager.close();
}
