//! The tool-call admission path: what an approval may grant, the structured
//! `_meta.reasonix.io` block a supervisor may trust, the fail-closed
//! round-trip, and the display clip (dispatch.go:410-488, 570-632, 646-687).
//!
//! Two short-circuit layers sit in order: the kernel's posture verdict first,
//! and only an `ask` reaches the client round-trip. Every round-trip failure
//! denies the call, so the model receives a blocked result rather than a
//! hanging turn.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::client_io::ClientRequester;
use crate::dispatch::tool_kind;
use crate::gating::{Admission, StaticFeatures, admit, exact_argv};
use crate::permission::{
    PermissionDecision, PermissionOption, PermissionOptionKind, PermissionRequestParams,
    PermissionToolCall, resolve_permission,
};

/// The tool whose answer may be written to the user's settings
/// (permission.PaidSearch).
pub const PAID_SEARCH_TOOL: &str = "paid_search";
/// The tool that leaves the sandbox (control.SandboxEscapeApprovalTool).
pub const SANDBOX_ESCAPE_TOOL: &str = "sandbox_escape";
/// The tool that changes a setting (control.SettingApprovalTool).
pub const SETTING_CHANGE_TOOL: &str = "setting_change";
/// The tool that opens the network (permission.NetworkEgress).
pub const NETWORK_EGRESS_TOOL: &str = "network_egress";

/// The vendor option id that records the answer in the user's settings. ACP
/// names no such kind, so it travels as an `allow_always` option with its own
/// id (dispatch.go:596).
pub const OPT_ALLOW_PERSIST: &str = "allow_persist";

/// The kernel's statements about an approval. The ACP layer draws the option
/// list; the kernel owns the session-grant label and which tools always need
/// a fresh human answer.
pub trait ApprovalPolicy {
    /// The label of the session-grant option for this tool and subject.
    fn session_option_name(&self, tool: &str, subject: &str) -> String;
    /// Whether the tool always needs a fresh human answer.
    fn requires_fresh_approval(&self, tool: &str) -> bool;
}

/// One approval the controller raised.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApprovalRequest {
    pub id: String,
    pub tool: String,
    pub subject: String,
    pub fresh: bool,
    pub allows_persist: bool,
    pub raw_input: String,
    pub reason: String,
}

/// The static command the shell analyzer read out of a `bash` call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StaticCommand {
    pub features: StaticFeatures,
    pub argv: Vec<String>,
    /// The absolute working directory of the call.
    pub cwd: String,
}

/// The option id of the allow-once choice.
pub const OPT_ALLOW_ONCE: &str = "allow_once";
/// The option id of the allow-always choice.
pub const OPT_ALLOW_ALWAYS: &str = "allow_always";
/// The option id of the reject-once choice.
pub const OPT_REJECT_ONCE: &str = "reject_once";

/// The session-grant label the ACP layer owns for the tools it knows
/// (dispatch.go:580-592).
fn session_option_name_for(tool: &str, subject: &str, policy: &dyn ApprovalPolicy) -> String {
    match tool {
        PAID_SEARCH_TOOL => {
            format!("Allow {subject} (charged per request) for this session")
        }
        SANDBOX_ESCAPE_TOOL => "Use real environment for this session".to_owned(),
        SETTING_CHANGE_TOOL => format!("Allow changes to {subject} for this session"),
        NETWORK_EGRESS_TOOL => format!("Allow {subject} for this session"),
        _ => policy.session_option_name(tool, subject),
    }
}

