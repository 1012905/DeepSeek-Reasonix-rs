use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::remember_policy::{
    MAX_AUTO_REMEMBER_BODY_RUNES, RememberReason, assess_remember_write, parse_remember_request,
    remember_request_name,
};
use super::{FactScope, FactType, Memory, Store};

fn tempdir() -> tempfile::TempDir {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join("target/test-tmp");
    fs::create_dir_all(&base).expect("create worktree test temp root");
    tempfile::Builder::new()
        .prefix(".tmprememberpolicy")
        .tempdir_in(&base)
        .expect("create remember policy test directory")
}

fn store_at(root: &Path) -> Store {
    Store::new(root.join("memory"))
}

fn request() -> Value {
    json!({
        "name": "release-target",
        "description": "Release target",
        "type": "project",
        "body": "Use main-v2."
    })
}

fn assess(store: &Store, request: &Value) -> super::remember_policy::RememberAssessment {
    assess_remember_write(store, request.to_string().as_bytes())
}

#[test]
fn remember_policy_auto_allows_only_explicit_project_or_reference_creates() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    for typ in ["project", "reference", " PROJECT ", "Reference"] {
        let mut input = request();
        input["type"] = json!(typ);
        let assessment = assess(&store, &input);
        assert!(assessment.auto_allow, "{typ}: {assessment:?}");
        assert_eq!(assessment.reason, RememberReason::NewLowRiskProjectFact);
        assert_eq!(assessment.name, "release-target");
        let expected_type = if typ.trim().eq_ignore_ascii_case("reference") {
            FactType::Reference
        } else {
            FactType::Project
        };
        assert_eq!(assessment.fact_type, Some(expected_type));
        assert_eq!(assessment.scope, Some(FactScope::Project));
    }
}

#[test]
fn remember_policy_reason_precedence_matches_go_control_flow() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let blocked_root = tempdir();
    let blocked = store_at(blocked_root.path());
    fs::write(blocked_root.path().join("memory"), b"not a directory")
        .expect("block store directory");

    let mut missing_name = request();
    missing_name["name"] = json!("!!!");
    missing_name["body"] = json!("x".repeat(6001));
    let mut over_budget_sensitive = request();
    over_budget_sensitive["body"] = json!(format!(
        "DEPLOY_API_KEY=sk-example-secret-value-123456 {}",
        "x".repeat(6000)
    ));
    let mut sensitive = request();
    sensitive["body"] = json!("DEPLOY_API_KEY=sk-example-secret-value-123456");

    let cases = [
        (
            json!({"name":"global/release-target.md","type":"project","scope":"project"}),
            RememberReason::ReferenceScopeConflict,
        ),
        (
            json!({"name":"release-target","type":"project"}),
            RememberReason::DescriptionAndBodyRequired,
        ),
        (
            json!({"description":"Release target","body":"Use main-v2."}),
            RememberReason::TypeNotLowRisk,
        ),
        (
            json!({"name":"release-target","description":"Release target","type":"project","scope":"global","id":"mem-1","activation":"pinned","body":"Use main-v2."}),
            RememberReason::GlobalRequiresConfirmation,
        ),
        (
            json!({"description":"Update","type":"project","body":"Updated body.","expected_revision":1}),
            RememberReason::UpdateRequiresConfirmation,
        ),
        (
            json!({"name":"release-target","description":"Release target","type":"project","activation":"pinned","body":"DEPLOY_API_KEY=sk-example-secret-value-123456"}),
            RememberReason::PinningRequiresConfirmation,
        ),
        (missing_name, RememberReason::NameNotDerivable),
        (over_budget_sensitive, RememberReason::BodyExceedsBudget),
        (sensitive.clone(), RememberReason::SensitiveContent),
    ];
    for (input, reason) in cases {
        let assessment = assess(&store, &input);
        assert!(!assessment.auto_allow, "{input}: {assessment:?}");
        assert_eq!(assessment.reason, reason, "{input}");
    }

    let unavailable = assess(
        &Store::default(),
        &json!({"description":"Release target","body":"Use main-v2."}),
    );
    assert_eq!(unavailable.reason, RememberReason::ProjectStoreUnavailable);
    let unreadable = assess(&blocked, &sensitive);
    assert_eq!(unreadable.reason, RememberReason::SensitiveContent);
    let unreadable = assess(&blocked, &request());
    assert_eq!(unreadable.reason, RememberReason::StoreUnreadable);
}

