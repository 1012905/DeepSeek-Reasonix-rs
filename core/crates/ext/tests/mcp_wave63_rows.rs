//! The wave-63 MCP rows MCP-027.. at their own boundaries.
//!
//! Each test names the ledger row it proves and the Go oracle it mirrors.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{Map, Value, json};

use reasonix_ext::mcp::cache::schema_cache_key;
use reasonix_ext::mcp::catalog::{
    PageFailure, RefreshCycle, TOOL_LIST_CHANGED_METHOD, TtlRefresh, clamp_tool_list_ttl,
    read_all_pages, schema_validation_error, tool_catalog_fingerprint,
};
use reasonix_ext::mcp::elicit::{
    BadElicitation, ELICIT_ATTEMPTS, Elicit, ElicitFailure, ElicitReply, ElicitRequest,
    ElicitRouter, ElicitStop, elicit, elicitation_reply, parse_elicitation,
};
use reasonix_ext::mcp::notifications::{
    NotificationHandler, SharedRouter, watches_tool_list_changes,
};
use reasonix_ext::mcp::status::ToolInfo;
use reasonix_ext::mcp::toolpin::{HeldClass, HeldTool, PinJudgment};
use reasonix_ext::mcp::types::McpTool;
use reasonix_ext::mcp::{
    CachedSchema, CachedTool, CachedToolSafety, CycleDecision, IdentityError, LiveTarget,
    ProjectLaunchIdentity, SafetyDrift, Spec, build_project_launch_identity, canonical_path,
    credential_url_query_key, legacy_normalize_identity_url, mcp_state_dir, normalize_identity_url,
    normalize_launch_identity, project_launch_identity_digest, read_tool_catalog,
    reconcile_cached_tool_safety, safety_drift_message, workspace_fingerprint,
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

#[test]
fn mcp_028_a_burst_of_notices_costs_one_bounded_catch_up() {
    let mut cycle = RefreshCycle::start(1);
    let mut delays = Vec::new();
    for revision in [2, 3, 4] {
        match cycle.finish(revision, false, false) {
            CycleDecision::List { delay_ms } => delays.push(delay_ms),
            other => panic!("expected a listing, got {other:?}"),
        }
    }
    assert_eq!(delays, vec![600, 1_200, 2_400]);
    assert_eq!(
        cycle.finish(5, false, false),
        CycleDecision::Abandoned,
        "four listings is the whole cycle: 300, 600, 1200, 2400 ms"
    );
}

#[test]
fn mcp_028_a_failed_re_read_rearms_the_ttl_because_no_notice_will_arrive() {
    let mut ttl = TtlRefresh::default();
    assert_eq!(ttl.note(Some(90_000), false), Some(90_000));
    assert_eq!(
        RefreshCycle::start(0).finish(1, false, true),
        CycleDecision::Rearm
    );
    assert_eq!(ttl.retry(false), Some(90_000));
    let mut unhinted = TtlRefresh::default();
    assert_eq!(
        unhinted.retry(false),
        None,
        "nothing was ever armed to re-arm"
    );
}

#[test]
fn mcp_028_the_hint_a_server_gives_is_clamped_before_it_is_believed() {
    assert_eq!(
        clamp_tool_list_ttl(1),
        Some(30_000),
        "one ms would be a poll"
    );
    assert_eq!(
        clamp_tool_list_ttl(i64::MAX),
        Some(3_600_000),
        "a huge hint must not wrap"
    );
    assert_eq!(clamp_tool_list_ttl(-1), None);
}

#[test]
fn mcp_028_a_withheld_definition_moves_the_digest_without_moving_the_model_set() {
    let spec = Spec::new("srv");
    let listed = vec![mcp_tool("a"), mcp_tool("b")];
    let judge_none = &|_: &[McpTool]| PinJudgment::default();
    let passthrough = &|value: &Value| Ok(value.clone());
    let plain = read_tool_catalog(&spec, &listed, judge_none, passthrough).expect("plain");
    let withheld = read_tool_catalog(
        &spec,
        &listed,
        &|_| PinJudgment {
            held: vec![HeldTool {
                raw_name: "a".to_string(),
                visible_name: "a".to_string(),
                class: HeldClass::Changed,
                digest: "new".to_string(),
                approved: "old".to_string(),
            }],
            followed: Vec::new(),
        },
        passthrough,
    )
    .expect("withheld");
    assert_eq!(withheld.tools.len(), 1);
    assert_eq!(plain.tools.len(), 2);
    assert_ne!(plain.fingerprint, withheld.fingerprint);
    assert_eq!(withheld.fingerprint.len(), 64);
}

#[test]
fn mcp_028_the_fingerprint_bytes_are_the_measured_go_encoder_output() {
    let mut schemas = BTreeMap::new();
    schemas.insert("z".to_string(), "{\"x\":1}".to_string());
    schemas.insert("a".to_string(), "{}".to_string());
    let infos = vec![
        ToolInfo {
            name: "b".to_string(),
            description: "d<b>&".to_string(),
            read_only_hint: true,
            ..Default::default()
        },
        ToolInfo {
            name: "a".to_string(),
            ..Default::default()
        },
    ];
    let held = vec![
        HeldTool {
            raw_name: "h2".to_string(),
            visible_name: "h2".to_string(),
            class: HeldClass::Changed,
            digest: "d2".to_string(),
            approved: String::new(),
        },
        HeldTool {
            raw_name: "h1".to_string(),
            visible_name: "h1".to_string(),
            class: HeldClass::Changed,
            digest: "d1".to_string(),
            approved: String::new(),
        },
    ];
    assert_eq!(
        tool_catalog_fingerprint(&infos, &schemas, &held),
        "6d6d7e5aab0b8c28e71eb981b2ce5110cbb7a63a5e935ead867ba03d0f2b7c7a",
        "measured against Go's encoder over the same three fields"
    );
    assert_eq!(
        tool_catalog_fingerprint(&[], &BTreeMap::new(), &[]),
        "83a3d5b8e31c10541c6f88090d24c472754b842ad744a4d9af68388b64b08200"
    );
}

#[test]
fn mcp_028_a_paged_read_follows_the_cursor_and_refuses_a_looping_server() {
    let pages = [
        serde_json::json!({"tools": [{"name": "a"}], "nextCursor": "c1", "ttlMs": 5000}),
        serde_json::json!({"tools": [{"name": "b"}], "ttlMs": 70_000}),
    ];
    let mut index = 0usize;
    let read = read_all_pages("tools/list", "tools", |cursor| {
        assert_eq!(cursor, if index == 0 { None } else { Some("c1") });
        let page = pages[index].clone();
        index += 1;
        Ok::<_, ()>(page)
    })
    .expect("two pages");
    assert_eq!(read.items.len(), 2);
    assert_eq!(
        read.ttl_ms,
        Some(5_000),
        "the shortest hint across pages wins"
    );

    let looping = read_all_pages("tools/list", "tools", |cursor| {
        Ok::<_, ()>(match cursor {
            None => serde_json::json!({"tools": [{"name": "a"}], "nextCursor": "same"}),
            Some(_) => serde_json::json!({"tools": [{"name": "b"}], "nextCursor": "same"}),
        })
    })
    .expect_err("a cursor seen twice");
    assert_eq!(looping, PageFailure::CursorLoop);
}

#[test]
fn mcp_028_an_invalid_schema_keeps_the_status_row_and_drops_the_tool() {
    let spec = Spec::new("srv");
    let mut bad = mcp_tool("bad");
    bad.input_schema = Some(Value::String("not-an-object".to_string()));
    let long = "e".repeat(600);
    let catalog = read_tool_catalog(
        &spec,
        &[bad, mcp_tool("good")],
        &|_| PinJudgment::default(),
        &|value| {
            if value.is_object() {
                Ok(value.clone())
            } else {
                Err(format!("rejected as {value}"))
            }
        },
    )
    .expect("catalog");
    assert_eq!(catalog.tools.len(), 1);
    assert_eq!(catalog.tools[0].raw_name, "good");
    let refused = catalog
        .infos
        .iter()
        .find(|info| info.name == "bad")
        .expect("the row survives");
    assert!(
        refused
            .schema_error
            .starts_with("invalid input schema: rejected as"),
        "{}",
        refused.schema_error
    );
    assert!(
        schema_validation_error(&long).chars().count()
            <= "invalid input schema: ".chars().count() + 516,
        "the refusal is bounded in runes, not bytes"
    );
}

#[test]
fn mcp_028_a_notice_is_watched_only_when_the_server_declared_and_the_transport_reads() {
    assert!(!watches_tool_list_changes(false, true));
    assert!(!watches_tool_list_changes(true, false));
    assert!(watches_tool_list_changes(true, true));

    let router = SharedRouter::new();
    let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let handler = {
        let seen = seen.clone();
        Arc::new(move |_: &Value| {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }) as NotificationHandler
    };
    let subscription = router.register(TOOL_LIST_CHANGED_METHOD, Some(handler));
    assert!(router.dispatch(TOOL_LIST_CHANGED_METHOD, &Value::Null));
    assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        !router.dispatch("notifications/prompts/list_changed", &Value::Null),
        "a method nobody subscribed to ran no handler and said so"
    );
    subscription.unsubscribe();
    assert!(!router.dispatch(TOOL_LIST_CHANGED_METHOD, &Value::Null));
    assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 1);
}

