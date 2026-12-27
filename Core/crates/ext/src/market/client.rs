//! The registry client (Go `internal/ext/market/client.go`): one pinned host,
//! two reads, and the rules for what counts as an answer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::cache::{DiskCache, Entry, no_store};
use super::transport::{MarketTransport, TransportFailure, TransportRequest};
use super::{
    CACHE_CAUSE_BAD_RESPONSE, CACHE_CAUSE_UNREACHABLE, CacheNote, DEFAULT_PAGE_SIZE,
    MAX_DETAIL_BODY, MAX_LIST_BODY, MarketClock, MarketError, REQUEST_TIMEOUT_SECONDS, USER_AGENT,
};

/// The one host a market read talks to (Go `registryHost`). It is not
/// configurable: a listing that can be pointed elsewhere is a listing anyone
/// who can write a settings file can rewrite.
pub const REGISTRY_HOST: &str = "crash.reasonix.io";

/// The scheme the registry is read over.
pub const REGISTRY_SCHEME: &str = "https";

/// The most a browse offset may ask to skip, so a wild query cannot make the
/// registry walk its whole table.
const MAX_OFFSET: i64 = 10_000;

/// One listed capability as the registry describes it. Every field is the
/// publisher's claim; none of it decides what gets installed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Package {
    pub kind: String,
    pub handle: String,
    pub name: String,
    pub slug: String,
    pub summary: String,
    pub description: String,
    pub homepage: String,
    pub repo_url: String,
    #[serde(deserialize_with = "super::null_to_vec", default)]
    pub tags: Vec<String>,
    pub latest_version: String,
    pub install_count: i64,
    pub star_count: i64,
    pub up_count: i64,
    pub down_count: i64,
    /// `null` while nobody has voted, which is not the same as zero approval.
    pub approval_rate: Option<f64>,
    pub score: f64,
    pub verified: bool,
    pub status: String,
    pub updated_at: String,
    /// The registry's word that the latest version carries a reviewed digest;
    /// absent when it did not say, because an install still checks the digest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
}

/// One immutable published version row.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Version {
    pub version: String,
    pub source: String,
    pub content_hash: String,
    pub risk_level: String,
    pub created_at: String,
}

/// A package with its approved version — `null` when the registry holds no row
/// for the version a reviewer let through.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Detail {
    pub package: Package,
    pub approved: Option<Version>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheNote>,
}

/// Narrows a listing (Go `market.Query`). Unknown kinds and sorts are the
/// registry's to refuse; this side only bounds the numbers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Query {
    pub kind: String,
    pub q: String,
    pub sort: String,
    pub offset: i64,
    /// Asks the registry for installable packages only, so pages stay whole.
    pub pinned: bool,
}

/// One listing page. `cache` is set when the registry could not answer and this
/// is its last good copy.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Page {
    #[serde(deserialize_with = "super::null_to_vec", default)]
    pub packages: Vec<Package>,
    pub limit: i64,
    pub offset: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheNote>,
}

/// What a caller needs from the community registry (Go `market.Registry`). Two
/// instances answer it: the detail read and the browse read.
pub trait Registry: Send + Sync {
    /// One listing. `refresh` is Go's `WithRefresh`: it skips the fresh window
    /// of a stored copy and asks the registry.
    fn list(&self, query: &Query, refresh: bool) -> Result<Page, MarketError>;
    fn detail(&self, slug: &str, refresh: bool) -> Result<Detail, MarketError>;
}

/// Talks to the one registry host over the caller's transport.
pub struct Client {
    transport: Arc<dyn MarketTransport>,
    base: String,
    host: String,
    cache: Option<DiskCache>,
}

impl Client {
    /// The detail-read client (Go `marketRegistry`): no cache, so a stored copy
    /// can never stand in for what an install is about to apply.
    pub fn registry(transport: Arc<dyn MarketTransport>) -> Self {
        Self::build(transport, None, crate::market::system_clock())
    }

    /// The browse-read client (Go `marketBrowser`): keeps the last good
    /// anonymous answer under `cache_root` and serves it, marked, when the
    /// registry cannot answer. An empty root leaves caching off.
    pub fn browser(transport: Arc<dyn MarketTransport>, cache_root: &Path) -> Self {
        let root = (!cache_root.as_os_str().is_empty()).then(|| cache_root.to_path_buf());
        Self::build(transport, root, crate::market::system_clock())
    }

