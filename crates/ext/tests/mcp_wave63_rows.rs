//! The wave-63 MCP rows MCP-027.. at their own boundaries.
//!
//! Each test names the ledger row it proves and the Go oracle it mirrors.

use std::collections::BTreeMap;

use reasonix_ext::mcp::cache::schema_cache_key;
use reasonix_ext::mcp::{
    CachedSchema, CachedTool, CachedToolSafety, IdentityError, LiveTarget, ProjectLaunchIdentity,
    SafetyDrift, Spec, build_project_launch_identity, canonical_path, credential_url_query_key,
    legacy_normalize_identity_url, mcp_state_dir, normalize_identity_url,
    normalize_launch_identity, project_launch_identity_digest, reconcile_cached_tool_safety,
    safety_drift_message, workspace_fingerprint,
};

#[test]
fn mcp_027_a_rotated_credential_never_moves_the_launch_identity() {
    let mut base = Spec::new("demo");
    base.transport = "streamable_http".to_string();
    base.url = "https://h.example:443/mcp?workspace=alpha".to_string();
    base.env = BTreeMap::from([("TOKEN".to_string(), "one".to_string())]);
    base.headers = BTreeMap::from([("X-Trace".to_string(), "a".to_string())]);
    let before = build_project_launch_identity(&base).expect("identity");

    let mut rotated = base.clone();
    rotated.env = BTreeMap::from([("TOKEN".to_string(), "two".to_string())]);
    rotated.headers = BTreeMap::from([("X-Trace".to_string(), "b".to_string())]);
    rotated.url = "https://H.EXAMPLE/mcp?workspace=alpha".to_string();
    let after = build_project_launch_identity(&rotated).expect("rotated identity");
    assert_eq!(
        project_launch_identity_digest(before),
        project_launch_identity_digest(after)
    );

    let mut scoped = base.clone();
    scoped.url = "https://h.example/mcp?workspace=beta".to_string();
    assert_ne!(
        project_launch_identity_digest(build_project_launch_identity(&base).expect("base")),
        project_launch_identity_digest(build_project_launch_identity(&scoped).expect("scoped")),
        "a resource scope change must re-trigger verification"
    );
}

#[test]
fn mcp_027_an_added_or_renamed_input_key_moves_the_identity_and_the_cache_key() {
    let mut base = Spec::new("demo");
    base.transport = "streamable-http".to_string();
    base.url = "https://h.example/mcp".to_string();
    base.env = BTreeMap::from([("TOKEN".to_string(), "one".to_string())]);
    let renamed = Spec {
        env: BTreeMap::from([("OTHER".to_string(), "one".to_string())]),
        ..base.clone()
    };
    assert_ne!(
        project_launch_identity_digest(build_project_launch_identity(&base).expect("base")),
        project_launch_identity_digest(build_project_launch_identity(&renamed).expect("renamed"))
    );
    assert_ne!(schema_cache_key(&base), schema_cache_key(&renamed));
}

#[test]
fn mcp_027_the_credential_query_rule_folds_separators_without_swallowing_words() {
    for key in [
        "API_KEY",
        "x-api-key",
        "client_secret",
        "sas_signature",
        "sig",
    ] {
        assert!(credential_url_query_key(key), "{key} carries a credential");
    }
    for key in ["workspace", "monkey", "sortkey", "tokenizer", "password1"] {
        assert!(
            !credential_url_query_key(key),
            "{key} is a scope, not a credential"
        );
    }
}

#[test]
fn mcp_027_the_identity_projection_reaches_the_schema_cache_key() {
    let with_secret = Spec {
        url: "https://h/p?access_token=one&resource=r1".to_string(),
        ..Spec::new("demo")
    };
    let rotated = Spec {
        url: "https://h/p?resource=r1&access_token=two".to_string(),
        ..Spec::new("demo")
    };
    assert_eq!(
        normalize_identity_url(&with_secret.url),
        "https://h/p?access_token=__redacted__&resource=r1"
    );
    assert_eq!(
        normalize_identity_url(&with_secret.url),
        normalize_identity_url(&rotated.url)
    );
    assert_eq!(schema_cache_key(&with_secret), schema_cache_key(&rotated));
    assert_ne!(
        legacy_normalize_identity_url(&with_secret.url),
        normalize_identity_url(&with_secret.url)
    );
}

#[test]
fn mcp_027_the_state_dir_lives_outside_the_workspace_and_names_the_server() {
    let home = if cfg!(windows) {
        "C:/Users/x/.reasonix"
    } else {
        "/home/x/.reasonix"
    };
    let path = mcp_state_dir(home, "/work/one", "srv");
    assert!(path.contains("mcp-state"));
    assert!(path.starts_with(home));
    assert!(!path.contains("work"));
    assert_eq!(
        workspace_fingerprint("/work/one")
            .get(..16)
            .expect("64-hex fingerprint"),
        path.split(['/', '\\'])
            .find(|part| part.len() == 16)
            .expect("the fingerprint segment"),
        "the workspace segment is the truncated fingerprint, never the path"
    );
    assert_eq!(mcp_state_dir("", "/work/one", "srv"), "");
    assert!(mcp_state_dir(home, "", "srv").contains("global"));
}

