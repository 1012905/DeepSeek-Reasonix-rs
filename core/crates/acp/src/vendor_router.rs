//! The vendor request router: every `_reasonix.io` request the agent accepts,
//! and the refusals that precede it (extensions.rs registry; inbox.go:40-78;
//! session_goal.go; session_mcp_control.go:82-96).
//!
//! Requests are never gated by the initialize opt-in; only the notifications
//! are. An unknown method falls through to `-32601`, and an unknown session to
//! `-32602`.

use serde_json::Value;

use crate::errors::{RpcError, RpcErrorCode};
use crate::extensions::{steer_empty_prompt, unknown_session};
use crate::methods::{
    SESSION_EXTENSION_SUBMIT_FORM, SESSION_GOAL_PAUSE, SESSION_GOAL_RESUME, SESSION_INBOX_DELETE,
    SESSION_INBOX_ENQUEUE, SESSION_INBOX_GET, SESSION_INBOX_LIST, SESSION_INBOX_MOVE,
    SESSION_INBOX_REFRESH, SESSION_INBOX_RETRY, SESSION_INBOX_SET_PAUSED, SESSION_INBOX_UPDATE,
    SESSION_INFO, SESSION_MCP_DISCONNECT, SESSION_MCP_RECONNECT, SESSION_MCP_SERVERS,
    SESSION_MCP_STATUS, SESSION_RELOAD_EXTENSIONS, SESSION_STATUS, SESSION_STEER,
};

/// The nine inbox verbs, in the registry's order.
pub const INBOX_VERBS: [&str; 9] = [
    SESSION_INBOX_ENQUEUE,
    SESSION_INBOX_LIST,
    SESSION_INBOX_GET,
    SESSION_INBOX_UPDATE,
    SESSION_INBOX_DELETE,
    SESSION_INBOX_MOVE,
    SESSION_INBOX_SET_PAUSED,
    SESSION_INBOX_RETRY,
    SESSION_INBOX_REFRESH,
];

/// The controller-side operations the vendor requests drive. The runtime
/// implements them over the live session controller.
pub trait VendorSessions {
    /// Whether the session is live.
    fn has_session(&self, session_id: &str) -> bool;
    /// Redirects the running turn with new instructions.
    fn steer(&self, session_id: &str, prompt: &str) -> Result<Value, RpcError>;
    /// One inbox verb of the session.
    fn inbox(&self, session_id: &str, verb: &str, params: &Value) -> Result<Value, RpcError>;
    /// Resumes or pauses the session's goal.
    fn goal(&self, session_id: &str, action: &str) -> Result<Value, RpcError>;
    /// The session's status snapshot.
    fn status(&self, session_id: &str) -> Result<Value, RpcError>;
    /// The session's MCP connection status.
    fn mcp_status(&self, session_id: &str) -> Result<Value, RpcError>;
    /// The session's info tree.
    fn info(&self, session_id: &str) -> Result<Value, RpcError>;
    /// The session's configured MCP servers.
    fn mcp_servers(&self, session_id: &str) -> Result<Value, RpcError>;
    /// Reconnects one configured MCP server.
    fn reconnect(&self, session_id: &str, name: &str) -> Result<Value, RpcError>;
    /// Disconnects one live MCP server.
    fn disconnect(&self, session_id: &str, name: &str) -> Result<Value, RpcError>;
    /// Hands a form's values back to the extension that owns the surface.
    fn submit_form(
        &self,
        session_id: &str,
        plugin_id: &str,
        surface_id: &str,
        values: &Value,
    ) -> Result<Value, RpcError>;
    /// Reloads the session's extension surfaces.
    fn reload_extensions(&self, session_id: &str) -> Result<Value, RpcError>;
}

