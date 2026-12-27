//! The capability-scope wire names, held against the desktop mirror and the
//! Go encoder that the shell was written against.

use reasonix_contract::capability::{CapabilityScope, CapabilityScopeList};
use std::collections::BTreeSet;

fn keys(value: &serde_json::Value) -> BTreeSet<String> {
    value
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}

/// `GUI/desktop-tauri/src/port/mcp.ts:75-87` is the whole read side: a name the
/// kernel sends that the mirror lacks is a field nobody consumes, and one it
/// declares that the kernel never sends is a pane that shows nothing.
#[test]
fn a_full_scope_sends_exactly_the_names_the_mirror_declares() {
    let scope = CapabilityScope {
        root: "/repo/wt".to_owned(),
        name: "wt".to_owned(),
        label: Some("api/wt".to_owned()),
        key: "repo:abc123".to_owned(),
        repo: true,
        trees: Some(3),
        branch: Some("main".to_owned()),
        overrides: 2,
        current: Some(true),
    };
    let value = serde_json::to_value(&scope).unwrap();
    assert_eq!(
        keys(&value),
        [
            "root",
            "name",
            "label",
            "key",
            "repo",
            "trees",
            "branch",
            "overrides",
            "current",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect::<BTreeSet<String>>()
    );
}

/// Go writes the required names in declaration order and drops each `omitempty`
/// one at its zero value, so a minimal scope is five names and nothing else.
#[test]
fn a_minimal_scope_keeps_the_five_always_present_names_in_order() {
    let scope = CapabilityScope {
        root: "/work/proj".to_owned(),
        name: "proj".to_owned(),
        key: "path:/work/proj".to_owned(),
        repo: false,
        overrides: 0,
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_string(&scope).unwrap(),
        "{\"root\":\"/work/proj\",\"name\":\"proj\",\"key\":\"path:/work/proj\",\"repo\":false,\"overrides\":0}"
    );
}

/// The ACP surface decodes what its own client echoes back, so an absent
/// optional must read as absent rather than as a missing-field error.
#[test]
fn an_absent_optional_reads_back_as_absent_and_writes_the_same_bytes() {
    let text = "{\"root\":\"/work/proj\",\"name\":\"proj\",\"key\":\"path:/work/proj\",\"repo\":false,\"overrides\":0}";
    let scope: CapabilityScope = serde_json::from_str(text).unwrap();
    assert_eq!(scope.label, None);
    assert_eq!(scope.trees, None);
    assert_eq!(scope.branch, None);
    assert_eq!(scope.current, None);
    assert_eq!(serde_json::to_string(&scope).unwrap(), text);
}

/// `GET /capability-scope?all` answers the envelope `sse_mcp.ts:17` reads.
#[test]
fn the_listing_envelope_names_the_field_the_shell_reads() {
    let listing = CapabilityScopeList {
        scopes: vec![CapabilityScope {
            root: "/work/proj".to_owned(),
            name: "proj".to_owned(),
            key: "path:/work/proj".to_owned(),
            repo: false,
            overrides: 0,
            current: Some(true),
            ..Default::default()
        }],
    };
    let value = serde_json::to_value(&listing).unwrap();
    assert_eq!(
        keys(&value),
        ["scopes"]
            .iter()
            .map(|s| (*s).to_string())
            .collect::<BTreeSet<String>>()
    );
    assert_eq!(
        value["scopes"].as_array().unwrap().len(),
        1,
        "the envelope carries the listing, not a bare array"
    );
}
