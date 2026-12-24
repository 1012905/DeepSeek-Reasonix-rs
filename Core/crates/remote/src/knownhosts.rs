//! Known_hosts verification: parse OpenSSH records, decide a presented host
//! key, and fail closed whenever a key contradicts what is on record. The
//! user's OpenSSH files are read-only; the managed file is written by
//! `knownhosts_managed`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use russh::keys::{Algorithm, HashAlg};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use crate::error::{HostKeyError, HostKeyMismatch, HostKeyRejected, KnownHostLocation};

type HmacSha1 = Hmac<Sha1>;

/// A presented or recorded SSH public key. The store compares these by
/// algorithm and bytes; signature checking belongs to the transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshKeyData {
    pub algorithm: String,
    pub blob: Vec<u8>,
}

impl SshKeyData {
    /// OpenSSH's SHA256 fingerprint: unpadded base64 of the SHA-256 digest.
    pub fn fingerprint(&self) -> String {
        let digest = Sha256::digest(&self.blob);
        format!("SHA256:{}", URL_SAFE_NO_PAD.encode(digest))
    }

    /// The wire form of a known_hosts key field.
    pub fn encoded(&self) -> String {
        BASE64_STANDARD.encode(&self.blob)
    }

    /// The blob is a plausible SSH wire public key: it opens with the
    /// algorithm name in wire form and the rest walks as whole string fields.
    /// x/crypto's parser refuses a record whose type field and blob disagree;
    /// this is the structural equivalent.
    fn is_wire_plausible(&self) -> bool {
        let name = self.algorithm.as_bytes();
        if self.blob.len() < 4 + name.len() {
            return false;
        }
        let be32 =
            |bytes: &[u8]| u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
        if be32(&self.blob[..4]) != name.len() || &self.blob[4..4 + name.len()] != name {
            return false;
        }
        let mut cursor = 4 + name.len();
        let mut fields = 0;
        while cursor < self.blob.len() {
            if self.blob.len() - cursor < 4 {
                return false;
            }
            let len = be32(&self.blob[cursor..cursor + 4]);
            cursor += 4;
            if self.blob.len() - cursor < len {
                return false;
            }
            cursor += len;
            fields += 1;
        }
        fields >= 1
    }
}

/// A first-seen (TOFU) host key awaiting the user's decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyQuestion {
    /// Display label (user@host:port or the book alias).
    pub host: String,
    /// The network address that presented the key.
    pub address: String,
    /// e.g. "ssh-ed25519".
    pub key_type: String,
    pub fingerprint: String,
}

/// Who decides an unknown host key. `(true, ok)` accepts and persists it
/// (trust on first use), `Ok(false)` rejects, `Err` aborts the dial. A policy
/// without a prompt is strict mode: unknown hosts are rejected.
pub trait HostKeyPrompt: Send + Sync {
    fn prompt(&self, question: &HostKeyQuestion) -> Result<bool, String>;
}

/// Observes a key only after the known_hosts check (and, for TOFU, the
/// acceptance and the durable append) succeeded, so an assembly layer can bind
/// capabilities to the peer this transport actually authenticated.
pub trait VerifiedObserver: Send + Sync {
    fn verified(&self, question: &HostKeyQuestion);
}

/// OpenSSH record markers. A `@cert-authority` entry never verifies a plain
/// host key, and a `@revoked` match refuses regardless of other records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownHostMarker {
    CertAuthority,
    Revoked,
}

/// The port an address or pattern without one stands for.
// x/crypto@v0.58.0/ssh/knownhosts/knownhosts.go:296-302.
const DEFAULT_SSH_PORT: &str = "22";

/// One address as the two halves a known_hosts comparison runs on: wildcards
/// apply to the host half, the port half is compared exactly. Go's `addr`.
// x/crypto@v0.58.0/ssh/knownhosts/knownhosts.go:31, :109-111.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostAddr {
    host: String,
    port: String,
}

impl HostAddr {
    /// The halves of a dial target; an address with no port is the default one.
    fn target(address: &str) -> Self {
        let (host, port) = split_host_port(address);
        Self {
            host,
            port: if port.is_empty() {
                DEFAULT_SSH_PORT.to_string()
            } else {
                port
            },
        }
    }

    /// The record form of an address — Go's `Normalize(addr.String())`, bracketed
    /// for every port but 22, a plain hostname included.
    fn normalized(&self) -> String {
        if self.port == DEFAULT_SSH_PORT {
            self.host.clone()
        } else {
            format!("[{}]:{}", self.host, self.port)
        }
    }
}

/// `net.SplitHostPort` for a pattern entry: a bracketed host must close just
/// before the last colon and an unbracketed one may hold neither a colon nor a
/// bracket. `None` is what makes x/crypto fail the whole line, so this does too.
// x/crypto@v0.58.0/ssh/knownhosts/knownhosts.go:289-295.
fn split_pattern_addr(text: &str) -> Option<(&str, &str)> {
    let colon = text.rfind(':')?;
    let (host, port) = text.split_at(colon);
    let port = &port[1..];
    if let Some(inner) = host.strip_prefix('[') {
        let name = inner.strip_suffix(']')?;
        if name.contains(['[', ']']) || port.contains(['[', ']']) {
            return None;
        }
        return Some((name, port));
    }
    if host.contains([':', '[', ']']) || port.contains(['[', ']']) {
        return None;
    }
    Some((host, port))
}

/// One comma entry of a known_hosts host field, after its negation mark.
fn parse_pattern_addr(text: &str) -> Result<HostAddr, ()> {
    match split_pattern_addr(text) {
        Some((host, port)) => Ok(HostAddr {
            host: host.to_string(),
            port: port.to_string(),
        }),
        // A bracketed pattern without a port is not a guessable address.
        None if text.starts_with('[') => Err(()),
        None => Ok(HostAddr {
            host: text.to_string(),
            port: DEFAULT_SSH_PORT.to_string(),
        }),
    }
}