#[test]
fn remember_policy_parse_failures_and_null_follow_go_json_rules() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    for args in [
        b"not json".as_slice(),
        b"[]".as_slice(),
        b"true".as_slice(),
        b"\"text\"".as_slice(),
        br#"{"name":7}"#.as_slice(),
        br#"{"name":7,"name":"release-target","description":"Release target","type":"project","body":"Use main-v2."}"#.as_slice(),
        br#"{"verified":"yes"}"#.as_slice(),
        br#"{"importance":"high"}"#.as_slice(),
    ] {
        let assessment = assess_remember_write(&store, args);
        assert_eq!(
            assessment.reason,
            RememberReason::InvalidRequest,
            "{args:?}"
        );
        assert!(!assessment.auto_allow);
        assert_eq!(assessment.fact_type, None);
        assert_eq!(assessment.scope, None);
    }
    let null = assess_remember_write(&store, b"null");
    assert_eq!(null.reason, RememberReason::DescriptionAndBodyRequired);
    let null_fields = assess(
        &store,
        &json!({
            "name": null,
            "description": "Release target",
            "type": "project",
            "body": "Use main-v2.",
            "verified": null,
            "importance": null
        }),
    );
    assert!(null_fields.auto_allow, "{null_fields:?}");
    assert_eq!(null_fields.name, "release-target");

    let folded = assess_remember_write(
        &store,
        br#"{"NAME":"release-target","DESCRIPTION":"Release target","TYPE":"project","BODY":"Use main-v2.","EXPECTED_REVISION":null}"#,
    );
    assert!(folded.auto_allow, "{folded:?}");
    assert_eq!(folded.name, "release-target");
    let duplicate = assess_remember_write(
        &store,
        br#"{"name":"first","name":"release-target","description":"Release target","type":"project","body":"Use main-v2."}"#,
    );
    assert!(duplicate.auto_allow, "{duplicate:?}");
    assert_eq!(duplicate.name, "release-target");
}

#[test]
fn remember_policy_name_derivation_and_id_update_precedence_match_go() {
    let base = parse_remember_request(
        br#"{"name":" explicit-name ","title":"Title Name","description":"Description Name"}"#,
    )
    .expect("parse");
    assert_eq!(remember_request_name(&base), "explicit-name");
    let title =
        parse_remember_request(br#"{"title":"Title Name","description":"Description Name"}"#)
            .expect("parse");
    assert_eq!(remember_request_name(&title), "title-name");
    let description =
        parse_remember_request(br#"{"description":"Description Name"}"#).expect("parse");
    assert_eq!(remember_request_name(&description), "description-name");
    let id = parse_remember_request(
        br#"{"id":"mem-1","title":"Title Name","description":"Description Name"}"#,
    )
    .expect("parse");
    assert_eq!(remember_request_name(&id), "");

    let tmp = tempdir();
    let store = store_at(tmp.path());
    let whitespace_id = assess(
        &store,
        &json!({"id":" ","description":"Description Name","type":"project","body":"Body"}),
    );
    assert_eq!(whitespace_id.reason, RememberReason::NameNotDerivable);
    let negative_revision = assess(
        &store,
        &json!({"name":"release-target","description":"Description Name","type":"project","body":"Body","expected_revision":-1}),
    );
    assert!(negative_revision.auto_allow);
}

#[test]
fn remember_policy_qualified_reference_scope_resolution_is_exact() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let global = assess(
        &store,
        &json!({"name":"global/release-target.md","description":"Release target","type":"project","body":"Use main-v2."}),
    );
    assert_eq!(global.reason, RememberReason::GlobalRequiresConfirmation);
    assert_eq!(global.name, "release-target");
    assert_eq!(global.scope, Some(FactScope::Global));
    let conflict = assess(
        &store,
        &json!({"name":"global/release-target.md","description":"Release target","type":"project","scope":"project","body":"Use main-v2."}),
    );
    assert_eq!(conflict.reason, RememberReason::ReferenceScopeConflict);
    let project = assess(
        &store,
        &json!({"name":"project/release-target.md","description":"Release target","type":"reference","scope":"project","body":"Use main-v2."}),
    );
    assert!(project.auto_allow, "{project:?}");
    assert_eq!(project.scope, Some(FactScope::Project));
}

#[test]
fn remember_policy_body_budget_counts_raw_runes_inclusively() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    assert_eq!(MAX_AUTO_REMEMBER_BODY_RUNES, 6000);
    let exact = assess(
        &store,
        &json!({"name":"release-target","description":"Release target","type":"project","body":"界".repeat(6000)}),
    );
    assert!(exact.auto_allow, "{exact:?}");
    let over = assess(
        &store,
        &json!({"name":"release-target","description":"Release target","type":"project","body":format!("{} ", "界".repeat(6000))}),
    );
    assert_eq!(over.reason, RememberReason::BodyExceedsBudget);
}

