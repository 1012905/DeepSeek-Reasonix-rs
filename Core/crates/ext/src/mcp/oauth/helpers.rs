//! OAuth helper errors, sign-in consent, and challenge parsing (MCP-020).
//!
//! Oracle: `internal/ext/plugin/oauth_helpers.go`, `signin_consent.go`,
//! `auth_required.go`. The `WWW-Authenticate` header is the server's text: it
//! is shown and passed on, never used to decide anything but which endpoints
//! and scopes the server named.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The consent file's name inside the server's state directory.
pub const SIGN_IN_CONSENT_FILE: &str = "signin-consent.json";

/// The identity of an authorization server that does not advertise PKCE.
pub const CODE_PKCE_UNADVERTISED: &str = "mcp.oauth_pkce_unadvertised";

/// The identity of an authorization response that came from another issuer.
pub const CODE_ISSUER_MISMATCH: &str = "mcp.oauth_issuer_mismatch";

/// An authorization server whose metadata does not list
/// `code_challenge_methods_supported`.
///
/// The spec has the client refuse: it cannot tell whether the server
/// verifies the PKCE challenge it is sent.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("MCP OAuth: authorization server does not advertise PKCE support")]
pub struct PkceUnadvertisedError;

impl PkceUnadvertisedError {
    pub const CODE: &'static str = CODE_PKCE_UNADVERTISED;
}

/// An authorization response whose issuer is not the one the flow started
/// with, or one missing an issuer it promised.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("MCP OAuth: authorization response came from a different issuer")]
pub struct IssuerMismatchError;

impl IssuerMismatchError {
    pub const CODE: &'static str = CODE_ISSUER_MISMATCH;
}

/// What a Bearer `WWW-Authenticate` header carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BearerChallenge {
    /// The protected-resource metadata URL the server named.
    pub metadata_url: String,
    /// The scope the server named.
    pub scope: String,
    /// The error code the server named.
    pub error: String,
}

/// Reads the Bearer challenge out of a `WWW-Authenticate` header.
///
/// The scheme word must be delimiter-bounded, so a header that merely
/// contains the letters is not a challenge.
pub fn parse_bearer_challenge(header: &str) -> Option<BearerChallenge> {
    let lower = header.to_ascii_lowercase();
    let bytes = header.as_bytes();
    let mut offset = 0usize;
    while offset < bytes.len() {
        let index = lower[offset..].find("bearer")? + offset;
        let before_ok = index == 0 || matches!(bytes[index - 1], b',' | b' ' | b'\t');
        let after = index + "bearer".len();
        let after_ok = after == bytes.len() || matches!(bytes[after], b' ' | b'\t');
        if before_ok && after_ok {
            let params = parse_auth_params(&header[after..]);
            return Some(BearerChallenge {
                metadata_url: params.get("resource_metadata").cloned().unwrap_or_default(),
                scope: params.get("scope").cloned().unwrap_or_default(),
                error: params.get("error").cloned().unwrap_or_default(),
            });
        }
        offset = after;
    }
    None
}

/// Parses the parameters of a challenge: lower-cased keys, values either
/// quoted or a bare token.
fn parse_auth_params(raw: &str) -> std::collections::BTreeMap<String, String> {
    let mut params = std::collections::BTreeMap::new();
    let bytes = raw.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        while index < bytes.len() && matches!(bytes[index], b' ' | b'\t' | b',') {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && is_auth_token_byte(bytes[index]) {
            index += 1;
        }
        if start == index {
            break;
        }
        let key = raw[start..index].to_ascii_lowercase();
        while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
            index += 1;
        }
        if index >= bytes.len() || bytes[index] != b'=' {
            break;
        }
        index += 1;
        while index < bytes.len() && matches!(bytes[index], b' ' | b'\t') {
            index += 1;
        }
        let (value, next) = parse_auth_param_value(raw, index);
        params.insert(key, value);
        index = next;
    }
    params
}

fn is_auth_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

