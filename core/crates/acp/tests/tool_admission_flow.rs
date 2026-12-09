//! The tool-call admission path (ACP-014).

use std::cell::RefCell;
use std::time::Duration;

use reasonix_acp::client_io::{ClientError, ClientRequester};
use reasonix_acp::gating::{Admission, StaticFeatures};
use reasonix_acp::permission::PermissionDecision;
use reasonix_acp::tool_admission::{
    ApprovalPolicy, ApprovalRequest, OPT_ALLOW_PERSIST, PAID_SEARCH_TOOL, SANDBOX_ESCAPE_TOOL,
    StaticCommand, admission_for, approval_options, permission_meta, permission_params,
    request_permission, tool_result_text,
};
use serde_json::Value;

struct Policy;

impl ApprovalPolicy for Policy {
    fn session_option_name(&self, tool: &str, subject: &str) -> String {
        format!("Allow {subject} for this session ({tool})")
    }

    fn requires_fresh_approval(&self, tool: &str) -> bool {
        tool == "plan"
    }
}

#[derive(Default)]
struct Fake {
    reply: RefCell<Option<Result<Value, ClientError>>>,
    calls: RefCell<usize>,
}

impl ClientRequester for Fake {
    fn request(
        &self,
        method: &str,
        _params: Value,
        _timeout: Option<Duration>,
    ) -> Result<Value, ClientError> {
        assert_eq!(method, "session/request_permission");
        *self.calls.borrow_mut() += 1;
        match self.reply.borrow().clone() {
            Some(reply) => reply,
            None => Ok(Value::Null),
        }
    }
}

fn request(tool: &str) -> ApprovalRequest {
    ApprovalRequest {
        id: "a1".to_owned(),
        tool: tool.to_owned(),
        subject: "example.com".to_owned(),
        fresh: false,
        allows_persist: false,
        raw_input: "{\"command\":\"ls\"}".to_owned(),
        reason: String::new(),
    }
}

#[test]
fn the_admission_precedence_follows_the_posture_and_the_ceiling() {
    assert_eq!(admission_for("yolo", "ask"), Admission::Deny);
    assert_eq!(admission_for("readOnly", "yolo"), Admission::Deny);
    assert_eq!(admission_for("ask", "yolo"), Admission::Prompt);
    assert_eq!(admission_for("auto", "yolo"), Admission::Grant);
}

#[test]
fn the_paid_search_answer_offers_the_persist_choice_only_when_allowed() {
    let mut req = request(PAID_SEARCH_TOOL);
    assert_eq!(approval_options(&req, &Policy).len(), 3);
    req.allows_persist = true;
    let options = approval_options(&req, &Policy);
    assert_eq!(options[2].option_id, OPT_ALLOW_PERSIST);
}

#[test]
fn a_sandbox_escape_keeps_its_session_choice_even_when_fresh() {
    let mut req = request(SANDBOX_ESCAPE_TOOL);
    req.fresh = true;
    let options = approval_options(&req, &Policy);
    assert_eq!(options.len(), 3);
    assert_eq!(options[1].name, "Use real environment for this session");
}

#[test]
fn the_meta_block_carries_the_approval_identity_and_the_static_argv() {
    let req = request("bash");
    let command = StaticCommand {
        features: StaticFeatures::default(),
        argv: vec!["ls".to_owned(), "-la".to_owned()],
        cwd: "/proj".to_owned(),
    };
    let meta = permission_meta(&req, Some(&command));
    let reasonix = &meta["reasonix.io"];
    assert_eq!(reasonix["approvalId"], "a1");
    assert_eq!(reasonix["commandSchemaVersion"], 1);
    assert_eq!(reasonix["argv"][0], "ls");
    assert_eq!(reasonix["cwd"], "/proj");
}

#[test]
fn a_dynamic_bash_call_carries_no_argv_and_stays_interactive() {
    let req = request("bash");
    let command = StaticCommand {
        features: StaticFeatures {
            expansion: true,
            ..Default::default()
        },
        argv: vec!["echo".to_owned(), "$x".to_owned()],
        cwd: "/proj".to_owned(),
    };
    let meta = permission_meta(&req, Some(&command));
    assert!(meta["reasonix.io"].get("argv").is_none());
}

#[test]
fn the_request_names_the_gate_and_the_kind_of_the_call() {
    let req = request("bash");
    let params = permission_params("s1", &req, &Policy, None);
    assert_eq!(params.session_id, "s1");
    assert_eq!(params.tool_call.tool_call_id, "gate-a1");
    assert_eq!(params.tool_call.kind.as_deref(), Some("execute"));
    assert_eq!(params.tool_call.status.as_deref(), Some("pending"));
}

#[test]
fn a_selected_option_grants_the_call() {
    let req = request("bash");
    let params = permission_params("s1", &req, &Policy, None);
    let fake = Fake {
        reply: RefCell::new(Some(Ok(serde_json::json!({
            "outcome": {"outcome": "selected", "optionId": "allow_always"}
        })))),
        ..Default::default()
    };
    let decision = request_permission(&fake, &params);
    assert!(matches!(
        decision,
        PermissionDecision::Grant(grant) if grant.allow && grant.session && !grant.persist
    ));
}

#[test]
fn every_failed_round_trip_denies_the_call() {
    let req = request("bash");
    let params = permission_params("s1", &req, &Policy, None);

    for reply in [
        Ok(serde_json::json!({"outcome": {"outcome": "cancelled"}})),
        Ok(serde_json::json!({"outcome": {"outcome": "selected", "optionId": "unknown"}})),
        Ok(serde_json::json!("not a result")),
        Err(ClientError::transport("socket closed")),
    ] {
        let fake = Fake {
            reply: RefCell::new(Some(reply)),
            ..Default::default()
        };
        assert!(matches!(
            request_permission(&fake, &params),
            PermissionDecision::Deny
        ));
    }
}

#[test]
fn the_display_text_clips_a_plain_result_and_fences_a_diff() {
    assert_eq!(tool_result_text("hello", false), "hello");
    let diff = tool_result_text("+a\n-b", true);
    assert!(diff.starts_with("```diff\n"));
    assert!(diff.ends_with("```"));
}
