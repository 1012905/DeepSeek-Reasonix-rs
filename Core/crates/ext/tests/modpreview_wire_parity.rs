//! The five modpreview wire types, held to the shell's hand-written mirror in
//! `GUI/desktop-tauri/src/port/plugin.ts` (`ModPreview`, `ModPreviewEvent`,
//! `ModPreviewCall`, `ModPreviewImport`, `ModPreviewFinding`).
//!
//! The two sides are compiled by different toolchains and meet only over JSON, so
//! nothing but this test notices a rename. Prose is not parity: the names and the
//! presence rules are, which is why an optional name is checked both when it is
//! carried and when it is not.

use std::collections::BTreeSet;

use reasonix_ext::modpreview::{Call, Event, Finding, Import, Preview};
use serde_json::Value;

fn keys(value: &Value) -> BTreeSet<String> {
    value
        .as_object()
        .expect("an answer object")
        .keys()
        .cloned()
        .collect()
}

fn expect_keys(value: &Value, wanted: &[&str]) {
    let want: BTreeSet<String> = wanted.iter().map(|name| (*name).to_owned()).collect();
    assert_eq!(keys(value), want, "unexpected field set in {value}");
}

#[test]
fn modpreview_event_json_names_the_mirror_field_set() {
    let named = serde_json::to_value(Event {
        name: "tool.call".to_owned(),
        dynamic: false,
    })
    .expect("encode");
    expect_keys(&named, &["name"]);
    let computed = serde_json::to_value(Event {
        name: String::new(),
        dynamic: true,
    })
    .expect("encode");
    expect_keys(&computed, &["name", "dynamic"]);
}

#[test]
fn modpreview_call_json_names_the_mirror_field_set() {
    let bare = serde_json::to_value(Call {
        namespace: "ui".to_owned(),
        method: String::new(),
        dynamic: false,
    })
    .expect("encode");
    expect_keys(&bare, &["namespace"]);
    let named = serde_json::to_value(Call {
        namespace: "fs".to_owned(),
        method: "read".to_owned(),
        dynamic: false,
    })
    .expect("encode");
    expect_keys(&named, &["namespace", "method"]);
    let computed = serde_json::to_value(Call {
        namespace: "fs".to_owned(),
        method: String::new(),
        dynamic: true,
    })
    .expect("encode");
    expect_keys(&computed, &["namespace", "dynamic"]);
}

#[test]
fn modpreview_import_json_names_the_mirror_field_set() {
    let read = serde_json::to_value(Import {
        spec: "./helper.js".to_owned(),
        kind: "static".to_owned(),
    })
    .expect("encode");
    expect_keys(&read, &["spec", "kind"]);
    let unread = serde_json::to_value(Import {
        spec: "(computed)".to_owned(),
        kind: "dynamic".to_owned(),
    })
    .expect("encode");
    expect_keys(&unread, &["spec", "kind"]);
}

#[test]
fn modpreview_finding_json_names_the_mirror_field_set() {
    let found = serde_json::to_value(Finding {
        kind: "computed_member".to_owned(),
    })
    .expect("encode");
    expect_keys(&found, &["kind"]);
}

#[test]
fn modpreview_preview_json_names_the_mirror_field_set() {
    let listed = Preview {
        plugin: "demo".to_owned(),
        module: "hooks/register.js".to_owned(),
        sha256: "0".repeat(64),
        listed: true,
        events: vec![Event {
            name: "tool.call".to_owned(),
            dynamic: false,
        }],
        api: vec![Call {
            namespace: "fs".to_owned(),
            method: "read".to_owned(),
            dynamic: false,
        }],
        imports: vec![Import {
            spec: "./helper.js".to_owned(),
            kind: "static".to_owned(),
        }],
        findings: vec![Finding {
            kind: "api_escapes".to_owned(),
        }],
        session: vec!["messages".to_owned()],
        unserved: vec!["telemetry.log".to_owned()],
        ..Preview::default()
    };
    let read = serde_json::to_value(&listed).expect("encode");
    expect_keys(
        &read,
        &[
            "plugin", "module", "sha256", "listed", "events", "api", "imports", "findings",
            "session", "unserved",
        ],
    );
    let refused = Preview::not_listed("demo", "hooks/register.ts", "typescript");
    let unread = serde_json::to_value(&refused).expect("encode");
    expect_keys(
        &unread,
        &[
            "plugin", "module", "sha256", "listed", "reason", "events", "api", "imports",
            "findings", "session", "unserved",
        ],
    );
    for list in [
        "events", "api", "imports", "findings", "session", "unserved",
    ] {
        assert!(
            unread[list].is_array(),
            "{list} must be present and empty, never absent"
        );
    }
}