#[test]
fn mcp_027_the_digest_is_bound_to_the_canonical_payload_bytes() {
    let identity = ProjectLaunchIdentity {
        server: "demo".to_string(),
        transport: "streamable-http".to_string(),
        url: "https://h/p?a=1&b=2".to_string(),
        args: Some(vec!["--serve".to_string()]),
        ..Default::default()
    };
    let canonical = normalize_launch_identity(identity.clone(), false);
    assert_eq!(canonical.transport, "http");
    let body = reasonix_ext::mcp::launch_identity_payload_json(&canonical);
    assert!(body.starts_with("{\"Server\":\"demo\",\"Transport\":\"http\""));
    assert!(body.contains("\\u0026"), "Go escapes & in JSON: {body}");
    assert_eq!(
        project_launch_identity_digest(identity),
        reasonix_ext::mcp::launch_identity_digest(&canonical)
    );
}

#[test]
fn mcp_027_an_absent_argv_and_an_empty_one_are_different_identities() {
    let absent = ProjectLaunchIdentity {
        server: "s".to_string(),
        transport: "stdio".to_string(),
        ..Default::default()
    };
    let empty = ProjectLaunchIdentity {
        args: Some(Vec::new()),
        ..absent.clone()
    };
    assert_ne!(
        project_launch_identity_digest(absent),
        project_launch_identity_digest(empty)
    );
}

#[test]
fn mcp_027_the_identity_reports_which_stage_refused_it() {
    let mut no_command = Spec::new("demo");
    no_command.transport = "stdio".to_string();
    assert_eq!(
        build_project_launch_identity(&no_command).expect_err("refusal"),
        IdentityError::CommandRequired {
            server: "demo".to_string()
        }
    );
    no_command.command = "   ".to_string();
    assert!(matches!(
        build_project_launch_identity(&no_command),
        Err(IdentityError::CommandRequired { .. })
    ));
    no_command.command = "reasonix-launcher-absent-xyz".to_string();
    assert!(matches!(
        build_project_launch_identity(&no_command),
        Err(IdentityError::Unresolved(_))
    ));
}

#[test]
fn mcp_027_a_stricter_live_server_stops_the_call_and_the_drift_carries_its_class() {
    let cached = CachedToolSafety {
        read_only: true,
        destructive: false,
    };
    let (live, drift) = reconcile_cached_tool_safety(
        cached,
        CachedToolSafety {
            read_only: false,
            destructive: false,
        },
    );
    assert_eq!(drift, Some(SafetyDrift::ReaderDemoted));
    assert!(!live.read_only, "the live flags are returned with the stop");
    assert!(
        safety_drift_message(SafetyDrift::ReaderDemoted, "m", "t").contains("before execution")
    );

    let (live, drift) = reconcile_cached_tool_safety(
        CachedToolSafety::default(),
        CachedToolSafety {
            read_only: false,
            destructive: true,
        },
    );
    assert_eq!(drift, Some(SafetyDrift::DestructivePromoted));
    assert!(live.destructive);
    assert_ne!(
        safety_drift_message(SafetyDrift::ReaderDemoted, "m", "t"),
        safety_drift_message(SafetyDrift::DestructivePromoted, "m", "t")
    );

    let (live, drift) = reconcile_cached_tool_safety(
        CachedToolSafety {
            read_only: true,
            destructive: true,
        },
        CachedToolSafety {
            read_only: true,
            destructive: false,
        },
    );
    assert_eq!(drift, None);
    assert!(
        live.read_only && !live.destructive,
        "a looser live server never blocks the call"
    );
}

#[test]
fn mcp_027_a_remote_snapshot_and_an_adapter_annotation_are_read_apart() {
    let snapshot = CachedToolSafety::live(Some(LiveTarget::Remote {
        read_only: false,
        destructive: true,
    }));
    assert!(snapshot.destructive);
    assert!(!snapshot.read_only);
    let adapted = CachedToolSafety::live(Some(LiveTarget::Adapter {
        read_only: true,
        annotations: Some(&serde_json::json!({"destructiveHint": true})),
    }));
    assert_eq!(
        adapted,
        CachedToolSafety {
            read_only: true,
            destructive: true
        }
    );
    assert_eq!(
        CachedToolSafety::live(Some(LiveTarget::Adapter {
            read_only: true,
            annotations: None,
        })),
        CachedToolSafety {
            read_only: true,
            destructive: false
        },
        "an adapter that declares no annotations declares no destructive hint"
    );
    assert_eq!(CachedToolSafety::live(None), CachedToolSafety::default());
}

#[test]
fn mcp_027_the_cached_safety_is_read_from_the_schema_by_raw_name() {
    let schema = CachedSchema {
        tools: vec![CachedTool {
            name: "tool".to_string(),
            read_only: true,
            destructive: false,
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_eq!(
        CachedToolSafety::for_schema(&schema, "tool"),
        Some(CachedToolSafety {
            read_only: true,
            destructive: false
        })
    );
    assert_eq!(CachedToolSafety::for_schema(&schema, "gone"), None);
}

#[test]
fn mcp_027_a_path_that_does_not_exist_still_normalizes_lexically() {
    assert_eq!(canonical_path("  "), "");
    let deep = canonical_path("./a/b/../c");
    assert!(deep.ends_with("a/c") || deep.ends_with("a\\c"), "{deep}");
    let drive = canonical_path("C:/x/../y");
    assert!(drive.contains("C:") && drive.ends_with('y'), "{drive}");
}
