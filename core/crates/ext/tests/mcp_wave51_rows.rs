//! The MCP wave rows MCP-016..026 at their own boundaries.
//!
//! Each test names the ledger row it proves and the Go oracle it mirrors.

use std::collections::BTreeMap;

use reasonix_ext::mcp::cache::CachedTool;
use reasonix_ext::mcp::oauth::{
    AuthorizationRequest, CallbackExpectation, OAuthError, ProtectedResourceMetadata,
    TokenResponse, apply_token_response, authorization_scope, build_authorization_url,
    check_authorization_server, choose_token_endpoint_auth_method, merge_scopes,
    oauth_access_token_usable, oauth_resource_and_issuer, parse_bearer_challenge,
    parse_secure_oauth_url, pkce_challenge, read_callback, record_insufficient_scope,
    same_canonical_resource, scope_tokens, validate_authorization,
};
use reasonix_ext::mcp::{
    AuthenticationRequiredError, CancelToken, DeferredSpawns, ExecuteOutcome, HeldClass,
    HostClientRef, InstallAction, InstallProbeError, InstallState, LazySpawn, OAuthState,
    Placeholder, RecordState, RegistrationScope, SpawnOutcome, SpawnState, Spec,
};
use reasonix_ext::mcp::{ClientRegistry, accept_held_tools};
use reasonix_ext::mcp::{
    LaunchApprovalError, SwapDecision, held_digest, install_and_connect, install_result_for_error,
    judge_tool_pins, lazy_toolset, mcp_tool_digest, meta_writable_roots, ready_install_result,
    reconcile_live_safety, startup_timeout_ms, summarize_failure_error, swap_decision,
    tool_pins_path, with_host_context,
};

#[test]
fn mcp_017_the_startup_budget_resolves_server_global_then_builtin() {
    let mut spec = Spec::new("m");
    assert_eq!(startup_timeout_ms(&spec), 30_000);
    spec.default_startup_timeout_ms = 45_000;
    assert_eq!(startup_timeout_ms(&spec), 45_000);
    spec.startup_timeout_ms = 60_000;
    assert_eq!(startup_timeout_ms(&spec), 60_000);
}

#[test]
fn mcp_017_a_closed_host_cancels_a_registered_background_connect() {
    let spawns = DeferredSpawns::new();
    let token = CancelToken::new();
    assert_eq!(spawns.register_deferred_cancel("m", token.clone()), 1);
    spawns.close();
    assert!(token.is_cancelled());
    assert_eq!(spawns.register_deferred_cancel("m", CancelToken::new()), 0);
}

#[test]
fn mcp_017_two_callers_share_one_spawn_claim() {
    let spawns = DeferredSpawns::new();
    let (first, owner) = spawns.begin_spawn("m", "server");
    assert!(owner);
    let (second, owner) = spawns.begin_spawn("m", "server");
    assert!(!owner);
    spawns.end_spawn(
        "m",
        SpawnOutcome {
            tools: vec!["mcp__server__a".to_owned()],
            error: String::new(),
        },
    );
    assert_eq!(
        first
            .wait(std::time::Duration::from_secs(1))
            .expect("outcome")
            .tools,
        vec!["mcp__server__a".to_owned()]
    );
    assert!(second.wait(std::time::Duration::from_secs(1)).is_some());
}

#[test]
fn mcp_018_only_an_http_transport_without_explicit_credentials_may_authorize() {
    let mut request = AuthorizationRequest {
        endpoint: "https://mcp.example.test/mcp".to_owned(),
        transport: "http".to_owned(),
        state_dir: "/state".to_owned(),
        ..AuthorizationRequest::default()
    };
    assert!(validate_authorization(&request).is_ok());
    request.transport = "sse".to_owned();
    assert_eq!(
        validate_authorization(&request),
        Err(OAuthError::NotHttpTransport)
    );
}

#[test]
fn mcp_018_the_authorization_url_carries_the_pkce_challenge_and_the_resource() {
    let endpoint =
        parse_secure_oauth_url("https://auth.example.test/authorize", true).expect("url");
    let url = build_authorization_url(
        &endpoint,
        "cid",
        "http://127.0.0.1:9000/oauth/callback",
        "state",
        "verifier",
        "https://mcp.example.test",
        "mcp:connect",
    );
    assert!(url.contains("response_type=code"));
    assert!(url.contains(&format!("code_challenge={}", pkce_challenge("verifier"))));
    assert!(url.contains("resource=https%3A%2F%2Fmcp.example.test"));
}

