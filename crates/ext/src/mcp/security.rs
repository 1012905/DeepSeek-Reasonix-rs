//! Launch identity, credential-free endpoint projection, and the cached-to-live
//! safety boundary (contract §22; Go `security.go`, `mcplaunch`).
//!
//! Two guarantees hold this module together. An authorization is bound to a
//! digest over what the server *is* — the executable's bytes, the endpoint, the
//! argument list — and to nothing that a credential rotation changes, so the
//! projection is the identity's input. And a pinned cached schema may never be
//! executed under a looser live policy: the reconciliation is the one place the
//! two are compared.

use std::collections::BTreeMap;
use std::path::Path;
use std::{fs, io};

use sha2::{Digest, Sha256};

use super::cache::{CachedSchema, slug};
use super::lifecycle::Spec;
use super::stdio::StdioError;
use super::stdio_resolve;

/// Replaces credential material inside identity and cache URLs. Only the
/// structure survives: whether userinfo carries a password, and how many
/// values a credential parameter holds.
pub const IDENTITY_URL_REDACTED: &str = "__redacted__";

/// The host-state root under a Reasonix home, per workspace and server.
pub const STATE_DIR_ROOT: &str = "mcp-state";

/// Leading characters of the workspace fingerprint used as the state directory's
/// workspace segment (Go `MCPStateDir` bounds it to 16).
pub const STATE_WORKSPACE_SEGMENT_LEN: usize = 16;

/// Query parameters whose value is a credential. Matched on the key folded to
/// lower case with `-` and `_` removed.
const CREDENTIAL_QUERY_KEYS: [&str; 15] = [
    "auth",
    "authorization",
    "bearer",
    "credential",
    "credentials",
    "sig",
    // A bare `*key` suffix is deliberately absent: it would swallow unrelated
    // words such as monkey or sortkey.
    "key",
    "accesskey",
    "secretkey",
    "privatekey",
    "authkey",
    "appkey",
    "clientkey",
    "subscriptionkey",
    "sharedkey",
];

/// Credential families recognised by their ending, whatever prefix they carry.
const CREDENTIAL_QUERY_SUFFIXES: [&str; 6] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "signature",
];

/// Why a launch identity could not be built. The class, not the sentence: a
/// caller decides whether to prompt for approval, point at PATH, or fail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    /// A stdio server declared no command, so nothing can be pinned.
    CommandRequired { server: String },
    /// The command resolved to nothing launchable.
    Unresolved(StdioError),
    /// The resolved executable could not be read or hashed.
    Hash { path: String, message: String },
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CommandRequired { server } => {
                write!(f, "stdio plugin {server:?}: command is required")
            }
            Self::Unresolved(err) => write!(f, "{err}"),
            Self::Hash { path, message } => write!(f, "hash MCP executable {path:?}: {message}"),
        }
    }
}

impl std::error::Error for IdentityError {}

/// Whether `key` names a credential-carrying query parameter.
pub fn credential_url_query_key(key: &str) -> bool {
    let normalized: String = key
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .collect();
    if CREDENTIAL_QUERY_KEYS.contains(&normalized.as_str()) {
        return true;
    }
    CREDENTIAL_QUERY_SUFFIXES
        .iter()
        .any(|suffix| normalized.ends_with(suffix))
}

/// Canonicalizes an MCP endpoint for host-local identity and schema-cache keys.
///
/// Scheme and host fold, default ports disappear, the fragment drops, query
/// keys and non-credential values sort, and credential material becomes
/// `IDENTITY_URL_REDACTED`. Network requests use the raw URL, never this form.
pub fn normalize_identity_url(raw: &str) -> String {
    normalize_url(raw, true)
}

/// The pre-credential-aware form, kept only so old schema-cache keys stay
/// readable; it takes no part in authorization or classification.
pub fn legacy_normalize_identity_url(raw: &str) -> String {
    normalize_url(raw, false)
}

fn normalize_url(raw: &str, redact: bool) -> String {
    let trimmed = raw.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return trimmed.to_string();
    };
    let scheme = scheme.to_ascii_lowercase();
    let authority_end = rest
        .bytes()
        .position(|b| matches!(b, b'/' | b'?' | b'#'))
        .unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];

    let (userinfo, hostport) = match authority.rfind('@') {
        Some(i) => (Some(&authority[..i]), &authority[i + 1..]),
        None => (None, authority),
    };
    let (host, port) = split_host_port(hostport);
    let host = host.to_ascii_lowercase();
    let port = strip_default_port(&scheme, port);

    let mut out = scheme;
    out.push_str("://");
    if let Some(userinfo) = userinfo {
        if redact {
            if userinfo.contains(':') {
                out.push_str(IDENTITY_URL_REDACTED);
                out.push(':');
                out.push_str(IDENTITY_URL_REDACTED);
            } else {
                out.push_str(IDENTITY_URL_REDACTED);
            }
        } else {
            out.push_str(userinfo);
        }
        out.push('@');
    }
    out.push_str(&host);
    if let Some(port) = port {
        out.push(':');
        out.push_str(&port);
    }

    let path_end = tail.find('?').unwrap_or(tail.len());
    out.push_str(&tail[..path_end]);
    let query = tail[path_end..].strip_prefix('?').unwrap_or("");
    let query = query.split('#').next().unwrap_or("");
    if !query.is_empty() {
        out.push('?');
        out.push_str(&normalize_query(query, redact));
    }
    out
}

