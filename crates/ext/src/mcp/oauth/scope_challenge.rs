//! OAuth scope challenge and step-up (MCP-026).
//!
//! Oracle: `internal/ext/plugin/scope_challenge.go`. A 403 whose Bearer
//! error is `insufficient_scope` names the scope the operation needs. That
//! header is the server's text: shown and passed on, never used to decide.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use reasonix_core::fileutil::atomic_write_file_strict;
use serde::{Deserialize, Serialize};

use super::helpers::authorization_host;
use super::state::{OAuthState, load_oauth_state};

/// The challenge file's name inside the server's state directory.
pub const SCOPE_CHALLENGE_FILE: &str = "mcp-oauth-scope-challenge.json";

/// How many scopes one challenge may name.
pub const MAX_CHALLENGE_SCOPES: usize = 32;

/// The longest scope token the header may carry.
pub const MAX_SCOPE_LENGTH: usize = 128;

/// How many times one operation may ask for more access.
pub const MAX_SCOPE_UPGRADES: usize = 2;

/// How long a count of upgrades for an operation lasts.
pub const SCOPE_UPGRADE_MEMORY_HOURS: i64 = 24;

/// The identity of a refusal because the granted access does not cover the
/// operation.
pub const CODE_INSUFFICIENT_SCOPE: &str = "mcp.insufficient_scope";

/// The identity of the same refusal after extending the access did not help.
pub const CODE_SCOPE_UPGRADE_EXHAUSTED: &str = "mcp.scope_upgrade_exhausted";

/// A pending request for more access, kept beside the server's own OAuth
/// state so any frontend, and the next process, finds the same one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeChallenge {
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(
        default,
        serialize_with = "super::state::serialize_timestamp",
        deserialize_with = "super::state::deserialize_timestamp"
    )]
    pub at: Option<DateTime<Utc>>,
    /// How many times this operation's challenge was answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrades: Option<std::collections::BTreeMap<String, i64>>,
}

/// The path of the challenge file.
pub fn scope_challenge_path(state_dir: &str) -> PathBuf {
    if state_dir.trim().is_empty() {
        return PathBuf::new();
    }
    Path::new(state_dir).join(SCOPE_CHALLENGE_FILE)
}

/// Reads the scope-token list of an RFC 6749 scope value.
///
/// A token that is not one, an over-long one and a repeat are dropped, and
/// the list is capped, because the header is a third party's.
pub fn scope_tokens(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in raw.split_whitespace() {
        if token.chars().count() > MAX_SCOPE_LENGTH {
            continue;
        }
        if out.iter().any(|seen| seen == token) {
            continue;
        }
        let valid = token.chars().all(|ch| {
            let code = ch as u32;
            (0x21..=0x7e).contains(&code) && ch != '"' && ch != '\\'
        });
        if !valid {
            continue;
        }
        out.push(token.to_owned());
        if out.len() == MAX_CHALLENGE_SCOPES {
            break;
        }
    }
    out
}

/// The access to ask for when stepping up: what was granted, then what is
/// newly asked for.
///
/// Dropping a granted scope would make the upgrade a downgrade for everything
/// else the server was already used for.
pub fn merge_scopes(granted: &str, asked: &[Vec<String>]) -> String {
    let mut out = scope_tokens(granted);
    for list in asked {
        for scope in list {
            if !out.iter().any(|seen| seen == scope) {
                out.push(scope.clone());
            }
        }
    }
    out.join(" ")
}

/// Whether every scope a challenge names was already part of the grant.
pub fn all_granted(granted: &str, scopes: &[String]) -> bool {
    if scopes.is_empty() {
        return false;
    }
    let have = scope_tokens(granted);
    scopes
        .iter()
        .all(|scope| have.iter().any(|seen| seen == scope))
}

/// Reads the pending challenge.
pub fn load_scope_challenge(state_dir: &str) -> Option<ScopeChallenge> {
    let path = scope_challenge_path(state_dir);
    if path.as_os_str().is_empty() {
        return None;
    }
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return None;
    }
    if metadata.len() > super::flow::MAX_OAUTH_BODY as u64 {
        return None;
    }
    let raw = fs::read(&path).ok()?;
    let challenge: ScopeChallenge = serde_json::from_slice(&raw).ok()?;
    if challenge.scopes.len() > MAX_CHALLENGE_SCOPES {
        return None;
    }
    Some(challenge)
}

