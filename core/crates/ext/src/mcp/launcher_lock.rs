//! Mutable launcher locks: what a pinned authorization means when the same spec
//! can resolve to different code on each start (§29; Go `launcher_lock.go`).
//!
//! `npx`, `bunx` and `uvx` name a package, not an artifact, so approving
//! `npx -y some-server` approved whatever the registry served that day. A
//! persistent grant has to carry the resolved version and content digest, and a
//! later start has to run exactly that artifact offline. Every network and
//! subprocess step is injected: pinning the wrong artifact is a security
//! failure, and the rules have to be testable without a registry.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use reasonix_core::filelock;
use reasonix_core::fileutil::atomic_write_file;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::lifecycle::Spec;
use super::security::{hex_sha256, workspace_fingerprint};

/// A package whose artifact can change under the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherKind {
    Npx,
    Bunx,
    Uvx,
}

impl LauncherKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Npx => "npx",
            Self::Bunx => "bunx",
            Self::Uvx => "uvx",
        }
    }
}

/// Where the artifact name sits in the launch args, and what prefixes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherLocator {
    pub kind: LauncherKind,
    /// Empty means the launcher was named but no package was found in it.
    pub value: String,
    pub arg: usize,
    pub prefix: String,
    pub command: String,
}

/// One pinned artifact. The fingerprint covers the five fields below, so a
/// stored lock and a fresh resolution of the same artifact agree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LauncherLock {
    pub server: String,
    pub workspace: String,
    pub locator: String,
    pub resolved_version: String,
    pub content_sha256: String,
}

/// The durable side: where a stored lock lives, and what workspace a lock is
/// scoped to. The launch manager owns the file; this trait is what §29 reads.
pub trait LauncherStore {
    fn workspace_fingerprint(&self) -> String;
    fn get_launcher_lock(
        &self,
        server: &str,
        locator: &str,
    ) -> Result<Option<LauncherLock>, String>;
}

/// On-disk record for one pinned launcher. Keys match Go `mcplaunch.LauncherLock`
/// (`internal/ext/mcplaunch/launch.go:50`) so a state file written by either
/// side reads on the other.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct LockRecord {
    server: String,
    #[serde(rename = "workspace_fingerprint")]
    workspace: String,
    locator: String,
    #[serde(rename = "resolved_version")]
    resolved_version: String,
    #[serde(rename = "content_sha256")]
    content_sha256: String,
    #[serde(default)]
    updated_at: String,
}

impl From<LockRecord> for LauncherLock {
    fn from(record: LockRecord) -> Self {
        Self {
            server: record.server,
            workspace: record.workspace,
            locator: record.locator,
            resolved_version: record.resolved_version,
            content_sha256: record.content_sha256,
        }
    }
}

/// State file format version, matching Go `StoreVersion`.
pub const STORE_VERSION: i64 = 1;

/// State file name, matching Go `StateFilename` (`mcp-security.json`).
pub const STATE_FILENAME: &str = "mcp-security.json";

/// Whole durable state. Legacy per-tool receipts are deliberately not retained
/// or consulted, mirroring the Go `State` slice this row keeps.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct StoreState {
    version: i64,
    #[serde(default, rename = "launcher_locks")]
    launcher_locks: Vec<LockRecord>,
}

/// Bounded wait for the cross-process state lock (Go `2*time.Second`).
const STATE_LOCK_WAIT: Duration = Duration::from_secs(2);

/// File-backed [`LauncherStore`]: launcher locks persist under the Reasonix
/// home state file, and every compare-and-save takes the `<state>.lock`
/// cross-process lock first. The OS lock itself (flock on Unix, `LockFileEx`
/// on Windows) is owned and tested by `reasonix_core::filelock`; this type is
/// the MCP slice's read/upsert seam over it.
#[derive(Debug, Clone)]
pub struct PersistentLauncherStore {
    path: PathBuf,
    workspace_fingerprint: String,
}

impl PersistentLauncherStore {
    /// Resolve the state file path for a Reasonix home; empty home yields an
    /// empty path (an absent state directory keeps the zero, unconfined mode).
    pub fn state_path(reasonix_home: &str) -> PathBuf {
        Path::new(reasonix_home.trim()).join(STATE_FILENAME)
    }

    /// New store over `reasonix_home`, scoped to the fingerprint of `workspace`.
    pub fn new(reasonix_home: &str, workspace: &str) -> Self {
        Self {
            path: Self::state_path(reasonix_home),
            workspace_fingerprint: workspace_fingerprint(workspace),
        }
    }

    /// The sidecar lock file that arbitrates concurrent writers across
    /// processes.
    fn lock_path(&self) -> PathBuf {
        PathBuf::from(format!("{}.lock", self.path.display()))
    }

    fn load(&self) -> Result<StoreState, String> {
        let body = match std::fs::read(&self.path) {
            Ok(body) => body,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(StoreState {
                    version: STORE_VERSION,
                    ..Default::default()
                });
            }
            Err(err) => return Err(format!("read MCP launcher state: {err}")),
        };
        let state: StoreState = serde_json::from_slice(&body)
            .map_err(|err| format!("parse MCP launcher state: {err}"))?;
        if state.version != 0 && state.version != STORE_VERSION {
            return Err(format!(
                "unsupported MCP launcher state version {}",
                state.version
            ));
        }
        Ok(state)
    }

    /// Compare-and-save under the cross-process lock: load, mutate, publish
    /// atomically.
    fn persist(&self, update: impl FnOnce(&mut StoreState)) -> Result<(), String> {
        if self.path.as_os_str().is_empty() {
            return Err("MCP launcher state path is unavailable".to_owned());
        }
        let _guard = filelock::acquire(&self.lock_path(), STATE_LOCK_WAIT)
            .map_err(|err| format!("acquire MCP launcher state lock: {err}"))?;
        let mut state = self.load()?;
        update(&mut state);
        state.version = STORE_VERSION;
        let body = serde_json::to_vec_pretty(&state)
            .map_err(|err| format!("encode MCP launcher state: {err}"))?;
        atomic_write_file(&self.path, &body, 0o600)
            .map_err(|err| format!("write MCP launcher state: {err}"))
    }

    /// Upsert one pinned lock for this workspace. A record missing any of the
    /// four identity fields is refused before the file is touched.
    pub fn put_launcher_lock(&self, lock: &LauncherLock) -> Result<(), String> {
        let server = lock.server.trim();
        let locator = lock.locator.trim();
        let resolved_version = lock.resolved_version.trim();
        let content_sha256 = lock.content_sha256.trim();
        if server.is_empty()
            || locator.is_empty()
            || resolved_version.is_empty()
            || content_sha256.is_empty()
        {
            return Err("incomplete MCP launcher lock".to_owned());
        }
        let record = LockRecord {
            server: server.to_owned(),
            workspace: self.workspace_fingerprint.clone(),
            locator: locator.to_owned(),
            resolved_version: resolved_version.to_owned(),
            content_sha256: content_sha256.to_owned(),
            updated_at: Utc::now().to_rfc3339(),
        };
        self.persist(|state| {
            if let Some(existing) = state.launcher_locks.iter_mut().find(|candidate| {
                candidate.server == record.server
                    && candidate.locator == record.locator
                    && candidate.workspace == record.workspace
            }) {
                *existing = record.clone();
            } else {
                state.launcher_locks.push(record);
            }
        })
    }
}