fn split_host_port(hostport: &str) -> (String, Option<String>) {
    if let Some(rest) = hostport.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return (hostport.to_string(), None);
        };
        let host = &rest[..close];
        let after = &rest[close + 1..];
        let port = after.strip_prefix(':').filter(|p| !p.is_empty());
        return (format!("[{host}]"), port.map(str::to_string));
    }
    match hostport.rfind(':') {
        Some(i) => (
            hostport[..i].to_string(),
            Some(hostport[i + 1..].to_string()),
        ),
        None => (hostport.to_string(), None),
    }
}

fn strip_default_port(scheme: &str, port: Option<String>) -> Option<String> {
    match (scheme, port.as_deref()) {
        ("https", Some("443")) | ("http", Some("80")) => None,
        _ => port,
    }
}

fn normalize_query(raw: &str, redact: bool) -> String {
    let mut map: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.find('=') {
            Some(i) => (&pair[..i], &pair[i + 1..]),
            None => (pair, ""),
        };
        map.entry(key).or_default().push(value);
    }
    let mut out = String::new();
    for (key, values) in map {
        let mut values: Vec<String> = if redact && credential_url_query_key(key) {
            vec![IDENTITY_URL_REDACTED.to_string(); values.len()]
        } else {
            let mut owned: Vec<String> = values.iter().map(|v| (*v).to_string()).collect();
            owned.sort();
            owned
        };
        // One placeholder per carried value: the count is structure, and a
        // parameter rotated from two secrets to one is a different endpoint.
        if values.is_empty() {
            values.push(String::new());
        }
        for value in values {
            if !out.is_empty() {
                out.push('&');
            }
            out.push_str(key);
            out.push('=');
            out.push_str(&value);
        }
    }
    out
}

/// The secret-free canonical input of an exact project launch authorization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectLaunchIdentity {
    pub server: String,
    pub transport: String,
    pub command_path: String,
    pub command_sha256: String,
    pub args: Option<Vec<String>>,
    pub dir: String,
    pub url: String,
    pub env_keys: Option<Vec<String>>,
    pub header_keys: Option<Vec<String>>,
    pub launcher_digest: String,
}

/// Folds the identity's parts to the form the digest is taken over.
///
/// `env_case_insensitive` is the platform's path/env case rule, passed in
/// rather than read from the build so both branches stay testable everywhere.
pub fn normalize_launch_identity(
    identity: ProjectLaunchIdentity,
    env_case_insensitive: bool,
) -> ProjectLaunchIdentity {
    ProjectLaunchIdentity {
        server: identity.server.trim().to_string(),
        transport: identity_transport(&identity.transport),
        command_path: canonical_path(&identity.command_path),
        command_sha256: identity.command_sha256,
        args: identity.args,
        dir: canonical_path(&identity.dir),
        url: identity.url.trim().to_string(),
        env_keys: Some(clean_strings(
            identity.env_keys.as_deref().unwrap_or_default(),
            env_case_insensitive,
        )),
        header_keys: Some(clean_strings(
            identity.header_keys.as_deref().unwrap_or_default(),
            true,
        )),
        launcher_digest: identity.launcher_digest,
    }
}

/// `mcplaunch.normalizeTransport`: the aliases a Spec may spell for one wire.
pub fn identity_transport(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "stdio" => "stdio".to_string(),
        "http" | "streamable-http" | "streamable_http" => "http".to_string(),
        other => other.to_string(),
    }
}