/// Renders what an answer may grant (dispatch.go:596-632).
///
/// A paid backend, whose consent is meant to outlive the session, is the only
/// one that offers the persist choice, and only when the host states that the
/// answer can be written down.
pub fn approval_options(
    request: &ApprovalRequest,
    policy: &dyn ApprovalPolicy,
) -> Vec<PermissionOption> {
    let mut options = Vec::new();
    if request.tool == PAID_SEARCH_TOOL {
        options.push(PermissionOption {
            option_id: OPT_ALLOW_ONCE.to_owned(),
            name: "Allow".to_owned(),
            kind: PermissionOptionKind::AllowOnce,
        });
        options.push(PermissionOption {
            option_id: OPT_ALLOW_ALWAYS.to_owned(),
            name: session_option_name_for(&request.tool, &request.subject, policy),
            kind: PermissionOptionKind::AllowAlways,
        });
        if request.allows_persist {
            options.push(PermissionOption {
                option_id: OPT_ALLOW_PERSIST.to_owned(),
                name: format!(
                    "Always allow {} (charged per request; saved to your settings)",
                    request.subject
                ),
                kind: PermissionOptionKind::AllowAlways,
            });
        }
        options.push(PermissionOption {
            option_id: OPT_REJECT_ONCE.to_owned(),
            name: "Reject".to_owned(),
            kind: PermissionOptionKind::RejectOnce,
        });
        return options;
    }

    if request.fresh || policy.requires_fresh_approval(&request.tool) {
        if matches!(
            request.tool.as_str(),
            SANDBOX_ESCAPE_TOOL | NETWORK_EGRESS_TOOL | SETTING_CHANGE_TOOL
        ) {
            options.push(PermissionOption {
                option_id: OPT_ALLOW_ONCE.to_owned(),
                name: "Allow".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            });
            options.push(PermissionOption {
                option_id: OPT_ALLOW_ALWAYS.to_owned(),
                name: session_option_name_for(&request.tool, &request.subject, policy),
                kind: PermissionOptionKind::AllowAlways,
            });
            options.push(PermissionOption {
                option_id: OPT_REJECT_ONCE.to_owned(),
                name: "Reject".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            });
            return options;
        }
        options.push(PermissionOption {
            option_id: OPT_ALLOW_ONCE.to_owned(),
            name: "Allow".to_owned(),
            kind: PermissionOptionKind::AllowOnce,
        });
        options.push(PermissionOption {
            option_id: OPT_REJECT_ONCE.to_owned(),
            name: "Reject".to_owned(),
            kind: PermissionOptionKind::RejectOnce,
        });
        return options;
    }

    options.push(PermissionOption {
        option_id: OPT_ALLOW_ONCE.to_owned(),
        name: "Allow".to_owned(),
        kind: PermissionOptionKind::AllowOnce,
    });
    options.push(PermissionOption {
        option_id: OPT_ALLOW_ALWAYS.to_owned(),
        name: session_option_name_for(&request.tool, &request.subject, policy),
        kind: PermissionOptionKind::AllowAlways,
    });
    options.push(PermissionOption {
        option_id: OPT_REJECT_ONCE.to_owned(),
        name: "Reject".to_owned(),
        kind: PermissionOptionKind::RejectOnce,
    });
    options
}

/// The structured `_meta` block a supervisor may trust independently of the
/// model-supplied raw input (dispatch.go:465-488).
pub fn permission_meta(
    request: &ApprovalRequest,
    command: Option<&StaticCommand>,
) -> BTreeMap<String, Value> {
    let mut reasonix = BTreeMap::new();
    reasonix.insert("approvalId".to_owned(), Value::from(request.id.clone()));
    reasonix.insert("tool".to_owned(), Value::from(request.tool.clone()));
    reasonix.insert("subject".to_owned(), Value::from(request.subject.clone()));
    reasonix.insert("fresh".to_owned(), Value::from(request.fresh));
    if !request.reason.trim().is_empty() {
        reasonix.insert("reason".to_owned(), Value::from(request.reason.trim()));
    }
    if request.tool == "bash"
        && let Some(command) = command
        && exact_argv(&command.features, &command.argv).is_ok()
        && !command.argv.is_empty()
        && !command.cwd.is_empty()
    {
        reasonix.insert("commandSchemaVersion".to_owned(), Value::from(1));
        reasonix.insert("argv".to_owned(), Value::from(command.argv.clone()));
        reasonix.insert("cwd".to_owned(), Value::from(command.cwd.clone()));
    }
    let mut meta = BTreeMap::new();
    meta.insert(
        "reasonix.io".to_owned(),
        serde_json::to_value(reasonix).expect("meta serializes"),
    );
    meta
}