    /// The same client over a clock the caller controls, so the fresh window and
    /// the age window are testable without waiting (Go replaces `cacheNow`).
    pub fn with_clock(mut self, now: MarketClock) -> Self {
        self.cache = self
            .cache
            .as_ref()
            .map(|cache| DiskCache::new(&cache.root(), now));
        self
    }

    fn build(
        transport: Arc<dyn MarketTransport>,
        cache_root: Option<PathBuf>,
        now: MarketClock,
    ) -> Self {
        Self {
            transport,
            base: format!("{REGISTRY_SCHEME}://{REGISTRY_HOST}"),
            host: REGISTRY_HOST.to_owned(),
            cache: cache_root.map(|root| DiskCache::new(&root, now)),
        }
    }

    /// The listing, with only the active packages left and the page marked when
    /// it came off disk.
    fn page(&self, query: &Query, refresh: bool) -> Result<(Page, Option<CacheNote>), MarketError> {
        let mut pairs: Vec<(String, String)> = Vec::new();
        push(&mut pairs, "kind", query.kind.trim());
        push(&mut pairs, "q", query.q.trim());
        push(&mut pairs, "sort", query.sort.trim());
        if query.pinned {
            pairs.push(("pinned".to_owned(), "1".to_owned()));
        }
        pairs.push(("limit".to_owned(), DEFAULT_PAGE_SIZE.to_string()));
        pairs.push((
            "offset".to_owned(),
            query.offset.clamp(0, MAX_OFFSET).to_string(),
        ));
        self.get("/v1/packages", pairs, MAX_LIST_BODY, refresh)
    }

    /// One entry's package and the version a reviewer approved.
    fn entry(
        &self,
        path: &str,
        refresh: bool,
    ) -> Result<(RawDetail, Option<CacheNote>), MarketError> {
        self.get(path, Vec::new(), MAX_DETAIL_BODY, refresh)
    }
}

impl Registry for Client {
    fn list(&self, query: &Query, refresh: bool) -> Result<Page, MarketError> {
        let (mut page, note) = self.page(query, refresh)?;
        page.cache = note;
        let mut kept: Vec<Package> = Vec::with_capacity(page.packages.len());
        for package in page.packages {
            if query.pinned && package.pinned.as_ref() != Some(&true) {
                return Err(MarketError::FilterUnsupported);
            }
            if package.status == "active" {
                kept.push(package);
            }
        }
        page.packages = kept;
        Ok(page)
    }

    fn detail(&self, slug: &str, refresh: bool) -> Result<Detail, MarketError> {
        let (handle, name) = split_slug(slug)?;
        let path = format!("/v1/packages/{handle}/{name}");
        let (raw, note) = self.entry(&path, refresh)?;
        if raw.package.status != "active" || raw.package.slug != format!("{handle}/{name}") {
            return Err(MarketError::NotFound(slug.to_owned()));
        }
        let approved = raw
            .versions
            .into_iter()
            .find(|row| row.version == raw.package.latest_version)
            .map(Version::from);
        Ok(Detail {
            package: raw.package,
            approved,
            cache: note,
        })
    }
}