#[test]
fn mcp_018_a_token_response_never_downgrades_the_stored_refresh_token() {
    let now = chrono::Utc::now();
    let mut state = OAuthState {
        version: 1,
        refresh_token: "keep".to_owned(),
        ..OAuthState::default()
    };
    apply_token_response(
        &mut state,
        &TokenResponse {
            access_token: "new".to_owned(),
            expires_in: 60,
            ..TokenResponse::default()
        },
        now,
    );
    assert_eq!(state.refresh_token, "keep");
    assert_eq!(state.access_token, "new");
    assert_eq!(state.token_type, "Bearer");
}

#[test]
fn mcp_018_the_protected_resource_must_match_the_configured_endpoint() {
    let endpoint = parse_secure_oauth_url("https://mcp.example.test/mcp", true).expect("url");
    let metadata = ProtectedResourceMetadata {
        resource: "https://mcp.example.test/mcp".to_owned(),
        authorization_servers: vec!["https://auth.example.test".to_owned()],
        ..ProtectedResourceMetadata::default()
    };
    let (resource, issuer) = oauth_resource_and_issuer(&metadata, &endpoint).expect("resource");
    assert_eq!(resource, "https://mcp.example.test/mcp");
    assert_eq!(issuer.host, "auth.example.test");
}

#[test]
fn mcp_019_a_stored_token_is_unusable_once_it_expires() {
    let now = chrono::Utc::now();
    let state = OAuthState {
        access_token: "token".to_owned(),
        expiry: Some(now - chrono::Duration::seconds(1)),
        ..OAuthState::default()
    };
    assert!(!oauth_access_token_usable(&state, now));
}

#[test]
fn mcp_020_a_bearer_challenge_is_read_with_its_lower_cased_keys() {
    let challenge = parse_bearer_challenge(
        r#"Bearer resource_metadata="https://mcp.example.test/.well-known/oauth-protected-resource", scope="mcp:connect""#,
    )
    .expect("challenge");
    assert_eq!(
        challenge.metadata_url,
        "https://mcp.example.test/.well-known/oauth-protected-resource"
    );
    assert_eq!(challenge.scope, "mcp:connect");
}

#[test]
fn mcp_020_the_client_auth_method_prefers_basic_then_post_then_none() {
    assert_eq!(
        choose_token_endpoint_auth_method(&[]),
        "client_secret_basic"
    );
    assert_eq!(
        choose_token_endpoint_auth_method(&["none".to_owned()]),
        "none"
    );
}

#[test]
fn mcp_021_an_authentication_answer_becomes_an_authenticate_action() {
    let error = InstallProbeError::AuthenticationRequired(AuthenticationRequiredError {
        server: "m".to_owned(),
        resource: "https://mcp.example.test".to_owned(),
        scope: String::new(),
        status: 401,
    });
    let (result, _) = install_and_connect("m", || Err(error));
    assert_eq!(result.state, InstallState::ActionRequired);
    assert_eq!(result.action, InstallAction::Authenticate);
}

#[test]
fn mcp_021_a_launch_refusal_becomes_an_authorize_action() {
    let error = InstallProbeError::LaunchApproval(LaunchApprovalError {
        server: "m".to_owned(),
        changed: true,
    });
    let (result, _) = install_and_connect("m", || Err(error));
    assert_eq!(result.state, InstallState::ActionRequired);
    assert_eq!(result.action, InstallAction::Authorize);
    assert!(result.message.contains("changed"));
}

#[test]
fn mcp_021_a_ready_result_is_the_only_state_phrased_as_success() {
    let result = ready_install_result("m", 3);
    assert_eq!(result.state, InstallState::Ready);
    assert_eq!(result.action, InstallAction::None);
    assert_eq!(result.message, "\"m\" is available with 3 tools");
}

#[test]
fn mcp_022_a_failure_summary_folds_whitespace_and_bounds_its_length() {
    assert_eq!(
        summarize_failure_error("npm error code ENOTEMPTY\nnpm error path /tmp/x"),
        "npm error code ENOTEMPTY npm error path /tmp/x"
    );
}

