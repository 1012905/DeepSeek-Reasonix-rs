use std::path::Path;

use reasonix_state::memory::{FactType, Store};
use reasonix_tools::builtin::memory::{MemorySaveRequest, MemoryStore};
use serde_json::json;

use crate::memory::{FilesystemMemoryStore, MemorySuggestionError};

fn runtime(root: &Path) -> FilesystemMemoryStore {
    FilesystemMemoryStore::new(Store::new(root.join("memory")))
}

fn request(name: &str, description: &str, body: &str) -> MemorySaveRequest {
    MemorySaveRequest {
        name: name.to_owned(),
        description: description.to_owned(),
        fact_type: "project".to_owned(),
        body: body.to_owned(),
        ..MemorySaveRequest::default()
    }
}

#[test]
fn claims_are_counted_consumed_revoked_and_cleared() {
    let tmp = crate::test_support::tempdir();
    let store = runtime(tmp.path());
    let args = json!({"description":"d","body":"b"});

    store.authorize_auto_memory_write(&args);
    store.authorize_auto_memory_write(&args);
    assert!(store.claim_auto_memory_write(&args));
    assert!(store.claim_auto_memory_write(&args));
    assert!(!store.claim_auto_memory_write(&args));

    store.authorize_auto_memory_write(&args);
    store.revoke_auto_memory_write(&args);
    assert!(!store.claim_auto_memory_write(&args));

    store.authorize_auto_memory_write(&args);
    store.clear_auto_memory_writes();
    assert!(!store.claim_auto_memory_write(&args));
}

#[test]
fn suggestions_hold_normalized_facts_oldest_first_and_restore_after_save_failure() {
    let tmp = crate::test_support::tempdir();
    let store = runtime(tmp.path());
    let first = MemorySaveRequest {
        title: "Response Style".to_owned(),
        description: "Prefers concise answers".to_owned(),
        fact_type: " USER ".to_owned(),
        activation: " PINNED ".to_owned(),
        volatility: " Stable ".to_owned(),
        subject_key: " PROJECT.Response_Style ".to_owned(),
        galaxy: " release   process ".to_owned(),
        importance: 9,
        body: "Keep answers concise.".to_owned(),
        ..MemorySaveRequest::default()
    };
    let second = request("second", "Second fact", "Second body");

    assert_eq!(store.suggest_memory(first), Some("s1".to_owned()));
    assert_eq!(store.suggest_memory(second), Some("s2".to_owned()));
    let held = store.memory_suggestions();
    assert_eq!(held.len(), 2);
    assert_eq!(held[0].id, "s1");
    assert_eq!(held[1].id, "s2");
    assert_eq!(held[0].memory.name, "response-style");
    assert_eq!(held[0].memory.fact_type, FactType::User);
    assert_eq!(held[0].memory.scope, None);
    assert_eq!(held[0].memory.activation.unwrap().as_str(), "pinned");
    assert_eq!(held[0].memory.volatility.unwrap().as_str(), "stable");
    assert_eq!(held[0].memory.subject_key, "project.response_style");
    assert_eq!(held[0].memory.galaxy, "release process");
    assert_eq!(held[0].memory.importance, 0);

    let mut invalid = held[0].memory.clone();
    invalid.name = "!!!".to_owned();
    assert!(matches!(
        store.accept_memory_suggestion("s1", Some(invalid)),
        Err(MemorySuggestionError::Store(_))
    ));
    let restored = store.memory_suggestions();
    assert_eq!(
        restored
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["s1", "s2"]
    );

    let mut edited = held[0].memory.clone();
    edited.name.clear();
    edited.body = "Edited body.".into();
    let path = store
        .accept_memory_suggestion("s1", Some(edited))
        .expect("accept edited suggestion");
    assert!(path.exists());
    let saved = store
        .state_store()
        .list_all()
        .unwrap()
        .into_iter()
        .find(|memory| memory.name == "response-style")
        .unwrap();
    assert_eq!(saved.name, "response-style");
    assert_eq!(saved.body.as_ref(), b"Edited body.");
    assert!(saved.reviewed_at.is_some());
    assert_eq!(store.memory_suggestions().len(), 1);
    assert_eq!(
        store.drain_pending_notes(),
        ["Saved memory \"response-style\": Prefers concise answers\nEdited body."]
    );

    store.dismiss_memory_suggestion("s2").unwrap();
    assert!(matches!(
        store.dismiss_memory_suggestion("s2"),
        Err(MemorySuggestionError::NotFound(_))
    ));
}

#[test]
fn low_risk_remember_holds_without_a_claim_and_updates_stay_gated() {
    let tmp = crate::test_support::tempdir();
    let store = runtime(tmp.path());
    let new_args = json!({
        "name":"low-risk",
        "description":"A low-risk project fact",
        "body":"The project uses tabs.",
        "type":"project"
    });

    assert!(store.allow_low_risk_remember(&new_args));
    assert!(!store.claim_auto_memory_write(&new_args));

    let update_args = json!({
        "id":"existing",
        "description":"Changed fact",
        "body":"Changed body",
        "type":"project"
    });
    assert!(!store.allow_low_risk_remember(&update_args));
    assert!(!store.claim_auto_memory_write(&update_args));

    store.set_ask_before_remember(false);
    assert!(store.allow_low_risk_remember(&new_args));
    assert!(store.claim_auto_memory_write(&new_args));
    assert!(!store.claim_auto_memory_write(&new_args));

    let oversized = json!({
        "name":"oversized",
        "description":"Too large",
        "body":"x".repeat(6001),
        "type":"project"
    });
    assert!(!store.allow_low_risk_remember(&oversized));
}

#[test]
fn queue_delivers_typed_facts_and_drops_them_after_archive() {
    let tmp = crate::test_support::tempdir();
    let store = runtime(tmp.path());
    let saved = store
        .save(request("queued", "Queued fact", "Queued body"))
        .unwrap();

    store.queue_memory("prose is not a fact", std::slice::from_ref(&saved.memory));
    let delivered = store.delivered_facts();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].id, saved.memory.id);
    assert_eq!(delivered[0].body.as_bytes(), b"Queued body");

    store.archive(&saved.reference).unwrap();
    store.queue_memory("Forgot memory queued", &[]);
    assert!(store.delivered_facts().is_empty());
}

#[test]
fn memory_timestamps_use_go_rfc3339_nano_precision() {
    use chrono::{TimeZone, Utc};

    let cases = [
        (0, "2026-01-02T03:04:05Z"),
        (1_000_000, "2026-01-02T03:04:05.001Z"),
        (1_001_000, "2026-01-02T03:04:05.001001Z"),
        (1_001_001, "2026-01-02T03:04:05.001001001Z"),
    ];
    for (nanos, expected) in cases {
        let time = Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap();
        let time = time + chrono::Duration::nanoseconds(nanos);
        assert_eq!(
            crate::memory::memory_time(Some(time)).as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn suggestions_disabled_in_auto_mode_do_not_hold_or_write() {
    let tmp = crate::test_support::tempdir();
    let store = runtime(tmp.path());
    store.set_ask_before_remember(false);

    assert_eq!(
        store.suggest_memory(request("direct", "Direct", "Body")),
        None
    );
    assert!(store.memory_suggestions().is_empty());
    assert!(store.state_store().list_all().unwrap().is_empty());
}