fn parse_auth_param_value(raw: &str, mut index: usize) -> (String, usize) {
    let bytes = raw.as_bytes();
    let mut value = String::new();
    if index < bytes.len() && bytes[index] == b'"' {
        index += 1;
        while index < bytes.len() && bytes[index] != b'"' {
            if bytes[index] == b'\\' && index + 1 < bytes.len() {
                index += 1;
            }
            let ch = raw[index..].chars().next().unwrap_or('\u{fffd}');
            value.push(ch);
            index += ch.len_utf8();
        }
        if index < bytes.len() {
            index += 1;
        }
        return (value, index);
    }
    while index < bytes.len() && !matches!(bytes[index], b',' | b' ' | b'\t') {
        let ch = raw[index..].chars().next().unwrap_or('\u{fffd}');
        value.push(ch);
        index += ch.len_utf8();
    }
    (value, index)
}

/// What a genuine authorization response must carry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CallbackExpectation {
    /// The request state this flow generated.
    pub state: String,
    /// The issuer the code must come from.
    pub issuer: String,
    /// Whether the server promised to send an issuer.
    pub iss_required: bool,
}

/// Applies RFC 9207 to a callback's query: a present issuer must be the
/// recorded one, and a server that advertised an issuer must have sent it.
pub fn issuer_matches(
    query: &std::collections::BTreeMap<String, String>,
    expect: &CallbackExpectation,
) -> bool {
    match query.get("iss") {
        None => !expect.iss_required,
        Some(issuer) => issuer.trim_end_matches('/') == expect.issuer.trim_end_matches('/'),
    }
}

/// The remembered agreement to send the user to a host for sign-in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignInConsent {
    pub version: i32,
    /// The hosts the user agreed to, lower-cased with their port.
    #[serde(default)]
    pub hosts: Vec<String>,
}

/// The host a browser would be sent to for an authorization URL.
pub fn authorization_host(raw_url: &str) -> String {
    match super::url::parse_oauth_url(raw_url.trim()) {
        Ok(url) => url.host.to_ascii_lowercase(),
        Err(_) => String::new(),
    }
}

/// The path of the consent file.
pub fn sign_in_consent_path(state_dir: &str) -> PathBuf {
    if state_dir.trim().is_empty() {
        return PathBuf::new();
    }
    Path::new(state_dir).join(SIGN_IN_CONSENT_FILE)
}

/// Reads the remembered agreement; an unreadable file is no agreement.
pub fn read_sign_in_consent(state_dir: &str) -> SignInConsent {
    let path = sign_in_consent_path(state_dir);
    if path.as_os_str().is_empty() {
        return SignInConsent::default();
    }
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(_) => return SignInConsent::default(),
    };
    let consent: SignInConsent = serde_json::from_slice(&raw).unwrap_or_default();
    if consent.version != 1 {
        return SignInConsent::default();
    }
    consent
}

/// Whether the user already agreed to be sent to this host for sign-in.
pub fn sign_in_host_remembered(state_dir: &str, host: &str) -> bool {
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() {
        return false;
    }
    read_sign_in_consent(state_dir)
        .hosts
        .iter()
        .any(|seen| seen == &host)
}

/// Records the user's agreement to be sent to this host.
///
/// It only ever skips the question; the browser is still sent to the
/// authorization endpoint the server's metadata names.
pub fn remember_sign_in_host(state_dir: &str, host: &str) -> Result<(), String> {
    let host = host.trim().to_ascii_lowercase();
    let path = sign_in_consent_path(state_dir);
    if host.is_empty() || path.as_os_str().is_empty() {
        return Err("MCP sign-in consent: no host or state directory to record it in".to_owned());
    }
    let mut consent = read_sign_in_consent(state_dir);
    if consent.hosts.iter().any(|seen| seen == &host) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        set_dir_mode(parent)?;
    }
    consent.version = 1;
    consent.hosts.push(host);
    let body = serde_json::to_string_pretty(&consent).map_err(|err| err.to_string())?;
    reasonix_core::fileutil::atomic_write_file(&path, body.as_bytes(), 0o600)
        .map_err(|err| err.to_string())
}

