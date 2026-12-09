//! Loopback transport plumbing for ACP clients attaching to a running Studio.
//!
//! The protocol crate stays transport-agnostic: frame codecs, JSON-RPC types,
//! and dispatch traits live elsewhere. This module owns the facts every ACP
//! transport must agree on — loopback-only binding, the per-launch token, the
//! endpoint file the attach shim reads, connection limits, and the typed
//! reasons an attach can refuse. It pulls in no async runtime and no network
//! listener; those live in the frontends that embed this crate.

use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Endpoint file name inside the Reasonix state home.
pub const ENDPOINT_FILE_NAME: &str = "acp.json";
/// Concurrent inbound ACP connections a Studio host accepts.
pub const MAX_CONNECTIONS: usize = 4;
/// Idle gap after which a connection with no frames is reclaimed.
pub const IDLE_TIMEOUT_SECS: u64 = 300;
/// Handshake token entropy, 32 bytes rendered as 64 hex characters.
pub const TOKEN_BYTES: usize = 32;
/// Schema version written into the endpoint file.
pub const ENDPOINT_SCHEMA_VERSION: u32 = 1;

/// Which side of an ACP channel a connection speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportKind {
    /// Editor host spawns the process and talks over stdin/stdout.
    Stdio,
    /// Editor shim attaches to a running Studio over a loopback socket/pipe.
    Loopback,
}

/// What the attach shim needs to reach the Studio-hosted ACP service. Written
/// by the host, read by `reasonix-rs acp --attach`. No provider key, model, or
/// other secret rides in this file: the token alone gates loopback access.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EndpointInfo {
    /// Schema version of this record.
    pub version: u32,
    /// Transport the endpoint listens on.
    pub transport: TransportKind,
    /// Loopback endpoint, e.g. `127.0.0.1:54321`; a pipe/socket name otherwise.
    pub endpoint: String,
    /// Per-launch bearer token the client must present on handshake.
    pub token: String,
    /// Host process pid, so a shim can tell a live host from a stale file.
    pub pid: u32,
    /// Unix epoch seconds when the host wrote this record.
    pub started_at: u64,
}

impl EndpointInfo {
    /// Builds the loopback record for this process.
    pub fn loopback(endpoint: String, token: String) -> Self {
        let started_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Self {
            version: ENDPOINT_SCHEMA_VERSION,
            transport: TransportKind::Loopback,
            endpoint,
            token,
            pid: std::process::id(),
            started_at,
        }
    }
}

/// Mints a fresh per-launch token: 32 CSPRNG bytes as 64 lowercase hex chars.
pub fn mint_token() -> String {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).expect("getrandom fills the token buffer");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// True when `host` names the loopback interface: `localhost`, a loopback
/// IPv4 (127.0.0.0/8), or `::1`. Checked structurally by parsing the address,
/// never by matching a text spell-list.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    if host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|addr| addr.is_loopback())
}

/// Refuses a bind address that is not loopback. The ACP service must never
/// listen on an outward interface; the token gates loopback peers only.
pub fn ensure_loopback_host(host: &str) -> Result<(), BindRefusal> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err(BindRefusal::Empty);
    }
    if !is_loopback_host(trimmed) {
        return Err(BindRefusal::NonLoopback(trimmed.to_owned()));
    }
    Ok(())
}

/// Why a loopback bind was refused.
#[derive(Debug, thiserror::Error)]
pub enum BindRefusal {
    #[error("bind address is empty")]
    Empty,
    #[error("refusing to bind non-loopback address: {0}")]
    NonLoopback(String),
}

/// Full path of the endpoint record inside `state_dir`.
pub fn endpoint_file_path(state_dir: &Path) -> PathBuf {
    state_dir.join(ENDPOINT_FILE_NAME)
}

/// Writes the endpoint record with restrictive permissions: 0600 on Unix;
/// the inherited ACL is stripped on Windows (best-effort, see module note).
pub fn write_endpoint_file(state_dir: &Path, info: &EndpointInfo) -> io::Result<PathBuf> {
    fs::create_dir_all(state_dir)?;
    let path = endpoint_file_path(state_dir);
    let body = serde_json::to_vec_pretty(info).expect("endpoint record serializes");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true).mode(0o600);
        let mut file = opts.open(&path)?;
        io::Write::write_all(&mut file, &body)?;
        file.sync_all()?;
    }
    #[cfg(windows)]
    {
        fs::write(&path, &body)?;
        restrict_windows_acl(&path);
    }
    Ok(path)
}