/// x/crypto's known_hosts matcher: `*` ignores separators and `?` takes one
/// byte, and neither matches a host the pattern has run out of bytes for.
// knownhosts.go:78-107; `sshconfig::wildcard_matches` follows OpenSSH's
// file globbing and does match an empty remainder, so it is not the oracle here.
fn pattern_wildcard(pattern: &[u8], host: &[u8]) -> bool {
    let Some((&head, rest)) = pattern.split_first() else {
        return host.is_empty();
    };
    let Some((&first, tail)) = host.split_first() else {
        return false;
    };
    if head == b'*' {
        return rest.is_empty()
            || (0..host.len()).any(|skip| pattern_wildcard(rest, &host[skip..]));
    }
    (head == b'?' || head == first) && pattern_wildcard(rest, tail)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostPattern {
    Plain {
        negated: bool,
        host: String,
        port: String,
    },
    Hashed {
        salt: Vec<u8>,
        hash: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPatterns {
    entries: Vec<HostPattern>,
}

impl HostPatterns {
    /// Parses one known_hosts host field: a comma-separated pattern list where
    /// a `|1|salt|hash` entry carries an HMAC-SHA1 hashed hostname.
    fn parse(field: &str) -> Result<HostPatterns, ()> {
        let mut entries = Vec::new();
        for part in field.split(',') {
            if let Some(rest) = part.strip_prefix("|1|") {
                let mut halves = rest.split('|');
                let (Some(salt), Some(hash), None) = (halves.next(), halves.next(), halves.next())
                else {
                    return Err(());
                };
                let salt = BASE64_STANDARD.decode(salt).map_err(|_| ())?;
                let hash = BASE64_STANDARD.decode(hash).map_err(|_| ())?;
                if salt.is_empty() || hash.len() != 20 {
                    return Err(());
                }
                entries.push(HostPattern::Hashed { salt, hash });
                continue;
            }
            let (negated, pattern) = match part.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, part),
            };
            if pattern.is_empty() || pattern.contains('|') {
                return Err(());
            }
            let addr = parse_pattern_addr(pattern)?;
            entries.push(HostPattern::Plain {
                negated,
                host: addr.host,
                port: addr.port,
            });
        }
        if entries.is_empty() {
            return Err(());
        }
        Ok(HostPatterns { entries })
    }

    /// x/crypto's list semantics: a negated match refuses the list, then any
    /// positive match accepts it.
    fn matches(&self, target: &HostAddr) -> bool {
        if self
            .entries
            .iter()
            .any(|entry| entry.negated() && entry.matches(target))
        {
            return false;
        }
        self.entries.iter().any(|entry| entry.matches(target))
    }
}

impl HostPattern {
    fn negated(&self) -> bool {
        match self {
            HostPattern::Plain { negated, .. } => *negated,
            HostPattern::Hashed { .. } => false,
        }
    }

    fn matches(&self, target: &HostAddr) -> bool {
        match self {
            HostPattern::Plain { host, port, .. } => {
                port == &target.port && pattern_wildcard(host.as_bytes(), target.host.as_bytes())
            }
            HostPattern::Hashed { salt, hash } => {
                let mut mac = HmacSha1::new_from_slice(salt).expect("HMAC accepts any key length");
                mac.update(target.normalized().as_bytes());
                mac.verify_slice(hash).is_ok()
            }
        }
    }
}

/// One parsed known_hosts line, with the file and line number a mismatch has
/// to name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHostRecord {
    pub filename: String,
    pub line: usize,
    pub marker: Option<KnownHostMarker>,
    pub patterns: HostPatterns,
    pub key: SshKeyData,
}

/// One line handed to the parser: a record, a clean blank/comment line, or an
/// unreadable one. `marker` distinguishes an unreadable marker line, which is
/// never skipped, from ordinary corruption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineParse {
    pub line: usize,
    pub record: Option<KnownHostRecord>,
    pub unreadable: bool,
    pub marker: bool,
}

/// Splits `host:port` and `[v6]:port` the way Go's net.SplitHostPort does:
/// no colon means no port, a bare multi-colon host fails and falls back to the
/// whole address with no port.
pub(crate) fn split_host_port(address: &str) -> (String, String) {
    let Some(index) = address.rfind(':') else {
        return (address.to_string(), String::new());
    };
    let (host, port) = address.split_at(index);
    let port = &port[1..];
    if host.starts_with('[') && host.ends_with(']') {
        return (host[1..host.len() - 1].to_string(), port.to_string());
    }
    if host.contains(':') {
        return (address.to_string(), String::new());
    }
    (host.to_string(), port.to_string())
}

/// x/crypto knownhosts.Normalize: the lookup form of an address — port 22 or
/// absent drops the port, any other port is bracketed, IPv6 or not.
pub(crate) fn normalize_address(address: &str) -> String {
    HostAddr::target(address).normalized()
}

/// Parses every line of a known_hosts file. Unreadable lines never produce a
/// record; the caller decides whether that fails the load or is skipped.
pub(crate) fn parse_known_hosts(data: &[u8], filename: &str) -> Vec<LineParse> {
    let mut out = Vec::new();
    for (index, raw) in data.split(|b| *b == b'\n').enumerate() {
        let line = index + 1;
        let text = String::from_utf8_lossy(raw);
        let text = text.trim();
        if text.is_empty() || text.starts_with('#') {
            out.push(LineParse {
                line,
                record: None,
                unreadable: false,
                marker: false,
            });
            continue;
        }
        match parse_line(text, filename, line) {
            Ok(record) => out.push(LineParse {
                line,
                record: Some(record),
                unreadable: false,
                marker: false,
            }),
            Err(marker) => out.push(LineParse {
                line,
                record: None,
                unreadable: true,
                marker,
            }),
        }
    }
    out
}

/// Parses one non-blank line: `[marker] patterns algorithm base64key [comment]`.
/// `Err(marker)` says the line was unreadable and whether it carried a marker.
fn parse_line(text: &str, filename: &str, line: usize) -> Result<KnownHostRecord, bool> {
    let mut fields = text.split_whitespace();
    let mut marker = None;
    let mut patterns_field = fields.next().ok_or(false)?;
    if let Some(name) = patterns_field.strip_prefix('@') {
        marker = Some(match name {
            "cert-authority" => KnownHostMarker::CertAuthority,
            "revoked" => KnownHostMarker::Revoked,
            _ => return Err(true),
        });
        patterns_field = fields.next().ok_or(true)?;
    }
    let algorithm = fields.next().ok_or(marker.is_some())?;
    let blob_field = fields.next().ok_or(marker.is_some())?;
    let patterns = HostPatterns::parse(patterns_field).map_err(|_| marker.is_some())?;
    let blob = BASE64_STANDARD
        .decode(blob_field)
        .map_err(|_| marker.is_some())?;
    if algorithm.is_empty() || blob.is_empty() {
        return Err(marker.is_some());
    }
    let key = SshKeyData {
        algorithm: algorithm.to_string(),
        blob,
    };
    if !key.is_wire_plausible() {
        return Err(marker.is_some());
    }
    Ok(KnownHostRecord {
        filename: filename.to_string(),
        line,
        marker,
        patterns,
        key,
    })
}

