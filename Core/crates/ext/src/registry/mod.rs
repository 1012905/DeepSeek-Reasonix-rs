//! Signed content registry client (parity target: `internal/ext/registry`).
//!
//! The registry is an independent release line; this crate only consumes it:
//! the signed catalogue travels as a GitHub Release asset, the files it names
//! stay on the branch, and every byte is signature-checked before parsing.
//! Index bytes held in cache have already passed verification; an ETag hit
//! only reuses those verified bytes.
//!
//! The outbound HTTP transport is injected through [`RegistryTransport`] so
//! tests run fully offline against fixed bytes. The production hyper/rustls
//! connector is wired at the composition root; this lane lands the verification
//! gate, grammar, filters, digest checks, and redirect guard.

pub mod guard;
pub mod index;
pub mod verify;

use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

pub use guard::{MAX_HOPS, RELEASE_HOSTS};
pub use index::{Compat, Entry, File};

/// The signed catalogue the desktop and CLI read. The publish workflow
/// attaches the signed index to the latest release, so this names that
/// release asset and the signature sits beside it.
pub const REGISTRY_INDEX_URL: &str =
    "https://github.com/1012905/reasonix-registry/releases/latest/download/index.json";

/// Where an entry's relative files live: the signed index travels with a
/// release, the files it names stay on the branch.
pub const REGISTRY_CONTENT_URL: &str =
    "https://raw.githubusercontent.com/1012905/reasonix-registry/main/";

const SIGNATURE_SUFFIX: &str = ".minisig";
const MAX_INDEX_BYTES: usize = 2 << 20;
const MAX_SIG_BYTES: usize = 8 << 10;
const MAX_FILE_BYTES: i64 = 8 << 20;
const MAX_FILES: usize = 256;
const MAX_ENTRY_BYTES: i64 = 32 << 20;

/// Fixed outbound UA (Go `User-Agent: reasonix-registry/1.0`). This is a
/// security boundary, not a configurable client identity.
pub const USER_AGENT: &str = "reasonix-registry/1.0";
const ACCEPT: &str = "application/json";

/// One decoded file and the signed origin it came from (Go `registry.FetchedFile`).
#[derive(Debug, Clone)]
pub struct FetchedFile {
    pub file: File,
    pub url: String,
    pub data: Vec<u8>,
}

/// Every file of an entry, each checked against its signed digest (Go
/// `registry.Content`).
#[derive(Debug, Clone)]
pub struct Content {
    pub entry: Entry,
    pub url: String,
    pub files: Vec<FetchedFile>,
}

/// The signature gate. Tests replace it with a throwaway key pair; the
/// production default verifies against the embedded release key.
pub type Verifier = Arc<dyn Fn(&[u8], &[u8]) -> Result<(), RegistryError> + Send + Sync>;

/// Why a registry call failed. The four Go sentinels keep their own variant
/// so callers match the failure class rather than the prose.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// No answer could be read from the registry origin (Go `ErrUnreachable`).
    #[error("registry: unreachable: {0}")]
    Unreachable(String),
    /// An answer was not a usable registry document (Go `ErrBadResponse`).
    #[error("registry: unexpected response: {0}")]
    BadResponse(String),
    /// The signature did not check out under the release key (Go `ErrBadSignature`).
    #[error("registry: bad signature: {0}")]
    BadSignature(String),
    /// No live entry has that id and version (Go `ErrNotFound`).
    #[error("registry: no such entry: {0}")]
    NotFound(String),
    /// A redirect left the release-host allowlist (Go `ErrRefused` wrapper).
    #[error("registry: redirect refused: {0}")]
    Refused(String),
}

/// One raw GET issued by the registry client. Implementations do not follow
/// redirects: the client drives the redirect loop through the release-host
/// guard. Tests inject a stub returning fixed bytes, so no test reaches the
/// network.
pub trait RegistryTransport: Send + Sync + 'static {
    /// Performs one GET. `user_agent` and `accept` are fixed by the client;
    /// the implementation must send them verbatim.
    fn get(&self, request: &TransportRequest) -> Result<TransportResponse, TransportFailure>;
}