/// The detail answer as the registry writes it: version rows carry the wire's
/// snake_case names, which the read-side shape renames.
#[derive(Debug, Clone, Deserialize)]
struct RawDetail {
    #[serde(default)]
    package: Package,
    #[serde(default, deserialize_with = "super::null_to_vec")]
    versions: Vec<RawVersion>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawVersion {
    #[serde(default)]
    version: String,
    #[serde(default)]
    source: String,
    #[serde(default, rename = "content_hash")]
    content_hash: String,
    #[serde(default, rename = "risk_level")]
    risk_level: String,
    #[serde(default, rename = "created_at")]
    created_at: String,
}

impl From<RawVersion> for Version {
    fn from(row: RawVersion) -> Self {
        Version {
            version: row.version,
            source: row.source,
            content_hash: row.content_hash,
            risk_level: row.risk_level,
            created_at: row.created_at,
        }
    }
}

fn push(pairs: &mut Vec<(String, String)>, name: &str, value: &str) {
    if !value.is_empty() {
        pairs.push((name.to_owned(), value.to_owned()));
    }
}

/// Validates a `<handle>/<name>` slug. Both segments are the registry's own
/// charset, so the path the client builds needs no escaping.
pub fn split_slug(slug: &str) -> Result<(String, String), MarketError> {
    let trimmed = slug.trim();
    let Some((handle, name)) = trimmed.split_once('/') else {
        return Err(MarketError::BadSlug(slug.to_owned()));
    };
    if !slug_part(handle) || !slug_part(name) {
        return Err(MarketError::BadSlug(slug.to_owned()));
    }
    Ok((handle.to_owned(), name.to_owned()))
}

fn slug_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 64
        && !part.starts_with('.')
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// A usable answer: the JSON the registry sent and the validators sent with it.
struct Fresh {
    value: Value,
    etag: Option<String>,
    last_modified: Option<String>,
    private: bool,
}

/// What one GET produced, after the status and the byte budget were judged.
enum Read {
    Answer(Fresh),
    /// The stored copy is still current, so its bytes are not resent.
    Unchanged,
}

/// Why one GET produced nothing usable, with the answer's status so the cache
/// can tell a server fault from a refusal.
struct Failed {
    error: MarketError,
    status: Option<u16>,
    /// The answer was a 2xx whose bytes are not the documented JSON.
    garbled: bool,
}

impl Client {
    /// One read, served from the stored copy when the registry cannot answer.
    fn get<T>(
        &self,
        path: &str,
        pairs: Vec<(String, String)>,
        limit: u64,
        refresh: bool,
    ) -> Result<(T, Option<CacheNote>), MarketError>
    where
        T: for<'de> Deserialize<'de>,
    {
        let encoded = encode_query(&pairs);
        let Some(cache) = self.cache.as_ref() else {
            let answer = self
                .read(path, &encoded, limit, None, None)
                .map_err(|failed| failed.error)?;
            return Ok((materialize(answer)?, None));
        };
        let key = cache.key(&self.host, path, &encoded);
        let held = cache.load(&key);
        if let Some(entry) = held.as_ref()
            && !refresh
            && cache.fresh(entry)
            && let Some(answer) = redecode(entry)
        {
            return Ok((answer, None));
        }
        let validators = validators(held.as_ref());
        let answer = self.read(
            path,
            &encoded,
            limit,
            validators.as_ref().and_then(|v| v.etag.as_deref()),
            validators.as_ref().and_then(|v| v.modified.as_deref()),
        );
        match answer {
            Ok(Read::Unchanged) => match held {
                Some(entry) => {
                    cache.touch(&entry);
                    redecode(&entry).map(|value| (value, None)).ok_or_else(|| {
                        cache.remove(&key);
                        MarketError::BadResponse("stored answer is not readable".to_owned())
                    })
                }
                None => Err(MarketError::BadResponse(
                    "conditional answer with no stored copy".to_owned(),
                )),
            },
            Ok(Read::Answer(fresh)) => {
                if fresh.private {
                    cache.remove(&key);
                } else {
                    cache.store(
                        &key,
                        fresh.etag.as_deref(),
                        fresh.last_modified.as_deref(),
                        fresh.value.clone(),
                    );
                }
                Ok((cast(fresh.value)?, None))
            }
            Err(failed) => self.fallback(&key, failed, held, cache),
        }
    }

    /// The last-good-copy arm: an unreachable registry or a server fault is
    /// answered with the stored copy and a note; anything else is the caller's
    /// own failure.
    fn fallback<T>(
        &self,
        key: &str,
        failed: Failed,
        held: Option<Entry>,
        cache: &DiskCache,
    ) -> Result<(T, Option<CacheNote>), MarketError>
    where
        T: for<'de> Deserialize<'de>,
    {
        if matches!(failed.error, MarketError::NotFound(_)) {
            cache.remove(key);
            return Err(failed.error);
        }
        let Some(entry) = held else {
            return Err(failed.error);
        };
        let cause = match failed.error {
            MarketError::Unreachable(_) => CACHE_CAUSE_UNREACHABLE,
            MarketError::BadResponse(_)
                if failed.garbled || failed.status.is_some_and(|status| status >= 500) =>
            {
                CACHE_CAUSE_BAD_RESPONSE
            }
            _ => return Err(failed.error),
        };
        let Some(answer) = redecode(&entry) else {
            return Err(failed.error);
        };
        Ok((
            answer,
            Some(CacheNote {
                cached_at: entry.fetched_at.clone(),
                cause: cause.to_owned(),
            }),
        ))
    }

