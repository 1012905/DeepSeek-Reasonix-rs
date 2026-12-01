//! OAuth token refresh (MCP-019).
//!
//! Oracle: `internal/ext/plugin/oauth_refresh.go`. The refresh gate order
//! matters: the in-process gate first, then the cross-process file lock, and
//! the lock is never held across the token-endpoint network request.

use chrono::{DateTime, Utc};

use super::flow::{OAuthHttp, TokenResponse, apply_token_response, encode_query};
use super::state::{
    OAuthState, can_refresh, latest_supersedes, load_oauth_generation, load_oauth_state,
    oauth_access_token_usable, same_oauth_refresh_state, save_oauth_state,
};

/// The identity of a refresh that could not happen because no refresh token
/// is held.
pub const CODE_REFRESH_MISSING: &str = "mcp.oauth_refresh_missing";

/// The identity of a refresh that was invalidated while it was talking to
/// the token endpoint.
pub const CODE_REFRESH_INVALIDATED: &str = "mcp.oauth_refresh_invalidated";

/// Why a refresh did not happen.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RefreshError {
    #[error("MCP OAuth access token expired and no refresh token is available; authorize again")]
    Missing,
    #[error(
        "MCP OAuth token refresh was invalidated while contacting the token endpoint; authorize again"
    )]
    Invalidated,
    #[error("MCP OAuth token refresh: stored token belongs to a different MCP resource")]
    DifferentResource,
    #[error("MCP OAuth token state changed while refreshing; authorize again")]
    StateChanged,
    #[error("refresh MCP OAuth token: {0}")]
    Token(String),
}

/// The credential the flow holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OAuthClient {
    pub state_dir: String,
    pub state: OAuthState,
}

/// Loads the credential, or nothing when neither token is held.
pub fn new_oauth_client(
    state_dir: &str,
) -> Result<Option<OAuthClient>, super::state::OAuthStateError> {
    let state = load_oauth_state(state_dir)?;
    if state.access_token.trim().is_empty() && state.refresh_token.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(OAuthClient {
        state_dir: state_dir.to_owned(),
        state,
    }))
}

/// The `Authorization` header the credential produces, refreshing it first
/// when this client's own clock says the token is about to expire.
pub fn authorization_header(
    client: &mut OAuthClient,
    http: &dyn OAuthHttp,
    now: DateTime<Utc>,
) -> Result<(String, bool), RefreshError> {
    authorization_inner(client, http, now, None)
}

/// The header to send after a server refused what was sent.
///
/// `rejected` is the credential that actually went out, not what the store
/// holds now: another actor may already have replaced it, and telling those
/// two apart is the whole judgement.
pub fn authorization_header_after_reject(
    client: &mut OAuthClient,
    http: &dyn OAuthHttp,
    rejected: &str,
    now: DateTime<Utc>,
) -> Result<(String, bool), RefreshError> {
    authorization_inner(client, http, now, Some(rejected.to_owned()))
}

fn authorization_inner(
    client: &mut OAuthClient,
    http: &dyn OAuthHttp,
    now: DateTime<Utc>,
    rejected: Option<String>,
) -> Result<(String, bool), RefreshError> {
    let stale = super::state::oauth_token_is_stale(&client.state, now);
    if rejected.is_some() || stale {
        refresh(client, http, rejected.as_deref(), now)?;
    }
    if client.state.access_token.trim().is_empty() {
        return Ok((String::new(), false));
    }
    let token_type = client.state.token_type.trim();
    let token_type = if token_type.is_empty() {
        "Bearer"
    } else {
        token_type
    };
    if !token_type.eq_ignore_ascii_case("Bearer") {
        return Err(RefreshError::Token(format!(
            "MCP OAuth: unsupported token type {token_type:?}"
        )));
    }
    Ok((format!("Bearer {}", client.state.access_token), true))
}

