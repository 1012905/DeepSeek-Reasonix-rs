//! The session registry and its transcript lease (ACP-010).

use reasonix_acp::errors::RpcErrorCode;
use reasonix_acp::lifecycle::{LifecycleEvent, SessionState};
use reasonix_acp::session_registry::SessionRegistry;

#[test]
fn a_transcript_is_held_by_one_session_at_a_time() {
    let mut registry = SessionRegistry::new();
    registry.open("s1", "/t/a.jsonl").unwrap();
    registry.open("s2", "/t/b.jsonl").unwrap();
    registry
        .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
        .unwrap();

    let err = registry
        .acquire_lease("session/load", "s2", "/t/a.jsonl", "window-2")
        .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::SessionLeaseHeld);
    assert_eq!(err.code.code(), -32022);
    assert_eq!(err.data.as_ref().unwrap()["code"], "busy.session_in_use");
    assert!(err.message.contains("window-1"));
    assert_eq!(registry.lease_holder("/t/a.jsonl"), Some("window-1"));
}

#[test]
fn the_same_session_may_hold_its_own_transcript() {
    let mut registry = SessionRegistry::new();
    registry.open("s1", "/t/a.jsonl").unwrap();
    registry
        .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
        .unwrap();
    registry
        .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
        .unwrap();
}

#[test]
fn releasing_a_lease_frees_the_transcript() {
    let mut registry = SessionRegistry::new();
    registry.open("s1", "/t/a.jsonl").unwrap();
    registry.open("s2", "/t/b.jsonl").unwrap();
    registry
        .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
        .unwrap();
    registry.release_lease("s1");
    assert_eq!(registry.lease_holder("/t/a.jsonl"), None);
    registry
        .acquire_lease("session/load", "s2", "/t/a.jsonl", "window-2")
        .unwrap();
}

#[test]
fn closing_a_session_releases_its_lease_and_advances_its_state() {
    let mut registry = SessionRegistry::new();
    registry.open("s1", "/t/a.jsonl").unwrap();
    registry
        .acquire_lease("session/load", "s1", "/t/a.jsonl", "window-1")
        .unwrap();
    registry.apply("s1", LifecycleEvent::Open).unwrap();
    assert_eq!(registry.state("s1"), Some(SessionState::Active));
    registry.apply("s1", LifecycleEvent::Close).unwrap();
    assert_eq!(registry.state("s1"), Some(SessionState::Closed));
    assert_eq!(registry.lease_holder("/t/a.jsonl"), None);
}

#[test]
fn a_duplicate_session_id_is_refused() {
    let mut registry = SessionRegistry::new();
    registry.open("s1", "/t/a.jsonl").unwrap();
    let err = registry.open("s1", "/t/b.jsonl").unwrap_err();
    assert_eq!(err.message, "session/new: session s1 already exists");
}

#[test]
fn an_unknown_session_cannot_be_closed() {
    let mut registry = SessionRegistry::new();
    let err = registry.apply("s9", LifecycleEvent::Close).unwrap_err();
    assert_eq!(err.message, "session/close: unknown session s9");
}