    /// One GET against the fixed host: no redirect is followed, and the answer's
    /// bytes are capped before they are parsed.
    fn read(
        &self,
        path: &str,
        encoded_query: &str,
        limit: u64,
        if_none_match: Option<&str>,
        if_modified_since: Option<&str>,
    ) -> Result<Read, Failed> {
        let url = if encoded_query.is_empty() {
            format!("{}{}", self.base, path)
        } else {
            format!("{}{}?{}", self.base, path, encoded_query)
        };
        let conditional = if_none_match.is_some() || if_modified_since.is_some();
        let request = TransportRequest {
            url,
            user_agent: USER_AGENT,
            accept: "application/json",
            if_none_match: if_none_match.map(str::to_owned),
            if_modified_since: if_modified_since.map(str::to_owned),
            timeout: std::time::Duration::from_secs(REQUEST_TIMEOUT_SECONDS),
        };
        let answer = self.transport.get(&request).map_err(|err| match err {
            // The transport stopped reading at its own ceiling, so the answer is
            // a refusal of these bytes, not an outage; the budget named is this
            // endpoint's, which is the one Go's limit reader reports.
            TransportFailure::TooLarge { status, .. } => Failed {
                error: MarketError::BadResponse(format!("body exceeds {limit} bytes")),
                status: Some(status),
                garbled: false,
            },
            other => Failed {
                error: MarketError::Unreachable(other.to_string()),
                status: None,
                garbled: false,
            },
        })?;
        let status = answer.status;
        if answer.body.len() as u64 > limit {
            return Err(Failed {
                error: MarketError::BadResponse(format!("body exceeds {limit} bytes")),
                status: Some(status),
                garbled: false,
            });
        }
        if status == 404 {
            return Err(Failed {
                error: MarketError::NotFound(path.to_owned()),
                status: Some(status),
                garbled: false,
            });
        }
        if status == 304 && conditional {
            return Ok(Read::Unchanged);
        }
        if !(200..300).contains(&status) {
            return Err(Failed {
                error: MarketError::BadResponse(format!("HTTP {status}")),
                status: Some(status),
                garbled: false,
            });
        }
        let value: Value = serde_json::from_slice(&answer.body).map_err(|err| Failed {
            error: MarketError::BadResponse(err.to_string()),
            status: Some(status),
            garbled: true,
        })?;
        Ok(Read::Answer(Fresh {
            etag: answer.header("etag").map(str::to_owned),
            last_modified: answer.header("last-modified").map(str::to_owned),
            private: no_store(answer.header("cache-control")),
            value,
        }))
    }
}

/// The validators a stored copy lets the registry check.
struct Validators {
    etag: Option<String>,
    modified: Option<String>,
}

fn validators(entry: Option<&Entry>) -> Option<Validators> {
    let entry = entry?;
    let etag = entry.etag.clone().filter(|value| !value.is_empty());
    let modified = entry
        .last_modified
        .clone()
        .filter(|value| !value.is_empty());
    (etag.is_some() || modified.is_some()).then_some(Validators { etag, modified })
}

/// Reads a stored answer into the shape the caller asked for.
fn redecode<T>(entry: &Entry) -> Option<T>
where
    T: for<'de> Deserialize<'de>,
{
    cast(entry.body.clone()).ok()
}

fn cast<T>(value: Value) -> Result<T, MarketError>
where
    T: for<'de> Deserialize<'de>,
{
    serde_json::from_value(value).map_err(|err| MarketError::BadResponse(err.to_string()))
}

/// An uncached answer is decoded straight from the wire bytes.
fn materialize<T>(answer: Read) -> Result<T, MarketError>
where
    T: for<'de> Deserialize<'de>,
{
    match answer {
        Read::Answer(fresh) => cast(fresh.value),
        Read::Unchanged => Err(MarketError::BadResponse(
            "conditional answer with no stored copy".to_owned(),
        )),
    }
}

/// Encodes a query the way the registry's own clients do: ordered keys, `+` for
/// a space, uppercase hex for anything else. The cache key is the digest of
/// these bytes, so the encoding is part of a stored answer's identity.
fn encode_query(pairs: &[(String, String)]) -> String {
    let mut sorted: Vec<&(String, String)> = pairs.iter().collect();
    sorted.sort_by(|left, right| left.0.cmp(&right.0));
    sorted
        .iter()
        .map(|(name, value)| format!("{}={}", escape(name), escape(value)))
        .collect::<Vec<_>>()
        .join("&")
}

fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::transport::{TransportFailure, TransportResponse};
    use super::*;
    use chrono::{Duration as OldDuration, Utc};
    use std::path::Path;