/// The session id a vendor request addresses.
fn session_id(params: &Value) -> String {
    params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// A string field of the request params.
fn string_field(params: &Value, name: &str) -> String {
    params
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Dispatches one vendor request (matrix B §5.3).
pub fn dispatch(
    method: &str,
    params: &Value,
    sessions: &dyn VendorSessions,
) -> Result<Value, RpcError> {
    let id = session_id(params);
    if id.trim().is_empty() || !sessions.has_session(&id) {
        return Err(unknown_session(method, &id));
    }
    match method {
        SESSION_STEER => {
            let prompt = string_field(params, "prompt");
            if prompt.trim().is_empty() {
                return Err(steer_empty_prompt(method));
            }
            sessions.steer(&id, &prompt)
        }
        SESSION_INBOX_ENQUEUE
        | SESSION_INBOX_LIST
        | SESSION_INBOX_GET
        | SESSION_INBOX_UPDATE
        | SESSION_INBOX_DELETE
        | SESSION_INBOX_MOVE
        | SESSION_INBOX_SET_PAUSED
        | SESSION_INBOX_RETRY
        | SESSION_INBOX_REFRESH => sessions.inbox(&id, method, params),
        SESSION_RELOAD_EXTENSIONS => sessions.reload_extensions(&id),
        SESSION_GOAL_RESUME | SESSION_GOAL_PAUSE => sessions.goal(&id, method),
        SESSION_STATUS => sessions.status(&id),
        SESSION_MCP_STATUS => sessions.mcp_status(&id),
        SESSION_INFO => sessions.info(&id),
        SESSION_MCP_SERVERS => sessions.mcp_servers(&id),
        SESSION_MCP_RECONNECT => {
            let name = string_field(params, "name");
            if name.trim().is_empty() {
                return Err(crate::mcp_control::name_required(method));
            }
            sessions.reconnect(&id, name.trim())
        }
        SESSION_MCP_DISCONNECT => {
            let name = string_field(params, "name");
            if name.trim().is_empty() {
                return Err(crate::mcp_control::name_required(method));
            }
            sessions.disconnect(&id, name.trim())
        }
        SESSION_EXTENSION_SUBMIT_FORM => {
            let plugin_id = string_field(params, "pluginId");
            let surface_id = string_field(params, "surfaceId");
            if plugin_id.trim().is_empty() || surface_id.trim().is_empty() {
                return Err(crate::extensions::submit_form_identity_required(method));
            }
            let values = params.get("values").cloned().unwrap_or(Value::Null);
            sessions.submit_form(&id, &plugin_id, &surface_id, &values)
        }
        _ => Err(RpcError::new(
            RpcErrorCode::MethodNotFound,
            format!("method not found: {method}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        calls: RefCell<Vec<String>>,
        known: bool,
    }

    impl Fake {
        fn new(known: bool) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                known,
            }
        }
    }

    impl VendorSessions for Fake {
        fn has_session(&self, session_id: &str) -> bool {
            self.known && session_id == "s1"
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

    #[test]
    fn every_registered_vendor_method_reaches_its_controller_call() {
        let sessions = Fake::new(true);
        let params = serde_json::json!({"sessionId": "s1", "prompt": "stop", "name": "fs", "pluginId": "p", "surfaceId": "s", "values": {}});
        for method in crate::extensions::VENDOR_REQUEST_METHODS {
            let result = dispatch(method, &params, &sessions);
            assert!(result.is_ok(), "{method}");
        }
        assert_eq!(sessions.calls.borrow().len(), 20);
    }

    #[test]
    fn an_unknown_session_is_refused_before_the_controller_call() {
        let sessions = Fake::new(false);
        let err = dispatch(
            SESSION_STATUS,
            &serde_json::json!({"sessionId": "s1"}),
            &sessions,
        )
        .unwrap_err();
        assert_eq!(
            err.message,
            "_reasonix.io/session/status: unknown session s1"
        );
        assert!(sessions.calls.borrow().is_empty());
    }

    #[test]
    fn an_unknown_method_is_not_found() {
        let sessions = Fake::new(true);
        let err = dispatch(
            "_reasonix.io/session/nope",
            &serde_json::json!({"sessionId": "s1"}),
            &sessions,
        )
        .unwrap_err();
        assert_eq!(err.code, RpcErrorCode::MethodNotFound);
    }

    #[test]
    fn an_empty_steer_prompt_is_refused_before_the_controller_call() {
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
    fn a_missing_session_id_is_refused() {
        let sessions = Fake::new(true);
        let err = dispatch(SESSION_STATUS, &serde_json::json!({}), &sessions).unwrap_err();
        assert_eq!(err.message, "_reasonix.io/session/status: unknown session ");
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
    fn the_inbox_verbs_reach_the_inbox_call() {
        let sessions = Fake::new(true);
        for verb in INBOX_VERBS {
            dispatch(verb, &serde_json::json!({"sessionId": "s1"}), &sessions).unwrap();
        }
        assert_eq!(sessions.calls.borrow().len(), 9);
        assert!(sessions.calls.borrow()[0].starts_with("inbox:s1:"));
    }
}
