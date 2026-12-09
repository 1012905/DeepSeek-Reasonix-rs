//! Authentication and authorization identities (MCP-020).
//!
//! Oracle: `internal/ext/plugin/auth_required.go`. A server that answered
//! 401 with a Bearer challenge is asking the user to sign in; retrying
//! without doing so cannot succeed, so the answer carries its own identity
//! rather than a sentence a caller has to match.

/// The identity of an answer that asks the user to sign in.
pub const CODE_AUTHENTICATION_REQUIRED: &str = "mcp.server_requires_authentication";

/// The identity of a refusal because the granted access does not cover the
/// operation.
pub const CODE_INSUFFICIENT_SCOPE: &str = "mcp.insufficient_scope";

/// The identity of the same refusal after extending the access did not help.
pub const CODE_SCOPE_UPGRADE_EXHAUSTED: &str = "mcp.scope_upgrade_exhausted";

/// What the endpoint answered, without its body.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("http {status} (response body omitted; read {body_bytes} bytes)")]
pub struct HttpStatusError {
    pub status: u16,
    pub body_bytes: usize,
}

/// A remote MCP server that answered 401 with a Bearer challenge.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("MCP server {server:?} requires authentication: {status}")]
pub struct AuthenticationRequiredError {
    pub server: String,
    /// The endpoint, with its credentials projected away.
    pub resource: String,
    /// The scope the challenge named, when it named one.
    pub scope: String,
    /// The HTTP status the endpoint answered.
    pub status: u16,
}

impl AuthenticationRequiredError {
    /// The identity a caller matches on.
    pub const CODE: &'static str = CODE_AUTHENTICATION_REQUIRED;
}

/// A 403 whose Bearer challenge asked for access the user did not grant.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("MCP server {server:?} needs more access than the user granted: {cause}")]
pub struct InsufficientScopeError {
    pub server: String,
    /// The endpoint, with its credentials projected away.
    pub resource: String,
    /// The scopes the server asked for.
    pub scopes: Vec<String>,
    /// Asking for more access did not help; the operation cannot succeed.
    pub exhausted: bool,
    #[source]
    pub cause: HttpStatusError,
}

impl InsufficientScopeError {
    /// The identity a caller matches on.
    pub const CODE: &'static str = CODE_INSUFFICIENT_SCOPE;

    /// The identity of the exhausted form.
    pub const EXHAUSTED_CODE: &'static str = CODE_SCOPE_UPGRADE_EXHAUSTED;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authentication_answer_names_the_server_and_the_status() {
        let error = AuthenticationRequiredError {
            server: "m".to_owned(),
            resource: "https://mcp.example.test".to_owned(),
            scope: "mcp:connect".to_owned(),
            status: 401,
        };
        assert!(error.to_string().contains("\"m\""));
        assert!(error.to_string().contains("401"));
        assert_eq!(
            AuthenticationRequiredError::CODE,
            CODE_AUTHENTICATION_REQUIRED
        );
    }

    #[test]
    fn an_insufficient_scope_answer_carries_the_asked_scopes() {
        let error = InsufficientScopeError {
            server: "m".to_owned(),
            resource: "https://mcp.example.test".to_owned(),
            scopes: vec!["files:read".to_owned()],
            exhausted: false,
            cause: HttpStatusError {
                status: 403,
                body_bytes: 12,
            },
        };
        assert_eq!(error.scopes, vec!["files:read".to_owned()]);
        assert!(error.to_string().contains("more access"));
        assert_eq!(InsufficientScopeError::CODE, CODE_INSUFFICIENT_SCOPE);
    }
}