    fn package(handle: &str, name: &str, status: &str, pinned: Option<bool>) -> Value {
        serde_json::json!({
            "kind": "skill", "handle": handle, "name": name,
            "slug": format!("{handle}/{name}"), "summary": "one line",
            "description": "", "homepage": "", "repoUrl": "", "tags": [],
            "latestVersion": "1.2.3", "installCount": 4, "starCount": 0,
            "upCount": 1, "downCount": 0, "approvalRate": null, "score": 0.5,
            "verified": false, "status": status, "updatedAt": "2026-01-02T03:04:05Z",
            "pinned": pinned,
        })
    }

    /// A transport script: one answer per request, and what the client sent.
    struct Scripted {
        answers: std::sync::Mutex<
            std::collections::VecDeque<Result<TransportResponse, TransportFailure>>,
        >,
        seen: std::sync::Mutex<Vec<TransportRequest>>,
    }

    impl Scripted {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                answers: std::sync::Mutex::new(std::collections::VecDeque::new()),
                seen: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn answer(&self, response: TransportResponse) {
            self.answers.lock().unwrap().push_back(Ok(response));
        }

        fn unreachable(&self) {
            self.fail(TransportFailure::Connect("dial tcp: refused".to_owned()));
        }

        /// Scripts one typed transport failure.
        fn fail(&self, failure: TransportFailure) {
            self.answers.lock().unwrap().push_back(Err(failure));
        }

        fn asked(&self) -> Vec<TransportRequest> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl MarketTransport for Scripted {
        fn get(&self, request: &TransportRequest) -> Result<TransportResponse, TransportFailure> {
            self.seen.lock().unwrap().push(request.clone());
            let next = self.answers.lock().unwrap().pop_front();
            match next {
                Some(Ok(response)) => Ok(response),
                Some(Err(failure)) => Err(failure),
                None => Err(TransportFailure::Closed("stub has no answer".to_owned())),
            }
        }
    }

    fn json_response(status: u16, body: Value) -> TransportResponse {
        TransportResponse {
            status,
            headers: Vec::new(),
            body: body.to_string().into_bytes(),
        }
    }

    #[test]
    fn a_slug_is_two_registry_segments_and_nothing_else() {
        assert_eq!(
            split_slug(" acme/pdf-tools ").unwrap(),
            ("acme".into(), "pdf-tools".into())
        );
        for bad in [
            "solo",
            "a/b/c",
            ".hidden/x",
            "acme/",
            "/x",
            "ac me/x",
            "accént/x",
        ] {
            assert_eq!(
                split_slug(bad).expect_err("refused"),
                MarketError::BadSlug(bad.to_owned())
            );
        }
        assert_eq!(
            split_slug("a/b.c-d_e").unwrap(),
            ("a".into(), "b.c-d_e".into())
        );
        let long = "x".repeat(65);
        assert!(matches!(
            split_slug(&format!("acme/{long}")),
            Err(MarketError::BadSlug(_))
        ));
    }

    #[test]
    fn a_listing_bounds_the_query_and_keeps_only_active_packages() {
        let stub = Scripted::new();
        stub.answer(json_response(
            200,
            serde_json::json!({"packages": [package("acme","kept","active",None), package("acme","gone","removed",None)], "limit": 24, "offset": 0}),
        ));
        let client = Client::registry(stub.clone());
        let page = client
            .list(
                &Query {
                    kind: " skill ".to_owned(),
                    q: String::new(),
                    sort: "trending".to_owned(),
                    offset: 99_999,
                    pinned: false,
                },
                false,
            )
            .expect("the page answers");
        assert_eq!(page.packages.len(), 1, "a removed package is not listed");
        assert_eq!(page.packages[0].name, "kept");
        assert_eq!(page.limit, 24);
        assert!(page.cache.is_none(), "an answered read is not a cached one");
        let asked = stub.asked().pop().expect("one request");
        assert_eq!(
            asked.url,
            "https://crash.reasonix.io/v1/packages?kind=skill&limit=24&offset=10000&sort=trending"
        );
        assert_eq!(asked.user_agent, "reasonix-market/1.0");
        assert_eq!(asked.accept, "application/json");
    }

    #[test]
    fn an_unfiltered_pinned_listing_is_its_own_refusal() {
        let stub = Scripted::new();
        stub.answer(json_response(
            200,
            serde_json::json!({"packages": [package("acme","x","active",None)], "limit": 24, "offset": 0}),
        ));
        let client = Client::registry(stub);
        let error = client
            .list(
                &Query {
                    pinned: true,
                    ..Default::default()
                },
                false,
            )
            .expect_err("the registry ignored the filter");
        assert_eq!(error, MarketError::FilterUnsupported);
        assert_eq!(error.code(), "market.filter_unsupported");
    }

