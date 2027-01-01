//! The OAuth authorization-code flow (MCP-018).
//!
//! Oracle: `internal/ext/plugin/oauth.go`. Protocol sources: MCP
//! Authorization (2025-11-25), RFC 9728 protected resources, RFC 8414 server
//! metadata, RFC 7591 dynamic client registration, RFC 7636 PKCE.
//!
//! The network and the browser are injected: the flow is the part that
//! decides what to ask for and in which order, and a test drives it with a
//! scripted peer rather than a live authorization server.

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::helpers::{
    CallbackExpectation, ConsentAnswer, ConsentRefusal, PkceUnadvertisedError, SignInConsentGate,
    authorization_host, issuer_matches, remember_sign_in_host, sign_in_host_remembered,
};
use super::state::{OAuthState, save_oauth_state_if_generation_unchanged};
use super::url::{
    OAuthUrl, is_http_mcp_transport, parse_secure_oauth_url, same_canonical_resource,
};

/// The largest OAuth document the client reads.
pub const MAX_OAUTH_BODY: usize = 1 << 20;

/// The name the client registers under.
pub const CLIENT_NAME: &str = "Reasonix";

/// Why the authorization flow refused to start or could not finish.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    #[error("MCP OAuth: browser opener is required")]
    NoBrowserOpener,
    #[error("MCP OAuth: opening the authorization page: {0}")]
    BrowserOpen(String),
    #[error("MCP OAuth client registration: {0}")]
    Registration(String),
    #[error("MCP OAuth is only available for HTTP transports")]
    NotHttpTransport,
    #[error("MCP OAuth is unavailable while explicit authentication is configured")]
    ExplicitAuthConfigured,
    #[error("MCP OAuth: private state directory is unavailable")]
    NoStateDir,
    #[error("MCP OAuth endpoint: {0}")]
    Endpoint(String),
    #[error("MCP OAuth protected resource discovery failed: {0}")]
    ResourceDiscovery(String),
    #[error("MCP OAuth protected resource metadata: {0}")]
    ResourceMetadata(String),
    #[error("MCP OAuth resource metadata URL changed origin")]
    MetadataOriginChanged,
    #[error(
        "MCP OAuth: protected resource {resource:?} does not match configured endpoint {endpoint:?}"
    )]
    ResourceMismatch { resource: String, endpoint: String },
    #[error("MCP OAuth: protected resource metadata has no authorization_servers")]
    NoAuthorizationServers,
    #[error("MCP OAuth authorization server: {0}")]
    AuthorizationServer(String),
    #[error("MCP OAuth authorization server discovery failed: {0}")]
    AuthorizationServerDiscovery(String),
    #[error("issuer mismatch: metadata={metadata:?} requested={requested:?}")]
    IssuerMismatch { metadata: String, requested: String },
    #[error(
        "MCP OAuth: authorization server metadata is missing authorization_endpoint or token_endpoint"
    )]
    MissingEndpoints,
    #[error(transparent)]
    PkceUnadvertised(#[from] PkceUnadvertisedError),
    #[error("MCP OAuth: authorization server does not support PKCE S256")]
    NoPkceS256,
    #[error("MCP OAuth: authorization server does not advertise dynamic client registration")]
    NoDynamicRegistration,
    #[error("MCP OAuth client registration returned no client_id")]
    NoClientId,
    #[error("MCP OAuth callback state did not match")]
    CallbackStateMismatch,
    #[error("MCP OAuth callback did not include an authorization code")]
    CallbackMissingCode,
    #[error("MCP OAuth authorization rejected")]
    AuthorizationRejected,
    #[error("MCP OAuth sign-in was not completed in time")]
    CallbackTimeout,
    #[error("MCP OAuth sign-in: the authorization host {0:?} has not been agreed to yet")]
    ConsentRequired(String),
    #[error("MCP OAuth sign-in was declined")]
    SignInDeclined,
    #[error("MCP OAuth: {0}")]
    Token(String),
    #[error("MCP OAuth token response rejected")]
    TokenRejected,
    #[error("token response has no access_token")]
    TokenMissingAccessToken,
}

/// What the server said about itself as a protected resource.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct ProtectedResourceMetadata {
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub authorization_servers: Vec<String>,
    #[serde(default)]
    pub scopes_supported: Vec<String>,
}

/// What the authorization server said about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct AuthorizationServerMetadata {
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub authorization_endpoint: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: String,
    #[serde(default)]
    pub code_challenge_methods_supported: Vec<String>,
    #[serde(default)]
    pub token_endpoint_auth_methods_supported: Vec<String>,
    /// RFC 9207: a server that says it sends an issuer must send it.
    #[serde(default)]
    pub authorization_response_iss_parameter_supported: bool,
}

/// What dynamic client registration returned.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct DynamicClientRegistration {
    #[serde(default)]
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
    #[serde(default)]
    pub token_endpoint_auth_method: String,
}

/// The token endpoint's answer.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct TokenResponse {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub token_type: String,
    #[serde(default)]
    pub expires_in: i64,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub error_description: String,
}

/// The OAuth requests the flow makes.
pub trait OAuthHttp {
    /// Fetches a JSON document.
    fn get_json(&self, url: &str) -> Result<String, String>;

    /// Posts a JSON document.
    fn post_json(&self, url: &str, body: &str) -> Result<String, String>;

    /// Posts a form-encoded document.
    fn post_form(&self, url: &str, form: &str) -> Result<String, String>;
}

/// The requests the flow makes, with the client's own credentials.
#[derive(Clone, Debug, Default)]
pub struct HttpClientConfig {
    /// The client secret used for the token endpoint.
    pub client_secret: String,
    /// The method the token endpoint expects.
    pub token_endpoint_auth_method: String,
}

/// A request of the flow, in the order the flow makes it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(test)]
pub enum OAuthRequest {
    Get { url: String },
    PostJson { url: String, body: String },
    PostForm { url: String, form: String },
}