#[test]
fn remember_policy_sensitive_screening_covers_go_redaction_email_and_private_keys() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let bodies = [
        "DEPLOY_API_KEY=sk-example-secret-value-123456",
        "https://user:password@example.test/path",
        "Cookie: session=abc123; theme=dark",
        "Bearer abcdefghijklmnopqrstuvwxyz",
        "ghp_abcdefghijklmnopqrstuvwxyz",
        "xoxb-abcdefghijklmnopqrstuv",
        "AKIAABCDEFGHIJKLMNOP",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.signature",
        "Contact release-owner@example.test.",
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
    ];
    for body in bodies {
        let mut input = request();
        input["body"] = json!(body);
        let assessment = assess(&store, &input);
        assert_eq!(
            assessment.reason,
            RememberReason::SensitiveContent,
            "{body}"
        );
    }
    for safe in [
        "Use the cache key.",
        "The token bucket is empty.",
        "PWD=/workspace",
        "monkey=banana",
        "DEPLOY_API_KEY=[redacted]",
        "Authorization: [redacted]",
        "Cookie: session=[redacted]",
        "https://[redacted]@example.test/path",
    ] {
        let mut input = request();
        input["body"] = json!(safe);
        let assessment = assess(&store, &input);
        assert!(assessment.auto_allow, "{safe}: {assessment:?}");
    }
    for field in ["name", "title", "description", "body"] {
        let mut input = request();
        input[field] = json!("owner@example.test");
        let assessment = assess(&store, &input);
        assert_eq!(
            assessment.reason,
            RememberReason::SensitiveContent,
            "{field}"
        );
    }
}

#[test]
fn remember_policy_sensitive_screening_uses_go_ascii_regex_semantics() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    for body in [
        "界Bearer abcdefghijklmnopqrstuvwxyz",
        "界Cookie: session=abcdefghijklmnop",
        "ghp_abcdefghijklmnopqrstuvwxyz界",
        "https://user\u{a0}pass@example.test/path",
    ] {
        let mut input = request();
        input["body"] = json!(body);
        let assessment = assess(&store, &input);
        assert_eq!(
            assessment.reason,
            RememberReason::SensitiveContent,
            "{body}"
        );
    }
    let mut input = request();
    input["body"] = json!("Bearer\u{a0}abcdefghijklmnopqrstuvwxyz");
    assert!(assess(&store, &input).auto_allow);
}