    #[test]
    fn a_detail_answer_projects_the_approved_version_from_the_wire_names() {
        let stub = Scripted::new();
        stub.answer(json_response(
            200,
            serde_json::json!({
                "package": package("acme","tools","active",Some(true)),
                "versions": [
                    {"version":"1.0.0","source":"https://github.com/acme/tools","content_hash":"sha256:old","risk_level":"low","created_at":"2026-01-01T00:00:00Z"},
                    {"version":"1.2.3","source":"https://github.com/acme/tools","content_hash":"sha256:new","risk_level":"medium","created_at":"2026-01-02T00:00:00Z"}
                ]
            }),
        ));
        let client = Client::registry(stub.clone());
        let detail = client
            .detail("acme/tools", false)
            .expect("the entry answers");
        let asked = stub.asked().pop().expect("one request");
        assert_eq!(
            asked.url,
            "https://crash.reasonix.io/v1/packages/acme/tools"
        );
        assert_eq!(
            detail
                .approved
                .expect("the latest row is the approved one")
                .content_hash,
            "sha256:new"
        );
        assert_eq!(detail.package.pinned, Some(true));
    }

    #[test]
    fn a_package_the_registry_does_not_acknowledge_is_absent() {
        let stub = Scripted::new();
        stub.answer(json_response(
            200,
            serde_json::json!({"package": package("acme","tools","active",None), "versions": []}),
        ));
        let client = Client::registry(stub.clone());
        let error = client
            .detail("other/tools", false)
            .expect_err("the slug moved");
        assert_eq!(error, MarketError::NotFound("other/tools".to_owned()));

        let gone = Scripted::new();
        gone.answer(TransportResponse {
            status: 404,
            headers: Vec::new(),
            body: Vec::new(),
        });
        let missing = Client::registry(gone);
        let error = missing
            .detail("acme/tools", false)
            .expect_err("no such package");
        assert_eq!(error.code(), "market.not_found");
    }

    #[test]
    fn a_redirect_and_an_oversized_body_are_both_an_unusable_answer() {
        let stub = Scripted::new();
        stub.answer(json_response(
            302,
            serde_json::json!({"packages": [], "limit": 24, "offset": 0}),
        ));
        let client = Client::registry(stub.clone());
        let error = client
            .list(&Query::default(), false)
            .expect_err("a redirect is not an answer");
        assert_eq!(error.code(), "market.bad_response");

        let big = Scripted::new();
        big.answer(TransportResponse {
            status: 200,
            headers: Vec::new(),
            body: vec![b'x'; (MAX_LIST_BODY + 1) as usize],
        });
        let oversized = Client::registry(big);
        let error = oversized
            .list(&Query::default(), false)
            .expect_err("an oversized body is refused before it is parsed");
        assert!(matches!(error, MarketError::BadResponse(_)), "{error:?}");
    }

    #[test]
    fn a_transport_size_refusal_names_the_budget_of_the_endpoint_that_asked() {
        // The transport holds one ceiling for every read, so a detail answer cut
        // there must still read as the detail budget being exceeded (Go's
        // limit reader refuses at its own `maxDetailBody`).
        let over_transport = Scripted::new();
        over_transport.fail(TransportFailure::TooLarge {
            status: 200,
            limit: MAX_LIST_BODY,
        });
        let refused = Client::registry(over_transport)
            .detail("acme/tools", false)
            .expect_err("the transport stopped reading");
        assert_eq!(refused.code(), "market.bad_response");

        let over_client = Scripted::new();
        over_client.answer(TransportResponse {
            status: 200,
            headers: Vec::new(),
            body: vec![b'x'; (MAX_DETAIL_BODY + 1) as usize],
        });
        let bounded = Client::registry(over_client)
            .detail("acme/tools", false)
            .expect_err("the client bounds the answer");
        assert_eq!(
            bounded,
            MarketError::BadResponse(format!("body exceeds {MAX_DETAIL_BODY} bytes"))
        );
        assert_eq!(
            refused.to_string(),
            bounded.to_string(),
            "a size refusal reads the same however the bound was met"
        );
    }