fn mcp_tool(name: &str) -> McpTool {
    McpTool {
        name: name.to_string(),
        title: None,
        description: String::new(),
        input_schema: Some(serde_json::json!({"type": "object"})),
        output_schema: None,
        annotations: None,
    }
}

#[test]
fn mcp_029_a_form_is_refused_whole_rather_than_shown_short() {
    let over_long = "m".repeat(2_001);
    assert_eq!(
        parse_elicitation(&json!({"message": over_long})).err(),
        Some(BadElicitation::MessageTooLong),
        "a message past the cap is not trimmed onto the card"
    );
    let mut properties = Map::new();
    for index in 0..33 {
        properties.insert(format!("f{index}"), json!({"type": "string"}));
    }
    assert_eq!(
        parse_elicitation(&json!({"requestedSchema": {"properties": properties}})).err(),
        Some(BadElicitation::Properties)
    );
}

#[test]
fn mcp_029_a_server_cannot_ask_through_a_mode_it_never_declared() {
    assert_eq!(
        parse_elicitation(&json!({"mode": "terminal"})).err(),
        Some(BadElicitation::Mode {
            mode: "terminal".to_string()
        })
    );
    assert!(parse_elicitation(&json!({"mode": "form", "message": "ok"})).is_ok());
}

#[test]
fn mcp_029_an_answer_is_put_back_three_times_with_the_reason_as_the_note() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    struct Asking {
        notes: Arc<std::sync::Mutex<Vec<String>>>,
    }
    impl Elicit for Asking {
        fn elicit(&self, request: &ElicitRequest) -> Result<ElicitReply, ElicitStop> {
            self.notes
                .lock()
                .expect("notes mutex")
                .push(request.note.clone());
            let mut values = BTreeMap::new();
            values.insert("pick".to_string(), vec!["not a label".to_string()]);
            Ok(ElicitReply {
                declined: false,
                action: "accept".to_string(),
                values,
            })
        }
    }
    let asking = Asking {
        notes: seen.clone(),
    };
    let params = json!({"message": "choose", "requestedSchema": {
        "properties": {"pick": {"type": "string", "enum": ["a"], "enumNames": ["Alpha"]}}
    }});
    assert_eq!(
        elicit(Some(&asking), "srv", &params).expect("cancel"),
        json!({"action": "cancel"})
    );
    let notes = seen.lock().expect("notes mutex").clone();
    assert_eq!(notes.len(), ELICIT_ATTEMPTS, "{notes:?}");
    assert!(notes[0].is_empty(), "the first card carries no note");
    assert!(
        notes[1].contains("is not one of the choices"),
        "the reason the last answer was refused reaches the next card: {:?}",
        notes[1]
    );
}