/// What the store decided about one presented key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    Match,
    Revoked { locations: Vec<KnownHostLocation> },
    Mismatch { locations: Vec<KnownHostLocation> },
    Unknown,
}

/// The parsed records of every known_hosts file a policy consults.
#[derive(Debug, Clone, Default)]
pub struct KnownHostStore {
    records: Vec<KnownHostRecord>,
}

impl KnownHostStore {
    pub fn push(&mut self, record: KnownHostRecord) {
        self.records.push(record);
    }

    pub fn records(&self) -> &[KnownHostRecord] {
        &self.records
    }

    /// Decides a presented key for a dial address. Mirrors the x/crypto KeyError
    /// contract: any host-matching record makes the key non-promptable, no
    /// matching record leaves it unknown.
    pub fn verify(&self, address: &str, key: &SshKeyData) -> VerifyOutcome {
        // The revoked set is consulted before any host matching and keyed by the
        // key alone: a revocation travels with the key to every host.
        let revoked: Vec<KnownHostLocation> = self
            .records
            .iter()
            .filter(|record| record.marker == Some(KnownHostMarker::Revoked) && record.key == *key)
            .map(location)
            .collect();
        if !revoked.is_empty() {
            return VerifyOutcome::Revoked { locations: revoked };
        }
        let target = HostAddr::target(address);
        let matching: Vec<&KnownHostRecord> = self
            .records
            .iter()
            .filter(|record| record.patterns.matches(&target))
            .collect();
        if matching.is_empty() {
            return VerifyOutcome::Unknown;
        }
        // @cert-authority records certify host certificates, which this slice
        // does not verify; they never match a plain key.
        let verified = matching
            .iter()
            .any(|record| record.marker.is_none() && record.key == *key);
        if verified {
            return VerifyOutcome::Match;
        }
        VerifyOutcome::Mismatch {
            locations: matching.iter().map(|record| location(record)).collect(),
        }
    }

    /// Go's `HostKeyPolicy.HostKeyAlgorithms`: the negotiation key order with the
    /// algorithms recorded for `address` promoted ahead of the defaults, or an
    /// empty list when nothing recorded changes the order. Marker records never
    /// promote, and the strict callback stays the authority for whatever key is
    /// finally negotiated.
    pub fn negotiation_order(&self, address: &str) -> Vec<Algorithm> {
        let target = HostAddr::target(address);
        let mut preferred: Vec<Algorithm> = Vec::new();
        for record in &self.records {
            if record.marker.is_some() || !record.patterns.matches(&target) {
                continue;
            }
            // A name that is not one russh can negotiate (a certificate spelling,
            // say) promotes nothing, exactly as one absent from Go's candidate
            // list does.
            let Ok(algorithm) = record.key.algorithm.parse::<Algorithm>() else {
                continue;
            };
            if !preferred.contains(&algorithm) {
                preferred.push(algorithm.clone());
            }
            // An ssh-rsa public key can sign with SHA-2; the legacy spelling is
            // promoted under its recorded name only, never invented for a key
            // that was not recorded.
            if matches!(algorithm, Algorithm::Rsa { hash: None }) {
                for hash in [Some(HashAlg::Sha512), Some(HashAlg::Sha256)] {
                    let promoted = Algorithm::Rsa { hash };
                    if !preferred.contains(&promoted) {
                        preferred.push(promoted);
                    }
                }
            }
        }
        if preferred.is_empty() {
            return Vec::new();
        }
        let defaults = russh::Preferred::DEFAULT.key;
        let mut ordered: Vec<Algorithm> = defaults
            .iter()
            .filter(|algorithm| preferred.contains(algorithm))
            .cloned()
            .collect();
        if ordered.is_empty() {
            return Vec::new();
        }
        ordered.extend(
            defaults
                .iter()
                .filter(|algorithm| !preferred.contains(algorithm))
                .cloned(),
        );
        ordered
    }
}

fn location(record: &KnownHostRecord) -> KnownHostLocation {
    KnownHostLocation {
        filename: record.filename.clone(),
        line: record.line,
    }
}

/// Verifies presented host keys against the user's OpenSSH known_hosts files
/// (read-only) and a Reasonix-managed file (read-write, TOFU).
#[derive(Clone, Default)]
pub struct HostKeyPolicy {
    system_known_hosts: Vec<PathBuf>,
    managed_path: Option<PathBuf>,
    prompt: Option<Arc<dyn HostKeyPrompt>>,
    verified: Option<Arc<dyn VerifiedObserver>>,
    append_lock: Arc<Mutex<()>>,
}

impl fmt::Debug for HostKeyPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostKeyPolicy")
            .field("system_known_hosts", &self.system_known_hosts)
            .field("managed_path", &self.managed_path)
            .field("prompt", &self.prompt.is_some())
            .field("verified", &self.verified.is_some())
            .finish()
    }
}

impl HostKeyPolicy {
    /// Strict mode: the default OpenSSH files and managed path, no prompt.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_system_known_hosts(mut self, paths: Vec<PathBuf>) -> Self {
        self.system_known_hosts = paths;
        self
    }

    pub fn with_managed_path(mut self, path: Option<PathBuf>) -> Self {
        self.managed_path = path;
        self
    }

    pub fn with_prompt(mut self, prompt: Arc<dyn HostKeyPrompt>) -> Self {
        self.prompt = Some(prompt);
        self
    }

    pub fn with_verified(mut self, verified: Arc<dyn VerifiedObserver>) -> Self {
        self.verified = Some(verified);
        self
    }

    fn system_files(&self) -> Vec<PathBuf> {
        let home = crate::sshconfig::home_dir();
        if !self.system_known_hosts.is_empty() {
            return self
                .system_known_hosts
                .iter()
                .filter_map(|path| {
                    let expanded = home
                        .as_ref()
                        .map(|home| {
                            crate::sshconfig::expand_home(&path.display().to_string(), home)
                        })
                        .unwrap_or_else(|| path.display().to_string());
                    existing_file(Path::new(&expanded))
                })
                .collect();
        }
        let Some(home) = home else {
            return Vec::new();
        };
        let ssh = home.join(".ssh");
        ["known_hosts", "known_hosts2"]
            .into_iter()
            .filter_map(|name| existing_file(&ssh.join(name)))
            .collect()
    }

    fn managed_path(&self) -> Option<PathBuf> {
        Some(
            self.managed_path
                .clone()
                .unwrap_or_else(reasonix_config::remote_known_hosts_path),
        )
    }

    /// Builds the per-host callback: loads the readable files, creates the
    /// managed file if missing, and fails closed on any unreadable system or
    /// marker line.
    pub fn callback(&self, host_label: &str) -> Result<HostKeyCallback, HostKeyError> {
        let managed = self.managed_path();
        let mut files = self.system_files();
        if let Some(path) = &managed {
            if let Err(error) = crate::knownhosts_managed::ensure_managed_file(path) {
                return Err(HostKeyError::Load {
                    message: format!("{}: {error}", path.display()),
                });
            }
            files.push(path.clone());
        }
        let mut store = KnownHostStore::default();
        let mut skipped = Vec::new();
        for path in &files {
            let display = path.display().to_string();
            let data = std::fs::read(path).map_err(|error| HostKeyError::Load {
                message: format!("{display}: {error}"),
            })?;
            let lines = parse_known_hosts(&data, &display);
            let is_managed = managed.as_ref() == Some(path);
            for parsed in lines {
                if !parsed.unreadable {
                    if let Some(record) = parsed.record {
                        store.push(record);
                    }
                    continue;
                }
                // A skipped line trusts nothing; its host is asked about again.
                // A marker line is never skipped: losing one could turn a
                // refusal into an acceptance.
                if !is_managed || parsed.marker {
                    return Err(HostKeyError::Load {
                        message: format!(
                            "{display}:{}: could not parse a known_hosts record",
                            parsed.line
                        ),
                    });
                }
                skipped.push((display.clone(), parsed.line));
            }
        }
        for (file, line) in &skipped {
            tracing::warn!(file = %file, line = line, "remote: ignoring an unreadable known_hosts line; its host will be asked about again");
        }
        Ok(HostKeyCallback {
            host_label: host_label.to_string(),
            store,
            managed_path: managed,
            prompt: self.prompt.clone(),
            verified: self.verified.clone(),
            append_lock: self.append_lock.clone(),
            skipped,
        })
    }
}