    #[test]
    fn a_transport_size_refusal_leaves_a_stored_copy_where_it_was() {
        let stub = Scripted::new();
        stub.answer(json_response(200, listing(0)));
        let dir = tempfile::tempdir().expect("scratch");
        browse_at(stub.clone(), dir.path(), Utc::now())
            .list(&Query::default(), false)
            .expect("stored");
        stub.fail(TransportFailure::TooLarge {
            status: 200,
            limit: MAX_LIST_BODY,
        });
        let error = browse_at(
            stub.clone(),
            dir.path(),
            Utc::now() + OldDuration::seconds(90),
        )
        .list(&Query::default(), true)
        .expect_err("an oversized answer is not an outage");
        assert_eq!(error.code(), "market.bad_response");
        assert_eq!(
            stored(dir.path()).len(),
            1,
            "an oversized answer retires nothing"
        );
    }

    #[test]
    fn a_transport_cause_travels_in_the_unreachable_detail() {
        let stub = Scripted::new();
        stub.fail(TransportFailure::Connect(
            "tls handshake: certificate has expired".to_owned(),
        ));
        let error = Client::registry(stub)
            .list(&Query::default(), false)
            .expect_err("the handshake was refused");
        assert!(
            matches!(
                &error,
                MarketError::Unreachable(detail) if detail.ends_with("certificate has expired")
            ),
            "{error:?}"
        );
    }

    #[test]
    fn a_garbled_2xx_is_an_unusable_answer_and_not_an_empty_page() {
        let stub = Scripted::new();
        stub.answer(TransportResponse {
            status: 200,
            headers: Vec::new(),
            body: b"not json".to_vec(),
        });
        let client = Client::registry(stub);
        let error = client.list(&Query::default(), false).expect_err("garbled");
        assert_eq!(error.code(), "market.bad_response");
    }

    #[test]
    fn an_empty_listing_is_an_answer_and_not_an_outage() {
        let stub = Scripted::new();
        stub.answer(json_response(
            200,
            serde_json::json!({"packages": [], "limit": 24, "offset": 0}),
        ));
        let page = Client::registry(stub)
            .list(
                &Query {
                    q: "zzzznothing".to_owned(),
                    ..Default::default()
                },
                false,
            )
            .expect("the registry answered");
        assert!(page.packages.is_empty());
        assert!(
            page.cache.is_none(),
            "an empty result carries no cache note"
        );
    }

    #[test]
    fn an_unreachable_registry_with_no_stored_copy_is_the_callers_failure() {
        let stub = Scripted::new();
        stub.unreachable();
        let dir = tempfile::tempdir().expect("scratch");
        let error = Client::browser(stub, dir.path())
            .list(&Query::default(), false)
            .expect_err("nothing is cached to serve");
        assert_eq!(error.code(), "market.unreachable");
    }

    /// The same stub and cache root read at a caller-chosen instant.
    fn browse_at(stub: Arc<Scripted>, root: &Path, at: chrono::DateTime<Utc>) -> Client {
        Client::browser(stub, root).with_clock(Arc::new(move || at))
    }

    fn listing(page: usize) -> Value {
        serde_json::json!({
            "packages": [package("acme", "kept", "active", None)],
            "limit": 24,
            "offset": page,
        })
    }

    fn stored(dir: &Path) -> Vec<std::path::PathBuf> {
        let Ok(items) = std::fs::read_dir(dir.join("market")) else {
            return Vec::new();
        };
        items.flatten().map(|item| item.path()).collect()
    }

    #[test]
    fn a_second_browse_inside_the_fresh_window_never_asks_the_registry() {
        let stub = Scripted::new();
        stub.answer(TransportResponse {
            status: 200,
            headers: vec![("etag".to_owned(), "\"v1\"".to_owned())],
            body: listing(0).to_string().into_bytes(),
        });
        let dir = tempfile::tempdir().expect("scratch");
        let now = Utc::now();
        let client = browse_at(stub.clone(), dir.path(), now);
        let first = client.list(&Query::default(), false).expect("answers");
        let second = client
            .list(&Query::default(), false)
            .expect("answers again");
        assert_eq!(stub.asked().len(), 1, "the copy is served, not refetched");
        assert_eq!(first.packages.len(), second.packages.len());
        assert!(
            second.cache.is_none(),
            "a copy inside the window is not marked"
        );

        let later = browse_at(stub.clone(), dir.path(), now + OldDuration::seconds(61));
        stub.answer(json_response(200, listing(1)));
        let page = later.list(&Query::default(), false).expect("refetched");
        assert_eq!(
            stub.asked().len(),
            2,
            "past the window the registry is asked"
        );
        assert!(page.cache.is_none(), "a live answer is not a copy");
    }