impl LauncherStore for PersistentLauncherStore {
    fn workspace_fingerprint(&self) -> String {
        self.workspace_fingerprint.clone()
    }

    fn get_launcher_lock(
        &self,
        server: &str,
        locator: &str,
    ) -> Result<Option<LauncherLock>, String> {
        let state = self.load()?;
        let server = server.trim();
        let locator = locator.trim();
        Ok(state
            .launcher_locks
            .into_iter()
            .find(|record| {
                record.server.trim() == server
                    && record.locator.trim() == locator
                    && record.workspace == self.workspace_fingerprint
            })
            .map(LauncherLock::from))
    }
}

/// Body cap for one PyPI metadata read: a registry answer is not trusted to be
/// a bounded size.
pub const PYPI_BODY_LIMIT: usize = 4 << 20;

/// The host-visible reason a locator could not be pinned. Each arm is a
/// different thing for the user to do next, so the class travels with the text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LauncherLockError {
    /// `"%s package locator was not found"`
    NoLocator { kind: &'static str },
    /// `"npm is required to lock %q"`
    NpmRequired { locator: String },
    /// `"unsupported npm package locator %q"`
    UnsupportedNpm { locator: String },
    /// `"resolve npm package %q: %v"`
    NpmResolve { locator: String, cause: String },
    /// `"parse npm resolution for %q: %v"`
    NpmParse { locator: String, cause: String },
    /// `"npm did not return an exact version and integrity for %q"`
    NpmIncomplete { locator: String },
    /// `"unsupported uvx package locator %q"`
    UnsupportedUvx { locator: String },
    /// `"uvx locator %q uses a wildcard version; pin one exact version"`
    WildcardVersion { locator: String },
    /// `"resolve PyPI package %q: %s"`
    PyPiResolve { locator: String, cause: String },
    /// `"parse PyPI resolution for %q: %v"`
    PyPiParse { locator: String, cause: String },
    /// `"PyPI resolved %q to unexpected version %q"`
    PyPiVersion { locator: String, version: String },
    /// `"PyPI did not return an exact version and file digests for %q"`
    PyPiIncomplete { locator: String },
    /// `"git launcher locator %q requires an explicit ref"`
    GitRefRequired { locator: String },
    /// `"git is required to resolve %q"`
    GitRequired { locator: String },
    /// `"git launcher locator %q must name an https://, ssh:// or git:// remote; http:// and local paths are refused"`
    GitRemoteScheme { locator: String },
    /// `"resolve git ref %q: %v"`
    GitResolve { locator: String, cause: String },
    /// `"git ref %q did not resolve to one exact commit"`
    GitNoCommit { locator: String },
}

impl std::fmt::Display for LauncherLockError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoLocator { kind } => write!(f, "{kind} package locator was not found"),
            Self::NpmRequired { locator } => write!(f, "npm is required to lock {locator:?}"),
            Self::UnsupportedNpm { locator } => {
                write!(f, "unsupported npm package locator {locator:?}")
            }
            Self::NpmResolve { locator, cause } => {
                write!(f, "resolve npm package {locator:?}: {cause}")
            }
            Self::NpmParse { locator, cause } => {
                write!(f, "parse npm resolution for {locator:?}: {cause}")
            }
            Self::NpmIncomplete { locator } => {
                write!(
                    f,
                    "npm did not return an exact version and integrity for {locator:?}"
                )
            }
            Self::UnsupportedUvx { locator } => {
                write!(f, "unsupported uvx package locator {locator:?}")
            }
            Self::WildcardVersion { locator } => write!(
                f,
                "uvx locator {locator:?} uses a wildcard version; pin one exact version"
            ),
            Self::PyPiResolve { locator, cause } => {
                write!(f, "resolve PyPI package {locator:?}: {cause}")
            }
            Self::PyPiParse { locator, cause } => {
                write!(f, "parse PyPI resolution for {locator:?}: {cause}")
            }
            Self::PyPiVersion { locator, version } => {
                write!(
                    f,
                    "PyPI resolved {locator:?} to unexpected version {version:?}"
                )
            }
            Self::PyPiIncomplete { locator } => write!(
                f,
                "PyPI did not return an exact version and file digests for {locator:?}"
            ),
            Self::GitRefRequired { locator } => {
                write!(
                    f,
                    "git launcher locator {locator:?} requires an explicit ref"
                )
            }
            Self::GitRequired { locator } => write!(f, "git is required to resolve {locator:?}"),
            Self::GitRemoteScheme { locator } => write!(
                f,
                "git launcher locator {locator:?} must name an https://, ssh:// or git:// remote; http:// and local paths are refused"
            ),
            Self::GitResolve { locator, cause } => {
                write!(f, "resolve git ref {locator:?}: {cause}")
            }
            Self::GitNoCommit { locator } => {
                write!(f, "git ref {locator:?} did not resolve to one exact commit")
            }
        }
    }
}

impl std::error::Error for LauncherLockError {}

/// sha256 as hex, the digest form every lock and every resolution carries.
pub fn digest_text(value: &str) -> String {
    hex_sha256(value.as_bytes())
}

/// The canonical bytes the fingerprint is taken over: the field names Go's
/// untagged struct marshals, in declaration order.
pub fn launcher_lock_fingerprint(lock: &LauncherLock) -> String {
    let payload = format!(
        "{{\"Server\":{},\"Workspace\":{},\"Locator\":{},\"ResolvedVersion\":{},\"ContentSHA256\":{}}}",
        json_string(&lock.server),
        json_string(&lock.workspace),
        json_string(&lock.locator),
        json_string(&lock.resolved_version),
        json_string(&lock.content_sha256),
    );
    digest_text(&payload)
}

/// Go's `json.Marshal` of a string: the escapes a digest must not drift on.
fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The launcher a command names, if it is one whose artifact can move.
pub fn launcher_kind_for_command(command: &str) -> Option<LauncherKind> {
    let base = Path::new(command.trim())
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match base.strip_suffix(".exe").unwrap_or(base.as_str()) {
        "npx" => Some(LauncherKind::Npx),
        "bunx" => Some(LauncherKind::Bunx),
        "uvx" => Some(LauncherKind::Uvx),
        _ => None,
    }
}

/// A flag the launcher consumes no value for, so the next token is still the
/// package. An unknown flag without `=` may take the token after it, and
/// pinning that would pin a flag value as a package name.
fn safe_launcher_flag(kind: LauncherKind, flag: &str) -> bool {
    match kind {
        LauncherKind::Npx => matches!(
            flag,
            "-y" | "--yes" | "--quiet" | "--silent" | "--offline" | "--prefer-offline"
        ),
        LauncherKind::Bunx => matches!(flag, "--bun" | "--no-install" | "--silent"),
        LauncherKind::Uvx => matches!(flag, "--offline" | "--refresh" | "--no-cache"),
    }
}