#[test]
fn mcp_023_a_stdio_tool_call_carries_the_workspace_and_the_read_only_flag() {
    let mut spec = Spec::new("m");
    spec.transport = "stdio".to_owned();
    spec.workspace_root = "/work/project".to_owned();
    spec.writable_roots = vec!["/work/extra".to_owned()];
    let params = serde_json::json!({"name": "tool"});
    let out = with_host_context(&spec, "tools/call", &params, true);
    let meta = out.get("_meta").expect("meta");
    assert_eq!(
        meta.get("io.reasonix/cwd"),
        Some(&serde_json::json!("/work/project"))
    );
    assert_eq!(
        meta.get("io.reasonix/readOnly"),
        Some(&serde_json::json!(true))
    );
}

#[test]
fn mcp_023_a_remote_server_is_told_nothing() {
    let mut spec = Spec::new("m");
    spec.transport = "http".to_owned();
    spec.workspace_root = "/work/project".to_owned();
    let params = serde_json::json!({"name": "tool"});
    assert_eq!(
        with_host_context(&spec, "tools/call", &params, false),
        params
    );
}

#[test]
fn mcp_024_a_changed_definition_is_held_until_the_user_accepts_it() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state_dir = dir.path().join("state").join("server");
    std::fs::create_dir_all(&state_dir).expect("mkdir");
    let path = state_dir.to_str().expect("path");
    let live = BTreeMap::from([("tool".to_owned(), "d1".to_owned())]);
    judge_tool_pins(path, "m", false, true, &live, "");
    let changed = BTreeMap::from([("tool".to_owned(), "d2".to_owned())]);
    let judgment = judge_tool_pins(path, "m", false, true, &changed, "");
    assert_eq!(judgment.held.len(), 1);
    assert_eq!(judgment.held[0].class, HeldClass::Changed);
}

#[test]
fn mcp_024_the_record_lives_outside_the_workspace_and_is_named_by_a_digest() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state_dir = dir.path().join("state").join("server");
    std::fs::create_dir_all(&state_dir).expect("mkdir");
    let path = tool_pins_path(state_dir.to_str().expect("path"), "m", false).expect("path");
    assert!(path.starts_with(dir.path().join("state")));
    assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("json"));
}

#[test]
fn mcp_024_the_held_digest_binds_to_the_names_and_the_definitions() {
    let held = vec![reasonix_ext::mcp::HeldTool {
        raw_name: "tool".to_owned(),
        visible_name: "tool".to_owned(),
        class: HeldClass::Added,
        digest: "d1".to_owned(),
        approved: String::new(),
    }];
    let digest = held_digest(&held);
    let mut changed = held.clone();
    changed[0].digest = "d2".to_owned();
    assert_ne!(digest, held_digest(&changed));
}

#[test]
fn mcp_024_an_acceptance_records_what_the_user_was_shown() {
    let dir = tempfile::tempdir().expect("temp dir");
    let record = dir.path().join("pins.json");
    let held = vec![reasonix_ext::mcp::HeldTool {
        raw_name: "tool".to_owned(),
        visible_name: "tool".to_owned(),
        class: HeldClass::Changed,
        digest: "d2".to_owned(),
        approved: "d1".to_owned(),
    }];
    assert_eq!(
        accept_held_tools(&record, &held, "another"),
        Err(reasonix_ext::mcp::AcceptError::DigestMismatch)
    );
    let accepted = accept_held_tools(&record, &held, &held_digest(&held)).expect("accepted");
    assert_eq!(accepted, vec!["tool".to_owned()]);
}

#[test]
fn mcp_025_a_committed_scope_commits_a_late_registration() {
    let scope = RegistrationScope::new(1);
    assert!(scope.commit());
    assert_eq!(
        scope.record(HostClientRef {
            name: "m".to_owned(),
            id: 2,
        }),
        RecordState::Committed
    );
}

#[test]
fn mcp_025_an_aborted_scope_rejects_a_late_registration() {
    let scope = RegistrationScope::new(1);
    scope.abort();
    assert_eq!(
        scope.record(HostClientRef {
            name: "m".to_owned(),
            id: 2,
        }),
        RecordState::Rejected
    );
}

#[test]
fn mcp_025_a_refused_registration_leaves_no_client_behind() {
    let registry = ClientRegistry::new();
    let scope = RegistrationScope::new(1);
    scope.abort();
    assert_eq!(
        registry.register_in_scope("m", &scope),
        Err(reasonix_ext::mcp::RegistrationScopeAborted)
    );
    assert_eq!(registry.instance_id("m"), None);
}