    #[test]
    fn a_stale_copy_is_revalidated_and_an_unchanged_answer_keeps_no_note() {
        let stub = Scripted::new();
        stub.answer(TransportResponse {
            status: 200,
            headers: vec![("etag".to_owned(), "\"v1\"".to_owned())],
            body: listing(0).to_string().into_bytes(),
        });
        let dir = tempfile::tempdir().expect("scratch");
        let now = Utc::now();
        browse_at(stub.clone(), dir.path(), now)
            .list(&Query::default(), false)
            .expect("stored");
        stub.answer(TransportResponse {
            status: 304,
            headers: Vec::new(),
            body: Vec::new(),
        });
        let later = browse_at(stub.clone(), dir.path(), now + OldDuration::seconds(90));
        let page = later
            .list(&Query::default(), false)
            .expect("the copy is current");
        assert_eq!(page.packages.len(), 1);
        assert!(page.cache.is_none(), "a 304 says the copy is still correct");
        let asked = stub.asked().pop().expect("the revalidation");
        assert_eq!(asked.if_none_match.as_deref(), Some("\"v1\""));
        assert!(
            asked.if_modified_since.is_none(),
            "only one validator was sent"
        );
    }

    #[test]
    fn a_refresh_skips_the_fresh_window_and_a_no_store_answer_is_not_kept() {
        let stub = Scripted::new();
        stub.answer(json_response(200, listing(0)));
        let dir = tempfile::tempdir().expect("scratch");
        let now = Utc::now();
        let client = browse_at(stub.clone(), dir.path(), now);
        client.list(&Query::default(), false).expect("first");
        assert_eq!(stored(dir.path()).len(), 1, "the answer is on disk");
        stub.answer(json_response(200, listing(1)));
        client.list(&Query::default(), true).expect("refreshed");
        assert_eq!(stub.asked().len(), 2, "a refresh asks the registry");

        let private = Scripted::new();
        private.answer(TransportResponse {
            status: 200,
            headers: vec![("cache-control".to_owned(), "max-age=0, private".to_owned())],
            body: listing(0).to_string().into_bytes(),
        });
        let home = tempfile::tempdir().expect("scratch");
        browse_at(private.clone(), home.path(), now)
            .list(&Query::default(), false)
            .expect("answers");
        assert!(
            stored(home.path()).is_empty(),
            "an answer marked private is not this cache's to keep"
        );
    }

    #[test]
    fn an_outage_and_a_server_fault_each_mark_the_copy_differently() {
        let stub = Scripted::new();
        stub.answer(json_response(200, listing(0)));
        let dir = tempfile::tempdir().expect("scratch");
        let written = Utc::now();
        browse_at(stub.clone(), dir.path(), written)
            .list(&Query::default(), false)
            .expect("stored");

        stub.unreachable();
        let later = browse_at(
            stub.clone(),
            dir.path(),
            written + OldDuration::seconds(120),
        );
        let page = later
            .list(&Query::default(), false)
            .expect("last good copy");
        let note = page.cache.expect("marked as a fallback");
        assert_eq!(note.cause, "unreachable");
        assert_eq!(note.cached_at, written.to_rfc3339());
        assert_eq!(page.packages.len(), 1);

        stub.answer(TransportResponse {
            status: 503,
            headers: Vec::new(),
            body: Vec::new(),
        });
        let page = later
            .list(
                &Query {
                    sort: "new".to_owned(),
                    ..Default::default()
                },
                true,
            )
            .expect_err("a different query has no stored copy");
        assert_eq!(page.code(), "market.bad_response");

        stub.answer(TransportResponse {
            status: 500,
            headers: Vec::new(),
            body: Vec::new(),
        });
        let page = later.list(&Query::default(), true).expect("last good copy");
        assert_eq!(page.cache.expect("marked").cause, "bad_response");
    }

    #[test]
    fn a_refusal_drops_the_stored_copy_instead_of_answering_from_it() {
        let stub = Scripted::new();
        stub.answer(json_response(200, listing(0)));
        let dir = tempfile::tempdir().expect("scratch");
        let now = Utc::now();
        let client = browse_at(stub.clone(), dir.path(), now);
        client.list(&Query::default(), false).expect("stored");
        assert_eq!(stored(dir.path()).len(), 1);
        stub.answer(TransportResponse {
            status: 404,
            headers: Vec::new(),
            body: Vec::new(),
        });
        let error = client
            .list(&Query::default(), true)
            .expect_err("the registry says there is nothing here");
        assert_eq!(error.code(), "market.not_found");
        assert!(
            stored(dir.path()).is_empty(),
            "a refusal retires the copy that contradicts it"
        );
    }
}
