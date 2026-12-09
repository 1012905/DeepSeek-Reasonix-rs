//! The vendor request router (ACP-011).

use reasonix_acp::errors::{RpcError, RpcErrorCode};
use reasonix_acp::methods::{
    SESSION_EXTENSION_SUBMIT_FORM, SESSION_GOAL_PAUSE, SESSION_GOAL_RESUME, SESSION_INBOX_LIST,
    SESSION_MCP_RECONNECT, SESSION_STATUS, SESSION_STEER,
};
use reasonix_acp::vendor_router::{INBOX_VERBS, VendorSessions, dispatch};
use serde_json::Value;
use std::cell::RefCell;

struct Fake {
    calls: RefCell<Vec<String>>,
    live: bool,
}

impl Fake {
    fn new(live: bool) -> Self {
        Self {
            calls: RefCell::new(Vec::new()),
            live,
        }
    }
}

impl VendorSessions for Fake {
    fn has_session(&self, session_id: &str) -> bool {
        self.live && session_id == "s1"
    }

    fn steer(&self, session_id: &str, prompt: &str) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("steer:{session_id}:{prompt}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn inbox(&self, session_id: &str, verb: &str, _params: &Value) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("inbox:{session_id}:{verb}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn goal(&self, session_id: &str, action: &str) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("goal:{session_id}:{action}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn status(&self, session_id: &str) -> Result<Value, RpcError> {
        self.calls.borrow_mut().push(format!("status:{session_id}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn mcp_status(&self, session_id: &str) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("mcp_status:{session_id}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn info(&self, session_id: &str) -> Result<Value, RpcError> {
        self.calls.borrow_mut().push(format!("info:{session_id}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn mcp_servers(&self, session_id: &str) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("mcp_servers:{session_id}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn reconnect(&self, session_id: &str, name: &str) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("reconnect:{session_id}:{name}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn disconnect(&self, session_id: &str, name: &str) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("disconnect:{session_id}:{name}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn submit_form(
        &self,
        session_id: &str,
        plugin_id: &str,
        surface_id: &str,
        _values: &Value,
    ) -> Result<Value, RpcError> {
        self.calls
            .borrow_mut()
            .push(format!("submit:{session_id}:{plugin_id}/{surface_id}"));
        Ok(serde_json::json!({"ok": true}))
    }

    fn reload_extensions(&self, session_id: &str) -> Result<Value, RpcError> {
        self.calls.borrow_mut().push(format!("reload:{session_id}"));
        Ok(serde_json::json!({"ok": true}))
    }
}

fn params() -> Value {
    serde_json::json!({
        "sessionId": "s1",
        "prompt": "stop",
        "name": "fs",
        "pluginId": "p",
        "surfaceId": "s",
        "values": {}
    })
}

#[test]
fn every_registered_vendor_method_reaches_its_controller_call() {
    let sessions = Fake::new(true);
    for method in reasonix_acp::extensions::VENDOR_REQUEST_METHODS {
        assert!(
            dispatch(method, &params(), &sessions).is_ok(),
            "{method} should dispatch"
        );
    }
    assert_eq!(sessions.calls.borrow().len(), 20);
}

#[test]
fn an_unknown_session_is_refused_before_the_controller_call() {
    let sessions = Fake::new(false);
    let err = dispatch(SESSION_STATUS, &params(), &sessions).unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/status: unknown session s1"
    );
    assert!(sessions.calls.borrow().is_empty());
}

#[test]
fn an_empty_steer_prompt_is_refused() {
    let sessions = Fake::new(true);
    let err = dispatch(
        SESSION_STEER,
        &serde_json::json!({"sessionId": "s1", "prompt": "  "}),
        &sessions,
    )
    .unwrap_err();
    assert_eq!(err.message, "_reasonix.io/session/steer: empty prompt");
    assert!(sessions.calls.borrow().is_empty());
}

#[test]
fn the_goal_actions_reach_the_goal_call() {
    let sessions = Fake::new(true);
    dispatch(SESSION_GOAL_RESUME, &params(), &sessions).unwrap();
    dispatch(SESSION_GOAL_PAUSE, &params(), &sessions).unwrap();
    assert_eq!(sessions.calls.borrow().len(), 2);
    assert!(sessions.calls.borrow()[0].starts_with("goal:s1:"));
}

#[test]
fn the_inbox_verbs_reach_the_inbox_call() {
    let sessions = Fake::new(true);
    for verb in INBOX_VERBS {
        dispatch(verb, &params(), &sessions).unwrap();
    }
    assert_eq!(sessions.calls.borrow().len(), 9);
    assert!(
        sessions
            .calls
            .borrow()
            .contains(&format!("inbox:s1:{SESSION_INBOX_LIST}"))
    );
}

#[test]
fn the_mcp_control_methods_need_a_server_name() {
    let sessions = Fake::new(true);
    let err = dispatch(
        SESSION_MCP_RECONNECT,
        &serde_json::json!({"sessionId": "s1", "name": " "}),
        &sessions,
    )
    .unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/mcp/reconnect: name is required"
    );
}

#[test]
fn the_form_submission_needs_its_plugin_and_surface() {
    let sessions = Fake::new(true);
    let err = dispatch(
        SESSION_EXTENSION_SUBMIT_FORM,
        &serde_json::json!({"sessionId": "s1", "pluginId": "p"}),
        &sessions,
    )
    .unwrap_err();
    assert_eq!(
        err.message,
        "_reasonix.io/session/extension/submitForm: pluginId and surfaceId are required"
    );
}

#[test]
fn an_unregistered_method_is_not_found() {
    let sessions = Fake::new(true);
    let err = dispatch(
        "_reasonix.io/session/nope",
        &serde_json::json!({"sessionId": "s1"}),
        &sessions,
    )
    .unwrap_err();
    assert_eq!(err.code, RpcErrorCode::MethodNotFound);
}