/// One GET request the transport must issue.
#[derive(Debug, Clone)]
pub struct TransportRequest {
    pub url: String,
    pub user_agent: &'static str,
    pub accept: &'static str,
    pub if_none_match: Option<String>,
}

/// One raw response, before redirect resolution and body limits.
#[derive(Debug, Clone)]
pub struct TransportResponse {
    pub status: u16,
    pub etag: Option<String>,
    pub location: Option<String>,
    pub body: Vec<u8>,
}

/// A transport-level failure the client maps to [`RegistryError::Unreachable`].
#[derive(Debug, thiserror::Error)]
#[error("registry transport: {0}")]
pub struct TransportFailure(pub String);

struct Cache {
    verified: Option<Vec<u8>>,
    etag: Option<String>,
}

/// Reads one signed registry. Its cache holds only index bytes that already
/// passed signature verification.
pub struct Client {
    index_url: String,
    content_url: String,
    version: String,
    transport: Arc<dyn RegistryTransport>,
    verify: Verifier,
    cache: Mutex<Cache>,
}

impl Client {
    /// Reads the declared registry index for this running build version,
    /// verifying against the embedded release key.
    pub fn new(transport: Arc<dyn RegistryTransport>) -> Self {
        Self::with_origin(
            transport,
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "dev",
            Arc::new(verify::verify_embedded),
        )
    }

    /// Binds a client to one signed index and the origin its relative entry
    /// files resolve against (Go `NewClientWithOrigin`). The verifier seam
    /// exists so package tests can sign with a throwaway key pair.
    pub fn with_origin(
        transport: Arc<dyn RegistryTransport>,
        index_url: &str,
        content_url: &str,
        version: &str,
        verify: Verifier,
    ) -> Self {
        Self {
            index_url: index_url.to_string(),
            content_url: content_url.to_string(),
            version: version.to_string(),
            transport,
            verify,
            cache: Mutex::new(Cache {
                verified: None,
                etag: None,
            }),
        }
    }

    /// The index this client reads.
    pub fn index_url(&self) -> &str {
        &self.index_url
    }

    /// The content origin relative entry files resolve against.
    pub fn content_url(&self) -> &str {
        &self.content_url
    }

    /// Returns the live entries this build and platform may use.
    pub fn list(&self) -> Result<Vec<Entry>, RegistryError> {
        let data = self.index_bytes()?;
        let entries = index::parse_index(&data)?;
        Ok(entries
            .into_iter()
            .filter(|e| {
                !e.revoked
                    && index::platform_allowed(&e.compat.platforms)
                    && !index::too_new(&e.min_version, &self.version)
            })
            .collect())
    }

    /// Returns one live entry, the newest version when `version` is empty.
    pub fn resolve(&self, id: &str, version: &str) -> Result<Entry, RegistryError> {
        let list = self.list()?;
        let mut found: Option<&Entry> = None;
        for entry in &list {
            if entry.id != id || (!version.is_empty() && entry.version != version) {
                continue;
            }
            match found {
                None => found = Some(entry),
                Some(current)
                    if index::compare_version(&entry.version, &current.version)
                        > std::cmp::Ordering::Equal =>
                {
                    found = Some(entry);
                }
                _ => {}
            }
        }
        match found {
            Some(entry) => Ok(entry.clone()),
            None => Err(RegistryError::NotFound(format!("{id}@{version}"))),
        }
    }