/// A scripted peer: the flow's requests are recorded and answered in order.
#[derive(Clone, Debug, Default)]
#[cfg(test)]
pub struct ScriptedHttp {
    answers: Vec<(String, Result<String, String>)>,
    used: std::sync::Arc<std::sync::Mutex<usize>>,
    seen: std::sync::Arc<std::sync::Mutex<Vec<OAuthRequest>>>,
}

#[cfg(test)]
impl ScriptedHttp {
    /// Builds a peer that answers the given URLs in order.
    pub fn new(answers: Vec<(String, Result<String, String>)>) -> Self {
        Self {
            answers,
            used: std::sync::Arc::new(std::sync::Mutex::new(0)),
            seen: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// The requests the flow made.
    pub fn seen(&self) -> Vec<OAuthRequest> {
        self.seen.lock().expect("requests mutex").clone()
    }

    fn answer(&self, url: &str) -> Result<String, String> {
        let mut used = self.used.lock().expect("answers mutex");
        let answer = self
            .answers
            .iter()
            .enumerate()
            .skip(*used)
            .find(|(_, (candidate, _))| candidate == url)
            .map(|(index, (_, answer))| {
                *used = index + 1;
                answer.clone()
            });
        answer.unwrap_or_else(|| Err(format!("no scripted answer for {url}")))
    }
}

#[cfg(test)]
impl OAuthHttp for ScriptedHttp {
    fn get_json(&self, url: &str) -> Result<String, String> {
        self.seen
            .lock()
            .expect("requests mutex")
            .push(OAuthRequest::Get {
                url: url.to_owned(),
            });
        self.answer(url)
    }

    fn post_json(&self, url: &str, body: &str) -> Result<String, String> {
        self.seen
            .lock()
            .expect("requests mutex")
            .push(OAuthRequest::PostJson {
                url: url.to_owned(),
                body: body.to_owned(),
            });
        self.answer(url)
    }

    fn post_form(&self, url: &str, form: &str) -> Result<String, String> {
        self.seen
            .lock()
            .expect("requests mutex")
            .push(OAuthRequest::PostForm {
                url: url.to_owned(),
                form: form.to_owned(),
            });
        self.answer(url)
    }
}

/// The inputs of one authorization.
#[derive(Clone, Debug, Default)]
pub struct AuthorizationRequest {
    /// The MCP endpoint the user wants to reach.
    pub endpoint: String,
    /// The transport the endpoint speaks.
    pub transport: String,
    /// The headers the user configured explicitly.
    pub headers: BTreeMap<String, String>,
    /// The environment the user configured explicitly.
    pub env: BTreeMap<String, String>,
    /// The server's private state directory.
    pub state_dir: String,
    /// The generation captured before the browser opened.
    pub generation: String,
    /// The scope the server asked for in its challenge.
    pub challenged_scope: String,
    /// Whether a scope upgrade is being requested.
    pub scope_upgrade: bool,
}

/// Opens the user's browser at an authorization URL.
pub trait BrowserOpener {
    fn open(&self, url: &str) -> Result<(), String>;
}

/// The result of a completed authorization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthorizationOutcome {
    /// The state that was written.
    pub state: OAuthState,
    /// The URL the browser was sent to.
    pub authorization_url: String,
}

/// Validates that the request may use the native authorization flow.
pub fn validate_authorization(request: &AuthorizationRequest) -> Result<(), OAuthError> {
    if !is_http_mcp_transport(&request.transport) {
        return Err(OAuthError::NotHttpTransport);
    }
    if has_auth_config(&request.headers, &request.env, &request.endpoint) {
        return Err(OAuthError::ExplicitAuthConfigured);
    }
    if request.state_dir.trim().is_empty() {
        return Err(OAuthError::NoStateDir);
    }
    Ok(())
}

/// The well-known URLs the protected-resource metadata may live at.
pub fn protected_resource_metadata_urls(endpoint: &OAuthUrl) -> Vec<String> {
    let path = endpoint.path.trim_start_matches('/');
    let mut urls = Vec::new();
    if !path.is_empty() {
        urls.push(format!(
            "{}://{}/.well-known/oauth-protected-resource/{path}",
            endpoint.scheme, endpoint.host
        ));
    }
    urls.push(format!(
        "{}://{}/.well-known/oauth-protected-resource",
        endpoint.scheme, endpoint.host
    ));
    urls
}

/// The well-known URLs the authorization-server metadata may live at.
pub fn authorization_server_metadata_urls(issuer: &OAuthUrl) -> Vec<String> {
    let path = issuer.path.trim_matches('/');
    let base = format!("{}://{}", issuer.scheme, issuer.host);
    if path.is_empty() {
        return vec![
            format!("{base}/.well-known/oauth-authorization-server"),
            format!("{base}/.well-known/openid-configuration"),
        ];
    }
    vec![
        format!("{base}/.well-known/oauth-authorization-server/{path}"),
        format!("{base}/.well-known/openid-configuration/{path}"),
        format!("{}{}/.well-known/openid-configuration", base, issuer.path),
    ]
}

/// The resource and issuer the flow will use.
pub fn oauth_resource_and_issuer(
    metadata: &ProtectedResourceMetadata,
    endpoint: &OAuthUrl,
) -> Result<(String, OAuthUrl), OAuthError> {
    let resource = if metadata.resource.trim().is_empty() {
        endpoint.to_string()
    } else {
        metadata.resource.trim().to_owned()
    };
    if !same_canonical_resource(&resource, &endpoint.to_string()) {
        return Err(OAuthError::ResourceMismatch {
            resource,
            endpoint: endpoint.to_string(),
        });
    }
    let issuer = metadata
        .authorization_servers
        .first()
        .ok_or(OAuthError::NoAuthorizationServers)?;
    let issuer = parse_secure_oauth_url(issuer, true)
        .map_err(|err| OAuthError::AuthorizationServer(err.to_string()))?;
    Ok((resource, issuer))
}

/// Checks that the authorization server may carry the flow.
pub fn check_authorization_server(
    metadata: &AuthorizationServerMetadata,
    allow_missing_pkce_metadata: bool,
) -> Result<(), OAuthError> {
    if metadata.authorization_endpoint.trim().is_empty()
        || metadata.token_endpoint.trim().is_empty()
    {
        return Err(OAuthError::MissingEndpoints);
    }
    if metadata.code_challenge_methods_supported.is_empty() {
        if allow_missing_pkce_metadata {
            return Ok(());
        }
        return Err(OAuthError::PkceUnadvertised(PkceUnadvertisedError));
    }
    if !metadata
        .code_challenge_methods_supported
        .iter()
        .any(|method| method == "S256")
    {
        return Err(OAuthError::NoPkceS256);
    }
    Ok(())
}

/// The client-auth method the token endpoint prefers.
pub fn choose_token_endpoint_auth_method(supported: &[String]) -> String {
    for preferred in ["client_secret_basic", "client_secret_post", "none"] {
        if supported.is_empty() || supported.iter().any(|method| method == preferred) {
            return preferred.to_owned();
        }
    }
    "none".to_owned()
}

/// The body of a dynamic client registration.
pub fn dynamic_registration_body(redirect_uri: &str, token_endpoint_auth_method: &str) -> String {
    serde_json::json!({
        "client_name": CLIENT_NAME,
        "application_type": "native",
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": token_endpoint_auth_method,
    })
    .to_string()
}

/// The PKCE challenge of a verifier.
pub fn pkce_challenge(verifier: &str) -> String {
    use sha2::{Digest, Sha256};
    let sum = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(sum)
}

/// A random base64url secret of the given byte length.
pub fn random_base64url(len: usize) -> Result<String, String> {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).map_err(|err| format!("random bytes: {err}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The authorization URL the browser is sent to.
pub fn build_authorization_url(
    endpoint: &OAuthUrl,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    verifier: &str,
    resource: &str,
    scope: &str,
) -> String {
    let mut params: Vec<(String, String)> = vec![
        ("response_type".to_owned(), "code".to_owned()),
        ("client_id".to_owned(), client_id.to_owned()),
        ("redirect_uri".to_owned(), redirect_uri.to_owned()),
        ("state".to_owned(), state.to_owned()),
        ("code_challenge".to_owned(), pkce_challenge(verifier)),
        ("code_challenge_method".to_owned(), "S256".to_owned()),
        ("resource".to_owned(), resource.to_owned()),
    ];
    if !scope.trim().is_empty() {
        params.push(("scope".to_owned(), scope.to_owned()));
    }
    let encoded = encode_query(&params);
    let mut url = endpoint.clone();
    url.query = encoded;
    url.fragment = String::new();
    url.to_string()
}

/// Encodes query parameters the way a form body is encoded.
pub fn encode_query(params: &[(String, String)]) -> String {
    let mut parts: Vec<String> = params
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect();
    parts.sort();
    parts.join("&")
}

/// Percent-encodes a form value.
pub fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Reads the callback's query and validates it against what the flow expects.
pub fn read_callback(
    query: &BTreeMap<String, String>,
    expect: &CallbackExpectation,
) -> Result<String, OAuthError> {
    if query.get("state").map(String::as_str) != Some(expect.state.as_str()) {
        return Err(OAuthError::CallbackStateMismatch);
    }
    if !issuer_matches(query, expect) {
        return Err(OAuthError::Token(
            super::helpers::IssuerMismatchError.to_string(),
        ));
    }
    if query.get("error").is_some_and(|value| !value.is_empty()) {
        return Err(OAuthError::AuthorizationRejected);
    }
    match query.get("code") {
        Some(code) if !code.trim().is_empty() => Ok(code.clone()),
        _ => Err(OAuthError::CallbackMissingCode),
    }
}

/// Applies a token response to the state, never downgrading what it holds.
pub fn apply_token_response(
    state: &mut OAuthState,
    token: &TokenResponse,
    now: chrono::DateTime<chrono::Utc>,
) {
    state.access_token = token.access_token.clone();
    if !token.refresh_token.is_empty() {
        state.refresh_token = token.refresh_token.clone();
    }
    state.token_type = if token.token_type.trim().is_empty() {
        "Bearer".to_owned()
    } else {
        token.token_type.clone()
    };
    if !token.scope.is_empty() {
        state.scope = token.scope.clone();
    }
    state.expiry = if token.expires_in > 0 {
        Some(now + chrono::Duration::seconds(token.expires_in))
    } else {
        None
    };
}

/// Whether the configuration carries explicit credentials, which the native
/// flow must not own.
pub fn has_auth_config(
    headers: &BTreeMap<String, String>,
    env: &BTreeMap<String, String>,
    url: &str,
) -> bool {
    for (key, value) in headers {
        if key.trim().is_empty() {
            continue;
        }
        if !value.trim().is_empty() && (is_authish(key) || contains_explicit_auth_material(value)) {
            return true;
        }
    }
    if url_has_auth_config(url) {
        return true;
    }
    for (key, value) in env {
        if value.trim().is_empty() {
            continue;
        }
        if is_authish(key) || contains_auth_material(value) {
            return true;
        }
    }
    false
}

fn is_authish(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "auth",
        "token",
        "secret",
        "credential",
        "api_key",
        "api-key",
        "apikey",
        "subscription-key",
        "subscription_key",
        "signature",
        "hmac",
        "cookie",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn contains_explicit_auth_material(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "access_token",
        "id_token",
        "refresh_token",
        "api_key",
        "api-key",
        "apikey",
        "bearer ",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn contains_auth_material(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.contains("${") || contains_explicit_auth_material(&lower)
}

fn url_has_auth_config(raw: &str) -> bool {
    match super::url::parse_oauth_url(raw.trim()) {
        Ok(url) => {
            if url.has_userinfo {
                return true;
            }
            for (key, _) in parse_query(&url.query) {
                if is_auth_query_key(&key) {
                    return true;
                }
            }
            false
        }
        Err(_) => contains_auth_material(raw),
    }
}

/// Splits a query into its key/value pairs.
pub fn parse_query(query: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((key, value)) => (key, value),
            None => (pair, ""),
        };
        out.push((percent_decode(key), percent_decode(value)));
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_auth_query_key(key: &str) -> bool {
    let normalized: String = key
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| !matches!(ch, '-' | '_' | ' '))
        .collect();
    if [
        "auth",
        "authorization",
        "bearer",
        "credential",
        "credentials",
        "key",
        "sig",
        "signature",
        "hmac",
        "token",
        "accesstoken",
        "idtoken",
        "refreshtoken",
        "apikey",
        "accesskey",
        "secretkey",
        "subscriptionkey",
        "clientsecret",
        "password",
        "passwd",
    ]
    .contains(&normalized.as_str())
    {
        return true;
    }
    [
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "signature",
    ]
    .iter()
    .any(|suffix| normalized.ends_with(suffix))
}

/// Writes the state of a completed authorization, unless the generation moved.
pub fn persist_authorization(
    state_dir: &str,
    generation: &str,
    state: &OAuthState,
) -> Result<(), super::state::OAuthStateError> {
    save_oauth_state_if_generation_unchanged(state_dir, generation, state)
}

/// The loopback redirect URI the native flow hands the authorization server.
///
/// The real flow holds an ephemeral local listener; the seam exposes the URI so
/// a test peer can replay the callback instead of binding a socket.
pub const AUTHORIZE_REDIRECT_URI: &str = "http://127.0.0.1:0/oauth/callback";

/// Injected source of the loopback callback query.
///
/// The production implementation answers a local HTTP listener; tests supply a
/// scripted query that matches the expectation the flow reports.
pub trait CallbackSource {
    /// The redirect URI the flow registers and sends the browser to. The
    /// default is the seam URI a scripted peer replays; a real listener answers
    /// with the address it actually bound.
    fn redirect_uri(&self) -> String {
        AUTHORIZE_REDIRECT_URI.to_owned()
    }

    /// Waits for the browser callback carrying the expected state and issuer.
    fn wait(&self, expect: &CallbackExpectation) -> Result<BTreeMap<String, String>, OAuthError>;
}

/// Fetches a JSON document across the candidate well-known URLs.
///
/// A transport failure on every candidate maps to the discovery error; a body
/// that arrived but does not parse maps to the metadata error.
fn discover_json<T: serde::de::DeserializeOwned>(
    http: &dyn OAuthHttp,
    urls: &[String],
    discovery: impl Fn(String) -> OAuthError,
    metadata: impl Fn(String) -> OAuthError,
) -> Result<T, OAuthError> {
    let mut last_message = String::new();
    let mut got_body = false;
    for url in urls {
        match http.get_json(url) {
            Ok(body) => match serde_json::from_str::<T>(&body) {
                Ok(value) => return Ok(value),
                Err(err) => {
                    got_body = true;
                    last_message = err.to_string();
                }
            },
            Err(err) => last_message = err,
        }
    }
    Err(if got_body {
        metadata(last_message)
    } else {
        discovery(last_message)
    })
}

/// Runs the RFC 9728 / RFC 8414 / RFC 7591 / RFC 7636 authorization-code flow
/// end to end over injected peers.
///
/// The order mirrors `internal/ext/plugin/oauth.go` `AuthorizeHTTPMCP`: validate
/// the request, discover the protected resource, resolve the resource and
/// issuer, discover and check the authorization server, register a client,
/// build the PKCE state, ask the consent question, open the browser, read and
/// validate the callback, exchange the code for a token, apply it, and persist
/// under the generation guard. What is real is the peers' choice: scripted
/// peers touch no socket, browser, or network peer, and `prod.rs`'s arms touch
/// all three.
///
/// `consent` is Go's open-callback consent ask: it is consulted only for a host
/// the consent store does not already remember, and a host that is neither
/// remembered nor agreed stops the flow before the browser opens.
pub fn authorize(
    request: &AuthorizationRequest,
    http: &dyn OAuthHttp,
    opener: &dyn BrowserOpener,
    callback: &dyn CallbackSource,
    consent: &dyn SignInConsentGate,
) -> Result<AuthorizationOutcome, OAuthError> {
    validate_authorization(request)?;
    let endpoint = parse_secure_oauth_url(&request.endpoint, true)
        .map_err(|err| OAuthError::Endpoint(err.to_string()))?;

    let resource_meta: ProtectedResourceMetadata = discover_json(
        http,
        &protected_resource_metadata_urls(&endpoint),
        OAuthError::ResourceDiscovery,
        OAuthError::ResourceMetadata,
    )?;
    let (resource, issuer) = oauth_resource_and_issuer(&resource_meta, &endpoint)?;

    let auth_meta: AuthorizationServerMetadata = discover_json(
        http,
        &authorization_server_metadata_urls(&issuer),
        OAuthError::AuthorizationServerDiscovery,
        OAuthError::AuthorizationServer,
    )?;
    check_authorization_server(&auth_meta, false)?;

    if auth_meta.registration_endpoint.trim().is_empty() {
        return Err(OAuthError::NoDynamicRegistration);
    }
    let method =
        choose_token_endpoint_auth_method(&auth_meta.token_endpoint_auth_methods_supported);
    let redirect_uri = callback.redirect_uri();
    let dcr_body = dynamic_registration_body(&redirect_uri, &method);
    let dcr_raw = http
        .post_json(&auth_meta.registration_endpoint, &dcr_body)
        .map_err(OAuthError::Registration)?;
    let registration: DynamicClientRegistration = serde_json::from_str(&dcr_raw)
        .map_err(|err| OAuthError::Registration(format!("decode registration: {err}")))?;
    if registration.client_id.trim().is_empty() {
        return Err(OAuthError::NoClientId);
    }
    let registered_method = if registration.token_endpoint_auth_method.trim().is_empty() {
        method
    } else {
        registration.token_endpoint_auth_method.clone()
    };

    let verifier = random_base64url(64).map_err(OAuthError::Token)?;
    let state = random_base64url(32).map_err(OAuthError::Token)?;
    let scope = if request.challenged_scope.trim().is_empty() {
        resource_meta.scopes_supported.join(" ")
    } else {
        request.challenged_scope.trim().to_owned()
    };

    let authorization_endpoint = parse_secure_oauth_url(&auth_meta.authorization_endpoint, true)
        .map_err(|err| OAuthError::AuthorizationServer(err.to_string()))?;
    let authorization_url = build_authorization_url(
        &authorization_endpoint,
        &registration.client_id,
        &redirect_uri,
        &state,
        &verifier,
        &resource,
        &scope,
    );
    let host = authorization_host(&authorization_url);
    if !sign_in_host_remembered(&request.state_dir, &host) {
        match consent.consent(&host) {
            Ok(ConsentAnswer::AllowAndRemember) => {
                remember_sign_in_host(&request.state_dir, &host).map_err(OAuthError::Token)?
            }
            Ok(ConsentAnswer::Allow) => {}
            Err(ConsentRefusal::NotAsked) => return Err(OAuthError::ConsentRequired(host)),
            Err(ConsentRefusal::Declined) => return Err(OAuthError::SignInDeclined),
        }
    }
    opener
        .open(&authorization_url)
        .map_err(OAuthError::BrowserOpen)?;

    let expect = CallbackExpectation {
        state: state.clone(),
        issuer: auth_meta.issuer.clone(),
        iss_required: auth_meta.authorization_response_iss_parameter_supported,
    };
    let query = callback.wait(&expect)?;
    let code = read_callback(&query, &expect)?;

    let mut form: Vec<(&str, String)> = vec![
        ("grant_type", "authorization_code".to_owned()),
        ("code", code),
        ("redirect_uri", redirect_uri.to_owned()),
        ("code_verifier", verifier),
        ("client_id", registration.client_id.clone()),
        ("resource", resource.clone()),
    ];
    if registered_method == "client_secret_post" && !registration.client_secret.is_empty() {
        form.push(("client_secret", registration.client_secret.clone()));
    }
    let encoded = form
        .iter()
        .map(|(key, value)| format!("{}={}", percent_encode(key), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let token_raw = http
        .post_form(&auth_meta.token_endpoint, &encoded)
        .map_err(OAuthError::Token)?;
    let token: TokenResponse =
        serde_json::from_str(&token_raw).map_err(|err| OAuthError::Token(err.to_string()))?;
    if !token.error.trim().is_empty() {
        return Err(OAuthError::TokenRejected);
    }
    if token.access_token.trim().is_empty() {
        return Err(OAuthError::TokenMissingAccessToken);
    }

    let mut oauth_state = OAuthState {
        version: 1,
        resource,
        issuer: auth_meta.issuer,
        authorization_endpoint: auth_meta.authorization_endpoint,
        token_endpoint: auth_meta.token_endpoint,
        registration_endpoint: auth_meta.registration_endpoint,
        client_id: registration.client_id,
        client_secret: registration.client_secret,
        token_endpoint_auth_method: registered_method,
        scope,
        ..OAuthState::default()
    };
    apply_token_response(&mut oauth_state, &token, chrono::Utc::now());
    persist_authorization(&request.state_dir, &request.generation, &oauth_state)
        .map_err(|err| OAuthError::Token(err.to_string()))?;

    Ok(AuthorizationOutcome {
        state: oauth_state,
        authorization_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::oauth::state;
    use crate::mcp::oauth::url::parse_oauth_url;

    fn request() -> AuthorizationRequest {
        AuthorizationRequest {
            endpoint: "https://mcp.example.test/mcp".to_owned(),
            transport: "http".to_owned(),
            state_dir: "/state".to_owned(),
            generation: "gen-1".to_owned(),
            ..AuthorizationRequest::default()
        }
    }

    #[test]
    fn only_http_transports_without_explicit_credentials_may_authorize() {
        let mut request = request();
        assert!(validate_authorization(&request).is_ok());
        request.transport = "stdio".to_owned();
        assert_eq!(
            validate_authorization(&request),
            Err(OAuthError::NotHttpTransport)
        );
        request.transport = "http".to_owned();
        request
            .headers
            .insert("Authorization".to_owned(), "Bearer x".to_owned());
        assert_eq!(
            validate_authorization(&request),
            Err(OAuthError::ExplicitAuthConfigured)
        );
        request.headers.clear();
        request.state_dir = "  ".to_owned();
        assert_eq!(
            validate_authorization(&request),
            Err(OAuthError::NoStateDir)
        );
    }

    #[test]
    fn the_protected_resource_metadata_urls_lead_with_the_endpoint_path() {
        let endpoint = parse_oauth_url("https://mcp.example.test/mcp").expect("url");
        let urls = protected_resource_metadata_urls(&endpoint);
        assert_eq!(
            urls[0],
            "https://mcp.example.test/.well-known/oauth-protected-resource/mcp"
        );
        assert_eq!(
            urls[1],
            "https://mcp.example.test/.well-known/oauth-protected-resource"
        );
    }

    #[test]
    fn the_authorization_server_metadata_urls_depend_on_the_issuer_path() {
        let issuer = parse_oauth_url("https://auth.example.test/tenant").expect("url");
        let urls = authorization_server_metadata_urls(&issuer);
        assert_eq!(
            urls[0],
            "https://auth.example.test/.well-known/oauth-authorization-server/tenant"
        );
        let root = parse_oauth_url("https://auth.example.test").expect("url");
        let urls = authorization_server_metadata_urls(&root);
        assert_eq!(
            urls[0],
            "https://auth.example.test/.well-known/oauth-authorization-server"
        );
        assert_eq!(
            urls[1],
            "https://auth.example.test/.well-known/openid-configuration"
        );
    }

    #[test]
    fn the_resource_must_match_the_configured_endpoint() {
        let endpoint = parse_oauth_url("https://mcp.example.test/mcp").expect("url");
        let metadata = ProtectedResourceMetadata {
            resource: "https://mcp.example.test/mcp".to_owned(),
            authorization_servers: vec!["https://auth.example.test".to_owned()],
            ..ProtectedResourceMetadata::default()
        };
        let (resource, issuer) = oauth_resource_and_issuer(&metadata, &endpoint).expect("resource");
        assert_eq!(resource, "https://mcp.example.test/mcp");
        assert_eq!(issuer.host, "auth.example.test");

        let other = ProtectedResourceMetadata {
            resource: "https://other.example.test/mcp".to_owned(),
            ..metadata
        };
        assert!(matches!(
            oauth_resource_and_issuer(&other, &endpoint),
            Err(OAuthError::ResourceMismatch { .. })
        ));
    }

    #[test]
    fn a_metadata_without_an_authorization_server_is_refused() {
        let endpoint = parse_oauth_url("https://mcp.example.test/mcp").expect("url");
        assert_eq!(
            oauth_resource_and_issuer(&ProtectedResourceMetadata::default(), &endpoint),
            Err(OAuthError::NoAuthorizationServers)
        );
    }

    #[test]
    fn pkce_must_be_advertised_unless_the_user_allowed_its_absence() {
        let metadata = AuthorizationServerMetadata {
            authorization_endpoint: "https://auth.example.test/authorize".to_owned(),
            token_endpoint: "https://auth.example.test/token".to_owned(),
            ..AuthorizationServerMetadata::default()
        };
        assert_eq!(
            check_authorization_server(&metadata, false),
            Err(OAuthError::PkceUnadvertised(PkceUnadvertisedError))
        );
        assert!(check_authorization_server(&metadata, true).is_ok());
        let mut without_s256 = metadata.clone();
        without_s256.code_challenge_methods_supported = vec!["plain".to_owned()];
        assert_eq!(
            check_authorization_server(&without_s256, false),
            Err(OAuthError::NoPkceS256)
        );
        without_s256.code_challenge_methods_supported = vec!["S256".to_owned()];
        assert!(check_authorization_server(&without_s256, false).is_ok());
    }

    #[test]
    fn the_client_auth_method_prefers_basic_then_post_then_none() {
        assert_eq!(
            choose_token_endpoint_auth_method(&[]),
            "client_secret_basic"
        );
        assert_eq!(
            choose_token_endpoint_auth_method(&[
                "none".to_owned(),
                "client_secret_post".to_owned()
            ]),
            "client_secret_post"
        );
        assert_eq!(
            choose_token_endpoint_auth_method(&["none".to_owned()]),
            "none"
        );
    }

    #[test]
    fn the_authorization_url_carries_the_pkce_challenge_and_the_resource() {
        let endpoint = parse_oauth_url("https://auth.example.test/authorize").expect("url");
        let url = build_authorization_url(
            &endpoint,
            "cid",
            "http://127.0.0.1:9000/oauth/callback",
            "state",
            "verifier",
            "https://mcp.example.test",
            "mcp:connect",
        );
        assert!(url.contains("response_type=code"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("resource=https%3A%2F%2Fmcp.example.test"));
        assert!(url.contains("scope=mcp%3Aconnect"));
        let verifier = "verifier";
        assert!(url.contains(&format!("code_challenge={}", pkce_challenge(verifier))));
    }

    #[test]
    fn the_callback_must_carry_the_state_the_flow_generated() {
        let expect = CallbackExpectation {
            state: "s".to_owned(),
            issuer: "https://auth.example.test".to_owned(),
            iss_required: false,
        };
        let mut query = BTreeMap::from([("state".to_owned(), "other".to_owned())]);
        assert_eq!(
            read_callback(&query, &expect),
            Err(OAuthError::CallbackStateMismatch)
        );
        query.insert("state".to_owned(), "s".to_owned());
        assert_eq!(
            read_callback(&query, &expect),
            Err(OAuthError::CallbackMissingCode)
        );
        query.insert("code".to_owned(), "the-code".to_owned());
        assert_eq!(read_callback(&query, &expect).expect("code"), "the-code");
    }

    #[test]
    fn a_token_response_never_downgrades_the_refresh_token() {
        let now = chrono::Utc::now();
        let mut state = OAuthState {
            refresh_token: "keep".to_owned(),
            ..OAuthState::default()
        };
        apply_token_response(
            &mut state,
            &TokenResponse {
                access_token: "new".to_owned(),
                expires_in: 60,
                ..TokenResponse::default()
            },
            now,
        );
        assert_eq!(state.refresh_token, "keep");
        assert_eq!(state.access_token, "new");
        assert_eq!(state.token_type, "Bearer");
        assert!(state.expiry.is_some());
    }

    #[test]
    fn an_explicit_credential_anywhere_refuses_the_native_flow() {
        assert!(has_auth_config(
            &BTreeMap::from([("x-api-key".to_owned(), "v".to_owned())]),
            &BTreeMap::new(),
            "https://mcp.example.test"
        ));
        assert!(has_auth_config(
            &BTreeMap::new(),
            &BTreeMap::from([("MY_TOKEN".to_owned(), "v".to_owned())]),
            "https://mcp.example.test"
        ));
        assert!(has_auth_config(
            &BTreeMap::new(),
            &BTreeMap::new(),
            "https://mcp.example.test/?token=abc"
        ));
        assert!(!has_auth_config(
            &BTreeMap::new(),
            &BTreeMap::new(),
            "https://mcp.example.test/mcp"
        ));
    }

    #[test]
    fn the_registration_body_declares_a_native_application() {
        let body = dynamic_registration_body("http://127.0.0.1:9000/oauth/callback", "none");
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(parsed["client_name"], "Reasonix");
        assert_eq!(parsed["application_type"], "native");
        assert_eq!(parsed["token_endpoint_auth_method"], "none");
    }

    #[test]
    fn the_scripted_peer_records_the_requests_the_flow_made() {
        let peer = ScriptedHttp::new(vec![(
            "https://auth.example.test/token".to_owned(),
            Ok("{}".to_owned()),
        )]);
        peer.post_form(
            "https://auth.example.test/token",
            "grant_type=refresh_token",
        )
        .expect("answer");
        assert_eq!(peer.seen().len(), 1);
    }

    struct FakeOpener {
        urls: std::sync::Mutex<Vec<String>>,
    }

    impl BrowserOpener for FakeOpener {
        fn open(&self, url: &str) -> Result<(), String> {
            self.urls.lock().expect("opener mutex").push(url.to_owned());
            Ok(())
        }
    }

    /// The gate the scripted flows agree with: remembered on first ask.
    struct Agreed;

    impl SignInConsentGate for Agreed {
        fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
            Ok(ConsentAnswer::AllowAndRemember)
        }
    }

    /// The ask that has not been answered yet.
    struct NobodyAsked;

    impl SignInConsentGate for NobodyAsked {
        fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
            Err(ConsentRefusal::NotAsked)
        }
    }

    /// The user refusing to be sent to the host.
    struct Refused;

    impl SignInConsentGate for Refused {
        fn consent(&self, _host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
            Err(ConsentRefusal::Declined)
        }
    }

    /// A consultation is a bug when the store already remembers the host.
    struct NeverConsulted;

    impl SignInConsentGate for NeverConsulted {
        fn consent(&self, host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
            panic!("the gate was consulted for {host} the store already remembered");
        }
    }

    /// Asserts, at the browser boundary, that the store already remembers the
    /// host the URL is about to open.
    struct RecordsFirst {
        urls: std::sync::Mutex<Vec<String>>,
        state_dir: String,
    }

    impl BrowserOpener for RecordsFirst {
        fn open(&self, url: &str) -> Result<(), String> {
            assert!(
                sign_in_host_remembered(&self.state_dir, &authorization_host(url)),
                "the browser opens only after the host is remembered"
            );
            self.urls.lock().expect("opener mutex").push(url.to_owned());
            Ok(())
        }
    }

    #[test]
    fn a_browser_does_not_open_for_a_host_nobody_agreed_to() {
        let (_answers, peer, opener, callback, request, _consent) = scripted_flow();
        let err = authorize(&request, &peer, &opener, &callback, &NobodyAsked)
            .expect_err("nobody agreed");
        assert_eq!(
            err,
            OAuthError::ConsentRequired("auth.example.test".to_owned())
        );
        assert!(opener.urls.lock().expect("opener mutex").is_empty());
        // Discovery and registration ran, but the flow stopped before any
        // exchange: no token was stored and no token request was made.
        assert!(
            state::load_oauth_state(&request.state_dir)
                .expect("no stored state")
                .access_token
                .is_empty()
        );
        assert!(!peer.seen().iter().any(
            |request| matches!(request, OAuthRequest::PostForm { url, .. } if url.ends_with("/token"))
        ));
    }

    #[test]
    fn a_declined_answer_stops_the_flow_before_the_browser_opens() {
        let (_answers, peer, opener, callback, request, _consent) = scripted_flow();
        let err =
            authorize(&request, &peer, &opener, &callback, &Refused).expect_err("the user refused");
        assert_eq!(err, OAuthError::SignInDeclined);
        assert!(opener.urls.lock().expect("opener mutex").is_empty());
    }

    #[test]
    fn a_remembered_host_opens_without_asking_the_gate() {
        let (_answers, peer, opener, callback, request, _consent) = scripted_flow();
        state::save_oauth_generation(&request.state_dir, "gen-1").expect("generation");
        remember_sign_in_host(&request.state_dir, "auth.example.test").expect("remember");
        authorize(&request, &peer, &opener, &callback, &NeverConsulted)
            .expect("the remembered host needs no ask");
        assert_eq!(opener.urls.lock().expect("opener mutex").len(), 1);
    }

    #[test]
    fn an_agreed_host_is_recorded_before_the_browser_opens() {
        let (_answers, peer, _opener, callback, request, _consent) = scripted_flow();
        state::save_oauth_generation(&request.state_dir, "gen-1").expect("generation");
        let recorder = RecordsFirst {
            urls: std::sync::Mutex::new(Vec::new()),
            state_dir: request.state_dir.clone(),
        };
        authorize(&request, &peer, &recorder, &callback, &Agreed).expect("the flow completes");
        assert_eq!(recorder.urls.lock().expect("opener mutex").len(), 1);
    }

    struct FakeCallback {
        expectations: std::sync::Mutex<Vec<CallbackExpectation>>,
        code: String,
        state_override: Option<String>,
    }

    impl CallbackSource for FakeCallback {
        fn wait(
            &self,
            expect: &CallbackExpectation,
        ) -> Result<BTreeMap<String, String>, OAuthError> {
            self.expectations
                .lock()
                .expect("callback mutex")
                .push(expect.clone());
            let mut query = BTreeMap::new();
            query.insert(
                "state".to_owned(),
                self.state_override
                    .clone()
                    .unwrap_or_else(|| expect.state.clone()),
            );
            if expect.iss_required {
                query.insert("iss".to_owned(), expect.issuer.clone());
            }
            query.insert("code".to_owned(), self.code.clone());
            Ok(query)
        }
    }

    #[allow(clippy::type_complexity)]
    fn scripted_flow() -> (
        Vec<(String, Result<String, String>)>,
        ScriptedHttp,
        FakeOpener,
        FakeCallback,
        AuthorizationRequest,
        Agreed,
    ) {
        let answers = vec![
            (
                "https://mcp.example.test/.well-known/oauth-protected-resource/mcp".to_owned(),
                Ok(r#"{"resource":"https://mcp.example.test/mcp","authorization_servers":["https://auth.example.test"],"scopes_supported":["mcp:connect"]}"#.to_owned()),
            ),
            (
                "https://auth.example.test/.well-known/oauth-authorization-server".to_owned(),
                Ok(r#"{"issuer":"https://auth.example.test","authorization_endpoint":"https://auth.example.test/authorize","token_endpoint":"https://auth.example.test/token","registration_endpoint":"https://auth.example.test/register","code_challenge_methods_supported":["S256"],"token_endpoint_auth_methods_supported":["none"],"authorization_response_iss_parameter_supported":true}"#.to_owned()),
            ),
            (
                "https://auth.example.test/register".to_owned(),
                Ok(r#"{"client_id":"cid-1"}"#.to_owned()),
            ),
            (
                "https://auth.example.test/token".to_owned(),
                Ok(r#"{"access_token":"at-1","refresh_token":"rt-1","token_type":"Bearer","expires_in":3600,"scope":"mcp:connect"}"#.to_owned()),
            ),
        ];
        let peer = ScriptedHttp::new(answers.clone());
        let opener = FakeOpener {
            urls: std::sync::Mutex::new(Vec::new()),
        };
        let callback = FakeCallback {
            expectations: std::sync::Mutex::new(Vec::new()),
            code: "auth-code-1".to_owned(),
            state_override: None,
        };
        let consent = Agreed;
        let request = AuthorizationRequest {
            endpoint: "https://mcp.example.test/mcp".to_owned(),
            transport: "http".to_owned(),
            state_dir: tempfile::tempdir()
                .expect("temp dir")
                .path()
                .to_string_lossy()
                .into_owned(),
            generation: "gen-1".to_owned(),
            ..AuthorizationRequest::default()
        };
        (answers, peer, opener, callback, request, consent)
    }

    #[test]
    fn the_authorize_runner_discovers_registers_opens_exchanges_and_persists() {
        let (_answers, peer, opener, callback, request, consent) = scripted_flow();
        state::save_oauth_generation(&request.state_dir, "gen-1").expect("generation");

        let outcome = authorize(&request, &peer, &opener, &callback, &consent).expect("authorize");

        let urls = opener.urls.lock().expect("opener mutex").clone();
        assert_eq!(urls.len(), 1);
        let authorization_url = urls[0].clone();
        assert!(authorization_url.contains("client_id=cid-1"));
        assert!(authorization_url.contains("code_challenge_method=S256"));
        assert!(
            authorization_url
                .contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A0%2Foauth%2Fcallback")
        );
        assert!(authorization_url.contains("resource=https%3A%2F%2Fmcp.example.test%2Fmcp"));
        assert!(authorization_url.contains("scope=mcp%3Aconnect"));

        let seen = peer.seen();
        assert!(
            matches!(&seen[0], OAuthRequest::Get { url } if url.ends_with("/oauth-protected-resource/mcp"))
        );
        assert!(
            matches!(&seen[1], OAuthRequest::Get { url } if url.ends_with("/oauth-authorization-server"))
        );
        assert!(
            matches!(&seen[2], OAuthRequest::PostJson { url, .. } if url == "https://auth.example.test/register")
        );
        let token_form = match &seen[3] {
            OAuthRequest::PostForm { url, form } if url == "https://auth.example.test/token" => {
                form.clone()
            }
            other => panic!("expected token POST form, got {other:?}"),
        };
        assert!(token_form.contains("grant_type=authorization_code"));
        assert!(token_form.contains("code=auth-code-1"));
        assert!(token_form.contains("client_id=cid-1"));
        assert!(token_form.contains("resource=https%3A%2F%2Fmcp.example.test%2Fmcp"));
        assert!(token_form.contains("code_verifier="));

        let expectations = callback
            .expectations
            .lock()
            .expect("callback mutex")
            .clone();
        assert_eq!(expectations.len(), 1);
        assert!(expectations[0].iss_required);
        assert_eq!(expectations[0].issuer, "https://auth.example.test");

        assert_eq!(outcome.state.access_token, "at-1");
        assert_eq!(outcome.state.refresh_token, "rt-1");
        assert_eq!(outcome.state.client_id, "cid-1");
        assert_eq!(outcome.state.issuer, "https://auth.example.test");
        assert_eq!(outcome.state.scope, "mcp:connect");
        assert!(outcome.state.expiry.is_some());
        assert_eq!(outcome.authorization_url, authorization_url);

        let stored = state::load_oauth_state(&request.state_dir).expect("stored state");
        assert_eq!(stored.access_token, "at-1");
        assert_eq!(stored.client_id, "cid-1");
    }

    #[test]
    fn a_token_response_carrying_an_error_is_rejected_before_persistence() {
        let (answers, _peer, opener, callback, request, _consent) = scripted_flow();
        let rejected = ScriptedHttp::new(
            answers
                .into_iter()
                .map(|(url, answer)| {
                    if url == "https://auth.example.test/token" {
                        (url, Ok(r#"{"error":"invalid_grant"}"#.to_owned()))
                    } else {
                        (url, answer)
                    }
                })
                .collect(),
        );
        let result = authorize(&request, &rejected, &opener, &callback, &Agreed);
        assert_eq!(result, Err(OAuthError::TokenRejected));
        assert!(
            state::load_oauth_state(&request.state_dir)
                .expect("no stored state")
                .access_token
                .is_empty()
        );
    }

    #[test]
    fn a_protected_resource_that_cannot_be_discovered_refuses_the_flow() {
        let peer = ScriptedHttp::new(Vec::new());
        let opener = FakeOpener {
            urls: std::sync::Mutex::new(Vec::new()),
        };
        let callback = FakeCallback {
            expectations: std::sync::Mutex::new(Vec::new()),
            code: "code".to_owned(),
            state_override: None,
        };
        let request = AuthorizationRequest {
            endpoint: "https://mcp.example.test/mcp".to_owned(),
            transport: "http".to_owned(),
            state_dir: "state".to_owned(),
            ..AuthorizationRequest::default()
        };
        assert!(matches!(
            authorize(&request, &peer, &opener, &callback, &Agreed),
            Err(OAuthError::ResourceDiscovery(_))
        ));
    }
}
