//! OAuth state persistence and generation (MCP-019).
//!
//! Oracle: `internal/ext/plugin/oauth_state.go`, `internal/ext/plugin/oauth_refresh.go`.
//! The state is Reasonix-owned authorization for one MCP server. It lives
//! under the server's private state directory, never in a project or another
//! client's keychain, and the generation counter invalidates an authorization
//! that was overtaken while the browser was open.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use reasonix_core::fileutil::atomic_write_file_strict;
use serde::{Deserialize, Serialize};

/// The state file's name inside the server's state directory.
pub const OAUTH_STATE_FILE: &str = "oauth.json";

/// The generation counter's file name inside the state directory.
pub const OAUTH_GENERATION_FILE: &str = "oauth.generation";

/// The largest state file that is read.
pub const MAX_OAUTH_BODY: u64 = 1 << 20;

/// The state file format version.
pub const OAUTH_STATE_VERSION: i32 = 1;

/// How close to expiry a token counts as stale.
pub const OAUTH_EXPIRY_MARGIN_SECONDS: i64 = 30;

/// Reasonix-owned authorization state for one MCP server.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthState {
    #[serde(default)]
    pub version: i32,
    /// The protected resource the token belongs to.
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub issuer: String,
    #[serde(default)]
    pub authorization_endpoint: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub registration_endpoint: String,
    #[serde(default)]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_endpoint_auth_method: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_type: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_timestamp",
        deserialize_with = "deserialize_timestamp"
    )]
    pub expiry: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for OAuthState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthState")
            .field("version", &self.version)
            .field("resource", &self.resource)
            .field("issuer", &self.issuer)
            .field("authorization_endpoint", &self.authorization_endpoint)
            .field("token_endpoint", &self.token_endpoint)
            .field("registration_endpoint", &self.registration_endpoint)
            .field("client_id", &self.client_id)
            .field("client_secret", &"[redacted]")
            .field(
                "token_endpoint_auth_method",
                &self.token_endpoint_auth_method,
            )
            .field("scope", &self.scope)
            .field("access_token", &"[redacted]")
            .field("refresh_token", &"[redacted]")
            .field("token_type", &self.token_type)
            .field("expiry", &self.expiry)
            .finish()
    }
}

/// Writes a timestamp the way the Go wire format does: RFC 3339 in UTC.
pub(crate) fn serialize_timestamp<S>(
    value: &Option<DateTime<Utc>>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(at) => serializer.serialize_str(&at.to_rfc3339()),
        None => serializer.serialize_none(),
    }
}

/// Reads a timestamp written by [`serialize_timestamp`].
pub(crate) fn deserialize_timestamp<'de, D>(
    deserializer: D,
) -> Result<Option<DateTime<Utc>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Option::<String>::deserialize(deserializer)?;
    match raw {
        None => Ok(None),
        Some(text) if text.trim().is_empty() => Ok(None),
        Some(text) => DateTime::parse_from_rfc3339(&text)
            .map(|at| Some(at.with_timezone(&Utc)))
            .map_err(serde::de::Error::custom),
    }
}

/// Why the OAuth state could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OAuthStateError {
    #[error("private state directory is unavailable")]
    NoStateDir,
    #[error("read MCP OAuth state: refusing non-regular file")]
    NotRegular,
    #[error("read MCP OAuth state: file is too large")]
    TooLarge,
    #[error("read MCP OAuth state: {0}")]
    Io(String),
    #[error("decode MCP OAuth state: unsupported version {0}")]
    UnsupportedVersion(i32),
    #[error("decode MCP OAuth state: {0}")]
    Decode(String),
    #[error(
        "MCP OAuth authorization was invalidated while waiting for the browser; authorize again"
    )]
    Invalidated,
}

/// The path of the state file, empty when there is no state directory.
pub fn oauth_state_path(state_dir: &str) -> PathBuf {
    if state_dir.trim().is_empty() {
        return PathBuf::new();
    }
    Path::new(state_dir).join(OAUTH_STATE_FILE)
}

/// The path of the generation counter.
pub fn oauth_generation_path(state_dir: &str) -> PathBuf {
    if state_dir.trim().is_empty() {
        return PathBuf::new();
    }
    Path::new(state_dir).join(OAUTH_GENERATION_FILE)
}

/// Reads the stored state. A missing file is an empty state, not an error.
pub fn load_oauth_state(state_dir: &str) -> Result<OAuthState, OAuthStateError> {
    let path = oauth_state_path(state_dir);
    if path.as_os_str().is_empty() {
        return Ok(OAuthState::default());
    }
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(OAuthState::default()),
        Err(err) => return Err(OAuthStateError::Io(err.to_string())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(OAuthStateError::NotRegular);
    }
    if metadata.len() > MAX_OAUTH_BODY {
        return Err(OAuthStateError::TooLarge);
    }
    let raw = fs::read(&path).map_err(|err| OAuthStateError::Io(err.to_string()))?;
    let state: OAuthState =
        serde_json::from_slice(&raw).map_err(|err| OAuthStateError::Decode(err.to_string()))?;
    if state.version != OAUTH_STATE_VERSION {
        return Err(OAuthStateError::UnsupportedVersion(state.version));
    }
    Ok(state)
}