    /// Downloads every file of `entry` and verifies each digest and the
    /// entry's listing digest before returning any of them.
    pub fn fetch(&self, entry: &Entry) -> Result<Content, RegistryError> {
        if entry.files.is_empty() || entry.files.len() > MAX_FILES {
            return Err(RegistryError::BadResponse(format!(
                "entry {} has an invalid file count",
                entry.id
            )));
        }
        let source = self.source_url(&entry.url)?;
        let mut out = Content {
            entry: entry.clone(),
            url: source,
            files: Vec::new(),
        };
        let mut listing = Sha256::new();
        let mut total: i64 = 0;
        for file in &entry.files {
            if file.size < 0 || file.size > MAX_FILE_BYTES {
                return Err(RegistryError::BadResponse(format!(
                    "{} declares an invalid size",
                    file.path
                )));
            }
            total += file.size;
            if total > MAX_ENTRY_BYTES {
                return Err(RegistryError::BadResponse(format!(
                    "entry {} exceeds the byte cap",
                    entry.id
                )));
            }
            let address = self.source_url(&file.path)?;
            let resp = self.get(&address, None, MAX_FILE_BYTES as usize)?;
            if resp.body.len() != file.size as usize {
                return Err(RegistryError::BadResponse(format!(
                    "{} is {} bytes, want {}",
                    file.path,
                    resp.body.len(),
                    file.size
                )));
            }
            check_sha256(&resp.body, &file.sha256)?;
            listing.update(format!("{}\t{}\n", file.sha256, file.path).as_bytes());
            out.files.push(FetchedFile {
                file: file.clone(),
                url: address,
                data: resp.body,
            });
        }
        let got = hex_encode(listing.finalize());
        if got != entry.sha256 {
            return Err(RegistryError::BadResponse(format!(
                "entry {} listing digest {got}, want {}",
                entry.id, entry.sha256
            )));
        }
        Ok(out)
    }

    /// Resolves a signed relative path against the content origin. A reference
    /// that leaves the origin is refused before any request is built.
    pub fn source_url(&self, reference: &str) -> Result<String, RegistryError> {
        let base = guard::ParsedUrl::parse(&self.content_url)
            .ok_or_else(|| RegistryError::BadResponse("bad content URL".into()))?;
        resolve_reference(&base, reference)
    }

    fn index_bytes(&self) -> Result<Vec<u8>, RegistryError> {
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| RegistryError::BadResponse("index cache lock poisoned".into()))?;
        let etag = cache.etag.clone();
        let resp = self.get(&self.index_url, etag.as_deref(), MAX_INDEX_BYTES)?;
        if resp.status == 304 {
            return match &cache.verified {
                Some(verified) => Ok(verified.clone()),
                None => Err(RegistryError::BadResponse(
                    "304 before a verified index was cached".into(),
                )),
            };
        }
        let sig_address = format!("{}{SIGNATURE_SUFFIX}", self.index_url);
        let sig = self.get(&sig_address, None, MAX_SIG_BYTES)?;
        (self.verify)(&resp.body, &sig.body)
            .map_err(|e| RegistryError::BadSignature(e.to_string()))?;
        index::parse_index(&resp.body)?;
        cache.verified = Some(resp.body.clone());
        cache.etag = resp.etag;
        Ok(resp.body)
    }

    /// One GET through the injected transport, following redirects under the
    /// release-host guard. Bodies are capped at `limit`; non-2xx responses
    /// map to the typed error classes.
    fn get(
        &self,
        address: &str,
        if_none_match: Option<&str>,
        limit: usize,
    ) -> Result<TransportResponse, RegistryError> {
        let mut current = address.to_string();
        let mut hops = 0;
        loop {
            let request = TransportRequest {
                url: current.clone(),
                user_agent: USER_AGENT,
                accept: ACCEPT,
                if_none_match: if_none_match.map(str::to_string),
            };
            let resp = self
                .transport
                .get(&request)
                .map_err(|e| RegistryError::Unreachable(e.0))?;
            match resp.status {
                301 | 302 | 303 | 307 | 308 => {
                    guard::check_redirect_target(resp.location.as_deref(), hops)
                        .map_err(|r| RegistryError::Refused(r.to_string()))?;
                    let Some(location) = resp.location.clone() else {
                        return Err(RegistryError::Refused("no target URL".into()));
                    };
                    hops += 1;
                    current = location;
                }
                _ => {
                    if resp.body.len() > limit {
                        return Err(RegistryError::BadResponse(format!(
                            "body exceeds {limit} bytes"
                        )));
                    }
                    if resp.status == 304 {
                        return Ok(resp);
                    }
                    if resp.status < 200 || resp.status >= 300 {
                        if resp.status == 404 {
                            return Err(RegistryError::NotFound(address.to_string()));
                        }
                        return Err(RegistryError::BadResponse(format!(
                            "HTTP {} for {address}",
                            resp.status
                        )));
                    }
                    return Ok(resp);
                }
            }
        }
    }
}