#[test]
fn remember_policy_json_keys_follow_go_unicode_simple_folding() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    let args = r#"{"NAME":"release-target","deſcription":"Release target","TYPE":"project","BODY":"Use main-v2.","keywordſ":"alias","subject_Key":"release"}"#;
    let parsed = parse_remember_request(args.as_bytes()).expect("parse folded keys");
    assert_eq!(parsed.description, "Release target");
    assert_eq!(parsed.keywords, "alias");
    assert_eq!(parsed.subject_key, "release");
    let assessment = assess_remember_write(&store, args.as_bytes());
    assert!(assessment.auto_allow, "{assessment:?}");
}

#[test]
fn remember_policy_duplicate_checks_cover_slug_title_and_description() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    store
        .save(Memory {
            name: "release-target".into(),
            title: "Release target".into(),
            description: "Current release branch".into(),
            body: "Use main-v2.".into(),
            ..Memory::default()
        })
        .expect("save existing fact");

    let requests = [
        json!({"name":"Release Target!","description":"Changed branch","type":"project","body":"Use release-v2."}),
        json!({"name":"another-name","title":"RELEASE, target!","description":"Changed branch","type":"project","body":"Use release-v2."}),
        json!({"name":"another-name","title":"Different","description":"Current RELEASE-branch!","type":"project","body":"Use release-v2."}),
    ];
    for input in requests {
        let assessment = assess(&store, &input);
        assert_eq!(
            assessment.reason,
            RememberReason::PossibleDuplicate,
            "{input}"
        );
    }
}

#[test]
fn remember_policy_reason_text_is_stable_and_typed() {
    let cases = [
        (RememberReason::InvalidRequest, "invalid remember request"),
        (
            RememberReason::ReferenceScopeConflict,
            "memory reference scope conflicts with explicit scope",
        ),
        (
            RememberReason::DescriptionAndBodyRequired,
            "description and body are required",
        ),
        (
            RememberReason::ProjectStoreUnavailable,
            "project memory store is unavailable",
        ),
        (
            RememberReason::TypeNotLowRisk,
            "only explicitly classified project/reference facts are low-risk",
        ),
        (
            RememberReason::GlobalRequiresConfirmation,
            "global memory requires confirmation",
        ),
        (
            RememberReason::UpdateRequiresConfirmation,
            "memory updates require confirmation",
        ),
        (
            RememberReason::PinningRequiresConfirmation,
            "pinning a memory loads it into every session and requires confirmation",
        ),
        (
            RememberReason::NameNotDerivable,
            "memory name cannot be derived",
        ),
        (
            RememberReason::BodyExceedsBudget,
            "memory body exceeds the automatic-write budget",
        ),
        (
            RememberReason::SensitiveContent,
            "memory may contain sensitive information",
        ),
        (
            RememberReason::StoreUnreadable,
            "memory store cannot be read; automatic writes are unavailable",
        ),
        (
            RememberReason::PossibleDuplicate,
            "an existing memory may already cover this fact",
        ),
        (
            RememberReason::NewLowRiskProjectFact,
            "new low-risk project fact",
        ),
    ];
    for (reason, text) in cases {
        assert_eq!(reason.as_str(), text);
        assert_eq!(reason.to_string(), text);
    }
}

#[test]
fn remember_policy_pair_scan_reads_padded_quoted_and_schemed_values() {
    let tmp = tempdir();
    let store = store_at(tmp.path());
    for body in [
        "api_key : 'abcdef123456789'",
        "Authorization: Bearer abcdef",
        "x, token = 9f8a7b",
    ] {
        let mut input = request();
        input["body"] = json!(body);
        let assessment = assess(&store, &input);
        assert_eq!(
            assessment.reason,
            RememberReason::SensitiveContent,
            "{body}: {assessment:?}"
        );
    }
    for safe in [
        "api_key = 'abc**def'",
        "api_key =",
        "monkey = banana",
        "note : a plain sentence",
    ] {
        let mut input = request();
        input["body"] = json!(safe);
        let assessment = assess(&store, &input);
        assert!(assessment.auto_allow, "{safe}: {assessment:?}");
    }
}