/// Withdraws every remembered host of one server.
pub fn forget_sign_in_consent(state_dir: &str) -> Result<(), String> {
    let path = sign_in_consent_path(state_dir);
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

/// The caller's answer to the sign-in consent question (Go's approval reply,
/// its allow and persist bits projected onto what the flow needs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentAnswer {
    /// The browser opens; the host is not remembered.
    Allow,
    /// The browser opens and the host is remembered beside the OAuth state.
    AllowAndRemember,
}

/// Why the gate did not send the user to a host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsentRefusal {
    /// Nobody has agreed to this host yet: the ask names it and the browser
    /// stays shut until an answer comes back.
    NotAsked,
    /// The user refused to be sent to the host (Go `ErrMCPSignInDeclined`).
    Declined,
}

/// The sign-in consent ask (Go `consentMCPSignIn`'s card). The store's
/// remembered-host shortcut runs before the gate, so only a host nobody has
/// agreed to yet is ever put to it.
pub trait SignInConsentGate: Send + Sync {
    fn consent(&self, host: &str) -> Result<ConsentAnswer, ConsentRefusal>;
}

fn set_dir_mode(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)
            .map_err(|err| err.to_string())?
            .permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(path, permissions).map_err(|err| err.to_string())?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bearer_challenge_is_read_with_its_lower_cased_keys() {
        let challenge = parse_bearer_challenge(
            r#"Basic realm="legacy", Bearer resource_metadata="https://mcp.example.test/.well-known/oauth-protected-resource", scope="mcp:connect files:read""#,
        )
        .expect("challenge");
        assert_eq!(
            challenge.metadata_url,
            "https://mcp.example.test/.well-known/oauth-protected-resource"
        );
        assert_eq!(challenge.scope, "mcp:connect files:read");
        assert!(challenge.error.is_empty());
    }

    #[test]
    fn a_header_that_merely_contains_the_word_is_not_a_challenge() {
        assert!(parse_bearer_challenge("Bearerish realm=\"x\"").is_none());
        assert!(parse_bearer_challenge("Basic realm=\"x\"").is_none());
    }

    #[test]
    fn a_quoted_value_may_escape_a_quote() {
        let challenge = parse_bearer_challenge(r#"Bearer scope="a\"b""#).expect("challenge");
        assert_eq!(challenge.scope, "a\"b");
    }

    #[test]
    fn the_issuer_must_match_when_the_server_promised_one() {
        let mut query = std::collections::BTreeMap::new();
        let expect = CallbackExpectation {
            state: "s".to_owned(),
            issuer: "https://auth.example.test/".to_owned(),
            iss_required: true,
        };
        assert!(!issuer_matches(&query, &expect));
        query.insert("iss".to_owned(), "https://auth.example.test".to_owned());
        assert!(issuer_matches(&query, &expect));
        query.insert("iss".to_owned(), "https://other.example.test".to_owned());
        assert!(!issuer_matches(&query, &expect));
    }

    #[test]
    fn an_absent_issuer_is_fine_when_the_server_never_promised_one() {
        let expect = CallbackExpectation {
            state: "s".to_owned(),
            issuer: "https://auth.example.test".to_owned(),
            iss_required: false,
        };
        assert!(issuer_matches(&std::collections::BTreeMap::new(), &expect));
    }

    #[test]
    fn the_sign_in_consent_remembers_the_host_and_forgets_it_again() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().to_str().unwrap();
        assert!(!sign_in_host_remembered(path, "auth.example.test"));
        remember_sign_in_host(path, "Auth.Example.Test").expect("remember");
        assert!(sign_in_host_remembered(path, "auth.example.test"));
        forget_sign_in_consent(path).expect("forget");
        assert!(!sign_in_host_remembered(path, "auth.example.test"));
    }

    #[test]
    fn the_consent_file_sits_beside_the_oauth_state() {
        let dir = tempfile::tempdir().expect("temp dir");
        remember_sign_in_host(dir.path().to_str().unwrap(), "auth.example.test").expect("remember");
        assert!(
            dir.path().join(SIGN_IN_CONSENT_FILE).is_file(),
            "the consent file belongs beside the server's OAuth state"
        );
    }
}