/// Where the mutable artifact sits in `args`, or `None` for a command that is
/// not a mutable launcher.
pub fn launcher_locator(command: &str, args: &[String]) -> Option<LauncherLocator> {
    let kind = launcher_kind_for_command(command)?;
    let named = LauncherLocator {
        kind,
        value: String::new(),
        arg: 0,
        prefix: String::new(),
        command: kind.as_str().to_string(),
    };
    if kind == LauncherKind::Uvx {
        for (index, arg) in args.iter().enumerate() {
            if arg == "--from" && index + 1 < args.len() {
                return Some(LauncherLocator {
                    value: args[index + 1].clone(),
                    arg: index + 1,
                    ..named.clone()
                });
            }
            if let Some(after) = arg.strip_prefix("--from=") {
                return Some(LauncherLocator {
                    value: after.to_string(),
                    arg: index,
                    prefix: "--from=".to_string(),
                    ..named.clone()
                });
            }
        }
    }
    for (index, arg) in args.iter().enumerate() {
        if arg == "--" && index + 1 < args.len() {
            return Some(LauncherLocator {
                value: args[index + 1].clone(),
                arg: index + 1,
                ..named.clone()
            });
        }
        if arg.starts_with('-') {
            if arg.contains('=') || safe_launcher_flag(kind, arg) {
                continue;
            }
            return Some(named);
        }
        return Some(LauncherLocator {
            value: arg.clone(),
            arg: index,
            ..named.clone()
        });
    }
    Some(named)
}

/// Whether the args already carry the enforcement flag this launcher honors.
pub fn has_launcher_offline_flag(kind: LauncherKind, args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--offline" || (kind == LauncherKind::Bunx && arg == "--no-install"))
}

/// Rewrites the spec to run exactly the pinned artifact.
///
/// The identity args are captured before the enforcement flag is added, so the
/// launch the user approved and the start that runs offline still compare equal.
pub fn apply_launcher_resolution(
    spec: &mut Spec,
    locator: &LauncherLocator,
    lock: &LauncherLock,
    offline: bool,
) {
    let mut args: Vec<String> = spec.args.clone();
    let mut resolved = lock.resolved_version.clone();
    if locator.value.starts_with("git+")
        && is_full_git_commit(&resolved)
        && let Some(at) = locator.value.rfind('@')
        && at > "git+https://".len()
    {
        resolved = format!("{}@{}", &locator.value[..at], resolved);
    }
    if let Some(slot) = args.get_mut(locator.arg) {
        *slot = format!("{}{resolved}", locator.prefix);
    }
    spec.launcher_identity_args = args.clone();
    if offline && !has_launcher_offline_flag(locator.kind, &args) {
        let flag = match locator.kind {
            LauncherKind::Bunx => "--no-install",
            _ => "--offline",
        };
        // `uvx --from pkg cmd`: inserting at the value would split the option
        // from its value, so the flag goes before `--from`.
        let mut insert_at = locator.arg;
        if locator.kind == LauncherKind::Uvx
            && insert_at > 0
            && args
                .get(insert_at - 1)
                .is_some_and(|prior| prior == "--from")
        {
            insert_at -= 1;
        }
        args.insert(insert_at, flag.to_string());
    }
    spec.launch_args = args;
    spec.launcher_locator = lock.locator.clone();
    spec.launcher_resolved_version = lock.resolved_version.clone();
    spec.launcher_digest = launcher_lock_fingerprint(lock);
}

/// Resolves the locator and records the lock, returning the spec the child
/// should start with. A command that is not a mutable launcher is left alone.
pub fn prepare_persistent_launcher(
    mut spec: Spec,
    store: &dyn LauncherStore,
    mut resolve: impl FnMut(&LauncherLocator) -> Result<(String, String), LauncherLockError>,
) -> Result<Option<(Spec, LauncherLock)>, LauncherLockError> {
    let Some(locator) = launcher_locator(&spec.command, &spec.args) else {
        return Ok(None);
    };
    if locator.value.trim().is_empty() {
        return Err(LauncherLockError::NoLocator {
            kind: locator.kind.as_str(),
        });
    }
    let (resolved_version, content_sha256) = resolve(&locator)?;
    let lock = LauncherLock {
        server: spec.name.clone(),
        workspace: store.workspace_fingerprint(),
        locator: digest_text(&locator.value),
        resolved_version,
        content_sha256,
    };
    apply_launcher_resolution(&mut spec, &locator, &lock, false);
    Ok(Some((spec, lock)))
}

/// Brings the stored lock to a start: an already-pinned spec and a server with
/// no lock both proceed as an ordinary start.
pub fn apply_stored_launcher_lock(
    mut spec: Spec,
    store: Option<&dyn LauncherStore>,
) -> Result<Spec, LauncherLockError> {
    let Some(store) = store else {
        return Ok(spec);
    };
    if !spec.launcher_digest.trim().is_empty() {
        return Ok(spec);
    }
    let Some(locator) = launcher_locator(&spec.command, &spec.args) else {
        return Ok(spec);
    };
    if locator.value.trim().is_empty() {
        return Ok(spec);
    }
    let found = store
        .get_launcher_lock(&spec.name, &digest_text(&locator.value))
        .map_err(|cause| LauncherLockError::NpmResolve {
            locator: locator.value.clone(),
            cause,
        })?;
    match found {
        Some(lock) => {
            apply_launcher_resolution(&mut spec, &locator, &lock, true);
            Ok(spec)
        }
        None => Ok(spec),
    }
}

/// A complete immutable commit: 40 hex (SHA-1) or 64 hex (SHA-256). Anything
/// shorter is an abbreviation, and an abbreviation is not a verified commit.
pub fn is_full_git_commit(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The remote has to name a network transport: the value reaches `ls-remote` as
/// an operand, so a leading dash or a local path must not get through.
pub fn is_network_git_remote(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("ssh://") || lower.starts_with("git://")
}

/// One pinned PEP 508 requirement: name, the extras bracket as written, and the
/// `==` version when the locator named one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pep508 {
    pub name: String,
    pub extras: String,
    pub version: Option<String>,
}

/// Go's `pep508Package` — a leading alnum, then alnum and `._-`, an optional
/// non-empty bracketed list, and an optional single `==` version with no space.
pub fn parse_pep508(locator: &str) -> Option<Pep508> {
    let text = locator.trim();
    let bytes = text.as_bytes();
    let mut end = 0usize;
    while end < bytes.len()
        && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'.' | b'_' | b'-'))
    {
        end += 1;
    }
    if end == 0 || !bytes[0].is_ascii_alphanumeric() {
        return None;
    }
    let name = &text[..end];
    let mut rest = &text[end..];
    let mut extras = String::new();
    if let Some(after) = rest.strip_prefix('[') {
        let close = after.find(']')?;
        let inner = &after[..close];
        if inner.is_empty() {
            return None;
        }
        extras = format!("[{inner}]");
        rest = &after[close + 1..];
    }
    let version = if rest.is_empty() {
        None
    } else {
        let tail = rest.strip_prefix("==").filter(|tail| !tail.is_empty())?;
        if tail.chars().any(char::is_whitespace) {
            return None;
        }
        Some(tail.to_string())
    };
    Some(Pep508 {
        name: name.to_string(),
        extras,
        version,
    })
}

