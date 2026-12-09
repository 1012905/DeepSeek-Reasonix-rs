//! Install readiness contract (MCP-021).
//!
//! Oracle: `internal/ext/plugin/install.go`. An install is ready only when
//! the handshake produced tools; anything else is an action the user owes or
//! an issue to retry. Only a `ready` state may be phrased as success.

use serde::{Deserialize, Serialize};

use super::auth_required::AuthenticationRequiredError;
use super::status::LaunchApprovalError;

/// What the host knows about an installed server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    /// The server answered and its tools are available.
    Ready,
    /// The user owes something before the server can be used.
    ActionRequired,
    /// The attempt failed and may be retried.
    Issue,
}

/// What the user must do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallAction {
    None,
    Authenticate,
    Authorize,
    Retry,
}

/// The user-visible outcome of an install or update.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallResult {
    pub name: String,
    pub state: InstallState,
    pub tool_count: usize,
    pub action: InstallAction,
    pub message: String,
}

/// The outcome of a server that answered and offered tools.
pub fn ready_install_result(name: &str, tool_count: usize) -> InstallResult {
    let name = name.trim();
    InstallResult {
        name: name.to_owned(),
        state: InstallState::Ready,
        tool_count,
        action: InstallAction::None,
        message: format!("{name:?} is available with {tool_count} tools"),
    }
}

/// Maps a handshake error to the stable install contract.
///
/// The expected authentication and authorization states still reach the
/// caller as errors; a transaction owner may turn them into a successful
/// answer once persistence succeeded.
pub fn install_result_for_error(name: &str, error: &InstallProbeError) -> InstallResult {
    let name = name.trim();
    let action = match error {
        InstallProbeError::LaunchApproval(_) => Some(InstallAction::Authorize),
        InstallProbeError::AuthenticationRequired(_) => Some(InstallAction::Authenticate),
        InstallProbeError::Message(_) => None,
    };
    match action {
        Some(action) => InstallResult {
            name: name.to_owned(),
            state: InstallState::ActionRequired,
            tool_count: 0,
            action,
            message: error.to_string(),
        },
        None => InstallResult {
            name: name.to_owned(),
            state: InstallState::Issue,
            tool_count: 0,
            action: InstallAction::Retry,
            message: error.to_string(),
        },
    }
}

/// Runs the readiness probe for a candidate spec and reports the outcome.
///
/// The probe is injected so the contract can be exercised without a live
/// server: the caller owns durable config, activation, and the launcher lock
/// around it.
pub fn install_and_connect<F>(name: &str, probe: F) -> (InstallResult, Option<InstallProbeError>)
where
    F: FnOnce() -> Result<usize, InstallProbeError>,
{
    let name = name.trim();
    if name.is_empty() {
        let error = InstallProbeError::Message("MCP server name is required".to_owned());
        return (
            InstallResult {
                name: name.to_owned(),
                state: InstallState::Issue,
                tool_count: 0,
                action: InstallAction::Retry,
                message: error.to_string(),
            },
            Some(error),
        );
    }
    match probe() {
        Ok(tool_count) => (ready_install_result(name, tool_count), None),
        Err(error) => {
            let result = install_result_for_error(name, &error);
            (result, Some(error))
        }
    }
}

/// Why a readiness probe did not produce tools.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InstallProbeError {
    /// The server is blocked pending the user's authorization.
    #[error(transparent)]
    LaunchApproval(#[from] LaunchApprovalError),
    /// The server answered that it requires authentication.
    #[error(transparent)]
    AuthenticationRequired(#[from] AuthenticationRequiredError),
    /// Any other failure.
    #[error("{0}")]
    Message(String),
}

impl InstallProbeError {
    /// The failure identity, so a caller classifies without reading text.
    pub fn requires_authentication(&self) -> bool {
        matches!(self, Self::AuthenticationRequired(_))
    }

    pub fn requires_launch_approval(&self) -> bool {
        matches!(self, Self::LaunchApproval(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ready_result_names_the_server_and_its_tool_count() {
        let result = ready_install_result("m", 3);
        assert_eq!(result.state, InstallState::Ready);
        assert_eq!(result.action, InstallAction::None);
        assert_eq!(result.tool_count, 3);
        assert_eq!(result.message, "\"m\" is available with 3 tools");
    }

    #[test]
    fn a_launch_refusal_becomes_an_authorize_action() {
        let error = InstallProbeError::LaunchApproval(LaunchApprovalError {
            server: "m".to_owned(),
            changed: false,
        });
        let (result, returned) = install_and_connect("m", || Err(error));
        assert_eq!(result.state, InstallState::ActionRequired);
        assert_eq!(result.action, InstallAction::Authorize);
        assert!(returned.is_some());
    }

    #[test]
    fn an_authentication_answer_becomes_an_authenticate_action() {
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
    fn any_other_failure_is_an_issue_to_retry() {
        let (result, _) =
            install_and_connect("m", || Err(InstallProbeError::Message("boom".to_owned())));
        assert_eq!(result.state, InstallState::Issue);
        assert_eq!(result.action, InstallAction::Retry);
        assert_eq!(result.message, "boom");
    }

    #[test]
    fn a_nameless_candidate_is_an_issue_before_any_probe() {
        let (result, returned) = install_and_connect("  ", || Ok(2));
        assert_eq!(result.state, InstallState::Issue);
        assert_eq!(result.action, InstallAction::Retry);
        assert_eq!(result.message, "MCP server name is required");
        assert!(returned.is_some());
    }

    #[test]
    fn a_successful_probe_reports_the_discovered_tool_count() {
        let (result, returned) = install_and_connect("m", || Ok(7));
        assert_eq!(result.state, InstallState::Ready);
        assert_eq!(result.tool_count, 7);
        assert!(returned.is_none());
    }
}
