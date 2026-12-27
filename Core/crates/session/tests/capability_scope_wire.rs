//! P-CAP: the session-owned capability scope projected onto the shell's wire
//! shape. The assertion is the emitted byte string, because the shell reads
//! presence and absence, not a struct.
//!
//! Oracle: Go `internal/session/control/capability_scope.go:18-34` (the tags,
//! including which names are `omitempty`) and
//! `internal/frontend/serve/capability_scope.go:43-48` (the two envelopes).

use reasonix_contract::capability::{CapabilityScope as ScopeView, CapabilityScopeList};
use reasonix_session::capability_scope::{
    WorkspaceIdentity, controller_scope, describe_scope, describe_scopes, scope_listing,
};
use std::collections::BTreeSet;

fn path_identity(root: &str) -> WorkspaceIdentity {
    WorkspaceIdentity {
        key: format!("path:{root}"),
        repo: false,
        trees: 1,
        branch: None,
        overrides: 0,
    }
}

fn keys(value: &serde_json::Value) -> BTreeSet<String> {
    value
        .as_object()
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default()
}

const MIRROR_NAMES: [&str; 9] = [
    "root",
    "name",
    "label",
    "key",
    "repo",
    "trees",
    "branch",
    "overrides",
    "current",
];

/// The mirror declares nine names. A projection that cannot fill them from
/// reachable state is a subset claim, and the pane cannot tell a name the kernel
/// omitted from one it never had.
#[test]
fn reachable_state_projects_every_declared_name() {
    let repo = "/base/work/api/frontend";
    let other = "/base/side/shop/frontend";
    let known = vec![repo.to_string(), other.to_string()];
    let scopes = describe_scopes(&known, repo, |root| WorkspaceIdentity {
        key: if root == repo {
            "repo:aaa".to_string()
        } else {
            "repo:bbb".to_string()
        },
        repo: true,
        trees: 3,
        branch: Some("main".to_string()),
        overrides: 2,
    });
    let running = scopes.iter().find(|s| s.current).expect("running scope");
    assert_eq!(
        keys(&serde_json::to_value(running.view()).unwrap()),
        MIRROR_NAMES
            .iter()
            .map(|s| (*s).to_string())
            .collect::<BTreeSet<String>>()
    );
}

/// A plain folder has one working tree, and Go prints a non-zero `trees`.
#[test]
fn a_plain_folder_projects_the_names_the_pane_needs() {
    let scope = describe_scope("/work/proj", path_identity("/work/proj"));
    assert_eq!(
        serde_json::to_string(&scope.view()).unwrap(),
        "{\"root\":\"/work/proj\",\"name\":\"proj\",\"key\":\"path:/work/proj\",\"repo\":false,\"trees\":1,\"overrides\":0}"
    );
}

/// Go's `trees,omitempty`: a count of zero is "nothing was read", and printing
/// `0` would tell the shell a repository has no working trees.
#[test]
fn a_zero_tree_count_stays_off_the_wire() {
    let scope = describe_scope(
        "/work/proj",
        WorkspaceIdentity {
            trees: 0,
            ..path_identity("/work/proj")
        },
    );
    assert_eq!(
        serde_json::to_string(&scope.view()).unwrap(),
        "{\"root\":\"/work/proj\",\"name\":\"proj\",\"key\":\"path:/work/proj\",\"repo\":false,\"overrides\":0}"
    );
}

/// Go's `current,omitempty`: only the running project says so, and an ordinary
/// listing has no `current` name in it at all.
#[test]
fn only_the_running_project_says_so() {
    let known = vec!["/work/a".to_string()];
    let scopes = describe_scopes(&known, "/work/proj", path_identity);
    let rendered: Vec<String> = scopes
        .iter()
        .map(|s| serde_json::to_string(&s.view()).unwrap())
        .collect();
    assert!(
        rendered[0].contains("\"current\":true"),
        "the running project is first: {rendered:?}"
    );
    assert!(
        !rendered[1].contains("current"),
        "a folder the session is not pointed at stays silent: {rendered:?}"
    );
}

/// An unreadable branch is absent rather than empty: the mirror types `branch?`,
/// and an empty string renders as a blank label.
#[test]
fn an_unreadable_branch_is_absent_not_empty() {
    let scope = describe_scope(
        "/repo",
        WorkspaceIdentity {
            key: "repo:abc123".to_string(),
            repo: true,
            trees: 2,
            branch: Some(String::new()),
            overrides: 0,
        },
    );
    let value = serde_json::to_value(scope.view()).unwrap();
    assert!(value.get("branch").is_none(), "{value}");
    assert_eq!(value["repo"], true);
    assert_eq!(value["trees"], 2);
}

/// `label` is the collision marker; a unique name pays nothing for it.
#[test]
fn a_label_rides_only_when_names_collide() {
    let known = vec![
        "/base/work/api/frontend".to_string(),
        "/base/side/shop/frontend".to_string(),
        "/base/solo".to_string(),
    ];
    let scopes = describe_scopes(&known, "", path_identity);
    let json_of = |root: &str| -> serde_json::Value {
        let scope = scopes.iter().find(|s| s.root == root).expect(root);
        serde_json::to_value(scope.view()).unwrap()
    };
    assert_eq!(
        json_of("/base/work/api/frontend")["label"],
        "api/frontend",
        "a collided name pays the shortest separating tail"
    );
    assert!(
        json_of("/base/solo").get("label").is_none(),
        "unique name, no label"
    );
}

/// The `?all` arm of the Go handler answers `{"scopes": [...]}`, which is the
/// only shape `capabilityScopes()` reads.
#[test]
fn the_listing_projects_the_envelope_the_shell_reads() {
    let scopes = describe_scopes(&[], "/work/proj", path_identity);
    let listing: CapabilityScopeList = scope_listing(&scopes);
    assert_eq!(listing.scopes.len(), 1);
    assert_eq!(
        serde_json::to_string(&listing).unwrap(),
        "{\"scopes\":[{\"root\":\"/work/proj\",\"name\":\"proj\",\"key\":\"path:/work/proj\",\"repo\":false,\"trees\":1,\"overrides\":0,\"current\":true}]}"
    );
}

/// The projection is a read of the canonical value: repeatable, and it writes
/// nothing back into the scope the session owns.
#[test]
fn the_projection_does_not_write_back_into_the_canonical_scope() {
    let scope = controller_scope("/work/proj", path_identity);
    let before = scope.clone();
    let first: ScopeView = scope.view();
    let second: ScopeView = scope.view();
    assert_eq!(first, second);
    assert_eq!(scope, before);
    assert_eq!(first.current, Some(true));
}