fn resolve_reference(base: &guard::ParsedUrl, reference: &str) -> Result<String, RegistryError> {
    if let Some(absolute) = guard::ParsedUrl::parse(reference) {
        if absolute.scheme != base.scheme || absolute.host != base.host {
            return Err(RegistryError::BadResponse(format!(
                "entry path leaves the content origin: {reference:?}"
            )));
        }
        return Ok(reference.to_string());
    }
    let base_dir = base
        .path
        .rfind('/')
        .map(|i| &base.path[..=i])
        .unwrap_or("/");
    let joined = format!("{base_dir}{}", reference.trim_start_matches('/'));
    let mut segments: Vec<&str> = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                return Err(RegistryError::BadResponse(format!(
                    "entry path leaves the content origin: {reference:?}"
                )));
            }
            other => segments.push(other),
        }
    }
    Ok(format!(
        "{}://{}/{}",
        base.scheme,
        base.host,
        segments.join("/")
    ))
}

fn check_sha256(data: &[u8], want: &str) -> Result<(), RegistryError> {
    let got = hex_encode(Sha256::digest(data));
    if !got.eq_ignore_ascii_case(want) {
        return Err(RegistryError::BadResponse(format!(
            "sha256 mismatch: got {got} want {want}"
        )));
    }
    Ok(())
}