/// Writes the state, refusing to overwrite a symlink or a non-regular file.
pub fn save_oauth_state(state_dir: &str, state: &OAuthState) -> Result<(), OAuthStateError> {
    let path = oauth_state_path(state_dir);
    if path.as_os_str().is_empty() {
        return Err(OAuthStateError::NoStateDir);
    }
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && (metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err(OAuthStateError::NotRegular);
    }
    let mut state = state.clone();
    state.version = OAUTH_STATE_VERSION;
    let mut body = serde_json::to_string_pretty(&state)
        .map_err(|err| OAuthStateError::Decode(err.to_string()))?;
    body.push('\n');
    atomic_write_file_strict(&path, body.as_bytes(), 0o600)
        .map_err(|err| OAuthStateError::Io(err.to_string()))
}

/// Reads the generation counter. A missing file is an empty generation.
pub fn load_oauth_generation(state_dir: &str) -> Result<String, OAuthStateError> {
    let path = oauth_generation_path(state_dir);
    if path.as_os_str().is_empty() {
        return Ok(String::new());
    }
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(err) => return Err(OAuthStateError::Io(err.to_string())),
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(OAuthStateError::NotRegular);
    }
    if metadata.len() > 256 {
        return Err(OAuthStateError::TooLarge);
    }
    let raw = fs::read(&path).map_err(|err| OAuthStateError::Io(err.to_string()))?;
    let generation = String::from_utf8_lossy(&raw).trim().to_owned();
    if generation.is_empty() {
        return Err(OAuthStateError::Decode("empty generation".to_owned()));
    }
    Ok(generation)
}

/// Writes the generation counter.
pub fn save_oauth_generation(state_dir: &str, generation: &str) -> Result<(), OAuthStateError> {
    let path = oauth_generation_path(state_dir);
    if path.as_os_str().is_empty() {
        return Err(OAuthStateError::NoStateDir);
    }
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && (metadata.file_type().is_symlink() || !metadata.is_file())
    {
        return Err(OAuthStateError::NotRegular);
    }
    let generation = generation.trim();
    if generation.is_empty() {
        return Err(OAuthStateError::Decode("generation is empty".to_owned()));
    }
    atomic_write_file_strict(&path, format!("{generation}\n").as_bytes(), 0o600)
        .map_err(|err| OAuthStateError::Io(err.to_string()))
}

/// Writes the state only when the generation has not moved. A moved
/// generation means another actor invalidated this authorization.
pub fn save_oauth_state_if_generation_unchanged(
    state_dir: &str,
    generation: &str,
    state: &OAuthState,
) -> Result<(), OAuthStateError> {
    let current = load_oauth_generation(state_dir)?;
    if current != generation {
        return Err(OAuthStateError::Invalidated);
    }
    save_oauth_state(state_dir, state)
}

/// Whether the stored access token may still be used.
pub fn oauth_access_token_usable(state: &OAuthState, now: DateTime<Utc>) -> bool {
    if state.access_token.trim().is_empty() {
        return false;
    }
    match state.expiry {
        None => true,
        Some(expiry) => {
            let margin = chrono::Duration::seconds(OAUTH_EXPIRY_MARGIN_SECONDS);
            now + margin < expiry
        }
    }
}

/// Whether the client's own clock says the token is about to expire.
pub fn oauth_token_is_stale(state: &OAuthState, now: DateTime<Utc>) -> bool {
    if state.refresh_token.trim().is_empty() {
        return false;
    }
    match state.expiry {
        None => false,
        Some(expiry) => {
            let margin = chrono::Duration::seconds(OAUTH_EXPIRY_MARGIN_SECONDS);
            now + margin > expiry
        }
    }
}

/// Whether the stored credential can be refreshed at all.
pub fn can_refresh(state: &OAuthState) -> bool {
    !state.refresh_token.trim().is_empty() && !state.token_endpoint.trim().is_empty()
}

/// Reports that the credential on disk may be used instead of asking the
/// endpoint for another.
///
/// A server's refusal outranks this machine's opinion of freshness: the
/// credential that was refused must not be handed out again.
pub fn latest_supersedes(latest: &OAuthState, rejected: Option<&str>, now: DateTime<Utc>) -> bool {
    if !oauth_access_token_usable(latest, now) {
        return false;
    }
    match rejected {
        None => true,
        Some(rejected) => latest.access_token != rejected,
    }
}

