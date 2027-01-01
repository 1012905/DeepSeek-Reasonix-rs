//! OAuth for MCP servers (MCP-018, MCP-019, MCP-020).
//!
//! Parity target: `internal/ext/plugin/oauth.go`, `oauth_state.go`,
//! `oauth_refresh.go`, `oauth_helpers.go`, `signin_consent.go`,
//! `auth_required.go`; contract `docs/contracts/mcp.md` §13-15.

pub mod flow;
pub mod helpers;
pub mod prod;
pub mod refresh;
pub mod scope_challenge;
pub mod state;
pub mod url;

pub use flow::{
    AUTHORIZE_REDIRECT_URI, AuthorizationOutcome, AuthorizationRequest,
    AuthorizationServerMetadata, BrowserOpener, CallbackSource, DynamicClientRegistration,
    OAuthError, OAuthHttp, ProtectedResourceMetadata, TokenResponse, apply_token_response,
    authorize, build_authorization_url, check_authorization_server,
    choose_token_endpoint_auth_method, dynamic_registration_body, has_auth_config,
    oauth_resource_and_issuer, parse_query, persist_authorization, pkce_challenge,
    random_base64url, read_callback, validate_authorization,
};
#[cfg(test)]
pub use flow::{OAuthRequest, ScriptedHttp};
pub use helpers::{
    BearerChallenge, CallbackExpectation, ConsentAnswer, ConsentRefusal, IssuerMismatchError,
    PkceUnadvertisedError, SignInConsentGate, authorization_host, forget_sign_in_consent,
    issuer_matches, parse_bearer_challenge, read_sign_in_consent, remember_sign_in_host,
    sign_in_host_remembered,
};
pub use prod::{
    CALLBACK_WINDOW, LoopbackCallback, ProdHttp, SystemBrowser, authorize_in_production,
};
pub use refresh::{
    CODE_REFRESH_INVALIDATED, CODE_REFRESH_MISSING, OAuthClient, RefreshError,
    authorization_header, authorization_header_after_reject, new_oauth_client, refresh,
};
pub use scope_challenge::{
    CODE_INSUFFICIENT_SCOPE, CODE_SCOPE_UPGRADE_EXHAUSTED, ScopeChallenge, all_granted,
    authorization_scope, clear_scope_upgrade, granted_scope_for, insufficient_scope_refusal,
    load_scope_challenge, merge_scopes, pending_scope_upgrade, record_insufficient_scope,
    save_scope_challenge, scope_challenge_path, scope_tokens,
};
pub use state::{
    OAUTH_EXPIRY_MARGIN_SECONDS, OAuthState, OAuthStateError, can_refresh, latest_supersedes,
    load_oauth_generation, load_oauth_state, oauth_access_token_usable, oauth_state_path,
    oauth_token_is_stale, same_oauth_refresh_state, save_oauth_generation, save_oauth_state,
    save_oauth_state_if_generation_unchanged,
};
pub use url::{
    OAuthUrl, OAuthUrlError, is_http_mcp_transport, is_loopback_host, parse_oauth_url,
    parse_secure_oauth_url, same_canonical_resource,
};