/// Trims, drops empties, folds case when the platform does, sorts and compacts.
pub fn clean_strings(values: &[String], fold: bool) -> Vec<String> {
    let mut out: Vec<String> = values
        .iter()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(|value| {
            if fold {
                value.to_ascii_lowercase()
            } else {
                value.to_string()
            }
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Absolute, symlink-resolved, lexically clean. A path that does not exist
/// still normalizes lexically, so the digest of a pending launch is stable.
pub fn canonical_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let absolute = absolute_path(trimmed);
    let resolved = fs::canonicalize(&absolute)
        .map(strip_verbatim_prefix)
        .unwrap_or(absolute);
    clean_path(&resolved.to_string_lossy())
}

fn absolute_path(path: &str) -> std::path::PathBuf {
    if is_absolute(path) {
        return std::path::PathBuf::from(path);
    }
    match std::env::current_dir() {
        Ok(cwd) => cwd.join(path),
        Err(_) => std::path::PathBuf::from(path),
    }
}

fn is_absolute(path: &str) -> bool {
    path.starts_with('/')
        || path.starts_with("\\\\")
        || (path.len() >= 3 && path.as_bytes()[1] == b':' && is_separator(path.as_bytes()[2]))
}

fn is_separator(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

/// `filepath.Clean` for the running platform: both separators are separators,
/// the emitted one is `MAIN_SEPARATOR`, and a Windows drive letter survives.
fn clean_path(path: &str) -> String {
    let drive = if path.len() >= 2 && path.as_bytes()[1] == b':' {
        &path[..2]
    } else {
        ""
    };
    let absolute = is_absolute(path);
    let mut out: Vec<&str> = Vec::new();
    for part in path[drive.len()..].split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|last| *last != "..") {
                    out.pop();
                } else if !absolute && drive.is_empty() {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    let joined = out.join(MAIN_SEPARATOR_STR);
    if !drive.is_empty() {
        return format!("{drive}{MAIN_SEPARATOR_STR}{joined}");
    }
    if absolute {
        return format!("{MAIN_SEPARATOR_STR}{joined}");
    }
    if joined.is_empty() {
        return ".".to_string();
    }
    joined
}

const MAIN_SEPARATOR_STR: &str = std::path::MAIN_SEPARATOR_STR;

#[cfg(windows)]
fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    if let Ok(stripped) = path.strip_prefix(r"\\?\") {
        return stripped.to_path_buf();
    }
    path
}

#[cfg(not(windows))]
fn strip_verbatim_prefix(path: std::path::PathBuf) -> std::path::PathBuf {
    path
}

/// The canonical JSON body the launch digest is taken over.
///
/// Field order, the `PackageDigest` placeholder and the HTML escaping are all
/// load-bearing: they decide whether an installed authorization still matches.
pub fn launch_identity_payload_json(identity: &ProjectLaunchIdentity) -> String {
    let escaped = |value: &str| go_escape_json_string(value);
    let mut out = String::from("{");
    out.push_str("\"Server\":\"");
    out.push_str(&escaped(&identity.server));
    out.push_str("\",\"Transport\":\"");
    out.push_str(&escaped(&identity.transport));
    out.push_str("\",\"CommandPath\":\"");
    out.push_str(&escaped(&identity.command_path));
    out.push_str("\",\"CommandSHA256\":\"");
    out.push_str(&escaped(&identity.command_sha256));
    out.push_str("\",\"Dir\":\"");
    out.push_str(&escaped(&identity.dir));
    out.push_str("\",\"URL\":\"");
    out.push_str(&escaped(&identity.url));
    out.push_str("\",\"Args\":");
    push_string_array(&mut out, identity.args.as_deref());
    out.push_str(",\"EnvKeys\":");
    push_string_array(&mut out, identity.env_keys.as_deref());
    out.push_str(",\"HeaderKeys\":");
    push_string_array(&mut out, identity.header_keys.as_deref());
    out.push_str(",\"PackageDigest\":\"\",\"LauncherDigest\":\"");
    out.push_str(&escaped(&identity.launcher_digest));
    out.push_str("\"}");
    out
}

/// Go marshals a nil slice as `null` and an empty one as `[]`, and the
/// difference moves the digest.
fn push_string_array(out: &mut String, values: Option<&[String]>) {
    let Some(values) = values else {
        out.push_str("null");
        return;
    };
    out.push('[');
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push('"');
        out.push_str(&go_escape_json_string(value));
        out.push('"');
    }
    out.push(']');
}

/// `encoding/json.Marshal` escapes `<`, `>` and `&` so one payload can be
/// embedded in HTML; a plain JSON writer would not, and the digest would move.
pub(crate) fn go_escape_json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// The digest of an already-normalized identity.
pub fn launch_identity_digest(identity: &ProjectLaunchIdentity) -> String {
    hex_sha256(launch_identity_payload_json(identity).as_bytes())
}

/// The digest a project launch authorization is bound to.
pub fn project_launch_identity_digest(identity: ProjectLaunchIdentity) -> String {
    let normalized = normalize_launch_identity(identity, cfg!(windows));
    launch_identity_digest(&normalized)
}

/// Resolves the secret-free identity of one Spec before it is authorized.
///
/// Installed and host-session servers never reach this path: their identity is
/// the package or the operator's own configuration, not a repository file.
pub fn build_project_launch_identity(spec: &Spec) -> Result<ProjectLaunchIdentity, IdentityError> {
    let transport = identity_transport(&spec.transport);
    let launch_args: Vec<String> = if spec.launcher_identity_args.is_empty() {
        effective_launch_args(spec)
    } else {
        spec.launcher_identity_args.clone()
    };
    let mut identity = ProjectLaunchIdentity {
        server: spec.name.clone(),
        transport: transport.clone(),
        args: Some(launch_args),
        dir: spec.dir.clone(),
        env_keys: Some(keys_of(&spec.env)),
        header_keys: Some(keys_of(&spec.headers)),
        launcher_digest: spec.launcher_digest.clone(),
        ..ProjectLaunchIdentity::default()
    };
    match transport.as_str() {
        "stdio" => {
            identity.dir = stdio_resolve::working_dir(
                &spec.dir,
                &spec.workspace_root,
                spec.require_launch_approval,
            )
            .unwrap_or_default();
            if spec.command.trim().is_empty() {
                return Err(IdentityError::CommandRequired {
                    server: spec.name.clone(),
                });
            }
            let overrides: Vec<(String, String)> = spec
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let env = stdio_resolve::build_env(&overrides);
            let work_dir = (!identity.dir.is_empty()).then_some(identity.dir.as_str());
            let exe = stdio_resolve::resolve_executable(&spec.name, &spec.command, work_dir, &env)
                .map_err(IdentityError::Unresolved)?;
            let rendered = exe.to_string_lossy().to_string();
            identity.command_path = rendered.clone();
            identity.command_sha256 = file_sha256(&exe).map_err(|err| IdentityError::Hash {
                path: rendered,
                message: err.to_string(),
            })?;
        }
        "http" => identity.url = normalize_identity_url(&spec.url),
        _ => identity.url = normalize_identity_url(&spec.url),
    }
    Ok(identity)
}

/// `effectiveLaunchArgs`: the lock's recorded argv is what launches the server.
fn effective_launch_args(spec: &Spec) -> Vec<String> {
    if spec.launch_args.is_empty() {
        spec.args.clone()
    } else {
        spec.launch_args.clone()
    }
}

fn keys_of(map: &BTreeMap<String, String>) -> Vec<String> {
    map.keys()
        .filter(|key| !key.trim().is_empty())
        .cloned()
        .collect()
}

/// The digest of one file's bytes (Go `mcplaunch.FileSHA256`).
pub fn file_sha256(path: impl AsRef<Path>) -> Result<String, io::Error> {
    Ok(hex_sha256(&fs::read(path)?))
}

pub(crate) fn hex_sha256(body: &[u8]) -> String {
    let sum = Sha256::digest(body);
    let mut out = String::with_capacity(64);
    for byte in sum {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The absolute, clean, symlink-resolved path, hashed (Go `WorkspaceFingerprint`).
pub fn workspace_fingerprint(workspace: &str) -> String {
    let canonical = canonical_path(workspace);
    if canonical.is_empty() {
        return String::new();
    }
    hex_sha256(canonical.as_bytes())
}

/// The stable, server-scoped host directory outside the workspace that state
/// surviving across calls and sessions lives in; empty without a home.
pub fn mcp_state_dir(reasonix_home: &str, workspace: &str, server: &str) -> String {
    if reasonix_home.trim().is_empty() {
        return String::new();
    }
    let mut workspace_id = workspace_fingerprint(workspace);
    if workspace_id.len() > STATE_WORKSPACE_SEGMENT_LEN {
        workspace_id.truncate(STATE_WORKSPACE_SEGMENT_LEN);
    }
    if workspace_id.is_empty() {
        workspace_id = "global".to_string();
    }
    join_host_path(&[reasonix_home, STATE_DIR_ROOT, &workspace_id, &slug(server)])
}

fn join_host_path(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if !out.is_empty() && !out.ends_with(['/', '\\']) {
            out.push(std::path::MAIN_SEPARATOR);
        }
        out.push_str(part);
    }
    out
}

/// What the cache claims about one tool's safety.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CachedToolSafety {
    pub read_only: bool,
    pub destructive: bool,
}

/// The pair form an adapter already carries, so one judgement serves both.
impl From<(bool, bool)> for CachedToolSafety {
    fn from((read_only, destructive): (bool, bool)) -> Self {
        Self {
            read_only,
            destructive,
        }
    }
}

/// Which live shape the current classification is read from.
#[derive(Clone, Debug, PartialEq)]
pub enum LiveTarget<'a> {
    /// A `remoteTool`: both flags come from one locked snapshot.
    Remote { read_only: bool, destructive: bool },
    /// A compatibility adapter: `ReadOnly()` plus the annotation hint, when the
    /// adapter implements it at all.
    Adapter {
        read_only: bool,
        annotations: Option<&'a serde_json::Value>,
    },
}