/// Writes the pending challenge.
pub fn save_scope_challenge(state_dir: &str, challenge: &ScopeChallenge) -> Result<(), String> {
    let path = scope_challenge_path(state_dir);
    if path.as_os_str().is_empty() {
        return Err("private state directory is unavailable".to_owned());
    }
    let body = serde_json::to_string(challenge).map_err(|err| err.to_string())?;
    let mut body = body.into_bytes();
    body.push(b'\n');
    atomic_write_file_strict(&path, &body, 0o600).map_err(|err| err.to_string())
}

/// The scopes a server asked for that the user has not been asked to grant.
pub fn pending_scope_upgrade(state_dir: &str) -> Vec<String> {
    load_scope_challenge(state_dir)
        .map(|challenge| challenge.scopes)
        .unwrap_or_default()
}

/// Forgets the pending request once the upgrade is granted.
///
/// The per-operation counts stay, so a server that keeps asking is still
/// stopped.
pub fn clear_scope_upgrade(state_dir: &str) {
    if let Some(mut challenge) = load_scope_challenge(state_dir) {
        challenge.scopes.clear();
        let _ = save_scope_challenge(state_dir, &challenge);
    }
}

/// Notes a challenge and decides whether the operation has used up its
/// upgrades.
///
/// An operation whose challenge names only scopes already granted, or that has
/// asked twice, will not be helped by asking again.
pub fn record_insufficient_scope(
    state_dir: &str,
    resource: &str,
    operation: &str,
    scopes: &[String],
    now: DateTime<Utc>,
) -> bool {
    let state = load_oauth_state(state_dir).unwrap_or_default();
    let mut challenge = load_scope_challenge(state_dir).unwrap_or_default();
    if let Some(at) = challenge.at
        && now - at > chrono::Duration::hours(SCOPE_UPGRADE_MEMORY_HOURS)
    {
        challenge.upgrades = None;
    }
    let mut upgrades = challenge.upgrades.clone().unwrap_or_default();
    let asked = upgrades.get(operation).copied().unwrap_or(0);
    let exhausted = all_granted(&state.scope, scopes) || asked >= MAX_SCOPE_UPGRADES as i64;
    if !exhausted {
        upgrades.insert(operation.to_owned(), asked + 1);
    }
    challenge.upgrades = Some(upgrades);
    challenge.resource = resource.to_owned();
    challenge.scopes = scopes.to_vec();
    challenge.at = Some(now);
    let _ = save_scope_challenge(state_dir, &challenge);
    exhausted
}

/// The scope an authorization request asks for.
///
/// For a step-up the granted scope is merged with what the server asked for,
/// so the grant never shrinks.
pub fn authorization_scope(
    challenged_scope: &str,
    resource_scopes_supported: &[String],
    granted_scope: &str,
    pending_upgrade: &[String],
    scope_upgrade: bool,
) -> Result<String, String> {
    let scope = if challenged_scope.trim().is_empty() {
        resource_scopes_supported.join(" ")
    } else {
        challenged_scope.trim().to_owned()
    };
    if !scope_upgrade {
        return Ok(scope);
    }
    if pending_upgrade.is_empty() {
        return Err("no MCP server asked for more access".to_owned());
    }
    Ok(merge_scopes(granted_scope, &[pending_upgrade.to_vec()]))
}

/// The refusal a model reads when the granted access does not cover the
/// operation.
pub fn insufficient_scope_refusal(server: &str, exhausted: bool) -> (String, String) {
    if exhausted {
        return (
            CODE_SCOPE_UPGRADE_EXHAUSTED.to_owned(),
            format!(
                "MCP server {server:?} still refuses this call after the user extended its access. Do not retry it; tell the user what you were trying to do."
            ),
        );
    }
    (
        CODE_INSUFFICIENT_SCOPE.to_owned(),
        format!(
            "MCP server {server:?} refused this call: the access the user granted it does not cover this operation. Only the user can authorize more, and they have been told. Say what you were trying to do and wait; do not retry until they say it is done."
        ),
    )
}

