//! The MCP and extension control handlers (session_mcp_control.go:12-148).
//!
//! Each handler resolves the session, validates the ACP-layer boundary, and
//! drives the controller seam. A project-declared server that the user has
//! not approved is answered with what it would run and never started.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::errors::RpcError;
use crate::mcp_control::{
    McpControl, ReasonixExtensionFormResult, ReasonixMcpDisconnect, ReasonixMcpReconnect,
    SessionExtensionFormParams, SessionMcpNameParams, control_failure, name_required,
    unknown_session, validate_form_identity,
};
use crate::methods::{
    SESSION_EXTENSION_SUBMIT_FORM, SESSION_MCP_DISCONNECT, SESSION_MCP_RECONNECT,
};

/// The MCP and extension control of the live sessions.
pub trait SessionControlProvider {
    /// The control of the named session, or `None` when no such session is
    /// live.
    fn control(&self, session_id: &str) -> Option<&dyn McpControl>;
}

/// Resolves the session and the server name a control method addresses
/// (session_mcp_control.go:82-96).
fn resolve_named<'a>(
    method: &str,
    params: &SessionMcpNameParams,
    provider: &'a dyn SessionControlProvider,
) -> Result<(&'a dyn McpControl, String), RpcError> {
    let control = provider
        .control(&params.session_id)
        .ok_or_else(|| unknown_session(method, &params.session_id))?;
    let name = params.name.trim().to_owned();
    if name.is_empty() {
        return Err(name_required(method));
    }
    Ok((control, name))
}

/// `session/mcp/reconnect`: retries one configured server for this session.
pub fn reconnect(
    provider: &dyn SessionControlProvider,
    params: &SessionMcpNameParams,
) -> Result<ReasonixMcpReconnect, RpcError> {
    let method = SESSION_MCP_RECONNECT;
    let (control, name) = resolve_named(method, params, provider)?;
    let outcome = control.reconnect(&name);
    Ok(ReasonixMcpReconnect::from_outcome(
        &params.session_id,
        &name,
        outcome,
    ))
}

/// `session/mcp/disconnect`: turns one server off for this session only.
pub fn disconnect(
    provider: &dyn SessionControlProvider,
    params: &SessionMcpNameParams,
) -> Result<ReasonixMcpDisconnect, RpcError> {
    let method = SESSION_MCP_DISCONNECT;
    let (control, name) = resolve_named(method, params, provider)?;
    let disconnected = control.disconnect(&name);
    Ok(ReasonixMcpDisconnect {
        schema_version: crate::mcp_control::CONTROL_SCHEMA_VERSION,
        session_id: params.session_id.clone(),
        name,
        disconnected,
    })
}

/// `session/extension/submitForm`: hands the form values back to the
/// extension that owns the surface.
pub fn submit_form(
    provider: &dyn SessionControlProvider,
    params: &SessionExtensionFormParams,
) -> Result<ReasonixExtensionFormResult, RpcError> {
    let method = SESSION_EXTENSION_SUBMIT_FORM;
    let control = provider
        .control(&params.session_id)
        .ok_or_else(|| unknown_session(method, &params.session_id))?;
    validate_form_identity(params)?;
    control
        .submit_form(&params.plugin_id, &params.surface_id, &params.values)
        .map_err(|err| control_failure(method, &err))?;
    Ok(ReasonixExtensionFormResult {
        schema_version: crate::mcp_control::CONTROL_SCHEMA_VERSION,
        session_id: params.session_id.clone(),
        accepted: true,
    })
}

/// The values a form submission carries.
pub fn form_values(params: &SessionExtensionFormParams) -> BTreeMap<String, Value> {
    params.values.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_control::ReconnectOutcome;

    struct Fake {
        reconnect: ReconnectOutcome,
        disconnected: bool,
        form_error: Option<String>,
        calls: std::cell::RefCell<Vec<String>>,
    }

    impl Fake {
        fn new(reconnect: ReconnectOutcome) -> Self {
            Self {
                reconnect,
                disconnected: true,
                form_error: None,
                calls: std::cell::RefCell::new(Vec::new()),
            }
        }
    }

    impl McpControl for Fake {
        fn reconnect(&self, name: &str) -> ReconnectOutcome {
            self.calls.borrow_mut().push(format!("reconnect:{name}"));
            self.reconnect.clone()
        }

        fn disconnect(&self, name: &str) -> bool {
            self.calls.borrow_mut().push(format!("disconnect:{name}"));
            self.disconnected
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
            control: Fake::new(ReconnectOutcome::Ready { tools: 3 }),
        }
    }

    #[test]
    fn a_reconnect_reports_the_tools_it_registered() {
        let provider = provider();
        let params = SessionMcpNameParams {
            session_id: "s1".to_owned(),
            name: " fs ".to_owned(),
        };
        let result = reconnect(&provider, &params).unwrap();
        assert_eq!(result.state, "ready");
        assert_eq!(result.tools, Some(3));
        assert_eq!(result.name, "fs");
        assert_eq!(provider.control.calls.borrow()[0], "reconnect:fs");
    }

    #[test]
    fn a_project_declared_server_is_answered_with_what_it_would_run() {
        let mut provider = provider();
        provider.control.reconnect = ReconnectOutcome::ApprovalOwed {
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
        provider.control.reconnect = ReconnectOutcome::Failed {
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
            name: "   ".to_owned(),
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
        provider.control.disconnected = false;
        let params = SessionMcpNameParams {
            session_id: "s1".to_owned(),
            name: "fs".to_owned(),
        };
        let result = disconnect(&provider, &params).unwrap();
        assert!(!result.disconnected);
        assert_eq!(result.schema_version, 1);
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
        assert_eq!(result.session_id, "s1");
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
        assert_eq!(err.code, crate::errors::RpcErrorCode::Internal);
    }
}