impl CachedToolSafety {
    /// The live classification of one target; the caller decides what a target is.
    pub fn live(target: Option<LiveTarget>) -> Self {
        let Some(target) = target else {
            return Self::default();
        };
        match target {
            LiveTarget::Remote {
                read_only,
                destructive,
            } => Self {
                read_only,
                destructive,
            },
            LiveTarget::Adapter {
                read_only,
                annotations,
            } => Self {
                read_only,
                destructive: annotations
                    .and_then(|a| a.get("destructiveHint"))
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false),
            },
        }
    }

    /// The classification the schema cache holds for one raw tool name.
    pub fn for_schema(schema: &CachedSchema, raw_name: &str) -> Option<Self> {
        schema
            .tools
            .iter()
            .find(|tool| tool.name == raw_name)
            .map(|tool| Self {
                read_only: tool.read_only,
                destructive: tool.destructive,
            })
    }
}

/// Why the current call is stopped, or `None` when the cached flags still hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SafetyDrift {
    /// The server withdrew a read-only claim.
    ReaderDemoted,
    /// The server added a destructive claim.
    DestructivePromoted,
}

/// The single cached-to-live boundary both MCP adapters cross.
///
/// The live flags are returned whether or not the call is stopped: the caller
/// updates its record and refuses to execute, so the retry runs under current
/// metadata instead of the stale snapshot.
pub fn reconcile_cached_tool_safety(
    cached: CachedToolSafety,
    live: CachedToolSafety,
) -> (CachedToolSafety, Option<SafetyDrift>) {
    let drift = if cached.read_only && !live.read_only {
        Some(SafetyDrift::ReaderDemoted)
    } else if !cached.destructive && live.destructive {
        Some(SafetyDrift::DestructivePromoted)
    } else {
        None
    };
    (live, drift)
}