fn existing_file(path: &std::path::Path) -> Option<PathBuf> {
    match std::fs::metadata(path) {
        Ok(meta) if !meta.is_dir() => Some(path.to_path_buf()),
        _ => None,
    }
}

/// One host's loaded decision state, returned by `HostKeyPolicy::callback`.
pub struct HostKeyCallback {
    host_label: String,
    store: KnownHostStore,
    managed_path: Option<PathBuf>,
    prompt: Option<Arc<dyn HostKeyPrompt>>,
    verified: Option<Arc<dyn VerifiedObserver>>,
    append_lock: Arc<Mutex<()>>,
    skipped: Vec<(String, usize)>,
}

impl fmt::Debug for HostKeyCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostKeyCallback")
            .field("host_label", &self.host_label)
            .field("records", &self.store.records.len())
            .field("managed_path", &self.managed_path)
            .field("prompt", &self.prompt.is_some())
            .field("verified", &self.verified.is_some())
            .field("skipped", &self.skipped)
            .finish()
    }
}

impl HostKeyCallback {
    /// The key algorithms to advertise, with this host's recorded algorithms
    /// first; empty keeps the transport's own order. Go's
    /// `HostKeyPolicy::HostKeyAlgorithms`, fed into the handshake the way Go
    /// feeds `ssh.ClientConfig.HostKeyAlgorithms`.
    pub fn host_key_algorithms(&self, address: &str) -> Vec<Algorithm> {
        self.store.negotiation_order(address)
    }

    /// Verifies the key a connection presented. `hostname` is the dial address
    /// the record must be written and looked up under, `remote_addr` the
    /// peer address (may be empty).
    pub fn verify(
        &self,
        hostname: &str,
        remote_addr: &str,
        key: &SshKeyData,
    ) -> Result<(), HostKeyError> {
        match self.store.verify(hostname, key) {
            VerifyOutcome::Match => {
                self.notify_verified(hostname, remote_addr, key);
                Ok(())
            }
            VerifyOutcome::Revoked { locations } => Err(HostKeyError::Revoked {
                host: self.host_label.clone(),
                locations,
            }),
            VerifyOutcome::Mismatch { locations } => Err(HostKeyError::Mismatch(HostKeyMismatch {
                host: self.host_label.clone(),
                presented_fingerprint: key.fingerprint(),
                locations,
            })),
            VerifyOutcome::Unknown => self.tofu(hostname, remote_addr, key),
        }
    }

    /// The unreadable managed-file lines the load skipped, as (file, line).
    pub fn skipped_lines(&self) -> &[(String, usize)] {
        &self.skipped
    }

    fn tofu(
        &self,
        hostname: &str,
        remote_addr: &str,
        key: &SshKeyData,
    ) -> Result<(), HostKeyError> {
        let fingerprint = key.fingerprint();
        let Some(prompt) = &self.prompt else {
            return Err(HostKeyError::Rejected(HostKeyRejected {
                host: self.host_label.clone(),
                detail: Some(format!(
                    "unknown host key {fingerprint} (no confirmation available)"
                )),
            }));
        };
        let question = HostKeyQuestion {
            host: self.host_label.clone(),
            address: remote_addr.to_string(),
            key_type: key.algorithm.clone(),
            fingerprint: fingerprint.clone(),
        };
        match prompt.prompt(&question) {
            Err(message) => {
                return Err(HostKeyError::Prompt {
                    host: self.host_label.clone(),
                    message,
                });
            }
            Ok(false) => {
                return Err(HostKeyError::Rejected(HostKeyRejected {
                    host: self.host_label.clone(),
                    detail: None,
                }));
            }
            Ok(true) => {}
        }
        match &self.managed_path {
            None => {} // accepted for this session only
            Some(path) => {
                crate::knownhosts_managed::append_managed(
                    path,
                    hostname,
                    remote_addr,
                    key,
                    &self.append_lock,
                )
                .map_err(|message| HostKeyError::Append { message })?;
            }
        }
        self.notify_verified(hostname, remote_addr, key);
        Ok(())
    }