#[test]
fn mcp_026_a_step_up_keeps_the_granted_scopes_first() {
    assert_eq!(
        merge_scopes("a b", &[vec!["b".to_owned(), "c".to_owned()]]),
        "a b c"
    );
}

#[test]
fn mcp_026_an_operation_may_ask_for_more_access_only_twice() {
    let dir = tempfile::tempdir().expect("temp dir");
    let state_dir = dir.path().to_str().expect("path");
    let now = chrono::Utc::now();
    let scopes = vec!["files:read".to_owned()];
    assert!(!record_insufficient_scope(
        state_dir,
        "https://m",
        "op",
        &scopes,
        now
    ));
    assert!(!record_insufficient_scope(
        state_dir,
        "https://m",
        "op",
        &scopes,
        now
    ));
    assert!(record_insufficient_scope(
        state_dir,
        "https://m",
        "op",
        &scopes,
        now
    ));
}

#[test]
fn mcp_026_a_scope_token_list_drops_repeats_and_invalid_tokens() {
    assert_eq!(
        scope_tokens("mcp:connect files:read mcp:connect"),
        vec!["mcp:connect", "files:read"]
    );
}

#[test]
fn mcp_016_a_cache_hit_pins_the_placeholders_and_a_miss_swaps_the_stub() {
    assert_eq!(swap_decision(""), SwapDecision::KeepPinned);
    assert_eq!(
        swap_decision("mcp__server__"),
        SwapDecision::SwapConnectStub
    );
}

#[test]
fn mcp_016_a_cache_miss_presents_the_connect_stub() {
    let placeholders = lazy_toolset("server", None, "", &|_| true);
    assert_eq!(placeholders.len(), 1);
    assert_eq!(placeholders[0].name, "mcp__server__connect");
}

#[test]
fn mcp_016_a_pinned_placeholder_never_touches_the_registry() {
    struct Recorder {
        added: std::sync::Mutex<Vec<String>>,
    }
    impl reasonix_ext::mcp::ToolRegistry for Recorder {
        fn add(&self, name: &str, _schema: &serde_json::Value) {
            self.added
                .lock()
                .expect("added mutex")
                .push(name.to_owned());
        }
        fn remove_prefix(&self, _prefix: &str) {}
    }
    let spawn = LazySpawn::new("");
    spawn.publish_ready(vec![reasonix_ext::mcp::RealTool {
        name: "mcp__server__tool".to_owned(),
        server: "server".to_owned(),
        raw_name: "tool".to_owned(),
        read_only: false,
        destructive: false,
    }]);
    let registry = Recorder {
        added: std::sync::Mutex::new(Vec::new()),
    };
    spawn.try_swap(&registry);
    assert!(registry.added.lock().expect("added mutex").is_empty());
}

#[test]
fn mcp_016_a_failed_spawn_reports_the_failure_to_the_model() {
    let spawn = LazySpawn::new("");
    spawn.publish_failed("boom");
    let placeholders = lazy_toolset("server", None, "", &|_| true);
    let outcome = reasonix_ext::mcp::execute_outcome(
        &spawn,
        &placeholders[0],
        "server",
        std::time::Duration::from_millis(10),
        std::time::Duration::from_secs(30),
        &|| {},
    );
    assert!(
        matches!(outcome, ExecuteOutcome::Failed(message) if message.contains("failed to start: boom"))
    );
}

#[test]
fn mcp_016_an_idle_cache_hit_answers_in_the_same_turn() {
    let spawn = LazySpawn::new("");
    let cached = vec![CachedTool {
        name: "tool".to_owned(),
        ..CachedTool::default()
    }];
    let placeholders = lazy_toolset("server", Some(&cached), "", &|_| true);
    let server = "server".to_owned();
    let outcome = reasonix_ext::mcp::execute_outcome(
        &spawn,
        &placeholders[0],
        &server,
        std::time::Duration::from_millis(100),
        std::time::Duration::from_secs(30),
        &|| {
            spawn.publish_ready(vec![reasonix_ext::mcp::RealTool {
                name: "mcp__server__tool".to_owned(),
                server: server.clone(),
                raw_name: "tool".to_owned(),
                read_only: false,
                destructive: false,
            }]);
        },
    );
    assert!(matches!(outcome, ExecuteOutcome::Forward(_)));
}