fn hex_encode(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

// The Go 15-second request timeout is owned by the production transport when
// it is wired at the composition root; the trait seam itself is synchronous.

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::verify;
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as BASE64;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::collections::BTreeMap;

    /// Offline stub: fixed routes, records every request so the fixed UA and
    /// conditional headers can be asserted. No test reaches the network.
    struct StubTransport {
        routes: Mutex<BTreeMap<String, TransportResponse>>,
        seen: Mutex<Vec<TransportRequest>>,
    }

    impl StubTransport {
        fn new(routes: BTreeMap<String, TransportResponse>) -> Arc<Self> {
            Arc::new(Self {
                routes: Mutex::new(routes),
                seen: Mutex::new(Vec::new()),
            })
        }

        fn seen(&self) -> Vec<TransportRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl RegistryTransport for StubTransport {
        fn get(&self, request: &TransportRequest) -> Result<TransportResponse, TransportFailure> {
            self.seen.lock().unwrap().push(request.clone());
            self.routes
                .lock()
                .unwrap()
                .get(&request.url)
                .cloned()
                .ok_or_else(|| TransportFailure(format!("no route for {}", request.url)))
        }
    }

    struct Throwaway {
        pub_text: String,
        key_pair: Ed25519KeyPair,
    }

    fn throwaway_keypair() -> Throwaway {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("pkcs8 generate");
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("pkcs8 parse");
        let pubkey = key_pair.public_key().as_ref();
        let key_id = u64::from_le_bytes(pubkey[..8].try_into().unwrap());
        let mut bin = Vec::new();
        bin.extend_from_slice(&0x6445u16.to_le_bytes());
        bin.extend_from_slice(&key_id.to_le_bytes());
        bin.extend_from_slice(pubkey);
        let pub_text = format!(
            "untrusted comment: minisign public key: {:X}\n{}\n",
            key_id,
            BASE64.encode(&bin)
        );
        Throwaway { pub_text, key_pair }
    }

    fn sign(key_pair: &Ed25519KeyPair, data: &[u8]) -> Vec<u8> {
        let pubkey = key_pair.public_key().as_ref();
        let key_id = u64::from_le_bytes(pubkey[..8].try_into().unwrap());
        let msg_sig = key_pair.sign(data);
        let trusted = "timestamp:0";
        let mut global = Vec::new();
        global.extend_from_slice(msg_sig.as_ref());
        global.extend_from_slice(trusted.as_bytes());
        let comment_sig = key_pair.sign(&global);
        let mut bin_sig = Vec::new();
        bin_sig.extend_from_slice(&0x6445u16.to_le_bytes());
        bin_sig.extend_from_slice(&key_id.to_le_bytes());
        bin_sig.extend_from_slice(msg_sig.as_ref());
        let mut out = String::new();
        out.push_str("untrusted comment: minisign signature\n");
        out.push_str(&BASE64.encode(&bin_sig));
        out.push('\n');
        out.push_str("trusted comment: ");
        out.push_str(trusted);
        out.push('\n');
        out.push_str(&BASE64.encode(comment_sig.as_ref()));
        out.into_bytes()
    }

    fn verifier_for(pub_text: &str) -> Verifier {
        let pub_text = pub_text.to_string();
        Arc::new(move |data: &[u8], sig: &[u8]| verify::verify_with(&pub_text, data, sig))
    }

    /// The tie that keeps this signer and `verify.rs` from agreeing with each
    /// other again: the throwaway signature is judged by the same comment-leg seam
    /// that accepts the published release fixture under `testdata/minisig/`. This
    /// passes while `verify.rs` and this helper still build the message the way
    /// minisign does, and fails the moment either reintroduces the label.
    #[test]
    fn the_throwaway_signer_passes_the_real_release_comment_leg() {
        let kp = throwaway_keypair();
        let sig = sign(&kp.key_pair, b"index bytes");
        verify::verify_trusted_comment(&kp.pub_text, &sig)
            .expect("the fixture signer must satisfy the leg a published signature satisfies");
    }

    fn sha256_hex(data: &[u8]) -> String {
        Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn entry_json(
        id: &str,
        version: &str,
        files: &[(&str, &[u8])],
        min_version: &str,
        platforms: &[&str],
        revoked: bool,
    ) -> String {
        let file_json: Vec<String> = files
            .iter()
            .map(|(path, data)| {
                format!(
                    r#"{{"path":"{path}","sha256":"{}","size":{}}}"#,
                    sha256_hex(data),
                    data.len()
                )
            })
            .collect();
        let mut listing = Sha256::new();
        for (path, data) in files {
            listing.update(format!("{}\t{path}\n", sha256_hex(data)).as_bytes());
        }
        let listing_digest = hex_encode(listing.finalize());
        let platforms_json = platforms
            .iter()
            .map(|p| format!("\"{p}\""))
            .collect::<Vec<_>>()
            .join(",");
        let kind = if id.starts_with("mcp-") {
            "mcp"
        } else {
            "skill"
        };
        let url = match kind {
            "mcp" => format!("mcp/{id}.json"),
            _ => format!("skills/{id}/"),
        };
        format!(
            r#"{{"id":"{id}","kind":"{kind}","version":"{version}","url":"{url}","sha256":"{listing_digest}","files":[{}],"minVersion":"{min_version}","compat":{{"platforms":[{platforms_json}],"frontends":["studio"]}},"license":"MIT","revoked":{revoked}}}"#,
            file_json.join(",")
        )
    }

    fn index_json(entries: &[String]) -> String {
        format!(r#"{{"schemaVersion":1,"entries":[{}]}}"#, entries.join(","))
    }

    fn content_route(path: &str, body: &[u8]) -> (String, TransportResponse) {
        (
            format!("{REGISTRY_CONTENT_URL}{path}"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: body.to_vec(),
            },
        )
    }

    #[test]
    fn default_client_origins_are_pinned() {
        struct Stub;
        impl RegistryTransport for Stub {
            fn get(&self, _: &TransportRequest) -> Result<TransportResponse, TransportFailure> {
                Err(TransportFailure("offline stub".into()))
            }
        }
        let client = Client::new(Arc::new(Stub));
        assert_eq!(client.index_url(), REGISTRY_INDEX_URL);
        assert_eq!(client.content_url(), REGISTRY_CONTENT_URL);
    }

    #[test]
    fn source_url_stays_on_the_content_origin() {
        let stub = StubTransport::new(BTreeMap::new());
        let client = Client::with_origin(
            stub,
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "dev",
            verifier_for(""),
        );
        let resolved = client
            .source_url("skills/demo/plugin.json")
            .expect("relative path resolves");
        assert_eq!(
            resolved,
            "https://raw.githubusercontent.com/1012905/reasonix-registry/main/skills/demo/plugin.json"
        );
        let escaped = client.source_url("https://evil.example/x.json");
        assert!(matches!(escaped, Err(RegistryError::BadResponse(_))));
    }

    #[test]
    fn bad_signature_is_rejected_before_parsing() {
        let throwaway = throwaway_keypair();
        let good = index_json(&[entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", b"content")],
            "0.1.0",
            &["any"],
            false,
        )]);
        let good_sig = sign(&throwaway.key_pair, good.as_bytes());
        // The tampered index keeps the signature made for the good bytes.
        let tampered = good.replace("1.0.0", "1.0.1");
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: tampered.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good_sig,
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let err = client.list().expect_err("tampered index must be refused");
        assert!(matches!(err, RegistryError::BadSignature(_)), "{err:?}");
    }

    #[test]
    fn etag_revalidation_reuses_the_verified_index() {
        let throwaway = throwaway_keypair();
        let good = index_json(&[entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", b"content")],
            "0.1.0",
            &["any"],
            false,
        )]);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: Some("v1".to_string()),
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        let stub = StubTransport::new(routes);
        let client = Client::with_origin(
            stub.clone(),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let first = client.list().expect("first load");
        assert_eq!(first.len(), 1);

        // The second index request revalidates and gets a 304: no fresh sig
        // route is consulted, the cached verified bytes are reused.
        stub.routes
            .lock()
            .unwrap()
            .get_mut(REGISTRY_INDEX_URL)
            .unwrap()
            .status = 304;
        let second = client.list().expect("revalidation reuses cache");
        assert_eq!(second.len(), 1);
        // Seen[0] first index, Seen[1] first signature, Seen[2] revalidation.
        assert!(stub.seen()[2].if_none_match.as_deref() == Some("v1"));
    }

    #[test]
    fn failed_revalidation_returns_no_stale_index() {
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 304,
                etag: None,
                location: None,
                body: Vec::new(),
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(""),
        );
        let err = client.list().expect_err("304 before any verified cache");
        assert!(matches!(err, RegistryError::BadResponse(_)), "{err:?}");
    }

    #[test]
    fn list_filters_revoked_too_new_and_wrong_platform() {
        let throwaway = throwaway_keypair();
        let other_platform = if index::current_platform() == "windows" {
            "linux"
        } else {
            "windows"
        };
        let entries = [
            entry_json(
                "demo",
                "1.0.0",
                &[("skills/demo/plugin.json", b"content")],
                "0.1.0",
                &["any"],
                false,
            ),
            entry_json(
                "retired",
                "2.0.0",
                &[("skills/retired/plugin.json", b"old")],
                "0.1.0",
                &["any"],
                true,
            ),
            entry_json(
                "future",
                "3.0.0",
                &[("skills/future/plugin.json", b"new")],
                "99.0.0",
                &["any"],
                false,
            ),
            entry_json(
                "foreign",
                "1.0.0",
                &[("skills/foreign/plugin.json", b"x")],
                "0.1.0",
                &[other_platform],
                false,
            ),
        ];
        let good = index_json(&entries);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let list = client.list().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "demo");
    }

    #[test]
    fn fetch_verifies_each_file_digest_and_the_listing() {
        let throwaway = throwaway_keypair();
        let body = b"plugin body";
        let entry = entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", body)],
            "0.1.0",
            &["any"],
            false,
        );
        let good = index_json(&[entry]);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        let (route, response) = content_route("skills/demo/plugin.json", body);
        routes.insert(route, response);
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let entry = client.resolve("demo", "").expect("resolve");
        let content = client.fetch(&entry).expect("fetch verifies");
        assert_eq!(content.files.len(), 1);
        assert_eq!(content.files[0].data, body);
    }

    #[test]
    fn fetch_rejects_a_swapped_file() {
        let throwaway = throwaway_keypair();
        let entry = entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", b"signed")],
            "0.1.0",
            &["any"],
            false,
        );
        let good = index_json(&[entry]);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        // The route serves different bytes than the signed digest expects.
        let (route, _) = content_route("skills/demo/plugin.json", b"signed");
        routes.insert(
            route,
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: b"swapped".to_vec(),
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let entry = client.resolve("demo", "").expect("resolve");
        let err = client.fetch(&entry).expect_err("swapped file refused");
        assert!(matches!(err, RegistryError::BadResponse(_)), "{err:?}");
    }

    #[test]
    fn resolve_unknown_entry_is_not_found() {
        let throwaway = throwaway_keypair();
        let good = index_json(&[entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", b"content")],
            "0.1.0",
            &["any"],
            false,
        )]);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let err = client.resolve("missing", "").expect_err("unknown entry");
        assert!(matches!(err, RegistryError::NotFound(_)), "{err:?}");
    }

    #[test]
    fn off_allowlist_host_redirect_is_refused() {
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 302,
                etag: None,
                location: Some("https://evil.test/index.json".to_string()),
                body: Vec::new(),
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(""),
        );
        let err = client.list().expect_err("off-list redirect refused");
        assert!(matches!(err, RegistryError::Refused(_)), "{err:?}");
    }

    #[test]
    fn redirect_refuses_credentials_and_port() {
        for location in [
            "https://user:pw@github.com/x",
            "https://github.com:8443/x",
            "http://github.com/x",
        ] {
            let mut routes = BTreeMap::new();
            routes.insert(
                REGISTRY_INDEX_URL.to_string(),
                TransportResponse {
                    status: 302,
                    etag: None,
                    location: Some(location.to_string()),
                    body: Vec::new(),
                },
            );
            let client = Client::with_origin(
                StubTransport::new(routes),
                REGISTRY_INDEX_URL,
                REGISTRY_CONTENT_URL,
                "1.0.0",
                verifier_for(""),
            );
            let err = client.list().expect_err("unsafe redirect refused");
            assert!(
                matches!(err, RegistryError::Refused(_)),
                "{location}: {err:?}"
            );
        }
    }

    #[test]
    fn outbound_ua_and_accept_are_fixed() {
        let throwaway = throwaway_keypair();
        let good = index_json(&[entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", b"content")],
            "0.1.0",
            &["any"],
            false,
        )]);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        let stub = StubTransport::new(routes);
        let client = Client::with_origin(
            stub.clone(),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        client.list().expect("list");
        for request in stub.seen() {
            assert_eq!(request.user_agent, USER_AGENT);
            assert_eq!(request.accept, "application/json");
        }
    }

    #[test]
    fn a_signature_from_a_foreign_key_is_rejected() {
        let signer = throwaway_keypair();
        let other = throwaway_keypair();
        let good = index_json(&[entry_json(
            "demo",
            "1.0.0",
            &[("skills/demo/plugin.json", b"content")],
            "0.1.0",
            &["any"],
            false,
        )]);
        let sig = sign(&signer.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        // The verifier holds the other key's public half: the signature did not
        // come from this release key, so the index must not be trusted.
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&other.pub_text),
        );
        let err = client.list().expect_err("foreign key must be refused");
        assert!(matches!(err, RegistryError::BadSignature(_)), "{err:?}");
    }

    #[test]
    fn resolve_never_downgrades_to_an_older_listed_row() {
        let throwaway = throwaway_keypair();
        let entries = [
            entry_json(
                "demo",
                "2.0.0",
                &[("skills/demo/plugin.json", b"new")],
                "0.1.0",
                &["any"],
                false,
            ),
            entry_json(
                "demo",
                "1.0.0",
                &[("skills/demo/plugin.json", b"old")],
                "0.1.0",
                &["any"],
                false,
            ),
        ];
        let good = index_json(&entries);
        let sig = sign(&throwaway.key_pair, good.as_bytes());
        let mut routes = BTreeMap::new();
        routes.insert(
            REGISTRY_INDEX_URL.to_string(),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: good.into_bytes(),
            },
        );
        routes.insert(
            format!("{REGISTRY_INDEX_URL}.minisig"),
            TransportResponse {
                status: 200,
                etag: None,
                location: None,
                body: sig,
            },
        );
        let client = Client::with_origin(
            StubTransport::new(routes),
            REGISTRY_INDEX_URL,
            REGISTRY_CONTENT_URL,
            "1.0.0",
            verifier_for(&throwaway.pub_text),
        );
        let entry = client.resolve("demo", "").expect("resolve");
        assert_eq!(entry.version, "2.0.0", "selection must not downgrade");
    }
}