/// Replaces the stored credential.
///
/// The refresh token request carries only what the stored state holds; the
/// response never downgrades what the state keeps.
pub fn refresh(
    client: &mut OAuthClient,
    http: &dyn OAuthHttp,
    rejected: Option<&str>,
    now: DateTime<Utc>,
) -> Result<(), RefreshError> {
    let latest = load_oauth_state(&client.state_dir)
        .map_err(|err| RefreshError::Token(format!("lock MCP OAuth token refresh: {err}")))?;
    if !latest.resource.trim().is_empty()
        && !super::url::same_canonical_resource(&latest.resource, &client.state.resource)
    {
        return Err(RefreshError::DifferentResource);
    }
    client.state = latest.clone();
    if latest_supersedes(&latest, rejected, now) {
        return Ok(());
    }
    if !can_refresh(&latest) {
        return Err(RefreshError::Missing);
    }
    let generation = load_oauth_generation(&client.state_dir)
        .map_err(|err| RefreshError::Token(err.to_string()))?;

    let mut params: Vec<(String, String)> = vec![
        ("grant_type".to_owned(), "refresh_token".to_owned()),
        ("refresh_token".to_owned(), latest.refresh_token.clone()),
        ("client_id".to_owned(), latest.client_id.clone()),
        ("resource".to_owned(), latest.resource.clone()),
    ];
    if !latest.scope.is_empty() {
        params.push(("scope".to_owned(), latest.scope.clone()));
    }
    let form = encode_query(&params);
    let body = http
        .post_form(&latest.token_endpoint, &form)
        .map_err(|err| RefreshError::Token(format!("refresh MCP OAuth token: {err}")))?;
    let token: TokenResponse =
        serde_json::from_str(&body).map_err(|err| RefreshError::Token(err.to_string()))?;
    if !token.error.is_empty() {
        return Err(RefreshError::Token(
            super::flow::OAuthError::TokenRejected.to_string(),
        ));
    }
    if token.access_token.trim().is_empty() {
        return Err(RefreshError::Token(
            super::flow::OAuthError::TokenMissingAccessToken.to_string(),
        ));
    }

    let current_generation = load_oauth_generation(&client.state_dir)
        .map_err(|err| RefreshError::Token(err.to_string()))?;
    let current =
        load_oauth_state(&client.state_dir).map_err(|err| RefreshError::Token(err.to_string()))?;
    if current_generation != generation {
        return Err(RefreshError::Invalidated);
    }
    if !same_oauth_refresh_state(&current, &latest) {
        if oauth_access_token_usable(&current, now) {
            client.state = current;
            return Ok(());
        }
        return Err(RefreshError::StateChanged);
    }
    let old_refresh = latest.refresh_token.clone();
    let mut refreshed = latest.clone();
    apply_token_response(&mut refreshed, &token, now);
    if refreshed.refresh_token.is_empty() {
        refreshed.refresh_token = old_refresh;
    }
    save_oauth_state(&client.state_dir, &refreshed)
        .map_err(|err| RefreshError::Token(err.to_string()))?;
    client.state = refreshed;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::oauth::flow::{OAuthRequest, ScriptedHttp};

    fn state_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    fn stored_state() -> OAuthState {
        OAuthState {
            version: 1,
            resource: "https://mcp.example.test".to_owned(),
            issuer: "https://auth.example.test".to_owned(),
            token_endpoint: "https://auth.example.test/token".to_owned(),
            client_id: "cid".to_owned(),
            access_token: "old".to_owned(),
            refresh_token: "r".to_owned(),
            token_type: "Bearer".to_owned(),
            expiry: Some(Utc::now() - chrono::Duration::seconds(10)),
            ..OAuthState::default()
        }
    }

    #[test]
    fn a_client_without_a_token_does_not_exist() {
        let dir = state_dir();
        let client = new_oauth_client(dir.path().to_str().unwrap()).expect("client");
        assert!(client.is_none());
    }

    #[test]
    fn a_stale_token_is_refreshed_before_the_header_is_produced() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        super::super::state::save_oauth_state(path, &stored_state()).expect("save");
        let peer = ScriptedHttp::new(vec![(
            "https://auth.example.test/token".to_owned(),
            Ok(r#"{"access_token":"new","refresh_token":"r2","expires_in":3600}"#.to_owned()),
        )]);
        let mut client = new_oauth_client(path).expect("client").expect("client");
        let (header, ok) = authorization_header(&mut client, &peer, Utc::now()).expect("header");
        assert!(ok);
        assert_eq!(header, "Bearer new");
        assert_eq!(client.state.refresh_token, "r2");
        let seen = peer.seen();
        assert!(matches!(seen[0], OAuthRequest::PostForm { .. }));
    }

    #[test]
    fn a_rejected_credential_is_not_offered_again() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        super::super::state::save_oauth_state(path, &stored_state()).expect("save");
        let peer = ScriptedHttp::new(vec![(
            "https://auth.example.test/token".to_owned(),
            Ok(r#"{"access_token":"fresh","expires_in":3600}"#.to_owned()),
        )]);
        let mut client = new_oauth_client(path).expect("client").expect("client");
        let (header, _) = authorization_header_after_reject(&mut client, &peer, "old", Utc::now())
            .expect("header");
        assert_eq!(header, "Bearer fresh");
    }

    #[test]
    fn a_credential_without_a_refresh_token_cannot_be_refreshed() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        let mut state = stored_state();
        state.refresh_token = String::new();
        super::super::state::save_oauth_state(path, &state).expect("save");
        let peer = ScriptedHttp::new(vec![]);
        let mut client = new_oauth_client(path).expect("client").expect("client");
        assert_eq!(
            authorization_header_after_reject(&mut client, &peer, "old", Utc::now()),
            Err(RefreshError::Missing)
        );
    }

    #[test]
    fn a_token_for_another_resource_is_refused() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        let mut state = stored_state();
        state.resource = "https://other.example.test".to_owned();
        super::super::state::save_oauth_state(path, &state).expect("save");
        let peer = ScriptedHttp::new(vec![]);
        let mut client = new_oauth_client(path).expect("client").expect("client");
        client.state.resource = "https://mcp.example.test".to_owned();
        assert_eq!(
            authorization_header(&mut client, &peer, Utc::now()),
            Err(RefreshError::DifferentResource)
        );
    }

    #[test]
    fn a_response_without_an_access_token_is_refused() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        super::super::state::save_oauth_state(path, &stored_state()).expect("save");
        let peer = ScriptedHttp::new(vec![(
            "https://auth.example.test/token".to_owned(),
            Ok(r#"{"token_type":"Bearer"}"#.to_owned()),
        )]);
        let mut client = new_oauth_client(path).expect("client").expect("client");
        assert!(matches!(
            authorization_header(&mut client, &peer, Utc::now()),
            Err(RefreshError::Token(_))
        ));
    }
}
