//! The MCP and extension control handlers (ACP-018).

use std::collections::BTreeMap;

use reasonix_acp::errors::RpcErrorCode;
use reasonix_acp::mcp_control::{
    McpControl, ReconnectOutcome, SessionExtensionFormParams, SessionMcpNameParams,
};
use reasonix_acp::mcp_handlers::{SessionControlProvider, disconnect, reconnect, submit_form};
use serde_json::Value;

struct Fake {
    outcome: ReconnectOutcome,
    live: bool,
    form_error: Option<String>,
    calls: std::cell::RefCell<Vec<String>>,
}

impl Fake {
    fn new(outcome: ReconnectOutcome) -> Self {
        Self {
            outcome,
            live: true,
            form_error: None,
            calls: std::cell::RefCell::new(Vec::new()),
        }
    }
}

impl McpControl for Fake {
    fn reconnect(&self, name: &str) -> ReconnectOutcome {
        self.calls.borrow_mut().push(format!("reconnect:{name}"));
        self.outcome.clone()
    }

    fn disconnect(&self, name: &str) -> bool {
        self.calls.borrow_mut().push(format!("disconnect:{name}"));
        self.live
    }

    fn submit_form(
        &self,
        plugin_id: &str,
        surface_id: &str,
        _values: &BTreeMap<String, Value>,
    ) -> Result<(), String> {
        self.calls
            .borrow_mut()
            .push(format!("submit:{plugin_id}/{surface_id}"));
        match &self.form_error {
            Some(err) => Err(err.clone()),
            None => Ok(()),
        }
    }
}

struct Provider {
    control: Fake,
}

impl SessionControlProvider for Provider {
    fn control(&self, session_id: &str) -> Option<&dyn McpControl> {
        if session_id == "s1" {
            Some(&self.control)
        } else {
            None
        }
    }
}

fn provider() -> Provider {
    Provider {
        control: Fake::new(ReconnectOutcome::Ready { tools: 5 }),
    }
}

#[test]
fn a_reconnect_reports_the_tools_the_server_registered() {
    let provider = provider();
    let params = SessionMcpNameParams {
        session_id: "s1".to_owned(),
        name: " fs ".to_owned(),
    };
    let result = reconnect(&provider, &params).unwrap();
    assert_eq!(result.state, "ready");
    assert_eq!(result.tools, Some(5));
    assert_eq!(result.name, "fs");
    assert_eq!(provider.control.calls.borrow()[0], "reconnect:fs");
}

#[test]
fn an_unapproved_server_is_answered_with_what_it_would_run_and_never_starts() {
    let mut provider = provider();
    provider.control.outcome = ReconnectOutcome::ApprovalOwed {
        launch: "npx fs".to_owned(),
    };
    let params = SessionMcpNameParams {
        session_id: "s1".to_owned(),
        name: "fs".to_owned(),
    };
    let result = reconnect(&provider, &params).unwrap();
    assert_eq!(result.state, "approval_owed");
    assert_eq!(result.code.as_deref(), Some("mcp.approval_owed"));
    assert_eq!(result.launch.as_deref(), Some("npx fs"));
    assert!(result.tools.is_none());
}

#[test]
fn a_failed_reconnect_carries_the_error() {
    let mut provider = provider();
    provider.control.outcome = ReconnectOutcome::Failed {
        error: "boom".to_owned(),
    };
    let params = SessionMcpNameParams {
        session_id: "s1".to_owned(),
        name: "fs".to_owned(),
    };
    let result = reconnect(&provider, &params).unwrap();
    assert_eq!(result.state, "failed");
    assert_eq!(result.error.as_deref(), Some("boom"));
}

#[test]
fn an_unknown_session_and_a_blank_name_are_refused() {
    let provider = provider();
    let unknown = SessionMcpNameParams {
        session_id: "s9".to_owned(),
        name: "fs".to_owned(),
    };
    let err = reconnect(&provider, &unknown).unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/mcp/reconnect: unknown session s9"
    );

    let blank = SessionMcpNameParams {
        session_id: "s1".to_owned(),
        name: "  ".to_owned(),
    };
    let err = reconnect(&provider, &blank).unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/mcp/reconnect: name is required"
    );
}

#[test]
fn a_disconnect_reports_whether_a_server_was_live() {
    let mut provider = provider();
    provider.control.live = false;
    let params = SessionMcpNameParams {
        session_id: "s1".to_owned(),
        name: "fs".to_owned(),
    };
    let result = disconnect(&provider, &params).unwrap();
    assert!(!result.disconnected);
    assert_eq!(result.schema_version, 1);
    assert_eq!(provider.control.calls.borrow()[0], "disconnect:fs");
}

#[test]
fn a_form_submission_needs_its_plugin_and_surface() {
    let provider = provider();
    let params = SessionExtensionFormParams {
        session_id: "s1".to_owned(),
        plugin_id: "p".to_owned(),
        surface_id: String::new(),
        values: BTreeMap::new(),
    };
    let err = submit_form(&provider, &params).unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/extension/submitForm: pluginId and surfaceId are required"
    );
}

#[test]
fn a_form_submission_reaches_the_owning_extension() {
    let provider = provider();
    let mut values = BTreeMap::new();
    values.insert("answer".to_owned(), Value::from("yes"));
    let params = SessionExtensionFormParams {
        session_id: "s1".to_owned(),
        plugin_id: "p".to_owned(),
        surface_id: "s".to_owned(),
        values,
    };
    let result = submit_form(&provider, &params).unwrap();
    assert!(result.accepted);
    assert_eq!(provider.control.calls.borrow()[0], "submit:p/s");
}

#[test]
fn an_extension_failure_is_an_internal_error_not_a_bad_request() {
    let mut provider = provider();
    provider.control.form_error = Some("surface closed".to_owned());
    let params = SessionExtensionFormParams {
        session_id: "s1".to_owned(),
        plugin_id: "p".to_owned(),
        surface_id: "s".to_owned(),
        values: BTreeMap::new(),
    };
    let err = submit_form(&provider, &params).unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/extension/submitForm: surface closed"
    );
    assert_eq!(err.code, RpcErrorCode::Internal);
}