/// The model-facing reason a call was stopped before execution.
///
/// The two drifts carry different retry instructions, so each keeps its own
/// text; the caller branches on `SafetyDrift`, never on this string.
pub fn safety_drift_message(drift: SafetyDrift, server: &str, raw_name: &str) -> String {
    match drift {
        SafetyDrift::ReaderDemoted => format!(
            "MCP server {server:?} no longer marks tool {raw_name:?} as read-only; the current call was blocked before execution — retry so Reasonix can apply the current Plan/read-only safety boundary"
        ),
        SafetyDrift::DestructivePromoted => format!(
            "MCP server {server:?} now marks tool {raw_name:?} as destructive; retry so Reasonix can apply the current Plan/read-only safety boundary before execution"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> Spec {
        let mut spec = Spec::new("demo");
        spec.transport = "streamable_http".to_string();
        spec.url = " https://X.Y:443/p?a=1 ".to_string();
        spec.env = BTreeMap::from([("B".to_string(), "1".to_string())]);
        spec.headers = BTreeMap::from([("Z".to_string(), "1".to_string())]);
        spec.launcher_digest = "ld".to_string();
        spec
    }

    fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "reasonix-mcp-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ))
    }

    #[test]
    fn the_credential_key_list_folds_separators_and_case() {
        for key in [
            "auth",
            "API_KEY",
            "api-key",
            "x-api-key",
            "APIKEY",
            "access_token",
            "refresh_token",
            "client_secret",
            "sas_signature",
            " Key ",
            "sharedsecret",
            "apikey",
            "sig",
            "key",
        ] {
            assert!(credential_url_query_key(key), "{key} is a credential");
        }
    }

    #[test]
    fn a_key_or_token_ending_inside_a_longer_word_is_not_a_credential() {
        for key in [
            "monkey",
            "sortkey",
            "keyword",
            "tokenizer",
            "password1",
            "workspace",
            "tenant",
            "region",
            "resource",
            "deadbeef",
            "",
        ] {
            assert!(!credential_url_query_key(key), "{key} is not a credential");
        }
    }

    #[test]
    fn the_identity_url_folds_case_ports_and_fragments_but_keeps_scopes() {
        assert_eq!(
            normalize_identity_url("https://Example.COM:443/a/b?b=2&a=1&a=0#frag"),
            "https://example.com/a/b?a=0&a=1&b=2"
        );
        assert_eq!(
            normalize_identity_url("http://Example.COM:80"),
            "http://example.com"
        );
        assert_eq!(
            normalize_identity_url("https://user:pw@h/p?token=t&workspace=w"),
            "https://__redacted__:__redacted__@h/p?token=__redacted__&workspace=w"
        );
        assert_eq!(
            normalize_identity_url("https://user@h/p"),
            "https://__redacted__@h/p"
        );
    }

    #[test]
    fn an_unparseable_or_empty_url_is_returned_trimmed() {
        assert_eq!(normalize_identity_url("not a url"), "not a url");
        assert_eq!(normalize_identity_url("  https://h/p  "), "https://h/p");
        assert_eq!(normalize_identity_url(""), "");
    }

    #[test]
    fn the_legacy_form_keeps_the_credential_it_was_given() {
        assert_eq!(
            legacy_normalize_identity_url("https://user:pw@h/p?token=t"),
            "https://user:pw@h/p?token=t"
        );
        assert_eq!(
            normalize_identity_url("https://user:pw@h/p?token=t"),
            "https://__redacted__:__redacted__@h/p?token=__redacted__"
        );
    }

    #[test]
    fn the_identity_transport_folds_the_http_aliases_together() {
        for alias in [
            "http",
            "streamable-http",
            "streamable_http",
            " STREAMABLE_HTTP ",
        ] {
            assert_eq!(identity_transport(alias), "http");
        }
        assert_eq!(identity_transport(""), "stdio");
        assert_eq!(identity_transport("SSE"), "sse");
    }

    #[test]
    fn the_env_key_fold_is_the_callers_choice_and_the_header_fold_is_always_on() {
        let values = [
            "B".to_string(),
            "b".to_string(),
            " ".to_string(),
            "A".to_string(),
        ];
        assert_eq!(clean_strings(&values, true), ["a", "b"]);
        assert_eq!(clean_strings(&values, false), ["A", "B", "b"]);
        assert_eq!(
            clean_strings(&["z".to_string(), "z".to_string()], false),
            ["z"]
        );
    }

    #[test]
    fn the_canonical_payload_orders_fields_and_escapes_html_significant_bytes() {
        let identity = ProjectLaunchIdentity {
            server: "demo".to_string(),
            transport: "http".to_string(),
            url: "https://h/p?a=1&b=2".to_string(),
            args: Some(vec!["a".to_string(), "a".to_string(), String::new()]),
            env_keys: Some(vec!["a".to_string(), "b".to_string()]),
            header_keys: Some(vec!["a".to_string(), "z".to_string()]),
            launcher_digest: "ld".to_string(),
            ..ProjectLaunchIdentity::default()
        };
        let body = launch_identity_payload_json(&identity);
        assert_eq!(
            body,
            "{\"Server\":\"demo\",\"Transport\":\"http\",\"CommandPath\":\"\",\"CommandSHA256\":\"\",\"Dir\":\"\",\"URL\":\"https://h/p?a=1\\u0026b=2\",\"Args\":[\"a\",\"a\",\"\"],\"EnvKeys\":[\"a\",\"b\"],\"HeaderKeys\":[\"a\",\"z\"],\"PackageDigest\":\"\",\"LauncherDigest\":\"ld\"}"
        );
    }

    #[test]
    fn an_absent_list_digests_differently_from_an_empty_one() {
        let absent = ProjectLaunchIdentity {
            server: "s".to_string(),
            transport: "stdio".to_string(),
            ..Default::default()
        };
        let empty = ProjectLaunchIdentity {
            args: Some(Vec::new()),
            env_keys: Some(Vec::new()),
            header_keys: Some(Vec::new()),
            ..absent.clone()
        };
        assert!(launch_identity_payload_json(&absent).contains("\"Args\":null"));
        assert!(launch_identity_payload_json(&empty).contains("\"Args\":[]"));
        assert_ne!(
            launch_identity_digest(&absent),
            launch_identity_digest(&empty)
        );
    }

    #[test]
    fn the_digest_is_the_sha256_of_the_canonical_payload() {
        let identity = ProjectLaunchIdentity {
            server: "demo".to_string(),
            transport: "stdio".to_string(),
            command_path: "x".to_string(),
            command_sha256: "aa".to_string(),
            dir: "d".to_string(),
            args: Some(vec!["a".to_string()]),
            env_keys: Some(vec!["a".to_string()]),
            header_keys: Some(vec!["h".to_string()]),
            launcher_digest: "ld".to_string(),
            url: String::new(),
        };
        let body = launch_identity_payload_json(&identity);
        assert_eq!(
            launch_identity_digest(&identity),
            hex_sha256(body.as_bytes())
        );
        assert_eq!(launch_identity_digest(&identity).len(), 64);
    }

    #[test]
    fn the_identity_normalizes_transport_case_and_key_lists() {
        let identity = ProjectLaunchIdentity {
            server: " demo ".to_string(),
            transport: "streamable-http".to_string(),
            url: "  https://h/p?a=1  ".to_string(),
            args: Some(vec!["a".to_string(), "a".to_string(), String::new()]),
            env_keys: Some(vec!["B".to_string(), "b".to_string(), " ".to_string()]),
            header_keys: Some(vec!["Z".to_string(), "a".to_string()]),
            launcher_digest: "ld".to_string(),
            ..Default::default()
        };
        let normalized = normalize_launch_identity(identity, true);
        assert_eq!(normalized.server, "demo");
        assert_eq!(normalized.transport, "http");
        assert_eq!(normalized.url, "https://h/p?a=1");
        assert_eq!(normalized.env_keys.as_deref(), Some(&["b".to_string()][..]));
        assert_eq!(
            normalized.header_keys.as_deref(),
            Some(&["a".to_string(), "z".to_string()][..])
        );
        assert_eq!(
            normalized.args.as_deref(),
            Some(&["a".to_string(), "a".to_string(), String::new()][..]),
            "argv is pinned verbatim: no trimming, no dedup"
        );
    }

    #[test]
    fn a_project_identity_pins_the_endpoint_and_the_key_names_but_not_the_values() {
        let mut base = spec();
        let identity = build_project_launch_identity(&base).expect("identity");
        assert_eq!(identity.transport, "http");
        assert_eq!(identity.url, "https://x.y/p?a=1");
        assert_eq!(identity.env_keys.as_deref(), Some(&["B".to_string()][..]));
        base.env = BTreeMap::from([("B".to_string(), "rotated".to_string())]);
        let rotated = build_project_launch_identity(&base).expect("rotated identity");
        assert_eq!(
            project_launch_identity_digest(identity.clone()),
            project_launch_identity_digest(rotated)
        );
        let mut renamed = spec();
        renamed.headers = BTreeMap::from([("NEW".to_string(), "1".to_string())]);
        assert_ne!(
            project_launch_identity_digest(identity),
            project_launch_identity_digest(
                build_project_launch_identity(&renamed).expect("renamed identity")
            )
        );
    }

    #[test]
    fn a_stdio_identity_without_a_command_is_refused_by_its_own_class() {
        let mut base = Spec::new("demo");
        base.transport = "stdio".to_string();
        let error = build_project_launch_identity(&base).expect_err("no command");
        assert_eq!(
            error,
            IdentityError::CommandRequired {
                server: "demo".to_string()
            }
        );
    }

    #[test]
    fn a_stdio_identity_pins_the_resolved_executable_and_its_bytes() {
        let dir =
            std::env::temp_dir().join(format!("reasonix-mcp-identity-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("temp dir");
        let exe = dir.join(if cfg!(windows) {
            "server.exe"
        } else {
            "server"
        });
        fs::write(&exe, b"launcher bytes").expect("write exe");
        let mut base = Spec::new("demo");
        base.transport = "stdio".to_string();
        base.command = exe.to_string_lossy().to_string();
        base.dir = dir.to_string_lossy().to_string();
        let identity = build_project_launch_identity(&base).expect("identity");
        assert_eq!(identity.transport, "stdio");
        assert_eq!(identity.command_sha256, file_sha256(&exe).expect("hash"));
        assert!(!identity.command_path.is_empty());

        let mut broken = base.clone();
        broken.command = exe.to_string_lossy().to_string();
        fs::remove_dir_all(&dir).ok();
        let error = build_project_launch_identity(&broken).expect_err("unreadable exe");
        assert!(matches!(error, IdentityError::Hash { .. }));
    }

    #[test]
    fn the_identity_argv_follows_the_launcher_lock_not_the_effective_argv() {
        let mut base = Spec::new("demo");
        base.transport = "stdio".to_string();
        base.command = "/nonexistent/reasonix-launcher".to_string();
        base.args = vec!["--serve".to_string()];
        base.launch_args = vec!["--locked".to_string()];
        assert_eq!(
            effective_launch_args(&base),
            vec!["--locked".to_string()],
            "the lock's argv is what launches the server"
        );
        base.args = vec!["--serve".to_string()];
        base.launch_args.clear();
        assert_eq!(effective_launch_args(&base), vec!["--serve".to_string()]);

        base.launcher_identity_args = vec!["--identity".to_string()];
        base.command = "reasonix-launcher-absent".to_string();
        let error = build_project_launch_identity(&base).expect_err("unresolvable command");
        assert!(
            matches!(
                error,
                IdentityError::Unresolved(StdioError::CommandMissing { .. })
            ),
            "resolution owns the class: {error:?}"
        );
        // A command spelling a path is trusted lexically and fails at the hash.
        base.command = "/nonexistent/reasonix-launcher".to_string();
        let error = build_project_launch_identity(&base).expect_err("unreadable launcher");
        assert!(
            matches!(error, IdentityError::Hash { .. }),
            "a path-shaped command resolves, then fails to hash: {error:?}"
        );

        let dir = unique_temp_dir("identity-argv");
        fs::create_dir_all(&dir).expect("temp dir");
        let exe = dir.join(if cfg!(windows) {
            "server.exe"
        } else {
            "server"
        });
        fs::write(&exe, b"launcher").expect("write exe");
        let mut pinned = base.clone();
        pinned.command = exe.to_string_lossy().to_string();
        pinned.dir = dir.to_string_lossy().to_string();
        let identity = build_project_launch_identity(&pinned).expect("identity");
        assert_eq!(
            identity.args.as_deref(),
            Some(&["--identity".to_string()][..]),
            "the identity overrides the effective argv"
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_state_dir_is_scoped_by_workspace_and_server() {
        let home = if cfg!(windows) {
            "C:/Users/x/.reasonix"
        } else {
            "/home/x/.reasonix"
        };
        let unscoped = mcp_state_dir(home, "", "srv");
        assert!(unscoped.contains("mcp-state"));
        assert!(unscoped.ends_with("srv"));
        assert!(unscoped.contains("global"));
        assert_eq!(mcp_state_dir("  ", "/ws", "s"), "");
        let fingerprint = workspace_fingerprint("/somewhere");
        assert_eq!(fingerprint.len(), 64);
        assert_eq!(workspace_fingerprint("  "), "");
        assert_ne!(
            mcp_state_dir(home, "/ws/one", "s"),
            mcp_state_dir(home, "/ws/two", "s")
        );
    }

    #[test]
    fn a_stricter_live_server_stops_the_call_and_still_reports_its_flags() {
        let cached = CachedToolSafety {
            read_only: true,
            destructive: false,
        };
        let (live, drift) = reconcile_cached_tool_safety(
            cached,
            CachedToolSafety {
                read_only: false,
                destructive: false,
            },
        );
        assert_eq!(drift, Some(SafetyDrift::ReaderDemoted));
        assert_eq!(live, CachedToolSafety::default());
        let (live, drift) = reconcile_cached_tool_safety(
            cached,
            CachedToolSafety {
                read_only: true,
                destructive: true,
            },
        );
        assert_eq!(drift, Some(SafetyDrift::DestructivePromoted));
        assert!(live.destructive);
        let (live, drift) = reconcile_cached_tool_safety(
            CachedToolSafety {
                read_only: true,
                destructive: true,
            },
            CachedToolSafety {
                read_only: true,
                destructive: false,
            },
        );
        assert_eq!(drift, None);
        assert!(live.read_only && !live.destructive);
        assert_ne!(
            safety_drift_message(SafetyDrift::ReaderDemoted, "m", "t"),
            safety_drift_message(SafetyDrift::DestructivePromoted, "m", "t")
        );
    }

    #[test]
    fn a_remote_snapshot_wins_over_the_annotation_hint_and_a_missing_target_declares_nothing() {
        let remote = CachedToolSafety::live(Some(LiveTarget::Remote {
            read_only: false,
            destructive: true,
        }));
        assert_eq!(
            remote,
            CachedToolSafety {
                read_only: false,
                destructive: true
            }
        );
        let annotated = CachedToolSafety::live(Some(LiveTarget::Adapter {
            read_only: true,
            annotations: Some(&serde_json::json!({"destructiveHint": true})),
        }));
        assert_eq!(
            annotated,
            CachedToolSafety {
                read_only: true,
                destructive: true
            }
        );
        let unannotated = CachedToolSafety::live(Some(LiveTarget::Adapter {
            read_only: true,
            annotations: None,
        }));
        assert_eq!(
            unannotated,
            CachedToolSafety {
                read_only: true,
                destructive: false
            }
        );
        assert_eq!(CachedToolSafety::live(None), CachedToolSafety::default());
    }

    #[test]
    fn the_cached_safety_is_read_by_raw_name_and_absent_when_unlisted() {
        let schema = CachedSchema {
            version: 2,
            cache_key: "k".to_string(),
            capabilities: BTreeMap::new(),
            instructions: String::new(),
            tools: vec![crate::mcp::cache::CachedTool {
                name: "tool".to_string(),
                read_only: true,
                destructive: true,
                ..Default::default()
            }],
            last_validated: None,
        };
        assert_eq!(
            CachedToolSafety::for_schema(&schema, "tool"),
            Some(CachedToolSafety {
                read_only: true,
                destructive: true
            })
        );
        assert_eq!(CachedToolSafety::for_schema(&schema, "other"), None);
    }
}