    fn notify_verified(&self, hostname: &str, remote_addr: &str, key: &SshKeyData) {
        let Some(verified) = &self.verified else {
            return;
        };
        let address = if remote_addr.trim().is_empty() {
            hostname
        } else {
            remote_addr
        };
        verified.verified(&HostKeyQuestion {
            host: self.host_label.clone(),
            address: address.to_string(),
            key_type: key.algorithm.clone(),
            fingerprint: key.fingerprint(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Seq(u64);
    impl Seq {
        fn next(&mut self) -> [u8; 32] {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let mut key = [0u8; 32];
            key[..8].copy_from_slice(&self.0.to_be_bytes());
            for slot in key[8..].chunks_mut(8) {
                self.0 = self
                    .0
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                slot.copy_from_slice(&self.0.to_be_bytes());
            }
            key
        }
    }

    /// A synthetic wire-format public key: the algorithm name and 32 random
    /// bytes wrapped in SSH string fields. Never a real key.
    fn key(seq: &mut Seq, algorithm: &str) -> SshKeyData {
        let raw = seq.next();
        let name = algorithm.as_bytes();
        let mut blob = Vec::with_capacity(4 + name.len() + 4 + raw.len());
        blob.extend_from_slice(&(name.len() as u32).to_be_bytes());
        blob.extend_from_slice(name);
        blob.extend_from_slice(&(raw.len() as u32).to_be_bytes());
        blob.extend_from_slice(&raw);
        SshKeyData {
            algorithm: algorithm.to_string(),
            blob,
        }
    }

    fn write_file(path: &std::path::Path, contents: &str) {
        std::fs::write(path, contents).unwrap();
    }

    /// Tests never consult the real home: one process-wide empty file stands
    /// in for the system known_hosts set.
    fn empty_system_file() -> PathBuf {
        use std::sync::OnceLock;
        static FILE: OnceLock<PathBuf> = OnceLock::new();
        FILE.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("known_hosts");
            std::fs::write(&path, b"").unwrap();
            std::mem::forget(dir);
            path
        })
        .clone()
    }

    fn policy_with(files: Vec<PathBuf>, managed: Option<PathBuf>) -> HostKeyPolicy {
        let files = if files.is_empty() {
            vec![empty_system_file()]
        } else {
            files
        };
        HostKeyPolicy::new()
            .with_system_known_hosts(files)
            .with_managed_path(managed)
    }

    struct CountingPrompt {
        calls: AtomicUsize,
        accept: bool,
        fail: bool,
    }

    impl HostKeyPrompt for CountingPrompt {
        fn prompt(&self, _question: &HostKeyQuestion) -> Result<bool, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err("prompt backend unavailable".to_string())
            } else {
                Ok(self.accept)
            }
        }
    }

    struct RecordingVerified {
        questions: Mutex<Vec<HostKeyQuestion>>,
    }

    impl VerifiedObserver for RecordingVerified {
        fn verified(&self, question: &HostKeyQuestion) {
            self.questions.lock().unwrap().push(question.clone());
        }
    }