/// A PEP 440 wildcard is a range, not a pin: `==2.4.*` must be refused, while
/// prerelease, post, dev, epoch and local segments stay valid.
pub fn is_wildcard_version(version: &str) -> bool {
    version.contains('*')
}

/// The npm package a locator names, or `None` when it is not one. A scope has
/// to be followed by a name, and any other slash means a path or a URL.
pub fn npm_package_name(locator: &str) -> Option<&str> {
    let name = locator.trim();
    if name.is_empty() || name.contains(':') || (name.contains('/') && !name.starts_with('@')) {
        return None;
    }
    let cut = if name.starts_with('@') {
        let slash = name.find('/')?;
        if slash < 2 {
            return None;
        }
        match name.rfind('@') {
            Some(at) if at > slash => at,
            _ => return Some(name),
        }
    } else {
        match name.rfind('@') {
            Some(at) if at > 0 => at,
            _ => return Some(name),
        }
    };
    Some(&name[..cut])
}

/// Program lookup, injected: the real one resolves on the launcher's enriched
/// PATH, which is a step outside this module.
pub type Which<'a> = &'a dyn Fn(&str) -> Option<String>;

/// Runs one launcher tool with its argv and returns its stdout.
pub type LauncherRunner<'a> = &'a mut dyn FnMut(&str, &[&str]) -> Result<String, String>;

/// Fetches one registry body, bounded at the caller by [`PYPI_BODY_LIMIT`].
pub type RegistryFetch<'a> = &'a mut dyn FnMut(&str) -> Result<Vec<u8>, String>;

/// Resolves one locator into its exact version and content digest. A `git+`
/// value is a git ref whatever launcher carried it.
pub fn resolve_launcher_locator(
    locator: &LauncherLocator,
    which: Which<'_>,
    run: LauncherRunner<'_>,
    fetch: RegistryFetch<'_>,
) -> Result<(String, String), LauncherLockError> {
    if locator.value.starts_with("git+") {
        return resolve_git_locator(&locator.value, which, run);
    }
    match locator.kind {
        LauncherKind::Npx | LauncherKind::Bunx => resolve_npm_package(&locator.value, which, run),
        LauncherKind::Uvx => resolve_pypi_package(&locator.value, fetch),
    }
}

/// `npm view <locator> version dist.integrity --json`, which is what makes a
/// mutable name into a version and a content digest.
pub fn resolve_npm_package(
    locator: &str,
    which: Which<'_>,
    run: LauncherRunner<'_>,
) -> Result<(String, String), LauncherLockError> {
    let owned = || locator.to_string();
    let name = npm_package_name(locator)
        .ok_or_else(|| LauncherLockError::UnsupportedNpm { locator: owned() })?;
    let npm = which("npm").ok_or_else(|| LauncherLockError::NpmRequired { locator: owned() })?;
    let out = run(
        &npm,
        &["view", locator, "version", "dist.integrity", "--json"],
    )
    .map_err(|cause| LauncherLockError::NpmResolve {
        locator: owned(),
        cause,
    })?;
    let parsed: Value =
        serde_json::from_str(&out).map_err(|cause| LauncherLockError::NpmParse {
            locator: owned(),
            cause: cause.to_string(),
        })?;
    let version = parsed.get("version").and_then(Value::as_str).unwrap_or("");
    let mut integrity = parsed
        .get("dist.integrity")
        .and_then(Value::as_str)
        .unwrap_or("");
    if integrity.is_empty() {
        integrity = parsed
            .get("dist")
            .and_then(|dist| dist.get("integrity"))
            .and_then(Value::as_str)
            .unwrap_or("");
    }
    if version.is_empty() || integrity.is_empty() {
        return Err(LauncherLockError::NpmIncomplete { locator: owned() });
    }
    Ok((format!("{name}@{version}"), digest_text(integrity)))
}