/// Whether two states are the same credential, field for field.
pub fn same_oauth_refresh_state(left: &OAuthState, right: &OAuthState) -> bool {
    left.version == right.version
        && left.resource == right.resource
        && left.issuer == right.issuer
        && left.authorization_endpoint == right.authorization_endpoint
        && left.token_endpoint == right.token_endpoint
        && left.registration_endpoint == right.registration_endpoint
        && left.client_id == right.client_id
        && left.client_secret == right.client_secret
        && left.token_endpoint_auth_method == right.token_endpoint_auth_method
        && left.scope == right.scope
        && left.access_token == right.access_token
        && left.refresh_token == right.refresh_token
        && left.token_type == right.token_type
        && left.expiry == right.expiry
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[test]
    fn a_missing_state_is_an_empty_state() {
        let dir = state_dir();
        let state = load_oauth_state(dir.path().to_str().unwrap()).expect("state");
        assert_eq!(state, OAuthState::default());
    }

    #[test]
    fn the_state_round_trips_through_the_file() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        let state = OAuthState {
            version: 1,
            resource: "https://mcp.example.test".to_owned(),
            client_id: "cid".to_owned(),
            access_token: "token".to_owned(),
            ..OAuthState::default()
        };
        save_oauth_state(path, &state).expect("save");
        let loaded = load_oauth_state(path).expect("load");
        assert_eq!(loaded.resource, "https://mcp.example.test");
        assert_eq!(loaded.client_id, "cid");
        assert_eq!(loaded.access_token, "token");
    }

    #[test]
    fn debug_output_redacts_tokens_and_client_secret() {
        let state = OAuthState {
            version: 1,
            resource: "https://mcp.example.test".to_owned(),
            client_id: "cid".to_owned(),
            client_secret: "supersecret-client-secret".to_owned(),
            access_token: "access-token-abc-123".to_owned(),
            refresh_token: "refresh-token-xyz-789".to_owned(),
            ..OAuthState::default()
        };
        let debug = format!("{state:?}");
        assert!(!debug.contains("supersecret-client-secret"));
        assert!(!debug.contains("access-token-abc-123"));
        assert!(!debug.contains("refresh-token-xyz-789"));
        assert!(debug.contains("cid"), "non-secret identity still renders");
    }

    #[test]
    fn an_oversized_state_is_refused() {
        let dir = state_dir();
        let path = dir.path().join(OAUTH_STATE_FILE);
        fs::write(&path, vec![b'a'; (MAX_OAUTH_BODY + 1) as usize]).expect("write");
        assert_eq!(
            load_oauth_state(dir.path().to_str().unwrap()),
            Err(OAuthStateError::TooLarge)
        );
    }

    #[test]
    fn another_version_is_refused() {
        let dir = state_dir();
        let path = dir.path().join(OAUTH_STATE_FILE);
        fs::write(&path, br#"{"version":7}"#).expect("write");
        assert_eq!(
            load_oauth_state(dir.path().to_str().unwrap()),
            Err(OAuthStateError::UnsupportedVersion(7))
        );
    }

    #[test]
    fn the_generation_round_trips_and_an_empty_one_is_refused() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        save_oauth_generation(path, "gen-1").expect("save");
        assert_eq!(load_oauth_generation(path).expect("load"), "gen-1");
        assert_eq!(
            save_oauth_generation(path, "  "),
            Err(OAuthStateError::Decode("generation is empty".to_owned()))
        );
    }

    #[test]
    fn a_moved_generation_refuses_the_state_write() {
        let dir = state_dir();
        let path = dir.path().to_str().unwrap();
        save_oauth_generation(path, "gen-1").expect("save");
        let state = OAuthState {
            version: 1,
            ..OAuthState::default()
        };
        assert_eq!(
            save_oauth_state_if_generation_unchanged(path, "gen-2", &state),
            Err(OAuthStateError::Invalidated)
        );
        assert!(save_oauth_state_if_generation_unchanged(path, "gen-1", &state).is_ok());
    }

    #[test]
    fn a_token_is_unusable_when_it_expired_or_is_about_to() {
        let now = Utc::now();
        let expired = OAuthState {
            access_token: "token".to_owned(),
            expiry: Some(now - chrono::Duration::seconds(1)),
            ..OAuthState::default()
        };
        assert!(!oauth_access_token_usable(&expired, now));
        let fresh = OAuthState {
            access_token: "token".to_owned(),
            expiry: Some(now + chrono::Duration::seconds(600)),
            ..OAuthState::default()
        };
        assert!(oauth_access_token_usable(&fresh, now));
        let no_expiry = OAuthState {
            access_token: "token".to_owned(),
            ..OAuthState::default()
        };
        assert!(oauth_access_token_usable(&no_expiry, now));
        let empty = OAuthState::default();
        assert!(!oauth_access_token_usable(&empty, now));
    }

    #[test]
    fn a_refreshable_state_needs_both_a_refresh_token_and_a_token_endpoint() {
        let state = OAuthState {
            refresh_token: "r".to_owned(),
            token_endpoint: "https://auth.example.test/token".to_owned(),
            ..OAuthState::default()
        };
        assert!(can_refresh(&state));
        assert!(!can_refresh(&OAuthState {
            refresh_token: String::new(),
            ..state.clone()
        }));
    }

    #[test]
    fn a_refused_credential_is_never_offered_again() {
        let now = Utc::now();
        let state = OAuthState {
            access_token: "token".to_owned(),
            expiry: Some(now + chrono::Duration::seconds(600)),
            ..OAuthState::default()
        };
        assert!(latest_supersedes(&state, None, now));
        assert!(!latest_supersedes(&state, Some("token"), now));
        assert!(latest_supersedes(&state, Some("other"), now));
    }
}