#[test]
fn mcp_029_the_accepted_values_are_the_typed_ones_the_schema_asked_for() {
    let params = json!({"requestedSchema": {
        "properties": {
            "pick": {"type": "string", "enum": ["a","b"], "enumNames": ["Alpha","Beta"]},
            "count": {"type": "integer"},
            "flag": {"type": "boolean"}
        }
    }});
    struct Picking;
    impl Elicit for Picking {
        fn elicit(&self, _r: &ElicitRequest) -> Result<ElicitReply, ElicitStop> {
            let mut values = BTreeMap::new();
            values.insert("pick".to_string(), vec!["Beta".to_string()]);
            values.insert("count".to_string(), vec!["42".to_string()]);
            values.insert("flag".to_string(), vec!["No".to_string()]);
            Ok(ElicitReply {
                declined: false,
                action: "accept".to_string(),
                values,
            })
        }
    }
    assert_eq!(
        elicit(Some(&Picking), "srv", &params).expect("accept"),
        json!({"action": "accept", "content": {"pick": "b", "count": 42, "flag": false}}),
        "the label is what the person saw, the value is what the server asked for"
    );
}

#[test]
fn mcp_029_one_form_is_open_at_a_time_on_a_router_that_sees_no_call() {
    let router = ElicitRouter::new_arc();
    let holding: Arc<dyn Elicit> = Arc::new(AnsweringOnce);
    let _call = router.register(Some(holding));
    let (elicitor, release) = router.claim().expect("a call is in flight");
    assert!(
        router.claim().is_none(),
        "a second form gets nobody, which is a decline"
    );
    drop(release);
    assert!(elicitor.elicit(&ElicitRequest::default()).is_ok());
    assert!(router.claim().is_some());
}

#[test]
fn mcp_029_the_reply_carries_who_caused_the_failure() {
    let server_side = elicitation_reply(
        Value::from(9),
        elicit(None, "srv", &json!({"mode": "nope"})),
    );
    assert_eq!(
        server_side["error"]["code"], -32602,
        "the server wrote it wrong"
    );
    let client_side = elicitation_reply(Value::from(10), Err(ElicitFailure::Other("gone".into())));
    assert_eq!(client_side["error"]["code"], -32603, "this client stopped");
    assert_eq!(client_side["error"]["message"], "elicitation failed");
}

#[derive(Default)]
struct AnsweringOnce;

impl Elicit for AnsweringOnce {
    fn elicit(&self, _request: &ElicitRequest) -> Result<ElicitReply, ElicitStop> {
        Ok(ElicitReply {
            declined: false,
            action: "accept".to_string(),
            values: BTreeMap::new(),
        })
    }
}