/// The `session/request_permission` params for one approval
/// (dispatch.go:422-451).
pub fn permission_params(
    session_id: &str,
    request: &ApprovalRequest,
    policy: &dyn ApprovalPolicy,
    command: Option<&StaticCommand>,
) -> PermissionRequestParams {
    let mut title = request.tool.clone();
    if !request.subject.is_empty() {
        title = format!("{} {}", request.tool, request.subject);
    }
    let raw_input = serde_json::from_str::<Value>(&request.raw_input)
        .ok()
        .filter(|_| !request.raw_input.trim().is_empty());
    PermissionRequestParams {
        session_id: session_id.to_owned(),
        tool_call: PermissionToolCall {
            tool_call_id: format!("gate-{}", request.id),
            name: Some(request.tool.clone()),
            title: Some(title),
            kind: Some(tool_kind(&request.tool).to_owned()),
            status: Some("pending".to_owned()),
            content: None,
            raw_input,
            locations: None,
            meta: Some(permission_meta(request, command)),
        },
        options: approval_options(request, policy),
    }
}

/// The admission decision for a call: the posture verdict first, and only an
/// `ask` reaches the client.
pub fn admission_for(posture: &str, ceiling: &str) -> Admission {
    admit(posture, ceiling)
}

/// Runs the permission round-trip. Every failure denies the call
/// (dispatch.go:437-450).
pub fn request_permission(
    requester: &dyn ClientRequester,
    params: &PermissionRequestParams,
) -> PermissionDecision {
    let value = match requester.request(
        "session/request_permission",
        serde_json::to_value(params).expect("permission params serialize"),
        None,
    ) {
        Ok(value) => value,
        Err(_) => return PermissionDecision::Deny,
    };
    let result: crate::permission::PermissionRequestResult = match serde_json::from_value(value) {
        Ok(result) => result,
        Err(_) => return PermissionDecision::Deny,
    };
    resolve_permission(&result)
}