/// The host the operator is told to sign in at again.
pub fn scope_upgrade_notice_host(resource: &str) -> String {
    authorization_host(resource)
}

/// The granted scope of the stored credential, when it belongs to this
/// resource.
pub fn granted_scope_for(state: &OAuthState, resource: &str) -> String {
    if state.resource.is_empty() || !super::url::same_canonical_resource(&state.resource, resource)
    {
        return String::new();
    }
    state.scope.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_tokens_drop_repeats_over_long_and_invalid_ones() {
        let raw = "mcp:connect files:read mcp:connect \"bad\\ token\" ";
        assert_eq!(scope_tokens(raw), vec!["mcp:connect", "files:read"]);
        let long = "x".repeat(MAX_SCOPE_LENGTH + 1);
        assert!(scope_tokens(&long).is_empty());
    }

    #[test]
    fn the_scope_list_is_capped() {
        let raw: Vec<String> = (0..MAX_CHALLENGE_SCOPES + 10)
            .map(|i| format!("s{i}"))
            .collect();
        assert_eq!(scope_tokens(&raw.join(" ")).len(), MAX_CHALLENGE_SCOPES);
    }

    #[test]
    fn a_step_up_keeps_the_granted_scopes_first() {
        let merged = merge_scopes("a b", &[vec!["b".to_owned(), "c".to_owned()]]);
        assert_eq!(merged, "a b c");
    }

    #[test]
    fn a_challenge_naming_only_granted_scopes_is_exhausted() {
        assert!(all_granted("a b", &["a".to_owned()]));
        assert!(!all_granted("a", &["a".to_owned(), "b".to_owned()]));
        assert!(!all_granted("a", &[]));
    }

    #[test]
    fn an_operation_may_ask_for_more_access_only_twice() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state_dir = dir.path().to_str().unwrap();
        let now = Utc::now();
        let scopes = vec!["files:read".to_owned()];
        assert!(!record_insufficient_scope(
            state_dir,
            "https://m",
            "op",
            &scopes,
            now
        ));
        assert!(!record_insufficient_scope(
            state_dir,
            "https://m",
            "op",
            &scopes,
            now
        ));
        assert!(record_insufficient_scope(
            state_dir,
            "https://m",
            "op",
            &scopes,
            now
        ));
    }

    #[test]
    fn the_pending_request_is_forgotten_but_the_counts_stay() {
        let dir = tempfile::tempdir().expect("temp dir");
        let state_dir = dir.path().to_str().unwrap();
        let now = Utc::now();
        record_insufficient_scope(
            state_dir,
            "https://m",
            "op",
            &["files:read".to_owned()],
            now,
        );
        assert_eq!(
            pending_scope_upgrade(state_dir),
            vec!["files:read".to_owned()]
        );
        clear_scope_upgrade(state_dir);
        assert!(pending_scope_upgrade(state_dir).is_empty());
        let challenge = load_scope_challenge(state_dir).expect("challenge");
        assert_eq!(challenge.upgrades.expect("counts").get("op"), Some(&1));
    }

    #[test]
    fn a_step_up_without_a_pending_request_is_refused() {
        assert_eq!(
            authorization_scope("", &[], "a", &[], true),
            Err("no MCP server asked for more access".to_owned())
        );
        assert_eq!(
            authorization_scope("", &["s".to_owned()], "a", &[], false),
            Ok("s".to_owned())
        );
    }

    #[test]
    fn the_refusal_carries_the_code_the_model_must_cite() {
        let (code, message) = insufficient_scope_refusal("m", false);
        assert_eq!(code, CODE_INSUFFICIENT_SCOPE);
        assert!(message.contains("do not retry until they say it is done"));
        let (code, message) = insufficient_scope_refusal("m", true);
        assert_eq!(code, CODE_SCOPE_UPGRADE_EXHAUSTED);
        assert!(message.contains("still refuses"));
    }
}