/// The PyPI JSON answer for one pinned requirement, whose file digests are
/// sorted before they are joined so two registries listing the same wheels in a
/// different order still agree.
pub fn resolve_pypi_package(
    locator: &str,
    fetch: RegistryFetch<'_>,
) -> Result<(String, String), LauncherLockError> {
    let owned = || locator.to_string();
    let parsed = parse_pep508(locator)
        .ok_or_else(|| LauncherLockError::UnsupportedUvx { locator: owned() })?;
    if let Some(version) = &parsed.version
        && is_wildcard_version(version)
    {
        return Err(LauncherLockError::WildcardVersion { locator: owned() });
    }
    let mut endpoint = format!("https://pypi.org/pypi/{}", path_escape(&parsed.name));
    if let Some(version) = &parsed.version {
        endpoint.push('/');
        endpoint.push_str(&path_escape(version));
    }
    endpoint.push_str("/json");
    let body = fetch(&endpoint).map_err(|cause| LauncherLockError::PyPiResolve {
        locator: owned(),
        cause,
    })?;
    let json: Value =
        serde_json::from_slice(&body).map_err(|cause| LauncherLockError::PyPiParse {
            locator: owned(),
            cause: cause.to_string(),
        })?;
    let version = json
        .get("info")
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if let Some(requested) = &parsed.version
        && version != *requested
    {
        return Err(LauncherLockError::PyPiVersion {
            locator: owned(),
            version,
        });
    }
    let mut digests: Vec<String> = json
        .get("urls")
        .and_then(Value::as_array)
        .map(|files| {
            files
                .iter()
                .filter_map(|file| {
                    file.get("digests")
                        .and_then(|d| d.get("sha256"))
                        .and_then(Value::as_str)
                })
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    digests.sort();
    if version.is_empty() || digests.is_empty() {
        return Err(LauncherLockError::PyPiIncomplete { locator: owned() });
    }
    Ok((
        format!("{}{}=={}", parsed.name, parsed.extras, version),
        digest_text(&digests.join("\n")),
    ))
}

/// A `git+<remote>@<ref>` locator. A complete commit needs no network; anything
/// else is resolved by `ls-remote`, which takes the remote and ref as operands
/// past `--` so a leading dash cannot become an option.
pub fn resolve_git_locator(
    locator: &str,
    which: Which<'_>,
    run: LauncherRunner<'_>,
) -> Result<(String, String), LauncherLockError> {
    let owned = || locator.to_string();
    let at = match locator.rfind('@') {
        Some(at) if at >= "git+https://".len() && at + 1 < locator.len() => at,
        _ => return Err(LauncherLockError::GitRefRequired { locator: owned() }),
    };
    let (repo, reference) = (&locator[..at], &locator[at + 1..]);
    if is_full_git_commit(reference) {
        let commit = reference.to_lowercase();
        return Ok((commit.clone(), digest_text(&commit)));
    }
    let git = which("git").ok_or_else(|| LauncherLockError::GitRequired { locator: owned() })?;
    let remote = repo.strip_prefix("git+").unwrap_or(repo);
    if !is_network_git_remote(remote) {
        return Err(LauncherLockError::GitRemoteScheme { locator: owned() });
    }
    let out = run(&git, &["ls-remote", "--", remote, reference]).map_err(|cause| {
        LauncherLockError::GitResolve {
            locator: owned(),
            cause,
        }
    })?;
    let first = out.split_whitespace().next().unwrap_or("");
    if first.is_empty() || !is_full_git_commit(first) {
        return Err(LauncherLockError::GitNoCommit { locator: owned() });
    }
    let commit = first.to_lowercase();
    Ok((commit.clone(), digest_text(&commit)))
}

/// Go's `url.PathEscape`: the segment forms a registry address accepts.
fn path_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '-' | '_'
                    | '.'
                    | '~'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ':'
                    | '@'
                    | '='
            )
        {
            out.push(ch);
        } else {
            for byte in ch.encode_utf8(&mut [0u8; 4]).as_bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn lock(
        server: &str,
        workspace: &str,
        locator: &str,
        resolved: &str,
        sha: &str,
    ) -> LauncherLock {
        LauncherLock {
            server: server.to_string(),
            workspace: workspace.to_string(),
            locator: locator.to_string(),
            resolved_version: resolved.to_string(),
            content_sha256: sha.to_string(),
        }
    }

    fn split(line: &str) -> Vec<String> {
        if line.is_empty() {
            Vec::new()
        } else {
            args(&line.split(' ').collect::<Vec<_>>())
        }
    }

    #[test]
    fn only_the_three_mutable_launchers_are_locked() {
        assert_eq!(launcher_kind_for_command("npx"), Some(LauncherKind::Npx));
        assert_eq!(launcher_kind_for_command("BUNX"), Some(LauncherKind::Bunx));
        assert_eq!(
            launcher_kind_for_command("  uvx.exe "),
            Some(LauncherKind::Uvx),
            "the base name decides, lower-cased and without the windows suffix"
        );
        assert_eq!(launcher_kind_for_command("node"), None);
        assert_eq!(launcher_kind_for_command(""), None);
        assert_eq!(launcher_locator("node", &split("pkg")), None);
    }

    #[test]
    fn the_locator_is_the_first_token_the_launcher_would_install() {
        let cases = [
            ("npx", "-y pkg@1", "pkg@1", 1, ""),
            ("uvx", "--from pkg cmd", "pkg", 1, ""),
            ("uvx", "--from=pkg cmd", "pkg", 0, "--from="),
            ("uvx", "--offline pkg", "pkg", 1, ""),
            ("npx", "-- pkg", "pkg", 1, ""),
            ("npx", "--registry=x pkg", "pkg", 1, ""),
        ];
        for (command, arg_line, value, arg, prefix) in cases {
            let found = launcher_locator(command, &split(arg_line))
                .unwrap_or_else(|| panic!("{command} {arg_line}"));
            assert_eq!(found.value, value, "{command} {arg_line}");
            assert_eq!(found.arg, arg, "{command} {arg_line}");
            assert_eq!(found.prefix, prefix, "{command} {arg_line}");
        }
    }

    #[test]
    fn an_unknown_flag_without_a_value_refuses_the_pin_instead_of_reading_the_next_token() {
        for (command, arg_line) in [
            ("npx", "--no-install pkg"),
            ("npx", "-c pkg"),
            ("uvx", "--from"),
            ("npx", "-y"),
            ("npx", ""),
        ] {
            let found =
                launcher_locator(command, &split(arg_line)).unwrap_or_else(|| panic!("{command}"));
            assert!(
                found.value.is_empty(),
                "{command} {arg_line} pinned {found:?}"
            );
        }
    }

    #[test]
    fn the_pinned_artifact_replaces_the_locator_and_the_identity_precedes_the_flag() {
        let pinned = lock("s", "w", "L", "pkg@1.2.3", "d");
        let mut spec = Spec {
            args: args(&["pkg"]),
            ..Default::default()
        };
        let locator = LauncherLocator {
            kind: LauncherKind::Npx,
            value: "pkg".to_string(),
            arg: 0,
            prefix: String::new(),
            command: "npx".to_string(),
        };
        apply_launcher_resolution(&mut spec, &locator, &pinned, false);
        assert_eq!(spec.launch_args, args(&["pkg@1.2.3"]));
        assert_eq!(spec.launcher_identity_args, args(&["pkg@1.2.3"]));
        assert_eq!(
            spec.launcher_digest,
            "fff670b36585112c24359f3fe7db8bdae47645c91e56ac2c1e8b17656c0631e3"
        );
        assert_eq!(spec.launcher_locator, "L");
        assert_eq!(spec.launcher_resolved_version, "pkg@1.2.3");

        let mut offline = Spec {
            args: args(&["pkg@1"]),
            ..Default::default()
        };
        apply_launcher_resolution(&mut offline, &locator, &pinned, true);
        assert_eq!(offline.launch_args, args(&["--offline", "pkg@1.2.3"]));
        assert_eq!(
            offline.launcher_identity_args,
            args(&["pkg@1.2.3"]),
            "the enforcement flag the host adds is not part of what the user approved"
        );
    }

    #[test]
    fn the_offline_flag_lands_where_the_option_keeps_its_value() {
        let uvx = LauncherLocator {
            kind: LauncherKind::Uvx,
            value: "pkg".to_string(),
            arg: 1,
            prefix: String::new(),
            command: "uvx".to_string(),
        };
        let mut spec = Spec {
            args: args(&["--from", "pkg", "cmd"]),
            ..Default::default()
        };
        apply_launcher_resolution(&mut spec, &uvx, &lock("", "", "", "pkg==1.2", ""), true);
        assert_eq!(
            spec.launch_args,
            args(&["--offline", "--from", "pkg==1.2", "cmd"]),
            "inserting at the value would produce --from --offline pkg"
        );
        assert_eq!(
            spec.launcher_identity_args,
            args(&["--from", "pkg==1.2", "cmd"])
        );
        assert_eq!(
            spec.launcher_digest,
            "6ce8d670dce316e1f63e3e6cf4bd5b347fcd72733dd5d82074be46ae51c8c4e1"
        );

        let spelled = LauncherLocator {
            prefix: "--from=".to_string(),
            arg: 0,
            ..uvx.clone()
        };
        let mut spec = Spec {
            args: args(&["--from=pkg", "cmd"]),
            ..Default::default()
        };
        apply_launcher_resolution(&mut spec, &spelled, &lock("", "", "", "pkg==1.2", ""), true);
        assert_eq!(
            spec.launch_args,
            args(&["--offline", "--from=pkg==1.2", "cmd"])
        );

        let mut already = Spec {
            args: args(&["--offline", "pkg"]),
            ..Default::default()
        };
        apply_launcher_resolution(&mut already, &uvx, &lock("", "", "", "pkg==1.2", ""), true);
        assert_eq!(already.launch_args, args(&["--offline", "pkg==1.2"]));

        let bunx = LauncherLocator {
            kind: LauncherKind::Bunx,
            arg: 0,
            ..uvx.clone()
        };
        let mut spec = Spec {
            args: args(&["pkg"]),
            ..Default::default()
        };
        apply_launcher_resolution(&mut spec, &bunx, &lock("", "", "", "pkg@2", ""), true);
        assert_eq!(spec.launch_args, args(&["--no-install", "pkg@2"]));
    }

    #[test]
    fn a_git_locator_becomes_repo_at_commit_only_for_a_whole_commit() {
        let commit = "a".repeat(40);
        let locator = LauncherLocator {
            kind: LauncherKind::Npx,
            value: "git+https://x/y@main".to_string(),
            arg: 0,
            prefix: String::new(),
            command: "npx".to_string(),
        };
        let mut spec = Spec {
            args: args(&["git+https://x/y@main"]),
            ..Default::default()
        };
        apply_launcher_resolution(&mut spec, &locator, &lock("", "", "", &commit, ""), false);
        assert_eq!(spec.launch_args, vec![format!("git+https://x/y@{commit}")]);
        assert_eq!(
            spec.launcher_digest,
            "e7f259e82e51971cdb75e5bc75b2d1875d5961ef60cb717b98543e5920cfeb5e"
        );

        let mut abbreviated = Spec {
            args: args(&["git+https://x/y@main"]),
            ..Default::default()
        };
        apply_launcher_resolution(
            &mut abbreviated,
            &locator,
            &lock("", "", "", "abc123", ""),
            false,
        );
        assert_eq!(
            abbreviated.launch_args,
            args(&["abc123"]),
            "an abbreviation is not a commit, so it is taken as the resolved name"
        );
    }

    #[test]
    fn only_a_complete_object_name_is_a_verified_commit() {
        assert!(is_full_git_commit(&"a".repeat(40)));
        assert!(is_full_git_commit(&"A".repeat(40)));
        assert!(is_full_git_commit(&"b".repeat(64)));
        assert!(
            !is_full_git_commit(&"c".repeat(39)),
            "an abbreviation is not a commit"
        );
        assert!(!is_full_git_commit(&"d".repeat(41)));
        assert!(!is_full_git_commit(&"g".repeat(40)));
        assert!(!is_full_git_commit("main"));
    }

    #[test]
    fn a_git_remote_has_to_name_a_network_transport() {
        for accepted in ["https://x/y", "HTTPS://x/y", "ssh://x", "git://x"] {
            assert!(is_network_git_remote(accepted), "{accepted}");
        }
        for refused in ["http://x", "/local/p", "-x", "git@github.com:x/y.git", ""] {
            assert!(!is_network_git_remote(refused), "{refused}");
        }
    }

    #[test]
    fn a_pep508_locator_keeps_extras_and_refuses_a_loose_version() {
        let plain = parse_pep508("pkg").expect("plain");
        assert_eq!(plain.name, "pkg");
        assert_eq!(plain.version, None);
        let pinned = parse_pep508("pkg[a,b]==1.0").expect("extras");
        assert_eq!(pinned.extras, "[a,b]");
        assert_eq!(pinned.version.as_deref(), Some("1.0"));
        assert_eq!(parse_pep508("pkg_x-1.0").expect("dashes").name, "pkg_x-1.0");
        for refused in ["pkg==", "pkg [x]==1", "-pkg", "pkg==1 0", "pkg[]==1", ""] {
            assert_eq!(
                parse_pep508(refused),
                None,
                "{refused} is not a requirement"
            );
        }
        let wildcard = parse_pep508("pkg==2.4.*").expect("shape");
        assert!(is_wildcard_version(wildcard.version.as_deref().unwrap()));
        assert!(!is_wildcard_version("1.0.post1+local"));
    }

    #[test]
    fn an_npm_locator_is_reduced_to_the_package_it_names() {
        for (locator, name) in [
            ("pkg", "pkg"),
            ("pkg@1.2", "pkg"),
            ("@scope/name", "@scope/name"),
            ("@scope/name@1.2", "@scope/name"),
            ("@scope/n@1@2", "@scope/n@1"),
        ] {
            assert_eq!(npm_package_name(locator), Some(name), "{locator}");
        }
        for refused in [":x", "a/b", "", "  ", "@", "@n"] {
            assert_eq!(
                npm_package_name(refused),
                None,
                "{refused} names no package"
            );
        }
    }

    #[test]
    fn npm_resolves_a_version_and_an_integrity_or_refuses_to_pin() {
        let which = |program: &str| Some(format!("/usr/bin/{program}"));
        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut run = |program: &str, argv: &[&str]| {
            calls.push(
                std::iter::once(program.to_string())
                    .chain(argv.iter().map(|arg| arg.to_string()))
                    .collect(),
            );
            Ok(r#"{"version":"1.2.3","dist":{"integrity":"sha512-xyz"}}"#.to_string())
        };
        let (resolved, digest) = resolve_npm_package("pkg@^1", &which, &mut run).expect("resolved");
        assert_eq!(resolved, "pkg@1.2.3");
        assert_eq!(digest, digest_text("sha512-xyz"));
        assert_eq!(
            calls[0],
            args(&[
                "/usr/bin/npm",
                "view",
                "pkg@^1",
                "version",
                "dist.integrity",
                "--json"
            ])
        );

        let mut run = |_: &str, _: &[&str]| Ok(r#"{"version":"1.2.3"}"#.to_string());
        assert_eq!(
            resolve_npm_package("pkg", &which, &mut run)
                .err()
                .map(|err| err.to_string()),
            Some("npm did not return an exact version and integrity for \"pkg\"".to_string())
        );
        let missing = |_: &str| None;
        assert_eq!(
            resolve_npm_package("pkg", &missing, &mut run)
                .err()
                .map(|err| err.to_string()),
            Some("npm is required to lock \"pkg\"".to_string())
        );
        assert_eq!(
            resolve_npm_package("a/b", &which, &mut run)
                .err()
                .map(|err| err.to_string()),
            Some("unsupported npm package locator \"a/b\"".to_string())
        );
    }

    #[test]
    fn pypi_sorts_the_file_digests_it_pins() {
        let asked = std::cell::RefCell::new(String::new());
        let mut fetch = |endpoint: &str| {
            asked.borrow_mut().push_str(endpoint);
            Ok(
                r#"{"info":{"version":"1.0"},"urls":[{"digests":{"sha256":"bbb"}},{"digests":{"sha256":"aaa"}},{"digests":{"sha256":""}}]}"#
                    .as_bytes()
                    .to_vec(),
            )
        };
        let (resolved, digest) = resolve_pypi_package("pkg[x]==1.0", &mut fetch).expect("resolved");
        assert_eq!(resolved, "pkg[x]==1.0");
        assert_eq!(
            digest,
            digest_text("aaa\nbbb"),
            "an empty digest is not a file"
        );
        assert_eq!(
            asked.borrow().as_str(),
            "https://pypi.org/pypi/pkg/1.0/json"
        );

        let mut latest = |endpoint: &str| {
            asked.replace(endpoint.to_string());
            Ok(
                r#"{"info":{"version":"2.0"},"urls":[{"digests":{"sha256":"a"}}]}"#
                    .as_bytes()
                    .to_vec(),
            )
        };
        assert!(resolve_pypi_package("pkg", &mut latest).is_ok());
        assert_eq!(asked.borrow().as_str(), "https://pypi.org/pypi/pkg/json");
        assert_eq!(
            resolve_pypi_package("pkg==2.4.*", &mut latest)
                .err()
                .map(|err| err.to_string()),
            Some(
                "uvx locator \"pkg==2.4.*\" uses a wildcard version; pin one exact version"
                    .to_string()
            )
        );
        let mut mismatch = |_: &str| {
            Ok(
                r#"{"info":{"version":"3.0"},"urls":[{"digests":{"sha256":"a"}}]}"#
                    .as_bytes()
                    .to_vec(),
            )
        };
        assert_eq!(
            resolve_pypi_package("pkg==1.0", &mut mismatch)
                .err()
                .map(|err| err.to_string()),
            Some("PyPI resolved \"pkg==1.0\" to unexpected version \"3.0\"".to_string())
        );
    }

    #[test]
    fn a_git_ref_is_resolved_past_the_operand_marker() {
        let which = |program: &str| Some(format!("/usr/bin/{program}"));
        let commit = "a".repeat(40);
        let asked: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::new(Vec::new());
        let mut run = |program: &str, argv: &[&str]| {
            asked.borrow_mut().push(
                std::iter::once(program.to_string())
                    .chain(argv.iter().map(|arg| arg.to_string()))
                    .collect(),
            );
            Ok(format!("{commit}\trefs/heads/main\n"))
        };
        let (resolved, digest) =
            resolve_git_locator("git+https://x/y@main", &which, &mut run).expect("resolved");
        assert_eq!(resolved, commit);
        assert_eq!(digest, digest_text(&commit));
        assert_eq!(
            asked.borrow()[0],
            args(&["/usr/bin/git", "ls-remote", "--", "https://x/y", "main"])
        );

        let whole =
            resolve_git_locator(&format!("git+https://x/y@{commit}"), &which, &mut |_, _| {
                panic!("a full commit needs no network")
            })
            .expect("commit");
        assert_eq!(whole.0, commit);

        assert_eq!(
            resolve_git_locator("git+https://x/y", &which, &mut run)
                .err()
                .map(|err| err.to_string()),
            Some("git launcher locator \"git+https://x/y\" requires an explicit ref".to_string())
        );
        assert_eq!(
            resolve_git_locator("git+/srv/repo@main", &which, &mut run)
                .err()
                .map(|err| err.to_string()),
            Some("git launcher locator \"git+/srv/repo@main\" must name an https://, ssh:// or git:// remote; http:// and local paths are refused".to_string())
        );
        let mut junk = |_: &str, _: &[&str]| Ok("not-a-commit\trefs/heads/main\n".to_string());
        assert_eq!(
            resolve_git_locator("git+ssh://x/y@main", &which, &mut junk)
                .err()
                .map(|err| err.to_string()),
            Some("git ref \"git+ssh://x/y@main\" did not resolve to one exact commit".to_string())
        );
    }

    #[test]
    fn a_prepared_lock_records_the_digest_of_the_locator_it_resolved() {
        struct Store;
        impl LauncherStore for Store {
            fn workspace_fingerprint(&self) -> String {
                "workspace-fp".to_string()
            }
            fn get_launcher_lock(
                &self,
                _server: &str,
                _locator: &str,
            ) -> Result<Option<LauncherLock>, String> {
                Ok(None)
            }
        }
        let spec = Spec {
            name: "docs".to_string(),
            command: "npx".to_string(),
            args: args(&["-y", "some-server"]),
            ..Default::default()
        };
        let (spec, lock) = prepare_persistent_launcher(spec, &Store, |locator| {
            Ok((format!("{}@1.0.0", locator.value), digest_text("sha512-a")))
        })
        .expect("prepared")
        .expect("mutable");
        assert_eq!(lock.server, "docs");
        assert_eq!(lock.workspace, "workspace-fp");
        assert_eq!(lock.locator, digest_text("some-server"));
        assert_eq!(lock.content_sha256, digest_text("sha512-a"));
        assert_eq!(spec.launch_args, args(&["-y", "some-server@1.0.0"]));
        assert!(!spec.launcher_digest.is_empty());

        let pinned = Spec {
            command: "node".to_string(),
            args: args(&["server.js"]),
            ..Default::default()
        };
        assert!(
            prepare_persistent_launcher(pinned, &Store, |_| unreachable!("node is not mutable"))
                .expect("not a launcher")
                .is_none()
        );
        let nameless = Spec {
            command: "npx".to_string(),
            args: args(&["-y"]),
            ..Default::default()
        };
        assert_eq!(
            prepare_persistent_launcher(nameless, &Store, |_| unreachable!("nothing to resolve"))
                .err()
                .map(|err| err.to_string()),
            Some("npx package locator was not found".to_string())
        );
    }

    #[test]
    fn a_stored_lock_forces_the_cached_artifact_and_a_missing_one_is_an_ordinary_start() {
        struct Store {
            held: Option<LauncherLock>,
        }
        impl LauncherStore for Store {
            fn workspace_fingerprint(&self) -> String {
                "workspace-fp".to_string()
            }
            fn get_launcher_lock(
                &self,
                _server: &str,
                locator: &str,
            ) -> Result<Option<LauncherLock>, String> {
                assert_eq!(locator, digest_text("some-server"));
                Ok(self.held.clone())
            }
        }
        let spec = Spec {
            name: "docs".to_string(),
            command: "npx".to_string(),
            args: args(&["-y", "some-server"]),
            ..Default::default()
        };
        let held = lock("docs", "workspace-fp", "L", "some-server@1.0.0", "sha");
        let started = apply_stored_launcher_lock(
            spec.clone(),
            Some(&Store {
                held: Some(held.clone()),
            }),
        )
        .expect("stored lock");
        assert_eq!(
            started.launch_args,
            args(&["-y", "--offline", "some-server@1.0.0"])
        );
        assert_eq!(
            started.launcher_identity_args,
            args(&["-y", "some-server@1.0.0"])
        );

        let absent = apply_stored_launcher_lock(spec.clone(), Some(&Store { held: None }))
            .expect("no lock is not a failure");
        assert_eq!(absent, spec, "a missing lock degrades to a normal start");

        let already = Spec {
            launcher_digest: "pinned".to_string(),
            ..spec.clone()
        };
        assert_eq!(
            apply_stored_launcher_lock(already.clone(), Some(&Store { held: Some(held) }))
                .expect("an already-pinned spec is left alone"),
            already
        );
        assert_eq!(
            apply_stored_launcher_lock(spec, None).expect("no manager is an ordinary start"),
            Spec {
                name: "docs".to_string(),
                command: "npx".to_string(),
                args: args(&["-y", "some-server"]),
                ..Default::default()
            }
        );
    }

    #[test]
    fn the_fingerprint_bytes_are_the_measured_go_encoder_output() {
        assert_eq!(
            digest_text("sha256-abc"),
            "ebf5465ab0550f30961c3acd5eaa22cb0bad604a8638b0c44c2692c42cd4fcfe"
        );
        assert_eq!(
            launcher_lock_fingerprint(&lock("s", "w", "L", "R", "D")),
            "99649d8c1705b4c26fa77869de076a39f1a3fa085ebe3fc9d686a9c4d8828ecb"
        );
        assert_eq!(
            launcher_lock_fingerprint(&lock("a\"b", "", "\u{1}", "R", "D")),
            digest_text(
                "{\"Server\":\"a\\\"b\",\"Workspace\":\"\",\"Locator\":\"\\u0001\",\"ResolvedVersion\":\"R\",\"ContentSHA256\":\"D\"}"
            ),
            "Go marshals a control rune as four hex digits, so a quote cannot move the digest"
        );
    }

    #[test]
    fn a_persistent_store_round_trips_upserts_and_scopes_by_workspace() {
        let home = tempfile::tempdir().expect("temp home");
        let store =
            PersistentLauncherStore::new(home.path().to_str().expect("home utf8"), "/ws/one");
        let locator = digest_text("some-server");
        let pinned = LauncherLock {
            server: "docs".to_owned(),
            workspace: store.workspace_fingerprint(),
            locator: locator.clone(),
            resolved_version: "some-server@1.0.0".to_owned(),
            content_sha256: "sha".to_owned(),
        };
        store.put_launcher_lock(&pinned).expect("stored");

        let loaded = store
            .get_launcher_lock("docs", &locator)
            .expect("read")
            .expect("lock present");
        assert_eq!(loaded.resolved_version, "some-server@1.0.0");
        assert_eq!(loaded.content_sha256, "sha");

        // An upsert on the same server/locator replaces the record rather than
        // duplicating it.
        let upgraded = LauncherLock {
            resolved_version: "some-server@1.1.0".to_owned(),
            content_sha256: "sha2".to_owned(),
            ..pinned.clone()
        };
        store.put_launcher_lock(&upgraded).expect("upserted");
        let reloaded = store
            .get_launcher_lock("docs", &locator)
            .expect("read")
            .expect("lock still present");
        assert_eq!(reloaded.resolved_version, "some-server@1.1.0");
        assert_eq!(reloaded.content_sha256, "sha2");

        // A store bound to another workspace does not see this workspace's lock.
        let other =
            PersistentLauncherStore::new(home.path().to_str().expect("home utf8"), "/ws/two");
        assert!(
            other
                .get_launcher_lock("docs", &locator)
                .expect("read")
                .is_none()
        );
        assert!(
            store
                .get_launcher_lock("docs", "absent-locator")
                .expect("read")
                .is_none()
        );

        // A record missing an identity field is refused before the write.
        let incomplete = LauncherLock {
            resolved_version: String::new(),
            ..pinned
        };
        assert!(store.put_launcher_lock(&incomplete).is_err());
    }

    #[test]
    fn the_state_file_persists_a_versioned_record_on_disk() {
        let home = tempfile::tempdir().expect("temp home");
        let store =
            PersistentLauncherStore::new(home.path().to_str().expect("home utf8"), "/ws/one");
        let locator = digest_text("some-server");
        store
            .put_launcher_lock(&LauncherLock {
                server: "docs".to_owned(),
                workspace: store.workspace_fingerprint(),
                locator: locator.clone(),
                resolved_version: "some-server@1.0.0".to_owned(),
                content_sha256: "sha".to_owned(),
            })
            .expect("stored");

        let body = std::fs::read(store_path(&home)).expect("state file written");
        let state: StoreState = serde_json::from_slice(&body).expect("state decodes");
        assert_eq!(state.version, STORE_VERSION);
        assert_eq!(state.launcher_locks.len(), 1);
        let record = &state.launcher_locks[0];
        assert_eq!(record.server, "docs");
        assert_eq!(record.locator, locator);
        assert!(
            !record.updated_at.is_empty(),
            "the record stamps its save time"
        );
    }

    #[test]
    fn a_held_state_lock_blocks_a_second_writer_until_release() {
        let home = tempfile::tempdir().expect("temp home");
        let store =
            PersistentLauncherStore::new(home.path().to_str().expect("home utf8"), "/ws/one");
        let held = filelock::try_acquire(&store.lock_path()).expect("first lock held");

        let contended = store.put_launcher_lock(&LauncherLock {
            server: "docs".to_owned(),
            workspace: store.workspace_fingerprint(),
            locator: digest_text("some-server"),
            resolved_version: "some-server@1.0.0".to_owned(),
            content_sha256: "sha".to_owned(),
        });
        assert!(
            contended.is_err(),
            "a second writer waits on the cross-process lock and refuses the save"
        );

        drop(held);
        store
            .put_launcher_lock(&LauncherLock {
                server: "docs".to_owned(),
                workspace: store.workspace_fingerprint(),
                locator: digest_text("some-server"),
                resolved_version: "some-server@1.0.0".to_owned(),
                content_sha256: "sha".to_owned(),
            })
            .expect("the save proceeds after release");
    }

    #[test]
    fn connect_with_store_applies_the_stored_lock_before_recording() {
        use super::super::lifecycle::Host;

        struct MemoryStore {
            held: Option<LauncherLock>,
        }
        impl LauncherStore for MemoryStore {
            fn workspace_fingerprint(&self) -> String {
                "workspace-fp".to_owned()
            }
            fn get_launcher_lock(
                &self,
                _server: &str,
                _locator: &str,
            ) -> Result<Option<LauncherLock>, String> {
                Ok(self.held.clone())
            }
        }

        let spec = Spec {
            name: "docs".to_owned(),
            command: "npx".to_owned(),
            args: args(&["-y", "some-server"]),
            ..Default::default()
        };
        let held = lock("docs", "workspace-fp", "L", "some-server@1.0.0", "sha");
        let mut host = Host::new();
        host.connect_with_store(spec, Some(&MemoryStore { held: Some(held) }))
            .expect("connect applies the stored lock");

        let recorded = host.get("docs").expect("server recorded");
        assert_eq!(
            recorded.spec.launch_args,
            args(&["-y", "--offline", "some-server@1.0.0"])
        );
    }

    fn store_path(home: &tempfile::TempDir) -> PathBuf {
        PersistentLauncherStore::state_path(home.path().to_str().expect("home utf8"))
    }
}