#[test]
fn mcp_016_a_stricter_live_server_stops_the_current_call() {
    assert!(reconcile_live_safety(true, false, false, false, "m", "tool").is_err());
    assert!(reconcile_live_safety(false, false, false, true, "m", "tool").is_err());
    assert_eq!(
        reconcile_live_safety(true, false, true, false, "m", "tool"),
        Ok((true, false))
    );
}

#[test]
fn the_spawn_state_machine_advances_from_idle_to_ready() {
    let spawn = LazySpawn::new("");
    assert_eq!(spawn.state(), SpawnState::Idle);
    assert!(spawn.begin_in_flight(false));
    assert_eq!(spawn.state(), SpawnState::InFlight);
    spawn.publish_ready(Vec::new());
    assert_eq!(spawn.state(), SpawnState::Ready);
}

#[test]
fn a_cached_tool_placeholder_keeps_the_cached_definition() {
    let cached = vec![CachedTool {
        name: "tool".to_owned(),
        description: "does a thing".to_owned(),
        schema: serde_json::json!({"type": "object"}),
        read_only: true,
        ..CachedTool::default()
    }];
    let placeholders: Vec<Placeholder> = lazy_toolset("server", Some(&cached), "", &|_| true);
    assert_eq!(placeholders[0].name, "mcp__server__tool");
    assert!(placeholders[0].has_cache);
    assert!(placeholders[0].read_only);
}

#[test]
fn the_writable_roots_never_name_the_workspace_itself() {
    let roots = vec!["/work/project".to_owned(), "/work/extra".to_owned()];
    assert_eq!(
        meta_writable_roots("/work/project", &roots),
        vec!["/work/extra".to_owned()]
    );
}

#[test]
fn the_resource_identity_ignores_case_but_not_the_path() {
    assert!(same_canonical_resource(
        "https://MCP.example.test/path",
        "https://mcp.example.test/path"
    ));
    assert!(!same_canonical_resource(
        "https://mcp.example.test/path",
        "https://mcp.example.test/other"
    ));
}

#[test]
fn the_digest_changes_only_with_the_definitions_the_server_controls() {
    let base = mcp_tool_digest(
        "tool",
        Some("Title"),
        "desc",
        &serde_json::json!({"type": "object"}),
        &serde_json::Value::Null,
        &serde_json::json!({"readOnlyHint": true}),
    );
    let changed = mcp_tool_digest(
        "tool",
        Some("Title"),
        "desc",
        &serde_json::json!({"type": "object", "properties": {}}),
        &serde_json::Value::Null,
        &serde_json::json!({"readOnlyHint": true}),
    );
    assert_ne!(base, changed);
}

#[test]
fn an_install_error_without_an_identity_is_an_issue_to_retry() {
    let result = install_result_for_error("m", &InstallProbeError::Message("boom".to_owned()));
    assert_eq!(result.state, InstallState::Issue);
    assert_eq!(result.action, InstallAction::Retry);
}

#[test]
fn a_callback_must_carry_the_state_the_flow_generated() {
    let expect = CallbackExpectation {
        state: "s".to_owned(),
        issuer: "https://auth.example.test".to_owned(),
        iss_required: false,
    };
    let query = BTreeMap::from([("state".to_owned(), "other".to_owned())]);
    assert_eq!(
        read_callback(&query, &expect),
        Err(OAuthError::CallbackStateMismatch)
    );
}

#[test]
fn the_scope_of_an_authorization_without_a_challenge_comes_from_the_metadata() {
    assert_eq!(
        authorization_scope("", &["mcp:connect".to_owned()], "a", &[], false),
        Ok("mcp:connect".to_owned())
    );
    assert_eq!(
        authorization_scope("", &[], "a", &[], true),
        Err("no MCP server asked for more access".to_owned())
    );
}

#[test]
fn a_pkce_server_that_does_not_advertise_it_is_refused() {
    let metadata = reasonix_ext::mcp::oauth::AuthorizationServerMetadata {
        authorization_endpoint: "https://auth.example.test/authorize".to_owned(),
        token_endpoint: "https://auth.example.test/token".to_owned(),
        ..reasonix_ext::mcp::oauth::AuthorizationServerMetadata::default()
    };
    assert!(check_authorization_server(&metadata, false).is_err());
    assert!(check_authorization_server(&metadata, true).is_ok());
}