    #[test]
    fn recorded_algorithms_precede_defaults_without_widening_trust() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(31);
        let known = key(&mut seq, "ssh-ed25519");
        let rsa = key(&mut seq, "ssh-rsa");
        write_file(
            &file,
            &format!(
                "good.example {} {}\nrsa.example {} {}\n@cert-authority ca.example {} {}\n@revoked revoked.example {} {}\n",
                known.algorithm,
                known.encoded(),
                rsa.algorithm,
                rsa.encoded(),
                known.algorithm,
                known.encoded(),
                known.algorithm,
                known.encoded()
            ),
        );
        let callback = policy_with(vec![file], None)
            .callback("good.example")
            .unwrap();
        let order = callback.host_key_algorithms("good.example:22");
        assert_eq!(order[0], Algorithm::Ed25519);
        assert_eq!(order.len(), russh::Preferred::DEFAULT.key.len());
        let rsa_order = callback.host_key_algorithms("rsa.example:22");
        assert!(matches!(rsa_order[0], Algorithm::Rsa { hash: Some(_) }));
        for address in [
            "unknown.example:22",
            "ca.example:22",
            "revoked.example:22",
            "good.example:2222",
        ] {
            assert!(callback.host_key_algorithms(address).is_empty());
        }
        assert!(callback.verify("good.example", "", &rsa).is_err());
    }

    #[test]
    fn fingerprint_is_unpadded_base64_sha256() {
        let mut seq = Seq(1);
        let key = key(&mut seq, "ssh-ed25519");
        let fingerprint = key.fingerprint();
        assert!(fingerprint.starts_with("SHA256:"));
        let body = fingerprint.trim_start_matches("SHA256:");
        assert!(!body.contains('='));
        assert_eq!(
            URL_SAFE_NO_PAD.decode(body).unwrap(),
            Sha256::digest(&key.blob).to_vec()
        );
    }

    #[test]
    fn normalize_matches_knownhosts_semantics() {
        assert_eq!(normalize_address("example.test:22"), "example.test");
        assert_eq!(normalize_address("example.test"), "example.test");
        // x/crypto's Normalize brackets every port but 22, plain hostnames
        // included (knownhosts.go:450-467), which is the shape OpenSSH writes.
        assert_eq!(
            normalize_address("example.test:2222"),
            "[example.test]:2222"
        );
        assert_eq!(
            normalize_address("[example.test]:2222"),
            "[example.test]:2222"
        );
        assert_eq!(normalize_address("[fe80::1]:2222"), "[fe80::1]:2222");
        assert_eq!(normalize_address("::1"), "::1");
        assert_eq!(
            split_host_port("[fe80::1]:22"),
            ("fe80::1".into(), "22".into())
        );
        assert_eq!(split_host_port("::1"), ("::1".into(), String::new()));
    }

    #[test]
    fn a_mismatch_is_a_typed_refusal_naming_the_records() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(7);
        let known = key(&mut seq, "ssh-ed25519");
        let other = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!("good.example {} {}\n", known.algorithm, known.encoded()),
        );
        let callback = policy_with(vec![file.clone()], Some(dir.path().join("managed")))
            .callback("user@good.example");
        let error = callback
            .unwrap()
            .verify("good.example", "", &other)
            .unwrap_err();
        let HostKeyError::Mismatch(mismatch) = error else {
            panic!("expected Mismatch, got {error:?}");
        };
        assert_eq!(mismatch.host, "user@good.example");
        assert_eq!(mismatch.presented_fingerprint, other.fingerprint());
        assert_eq!(
            mismatch.locations,
            vec![KnownHostLocation {
                filename: file.display().to_string(),
                line: 1
            }]
        );
    }

    #[test]
    fn a_mismatch_across_algorithms_is_still_a_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(11);
        let known = key(&mut seq, "ssh-ed25519");
        let presented = key(&mut seq, "ecdsa-sha2-nistp256");
        write_file(
            &file,
            &format!("good.example {} {}\n", known.algorithm, known.encoded()),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("good.example")
            .unwrap();
        let outcome = callback.verify("good.example", "", &presented);
        assert!(matches!(outcome, Err(HostKeyError::Mismatch(_))));
    }

    #[test]
    fn a_changed_key_is_never_promptable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let managed = dir.path().join("managed");
        let mut seq = Seq(13);
        let known = key(&mut seq, "ssh-ed25519");
        let other = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!("good.example {} {}\n", known.algorithm, known.encoded()),
        );
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: false,
        });
        let callback = policy_with(vec![file], Some(managed))
            .with_prompt(prompt.clone())
            .callback("good.example")
            .unwrap();
        assert!(matches!(
            callback.verify("good.example", "", &other),
            Err(HostKeyError::Mismatch(_))
        ));
        assert_eq!(prompt.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn two_files_with_conflicts_name_both_records() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("known_hosts");
        let second = dir.path().join("known_hosts2");
        let mut seq = Seq(17);
        let known = key(&mut seq, "ssh-ed25519");
        let other = key(&mut seq, "ssh-ed25519");
        let line = format!("good.example {} {}\n", known.algorithm, known.encoded());
        write_file(&first, &line);
        write_file(&second, &line);
        let callback = policy_with(
            vec![first.clone(), second.clone()],
            Some(dir.path().join("managed")),
        )
        .callback("good.example")
        .unwrap();
        let HostKeyError::Mismatch(mismatch) =
            callback.verify("good.example", "", &other).unwrap_err()
        else {
            panic!("expected Mismatch");
        };
        assert_eq!(
            mismatch.locations,
            vec![
                KnownHostLocation {
                    filename: first.display().to_string(),
                    line: 1
                },
                KnownHostLocation {
                    filename: second.display().to_string(),
                    line: 1
                },
            ]
        );
    }

    #[test]
    fn an_unknown_key_is_decided_by_the_prompt_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(19);
        let presented = key(&mut seq, "ssh-ed25519");
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: false,
        });
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(prompt.clone())
            .callback("new.example")
            .unwrap();
        callback.verify("new.example:22", "", &presented).unwrap();
        assert_eq!(prompt.calls.load(Ordering::SeqCst), 1);
        let body = std::fs::read_to_string(&managed).unwrap();
        assert_eq!(
            body,
            format!(
                "new.example {} {}\n",
                presented.algorithm,
                presented.encoded()
            )
        );
        // A strict policy (no prompt) over the same managed file now verifies.
        let strict = policy_with(vec![], Some(managed))
            .callback("new.example")
            .unwrap();
        strict.verify("new.example", "", &presented).unwrap();
    }

    #[test]
    fn a_port_2222_host_is_persisted_in_bracketed_lookup_form() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(23);
        let presented = key(&mut seq, "ssh-ed25519");
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(Arc::new(CountingPrompt {
                calls: AtomicUsize::new(0),
                accept: true,
                fail: false,
            }))
            .callback("new.example")
            .unwrap();
        callback.verify("new.example:2222", "", &presented).unwrap();
        let body = std::fs::read_to_string(&managed).unwrap();
        assert!(body.starts_with("[new.example]:2222 "));
        let strict = policy_with(vec![], Some(managed))
            .callback("new.example")
            .unwrap();
        strict.verify("new.example:2222", "", &presented).unwrap();
    }

    #[test]
    fn an_unknown_key_without_a_prompt_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(29);
        let presented = key(&mut seq, "ssh-ed25519");
        let callback = policy_with(vec![], Some(managed.clone()))
            .callback("new.example")
            .unwrap();
        let error = callback.verify("new.example", "", &presented).unwrap_err();
        assert!(matches!(error, HostKeyError::Rejected(_)));
        assert!(std::fs::read(&managed).unwrap().is_empty());
    }

    #[test]
    fn a_declined_key_is_rejected_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(31);
        let presented = key(&mut seq, "ssh-ed25519");
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: false,
            fail: false,
        });
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(prompt)
            .callback("new.example")
            .unwrap();
        assert!(matches!(
            callback.verify("new.example", "", &presented),
            Err(HostKeyError::Rejected(_))
        ));
        assert!(std::fs::read(&managed).unwrap().is_empty());
    }

    #[test]
    fn an_unrecordable_address_is_trusted_for_the_session_only() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(67);
        let presented = key(&mut seq, "ssh-ed25519");
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: false,
        });
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(prompt)
            .callback("bad host")
            .unwrap();
        callback
            .verify("bad host:22", "other,bad:22", &presented)
            .unwrap();
        assert!(std::fs::read(&managed).unwrap().is_empty());
    }

    #[test]
    fn a_failed_prompt_aborts_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(37);
        let presented = key(&mut seq, "ssh-ed25519");
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: true,
        });
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(prompt)
            .callback("new.example")
            .unwrap();
        let error = callback.verify("new.example", "", &presented).unwrap_err();
        assert!(matches!(error, HostKeyError::Prompt { .. }));
        assert!(std::fs::read(&managed).unwrap().is_empty());
    }

    #[test]
    fn a_verified_observation_only_fires_after_the_check() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let managed = dir.path().join("managed");
        let mut seq = Seq(41);
        let known = key(&mut seq, "ssh-ed25519");
        let other = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!("good.example {} {}\n", known.algorithm, known.encoded()),
        );
        let observer = Arc::new(RecordingVerified {
            questions: Mutex::new(Vec::new()),
        });
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: false,
        });
        let callback = policy_with(vec![file], Some(managed))
            .with_prompt(prompt)
            .with_verified(observer.clone())
            .callback("good.example")
            .unwrap();
        assert!(matches!(
            callback.verify("good.example", "", &other),
            Err(HostKeyError::Mismatch(_))
        ));
        assert!(observer.questions.lock().unwrap().is_empty());
        callback.verify("good.example", "", &known).unwrap();
        let questions = observer.questions.lock().unwrap();
        assert_eq!(questions.len(), 1);
        assert_eq!(questions[0].host, "good.example");
        assert_eq!(questions[0].key_type, "ssh-ed25519");
        assert_eq!(questions[0].fingerprint, known.fingerprint());
    }

    #[test]
    fn a_revoked_record_refuses_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(43);
        let revoked = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!(
                "@revoked good.example {} {}\n",
                revoked.algorithm,
                revoked.encoded()
            ),
        );
        let callback = policy_with(vec![file.clone()], Some(dir.path().join("managed")))
            .callback("good.example")
            .unwrap();
        let error = callback.verify("good.example", "", &revoked).unwrap_err();
        let HostKeyError::Revoked { host, locations } = error else {
            panic!("expected Revoked, got {error:?}");
        };
        assert_eq!(host, "good.example");
        assert_eq!(
            locations,
            vec![KnownHostLocation {
                filename: file.display().to_string(),
                line: 1
            }]
        );
    }

    #[test]
    fn a_cert_authority_record_never_verifies_a_plain_key() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(47);
        let ca = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!(
                "@cert-authority *.example {} {}\n",
                ca.algorithm,
                ca.encoded()
            ),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("host.example")
            .unwrap();
        let error = callback.verify("host.example", "", &ca).unwrap_err();
        assert!(matches!(error, HostKeyError::Mismatch(_)));
    }

    #[test]
    fn a_hashed_record_matches_only_its_hashed_host() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(53);
        let known = key(&mut seq, "ssh-ed25519");
        let salt = b"salt-16-bytes-ok.";
        let mut mac = HmacSha1::new_from_slice(salt).unwrap();
        mac.update(b"hashed.example");
        let hash = mac.finalize().into_bytes();
        let line = format!(
            "|1|{}|{} {} {}\n",
            BASE64_STANDARD.encode(salt),
            BASE64_STANDARD.encode(hash),
            known.algorithm,
            known.encoded()
        );
        write_file(&file, &line);
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("hashed.example")
            .unwrap();
        callback.verify("hashed.example", "", &known).unwrap();
        let other = key(&mut seq, "ssh-ed25519");
        let error = callback
            .verify("elsewhere.example", "", &other)
            .unwrap_err();
        assert!(matches!(error, HostKeyError::Rejected(_)));
    }

    /// One `|1|salt|hash` record whose hash runs over `preimage`, the way
    /// `hashHost(Normalize(addr.String()), salt)` does.
    fn hashed_line(salt: &[u8], preimage: &[u8], known: &SshKeyData) -> String {
        let mut mac = HmacSha1::new_from_slice(salt).unwrap();
        mac.update(preimage);
        format!(
            "|1|{}|{} {} {}\n",
            BASE64_STANDARD.encode(salt),
            BASE64_STANDARD.encode(mac.finalize().into_bytes()),
            known.algorithm,
            known.encoded()
        )
    }

    #[test]
    fn a_bracketed_pattern_matches_the_port_it_names() {
        // x/crypto splits `[host]:port` into its two halves (knownhosts.go:291-295)
        // and compares them separately (:109-111), so this is the record OpenSSH
        // writes for a non-default port and it has to be honored.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(101);
        let known = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!(
                "[good.example]:2222 {} {}\n",
                known.algorithm,
                known.encoded()
            ),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("user@good.example")
            .unwrap();
        callback
            .verify("good.example:2222", "", &known)
            .expect("the bracketed record covers its port");
        // The same record says nothing about port 22, so that host is still
        // unknown and strict mode refuses it.
        assert!(
            matches!(
                callback.verify("good.example", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "a bracketed record must not vouch for the default port"
        );
    }

    #[test]
    fn a_bracketed_wildcard_applies_to_the_host_half_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(103);
        let known = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!(
                "[*.example.com]:2222 {} {}\n",
                known.algorithm,
                known.encoded()
            ),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("db.example.com")
            .unwrap();
        callback
            .verify("db.example.com:2222", "", &known)
            .expect("the wildcard covers the host half");
        assert!(
            matches!(
                callback.verify("db.example.com:2223", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "the port half is compared exactly"
        );
    }

    #[test]
    fn a_bare_wildcard_covers_the_default_port_only() {
        // An unbracketed pattern with no colon takes port 22 (knownhosts.go:296-302),
        // so `*` cannot vouch for a host on any port: it matched every port before.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(107);
        let known = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!("* {} {}\n", known.algorithm, known.encoded()),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("any.example")
            .unwrap();
        callback
            .verify("any.example", "", &known)
            .expect("port 22 is what a bare pattern records");
        assert!(
            matches!(
                callback.verify("any.example:2222", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "a bare `*` must not widen trust to every port"
        );
    }

    #[test]
    fn a_hashed_record_hashes_the_bracketed_form_of_a_port() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(109);
        let known = key(&mut seq, "ssh-ed25519");
        let salt = b"salt-16-bytes-ok.";
        write_file(&file, &hashed_line(salt, b"[hashed.example]:2222", &known));
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("hashed.example")
            .unwrap();
        callback
            .verify("hashed.example:2222", "", &known)
            .expect("a hashed record covers its port");
        assert!(
            matches!(
                callback.verify("hashed.example", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "port 22 is a different hash preimage"
        );
    }

    #[test]
    fn a_hash_over_the_unbracketed_form_now_refuses_the_key_it_earned() {
        // The store used to hash `host:2222`, so this record did verify the key.
        // x/crypto hashes `[host]:2222` (knownhosts.go:553-554), so it leaves the
        // key unknown: strict mode refuses it, and a prompt is asked again.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(113);
        let known = key(&mut seq, "ssh-ed25519");
        let salt = b"salt-16-bytes-ok.";
        write_file(&file, &hashed_line(salt, b"hashed.example:2222", &known));
        let strict = policy_with(vec![file.clone()], Some(dir.path().join("managed-strict")))
            .callback("hashed.example")
            .unwrap();
        assert!(
            matches!(
                strict.verify("hashed.example:2222", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "the old preimage must not verify"
        );
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: false,
            fail: false,
        });
        let asking = policy_with(vec![file], Some(dir.path().join("managed-prompted")))
            .with_prompt(prompt.clone())
            .callback("hashed.example")
            .unwrap();
        assert!(matches!(
            asking.verify("hashed.example:2222", "", &known),
            Err(HostKeyError::Rejected(_))
        ));
        assert_eq!(
            prompt.calls.load(Ordering::SeqCst),
            1,
            "a stale preimage leaves the key unknown, which is a prompt, not a match"
        );
    }

    #[test]
    fn a_revoked_key_is_refused_for_every_host() {
        // x/crypto consults the revoked map before any host matching
        // (knownhosts.go:353-355): the revocation belongs to the key. Before,
        // a prompt accepted this key on a host the file said nothing about.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(127);
        let revoked = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!(
                "@revoked other.example {} {}\n",
                revoked.algorithm,
                revoked.encoded()
            ),
        );
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: false,
        });
        let managed = dir.path().join("managed");
        let callback = policy_with(vec![file], Some(managed.clone()))
            .with_prompt(prompt.clone())
            .callback("good.example")
            .unwrap();
        let error = callback
            .verify("good.example", "", &revoked)
            .expect_err("a revoked key is refused on any host");
        let HostKeyError::Revoked { host, locations } = error else {
            panic!("expected Revoked, got {error:?}");
        };
        assert_eq!(host, "good.example");
        assert_eq!(locations.len(), 1);
        assert_eq!(prompt.calls.load(Ordering::SeqCst), 0);
        assert!(std::fs::read(&managed).unwrap().is_empty());
    }

    #[test]
    fn a_trailing_star_still_needs_a_host_byte() {
        // knownhosts.go:78-107 gives up as soon as the host runs out, so `web*`
        // does not vouch for `web`. The ssh_config matcher this crate shared
        // with known_hosts did match it, which widened trust.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(131);
        let known = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!("web* {} {}\n", known.algorithm, known.encoded()),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("web1.example")
            .unwrap();
        callback
            .verify("web1", "", &known)
            .expect("the prefix plus one byte matches");
        assert!(
            matches!(
                callback.verify("web", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "a trailing star matches no empty remainder"
        );
    }

    #[test]
    fn a_bracketed_pattern_with_a_negation_keeps_the_list_semantics() {
        // `!` is stripped before the bracket is read (knownhosts.go:281-295), so
        // a negated bracketed entry refuses that port and the rest of the list
        // still stands.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("known_hosts");
        let mut seq = Seq(137);
        let known = key(&mut seq, "ssh-ed25519");
        write_file(
            &file,
            &format!(
                "good.example,![good.example]:2222 {} {}\n",
                known.algorithm,
                known.encoded()
            ),
        );
        let callback = policy_with(vec![file], Some(dir.path().join("managed")))
            .callback("good.example")
            .unwrap();
        callback
            .verify("good.example", "", &known)
            .expect("the un-negated entry stands");
        assert!(
            matches!(
                callback.verify("good.example:2222", "", &known),
                Err(HostKeyError::Rejected(_))
            ),
            "the negated bracket refuses that port"
        );
    }

    #[test]
    fn skipped_managed_lines_trust_nothing_and_keep_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(71);
        let known = key(&mut seq, "ssh-ed25519");
        let other = key(&mut seq, "ssh-ed25519");
        write_file(
            &managed,
            &format!(
                "corrupt line one\ncorrupt line two\ngood.example {} {}\n",
                known.algorithm,
                known.encoded()
            ),
        );
        let prompt = Arc::new(CountingPrompt {
            calls: AtomicUsize::new(0),
            accept: true,
            fail: false,
        });
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(prompt.clone())
            .callback("good.example")
            .unwrap();
        assert_eq!(
            callback.skipped_lines(),
            &[
                (managed.display().to_string(), 1),
                (managed.display().to_string(), 2)
            ]
        );
        // Strict mode over the same file: a skipped line grants no trust.
        let strict = policy_with(vec![], Some(managed.clone()))
            .callback("unknown.example")
            .unwrap();
        assert!(matches!(
            strict.verify("unknown.example", "", &other),
            Err(HostKeyError::Rejected(_))
        ));
        callback.verify("good.example", "", &known).unwrap();
        assert_eq!(prompt.calls.load(Ordering::SeqCst), 0);
        callback.verify("unknown.example", "", &other).unwrap();
        assert_eq!(prompt.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_mismatch_after_skipped_lines_names_the_users_file_and_line() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(73);
        let known = key(&mut seq, "ssh-ed25519");
        let other = key(&mut seq, "ssh-ed25519");
        write_file(
            &managed,
            &format!(
                "corrupt line one\ngood.example {} {}\n",
                known.algorithm,
                known.encoded()
            ),
        );
        let callback = policy_with(vec![], Some(managed.clone()))
            .callback("good.example")
            .unwrap();
        let HostKeyError::Mismatch(mismatch) =
            callback.verify("good.example", "", &other).unwrap_err()
        else {
            panic!("expected Mismatch");
        };
        assert_eq!(
            mismatch.locations,
            vec![KnownHostLocation {
                filename: managed.display().to_string(),
                line: 2
            }]
        );
    }

    #[test]
    fn unreadable_lines_fail_closed_where_skipping_could_widen_trust() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        write_file(&managed, "@revoked not-a-record\n");
        let error = policy_with(vec![], Some(managed))
            .callback("good.example")
            .unwrap_err();
        assert!(matches!(error, HostKeyError::Load { .. }));

        let system = dir.path().join("known_hosts");
        write_file(&system, "corrupt system line\n");
        let error = policy_with(vec![system], Some(dir.path().join("managed")))
            .callback("good.example")
            .unwrap_err();
        assert!(matches!(error, HostKeyError::Load { .. }));
    }

    #[test]
    fn the_write_preserves_every_line_it_did_not_add() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(59);
        let old = key(&mut seq, "ssh-ed25519");
        let fresh = key(&mut seq, "ssh-ed25519");
        let salt = b"another-salt-16b";
        let mut mac = HmacSha1::new_from_slice(salt).unwrap();
        mac.update(b"old.example");
        let hashed = format!(
            "|1|{}|{}",
            BASE64_STANDARD.encode(salt),
            BASE64_STANDARD.encode(mac.finalize().into_bytes())
        );
        let original = format!(
            "# a user comment\n{hashed} {old_algo} {old_key}\nother.example {old_algo} {old_key}\nunterminated-line",
            old_algo = old.algorithm,
            old_key = old.encoded()
        );
        write_file(&managed, &original);
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(Arc::new(CountingPrompt {
                calls: AtomicUsize::new(0),
                accept: true,
                fail: false,
            }))
            .callback("fresh.example")
            .unwrap();
        callback.verify("fresh.example", "", &fresh).unwrap();
        let body = std::fs::read_to_string(&managed).unwrap();
        let mut expected = original.clone();
        expected.push_str(&format!(
            "\nfresh.example {} {}\n",
            fresh.algorithm,
            fresh.encoded()
        ));
        assert_eq!(body, expected);
    }

    #[test]
    fn a_zone_address_is_recorded_without_its_zone() {
        let dir = tempfile::tempdir().unwrap();
        let managed = dir.path().join("managed");
        let mut seq = Seq(61);
        let presented = key(&mut seq, "ssh-ed25519");
        let callback = policy_with(vec![], Some(managed.clone()))
            .with_prompt(Arc::new(CountingPrompt {
                calls: AtomicUsize::new(0),
                accept: true,
                fail: false,
            }))
            .callback("pjc-wsl.local")
            .unwrap();
        let remote = "[fe80::215:5dff:fee8:5bc1%vEthernet (WSL (Hyper-V firewall))]:22";
        callback
            .verify("pjc-wsl.local:22", remote, &presented)
            .unwrap();
        let body = std::fs::read_to_string(&managed).unwrap();
        for line in body.lines() {
            assert!(!line.contains("%("), "zone leaked into {line:?}");
            let fields: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(fields.len(), 3, "unexpected line shape {line:?}");
        }
        assert!(body.contains("fe80::215:5dff:fee8:5bc1 "));
        let strict = policy_with(vec![], Some(managed))
            .callback("pjc-wsl.local")
            .unwrap();
        strict
            .verify("pjc-wsl.local:22", remote, &presented)
            .unwrap();
    }
}
