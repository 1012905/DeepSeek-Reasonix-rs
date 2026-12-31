//! The store's contract: a declaration becomes a proxy row with its cached
//! catalog, and the verbs whose machine is absent say so instead of guessing.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use reasonix_ext::mcp::cache::{
    CachedSchema, CachedTool, load_cached_schema_for_spec, save_cached_schema, schema_cache_key,
};
use reasonix_ext::mcp::oauth::{ConsentAnswer, ConsentRefusal, OAuthError, SignInConsentGate};
use reasonix_serve::boot::reasonix_config::capability_activation::{
    ActivationScope, ActivationStore,
};
use reasonix_serve::boot::reasonix_config::plugin::{PluginEntry, PluginSource};
use reasonix_serve::mcp_routes::{McpRuntime, McpRuntimeError, spec_from_entry};
use serde_json::json;

use super::signin_error;
use crate::mcp_host::McpHostAssembly;
use crate::mcp_runtime::McpRuntimeStore;

static NEXT: AtomicU64 = AtomicU64::new(1);

fn temp_tree(name: &str) -> (PathBuf, PathBuf) {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "reasonix-mcp-runtime-{name}-{}-{id}",
        std::process::id()
    ));
    let workspace = root.join("workspace");
    // `tool_pins_path` walks two parents up from the state directory to find
    // the home; mirror `<home>/.reasonix/state` so each test gets its own pins.
    let state = root.join("home").join(".reasonix").join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&workspace).unwrap();
    (state, workspace)
}

/// The home root the state directory mirrors (`<home>/.reasonix/state`), so an
/// activation record written in a test stays out of every other one.
fn home_of(state: &std::path::Path) -> PathBuf {
    state
        .parent()
        .and_then(|parent| parent.parent())
        .expect("state mirrors its home")
        .to_path_buf()
}

fn user_entry() -> PluginEntry {
    let mut entry = PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    };
    entry.auto_start = Some(true);
    entry
}

fn cache_one_tool(state: &std::path::Path, root: &std::path::Path, entry: &PluginEntry) {
    let spec = spec_from_entry(entry, root, state);
    let schema = CachedSchema {
        version: 0,
        cache_key: schema_cache_key(&spec),
        capabilities: Default::default(),
        instructions: String::new(),
        tools: vec![CachedTool {
            name: "ping".to_owned(),
            description: "Ping the demo server.".to_owned(),
            schema: json!({"type": "object", "properties": {}}),
            output_schema: serde_json::Value::Null,
            read_only: true,
            destructive: false,
        }],
        last_validated: None,
    };
    save_cached_schema(state, &entry.name, schema).unwrap();
    assert!(load_cached_schema_for_spec(state, &spec).is_some());
}

#[test]
fn activation_publishes_the_cached_catalog_without_claiming_ready() {
    let (state, root) = temp_tree("cached");
    let host = Arc::new(McpHostAssembly::new());
    let store = McpRuntimeStore::new(host.clone(), state.clone());
    let entry = user_entry();
    cache_one_tool(&state, &root, &entry);

    let live = store.activate(&entry, true, &root).expect("activation");
    assert_eq!(live.state, "configured");
    assert_eq!(live.tools, Some(1));
    assert!(live.remembered);
    assert!(host.host().proxy("demo").is_some());

    let row = store.live("demo").expect("a runtime row");
    assert_eq!(row.state, "configured");
    assert_eq!(row.tools, Some(1));

    assert!(store.disconnect("demo"));
    // The stable proxy row outlives the connection; the client behind it does not.
    assert!(host.host().lookup_client("demo").is_none());
    assert!(host.host().proxy("demo").is_some());
    assert!(store.live("demo").is_none());
    assert!(!store.disconnect("demo"));
    assert!(!store.disconnect("demo"));
}

#[test]
fn a_fresh_install_registers_the_proxy_but_reports_zero_tools() {
    let (state, root) = temp_tree("fresh");
    let host = Arc::new(McpHostAssembly::new());
    let store = McpRuntimeStore::new(host.clone(), state);
    let entry = user_entry();

    let live = store.activate(&entry, true, &root).expect("activation");
    assert_eq!(live.state, "configured");
    assert_eq!(live.tools, Some(0));
    assert!(!live.remembered);
    assert!(host.host().proxy("demo").is_some());
}

#[test]
fn disabled_declarations_are_not_published() {
    let (state, root) = temp_tree("disabled");
    let host = Arc::new(McpHostAssembly::new());
    let store = McpRuntimeStore::with_activation(
        host.clone(),
        state.clone(),
        ActivationStore::new(&home_of(&state)),
    );
    let mut entry = user_entry();
    entry.auto_start = Some(false);

    let live = store.activate(&entry, false, &root).expect("activation");
    assert_eq!(live.state, "disabled");
    assert!(host.host().proxy("demo").is_none());
    assert!(store.live("demo").is_none());
}