/// The display text of a tool result: a plain result is clipped, and a diff
/// the host marked as such is fenced instead of clipped
/// (dispatch.go:646-687).
pub fn tool_result_text(text: &str, is_diff: bool) -> String {
    crate::dispatch::tool_result_text(text, is_diff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_io::ClientError;
    use std::cell::RefCell;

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
        seen: RefCell<Vec<Value>>,
    }

    impl ClientRequester for Fake {
        fn request(
            &self,
            method: &str,
            params: Value,
            _timeout: Option<std::time::Duration>,
        ) -> Result<Value, ClientError> {
            assert_eq!(method, "session/request_permission");
            self.seen.borrow_mut().push(params);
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
    fn the_paid_search_tool_offers_the_persist_choice_only_when_allowed() {
        let mut req = request(PAID_SEARCH_TOOL);
        let options = approval_options(&req, &Policy);
        assert_eq!(options.len(), 3);
        assert_eq!(options[1].option_id, OPT_ALLOW_ALWAYS);
        assert_eq!(
            options[1].name,
            "Allow example.com (charged per request) for this session"
        );

        req.allows_persist = true;
        let options = approval_options(&req, &Policy);
        assert_eq!(options.len(), 4);
        assert_eq!(options[2].option_id, OPT_ALLOW_PERSIST);
        assert_eq!(options[2].kind, PermissionOptionKind::AllowAlways);
    }

    #[test]
    fn a_fresh_tool_answers_once_only() {
        let mut req = request("plan");
        req.fresh = true;
        let options = approval_options(&req, &Policy);
        assert_eq!(options.len(), 2);
        assert_eq!(options[0].option_id, OPT_ALLOW_ONCE);
        assert_eq!(options[1].option_id, OPT_REJECT_ONCE);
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
    fn an_ordinary_tool_offers_allow_once_allow_always_and_reject() {
        let options = approval_options(&request("bash"), &Policy);
        assert_eq!(options.len(), 3);
        assert_eq!(options[1].option_id, OPT_ALLOW_ALWAYS);
    }

    #[test]
    fn the_meta_block_carries_the_approval_identity() {
        let mut req = request("bash");
        req.reason = "writes outside the workspace".to_owned();
        let meta = permission_meta(&req, None);
        let reasonix = &meta["reasonix.io"];
        assert_eq!(reasonix["approvalId"], "a1");
        assert_eq!(reasonix["tool"], "bash");
        assert_eq!(reasonix["fresh"], false);
        assert_eq!(reasonix["reason"], "writes outside the workspace");
        assert!(reasonix.get("argv").is_none());
    }

    #[test]
    fn a_static_bash_call_carries_the_argv_and_the_cwd() {
        let req = request("bash");
        let command = StaticCommand {
            features: StaticFeatures::default(),
            argv: vec!["ls".to_owned(), "-la".to_owned()],
            cwd: "/proj".to_owned(),
        };
        let meta = permission_meta(&req, Some(&command));
        let reasonix = &meta["reasonix.io"];
        assert_eq!(reasonix["commandSchemaVersion"], 1);
        assert_eq!(reasonix["argv"][0], "ls");
        assert_eq!(reasonix["cwd"], "/proj");
    }

    #[test]
    fn a_dynamic_bash_call_carries_no_argv() {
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
    fn the_request_params_name_the_gate_and_carry_the_options() {
        let req = request("bash");
        let params = permission_params("s1", &req, &Policy, None);
        assert_eq!(params.session_id, "s1");
        assert_eq!(params.tool_call.tool_call_id, "gate-a1");
        assert_eq!(params.tool_call.kind.as_deref(), Some("execute"));
        assert_eq!(params.tool_call.status.as_deref(), Some("pending"));
        assert_eq!(params.options.len(), 3);
    }

    #[test]
    fn a_selected_option_grants_and_every_failure_denies() {
        let req = request("bash");
        let params = permission_params("s1", &req, &Policy, None);

        let fake = Fake {
            reply: RefCell::new(Some(Ok(serde_json::json!({
                "outcome": {"outcome": "selected", "optionId": "allow_once"}
            })))),
            ..Default::default()
        };
        let decision = request_permission(&fake, &params);
        assert!(matches!(
            decision,
            PermissionDecision::Grant(grant) if grant.allow && !grant.session
        ));

        let fake = Fake {
            reply: RefCell::new(Some(Ok(serde_json::json!({
                "outcome": {"outcome": "cancelled"}
            })))),
            ..Default::default()
        };
        assert!(matches!(
            request_permission(&fake, &params),
            PermissionDecision::Deny
        ));

        let fake = Fake {
            reply: RefCell::new(Some(Err(ClientError::transport("socket closed")))),
            ..Default::default()
        };
        assert!(matches!(
            request_permission(&fake, &params),
            PermissionDecision::Deny
        ));

        let fake = Fake {
            reply: RefCell::new(Some(Ok(serde_json::json!("not a result")))),
            ..Default::default()
        };
        assert!(matches!(
            request_permission(&fake, &params),
            PermissionDecision::Deny
        ));
    }

    #[test]
    fn the_admission_follows_the_posture_and_the_ceiling() {
        assert_eq!(admission_for("yolo", "ask"), Admission::Deny);
        assert_eq!(admission_for("ask", "yolo"), Admission::Prompt);
        assert_eq!(admission_for("auto", "yolo"), Admission::Grant);
    }

    #[test]
    fn the_display_text_clips_a_plain_result_and_fences_a_diff() {
        assert_eq!(tool_result_text("hello", false), "hello");
        let diff = tool_result_text("+a\n-b", true);
        assert!(diff.starts_with("```diff\n"));
        assert!(diff.ends_with("```"));
    }
}