#[cfg(windows)]
fn restrict_windows_acl(path: &Path) {
    // Drop inherited ACEs and grant only the current user. icacls failures are
    // non-fatal: the state directory itself is user-private. The strict DACL
    // assertion a windows-crate port would give is a follow-up (see PR Risk).
    let user = std::env::var("USERNAME").unwrap_or_default();
    if user.is_empty() {
        return;
    }
    let _ = std::process::Command::new("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("{user}:F"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Reads the endpoint record back.
pub fn read_endpoint_file(state_dir: &Path) -> io::Result<EndpointInfo> {
    let path = endpoint_file_path(state_dir);
    let body = fs::read(&path)?;
    serde_json::from_slice(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Removes the endpoint record; a missing file is already the removed state.
pub fn remove_endpoint_file(state_dir: &Path) -> io::Result<()> {
    let path = endpoint_file_path(state_dir);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Why an attach could not resolve a running Studio host.
#[derive(Debug, thiserror::Error)]
pub enum AttachRefusal {
    #[error("ACP service is not running: no endpoint file at {0}")]
    ServiceNotRunning(PathBuf),
    #[error("ACP endpoint file is unreadable: {0}")]
    Corrupt(String),
    #[error("ACP host process {pid} is not alive (stale endpoint file)")]
    StalePid { pid: u32 },
    #[error("ACP endpoint record carries no token")]
    TokenMissing,
    #[error("ACP endpoint record schema version {0} is unsupported")]
    UnsupportedVersion(u32),
}

/// Resolves the endpoint a shim should dial. `alive` answers whether a pid is
/// still running; the caller supplies it so this crate stays free of process
/// FFI. A missing file reports [`AttachRefusal::ServiceNotRunning`]; a file
/// whose pid has exited reports [`AttachRefusal::StalePid`].
pub fn resolve_attach_target(
    state_dir: &Path,
    alive: &dyn Fn(u32) -> bool,
) -> Result<EndpointInfo, AttachRefusal> {
    let path = endpoint_file_path(state_dir);
    if !path.exists() {
        return Err(AttachRefusal::ServiceNotRunning(path));
    }
    let info: EndpointInfo =
        read_endpoint_file(state_dir).map_err(|e| AttachRefusal::Corrupt(e.to_string()))?;
    if info.version != ENDPOINT_SCHEMA_VERSION {
        return Err(AttachRefusal::UnsupportedVersion(info.version));
    }
    if info.token.trim().is_empty() {
        return Err(AttachRefusal::TokenMissing);
    }
    if !alive(info.pid) {
        return Err(AttachRefusal::StalePid { pid: info.pid });
    }
    Ok(info)
}

/// Counts live inbound connections so the host refuses the connection over
/// [`MAX_CONNECTIONS`] instead of queueing it.
#[derive(Debug)]
pub struct ConnectionGovernor {
    active: Mutex<usize>,
    max: usize,
}

impl Default for ConnectionGovernor {
    fn default() -> Self {
        Self::new(MAX_CONNECTIONS)
    }
}

impl ConnectionGovernor {
    pub fn new(max: usize) -> Self {
        Self {
            active: Mutex::new(0),
            max,
        }
    }

    /// Tries to reserve a slot. Returns a guard that releases the slot on drop,
    /// or `None` when the governor is at capacity. The guard owns an Arc clone
    /// so it can outlive the governor reference that reserved it.
    pub fn try_acquire(self: &Arc<Self>) -> Option<ConnectionSlot> {
        let mut active = self.active.lock().ok()?;
        if *active >= self.max {
            return None;
        }
        *active += 1;
        Some(ConnectionSlot {
            governor: Arc::clone(self),
        })
    }

    /// Number of slots currently held.
    pub fn active(&self) -> usize {
        *self.active.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// One reserved governor slot; released when dropped.
pub struct ConnectionSlot {
    governor: Arc<ConnectionGovernor>,
}

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        let mut active = self
            .governor
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *active = active.saturating_sub(1);
    }
}

/// One recorded inbound connection for the Studio settings snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentConnection {
    /// Peer address or pipe name the connection came from.
    pub peer: String,
    /// Unix epoch seconds the connection was accepted.
    pub at: u64,
    /// False when the connection was refused at the governor or handshake.
    pub accepted: bool,
}

/// Capped ring of recent connections the settings page lists.
#[derive(Debug, Default)]
pub struct ConnectionLog {
    entries: Mutex<VecDeque<RecentConnection>>,
    cap: usize,
}

const RECENT_CONNECTION_CAP: usize = 32;

impl ConnectionLog {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            cap: RECENT_CONNECTION_CAP,
        }
    }

    /// Appends a connection, evicting the oldest past the cap.
    pub fn record(&self, entry: RecentConnection) {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        entries.push_back(entry);
        while entries.len() > self.cap {
            entries.pop_front();
        }
    }

    /// Snapshot of the recorded connections, oldest first.
    pub fn recent(&self) -> Vec<RecentConnection> {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state_dir(tag: &str) -> PathBuf {
        let mut suffix = [0u8; 8];
        getrandom::fill(&mut suffix).expect("test suffix");
        let dir = std::env::temp_dir().join(format!(
            "acp-transport-{tag}-{}-{}",
            std::process::id(),
            suffix
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        ));
        fs::create_dir_all(&dir).expect("create test state dir");
        dir
    }

    #[test]
    fn token_is_sixty_four_hex_chars_and_unpredictable() {
        let a = mint_token();
        let b = mint_token();
        assert_eq!(a.len(), TOKEN_BYTES * 2);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn loopback_spellings_pass_and_outward_addresses_refuse() {
        for ok in ["127.0.0.1", "127.0.0.2", "::1", "localhost", "LOCALHOST"] {
            assert!(is_loopback_host(ok), "{ok} should be loopback");
            ensure_loopback_host(ok).expect("{ok} accepted");
        }
        for bad in [
            "",
            "   ",
            "0.0.0.0",
            "10.0.0.5",
            "192.168.1.2",
            "[::]:80",
            "example.com",
        ] {
            assert!(!is_loopback_host(bad), "{bad} should not be loopback");
            assert!(ensure_loopback_host(bad).is_err());
        }
    }

    #[test]
    fn endpoint_file_roundtrips_and_cleans_up() {
        let dir = test_state_dir("roundtrip");
        let info = EndpointInfo::loopback("127.0.0.1:54321".to_owned(), mint_token());
        write_endpoint_file(&dir, &info).expect("write endpoint");
        let back = read_endpoint_file(&dir).expect("read endpoint");
        assert_eq!(back.endpoint, info.endpoint);
        assert_eq!(back.token, info.token);
        assert_eq!(back.pid, info.pid);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(endpoint_file_path(&dir))
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "endpoint file must be 0600");
        }

        remove_endpoint_file(&dir).expect("remove endpoint");
        assert!(!endpoint_file_path(&dir).exists());
        // Removing a missing file stays a success.
        remove_endpoint_file(&dir).expect("remove missing endpoint");
    }

    #[test]
    fn attach_refuses_a_missing_endpoint_file() {
        let dir = test_state_dir("missing");
        let err = resolve_attach_target(&dir, &|_| true).expect_err("missing file");
        assert!(matches!(err, AttachRefusal::ServiceNotRunning(_)));
    }

    #[test]
    fn attach_refuses_a_stale_pid() {
        let dir = test_state_dir("stale");
        write_endpoint_file(
            &dir,
            &EndpointInfo::loopback("127.0.0.1:1".to_owned(), mint_token()),
        )
        .expect("write");
        let err = resolve_attach_target(&dir, &|_| false).expect_err("stale pid");
        assert!(matches!(err, AttachRefusal::StalePid { .. }));
    }

    #[test]
    fn attach_refuses_an_empty_token() {
        let dir = test_state_dir("token");
        let info = EndpointInfo {
            token: String::new(),
            ..EndpointInfo::loopback("127.0.0.1:1".to_owned(), mint_token())
        };
        write_endpoint_file(&dir, &info).expect("write");
        let err = resolve_attach_target(&dir, &|_| true).expect_err("empty token");
        assert!(matches!(err, AttachRefusal::TokenMissing));
    }

    #[test]
    fn attach_refuses_a_corrupt_record() {
        let dir = test_state_dir("corrupt");
        fs::write(endpoint_file_path(&dir), b"{not json").expect("write corrupt");
        let err = resolve_attach_target(&dir, &|_| true).expect_err("corrupt");
        assert!(matches!(err, AttachRefusal::Corrupt(_)));
    }

    #[test]
    fn governor_refuses_past_capacity_and_releases_slots() {
        let governor = Arc::new(ConnectionGovernor::new(2));
        let _a = governor.try_acquire().expect("first slot");
        let _b = governor.try_acquire().expect("second slot");
        assert!(governor.try_acquire().is_none(), "third slot refused");
        assert_eq!(governor.active(), 2);
        drop(_b);
        assert_eq!(governor.active(), 1);
        let _c = governor.try_acquire().expect("slot after release");
    }

    #[test]
    fn connection_log_keeps_the_newest_entries() {
        let log = ConnectionLog::new();
        for i in 0..(RECENT_CONNECTION_CAP + 5) {
            log.record(RecentConnection {
                peer: format!("peer-{i}"),
                at: i as u64,
                accepted: true,
            });
        }
        let recent = log.recent();
        assert_eq!(recent.len(), RECENT_CONNECTION_CAP);
        assert_eq!(recent.first().expect("oldest").peer, "peer-5");
        assert_eq!(recent.last().expect("newest").peer, "peer-36");
    }
}