/// The durable record governs activation, not the declaration's auto_start: a
/// row the user enabled starts a declaration that asks to stay off, and a row
/// the user disabled holds a declaration that asks to start.
#[test]
fn the_activation_record_governs_what_a_nonforced_activation_starts() {
    let (state, root) = temp_tree("record-governs");
    let host = Arc::new(McpHostAssembly::new());
    let store = McpRuntimeStore::with_activation(
        host.clone(),
        state.clone(),
        ActivationStore::new(&home_of(&state)),
    );
    let mut entry = user_entry();
    entry.auto_start = Some(false);
    let activation = ActivationStore::new(&home_of(&state));
    activation
        .set_mcp_enabled(
            &entry,
            &root.to_string_lossy(),
            ActivationScope::Global,
            true,
        )
        .expect("record the enable");

    let live = store.activate(&entry, false, &root).expect("activation");
    assert_eq!(live.state, "configured", "the record says on");
    assert!(host.host().proxy("demo").is_some());

    activation
        .set_mcp_enabled(
            &entry,
            &root.to_string_lossy(),
            ActivationScope::Global,
            false,
        )
        .expect("record the disable");
    let live = store.activate(&entry, false, &root).expect("activation");
    assert_eq!(live.state, "disabled", "the record says off");
    assert!(
        store.live("demo").is_none(),
        "the disabled row leaves the published catalogue"
    );
}

#[test]
fn the_missing_machines_are_typed_refusals() {
    let (state, root) = temp_tree("refusals");
    let store = McpRuntimeStore::new(Arc::new(McpHostAssembly::new()), state);
    let entry = user_entry();

    assert_eq!(
        store.reconnect(&entry, &root).unwrap_err(),
        McpRuntimeError::NoLauncher
    );
    // The composition's eligibility gate answers before any socket or browser
    // work: a stdio server can never sign in (Go ErrMCPSignInIneligible). The
    // panicking gate proves the ask never ran.
    assert_eq!(
        store.signin(&entry, &root, &NeverAsked).unwrap_err(),
        McpRuntimeError::SignInIneligible
    );
    assert_eq!(
        store.trust("demo", "sha").unwrap_err(),
        McpRuntimeError::NoHeldTools
    );
}

#[test]
fn a_server_with_explicit_credentials_never_signs_in() {
    let (state, root) = temp_tree("auth-configured");
    let store = McpRuntimeStore::new(Arc::new(McpHostAssembly::new()), state);
    let mut entry = user_entry();
    entry.kind = "http".to_owned();
    entry.url = "https://mcp.example.test/mcp".to_owned();
    entry
        .headers
        .insert("Authorization".to_owned(), "Bearer hand-set".to_owned());
    // The native flow must not own a credential the user configured; the
    // refusal is the request's own, before any socket or browser work.
    assert_eq!(
        store.signin(&entry, &root, &NeverAsked).unwrap_err(),
        McpRuntimeError::SignInIneligible
    );
}

struct NeverAsked;
impl SignInConsentGate for NeverAsked {
    fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
        panic!("the consent gate must not be consulted before eligibility refuses");
    }
}

#[test]
fn signin_error_names_the_consent_classes() {
    assert_eq!(
        signin_error(OAuthError::ConsentRequired("auth.example.test".to_owned())),
        McpRuntimeError::SignInConsentRequired("auth.example.test".to_owned())
    );
    assert_eq!(
        signin_error(OAuthError::SignInDeclined),
        McpRuntimeError::SignInDeclined
    );
}

#[test]
fn follow_is_written_into_the_pin_record() {
    let (state, root) = temp_tree("follow");
    let store = McpRuntimeStore::new(Arc::new(McpHostAssembly::new()), state.clone());
    let entry = user_entry();
    store.activate(&entry, true, &root).expect("activation");
    store.follow("demo", true).expect("follow");
    let path = reasonix_ext::mcp::toolpin::tool_pins_path(&state.to_string_lossy(), "demo", true)
        .expect("a pins path");
    assert!(reasonix_ext::mcp::toolpin::tool_pins_follow(&path));
}

#[test]
fn a_changed_cached_definition_is_held_until_the_digest_is_accepted() {
    let (state, root) = temp_tree("held");
    let store = McpRuntimeStore::new(Arc::new(McpHostAssembly::new()), state.clone());
    let entry = user_entry();
    cache_one_tool(&state, &root, &entry);
    let first = store.activate(&entry, true, &root).expect("activation");
    assert_eq!(first.tools, Some(1));
    assert!(first.held.is_empty());

    let spec = spec_from_entry(&entry, &root, &state);
    let mut schema = load_cached_schema_for_spec(&state, &spec).expect("cache");
    schema.tools[0].description = "Ping the demo server, now with a new contract.".to_owned();
    save_cached_schema(&state, &entry.name, schema).unwrap();

    let changed = store.activate(&entry, true, &root).expect("activation");
    assert_eq!(changed.tools, Some(0));
    assert_eq!(changed.held.len(), 1);
    assert_eq!(
        store.trust("demo", "not-the-digest"),
        Err(McpRuntimeError::DigestMismatch)
    );
    let digest = changed.held_digest();
    assert_eq!(store.trust("demo", &digest).unwrap(), vec!["ping"]);

    let after = store.live("demo").expect("a row");
    assert!(after.held.is_empty());
    assert_eq!(after.tools, Some(1));
    assert!(store.trust("demo", &digest).is_err());
}
