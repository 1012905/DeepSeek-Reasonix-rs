//! The `web_search` backend chain (Go `internal/tools/websearch/chain.go`,
//! `searxng.go`, `deepseek.go`): free backends first, a paid one only when the
//! user already allowed its charge, and the first backend with hits answers.
//! The backend that served is named in the summary so the model cites the
//! instance that actually dialed.

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use reasonix_provider::web::{WebClient, WebReply};
use reasonix_tools::builtin::conditional::{
    ERR_WEB_QUERY, SearchResult, WEB_SEARCH_QUERY_MAX, WEB_SEARCH_SOURCES_CAP,
    WEB_SEARCH_SUMMARY_CAP, WEB_SEARCH_TIMEOUT_SECS, WebSearchProvider,
};
use reasonix_tools::refusal::Refusal;

use super::{DeepSeekApi, WebInputs};

/// Go `websearch.CodeAllBackendsFailed` / `CodeFreeFailedPaidNeedsConsent`:
/// the frozen websearch identities, carried across unchanged.
const CODE_SEARCH_ALL_FAILED: &str = "search.all_backends_failed";
const CODE_SEARCH_NEEDS_CONSENT: &str = "search.free_failed_paid_needs_consent";

const SEARXNG_MAX_BODY: usize = 2 << 20;
const SEARXNG_MAX_HITS: usize = 10;
const SEARXNG_MAX_SNIPPET: usize = 500;
const DEEPSEEK_MAX_BODY: usize = 4 << 20;
const DEEPSEEK_QUERY_RUNES: usize = 128;
const DEEPSEEK_COUNT: usize = 10;
const DEEPSEEK_TIMEOUT: Duration = Duration::from_secs(30);

/// One backend's reason for not answering. `identity` is what the model is
/// told — the backend's own code, else the fail kind (Go `BackendError`).
#[derive(Debug)]
pub(super) struct BackendFailure {
    identity: String,
}

impl BackendFailure {
    pub(super) fn code(code: &'static str) -> Self {
        BackendFailure {
            identity: code.to_owned(),
        }
    }

    pub(super) fn transport() -> Self {
        BackendFailure {
            identity: "transport".to_owned(),
        }
    }

    pub(super) fn status(_status: u16) -> Self {
        BackendFailure {
            identity: "status".to_owned(),
        }
    }

    pub(super) fn decode() -> Self {
        BackendFailure {
            identity: "decode".to_owned(),
        }
    }

    pub(super) fn empty() -> Self {
        BackendFailure {
            identity: "empty".to_owned(),
        }
    }
}

impl std::fmt::Display for BackendFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.identity)
    }
}

impl std::error::Error for BackendFailure {}

struct Hit {
    title: String,
    url: String,
    snippet: String,
}

trait SearchBackend: Send + Sync {
    fn name(&self) -> &str;
    fn paid(&self) -> bool;
    fn search(&self, query: &str) -> Result<Vec<Hit>, BackendFailure>;
}

/// Resolves the chain the config names; no buildable backend means no port,
/// which keeps the card's `web.provider_unavailable` refusal (Go
/// `config.ResolveWebSearch` returning nil).
pub(super) fn resolve(
    inputs: &WebInputs,
    client: Arc<WebClient>,
) -> Option<Arc<dyn WebSearchProvider>> {
    let mut backends: Vec<Arc<dyn SearchBackend>> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in &inputs.search_backends {
        let name = raw.trim();
        if seen.iter().any(|known| known == name) {
            continue;
        }
        seen.push(name.to_owned());
        match name {
            "searxng" => {
                let url = inputs.searxng_url.as_deref().unwrap_or_default();
                if let Some(searxng) = Searxng::new(url, Arc::clone(&client)) {
                    backends.push(Arc::new(searxng));
                }
            }
            "deepseek_api" => {
                if let Some(api) = &inputs.deepseek {
                    backends.push(Arc::new(DeepSeekSearch {
                        api: api.clone(),
                        client: Arc::clone(&client),
                    }));
                }
            }
            _ => {}
        }
    }
    if backends.is_empty() {
        return None;
    }
    Some(Arc::new(SearchChain {
        backends,
        paid_allowed: inputs.paid_search_allowed.clone(),
    }))
}

struct SearchChain {
    backends: Vec<Arc<dyn SearchBackend>>,
    paid_allowed: Vec<String>,
}

impl WebSearchProvider for SearchChain {
    fn search(
        &self,
        query: &str,
    ) -> Result<SearchResult, Box<dyn std::error::Error + Send + Sync>> {
        let query = query.trim();
        if query.is_empty() || query.len() > WEB_SEARCH_QUERY_MAX {
            return Err(Box::new(Refusal::code(
                "web.search_invalid_query",
                ERR_WEB_QUERY,
            )));
        }
        let mut needs_consent = false;
        let mut failed: Vec<String> = Vec::new();
        for backend in &self.backends {
            if backend.paid() && !self.paid_allowed.iter().any(|n| n == backend.name()) {
                needs_consent = true;
                continue;
            }
            match backend.search(query) {
                Ok(hits) => return Ok(render(backend.name(), &hits)),
                Err(failure) => {
                    failed.push(format!("{}: {}", backend.name(), failure.identity));
                }
            }
        }
        // Go's chain answers these two with their own refusal codes; the
        // identities are the frozen websearch ones, reused, never renamed.
        let refusal = if needs_consent {
            Refusal::code(
                CODE_SEARCH_NEEDS_CONSENT,
                "The free search backends did not answer, and the paid one needs the user's consent before it is called.",
            )
        } else {
            Refusal::code(
                CODE_SEARCH_ALL_FAILED,
                format!("No search backend answered ({}).", failed.join("; ")),
            )
        };
        Err(Box::new(refusal))
    }
}

/// The tool caps bound what one search puts into the context; the cut is
/// byte-level, backed off a partial rune (Go `boundedText`).
fn render(name: &str, hits: &[Hit]) -> SearchResult {
    let mut summary = format!("[searched via {name}]\n");
    let mut sources = String::new();
    let mut truncated = false;
    for hit in hits {
        let line = if hit.snippet.is_empty() {
            format!("- {}\n", hit.title)
        } else {
            format!("- {}: {}\n", hit.title, hit.snippet)
        };
        push_capped(&mut summary, &line, WEB_SEARCH_SUMMARY_CAP, &mut truncated);
        let source = format!("- [{}]({})\n", hit.title, hit.url);
        push_capped(
            &mut sources,
            &source,
            WEB_SEARCH_SOURCES_CAP,
            &mut truncated,
        );
    }
    SearchResult {
        summary: summary.trim_end().to_owned(),
        sources: sources.trim_end().to_owned(),
        truncated,
    }
}

fn push_capped(target: &mut String, line: &str, cap: usize, truncated: &mut bool) {
    let remaining = cap.saturating_sub(target.len());
    if line.len() > remaining {
        *truncated = true;
        target.push_str(truncate_bytes(line, remaining));
    } else {
        target.push_str(line);
    }
}

fn truncate_bytes(s: &str, n: usize) -> &str {
    if s.len() <= n {
        return s;
    }
    let mut cut = n;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    &s[..cut]
}

/// Percent-encodes one query value as Go's `url.QueryEscape` does:
/// alphanumerics and `-_.~*` stay, a space becomes `+`.
fn query_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'*' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

// --- searxng -----------------------------------------------------------------

/// The user's own SearXNG instance over its JSON format (free).
struct Searxng {
    origin: String,
    path: String,
    client: Arc<WebClient>,
}

impl Searxng {
    /// Validates the instance address the way Go `config.ValidateSearxngURL`
    /// does: an http(s) origin with host, no credentials, no query, no
    /// fragment; an optional path prefix.
    fn new(raw: &str, client: Arc<WebClient>) -> Option<Searxng> {
        let raw = raw.trim();
        let (scheme, rest) = raw.split_once("://")?;
        if scheme != "http" && scheme != "https" {
            return None;
        }
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        let tail = &rest[authority_end..];
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        if tail.contains('?') || tail.contains('#') {
            return None;
        }
        Some(Searxng {
            origin: format!("{scheme}://{authority}"),
            path: tail.to_owned(),
            client,
        })
    }

    /// One JSON query round trip, as far as the wire: the dial and the reply,
    /// which the backend decodes into hits and the probe renders as a verdict
    /// (Go `Searxng.Search`, whose URL spelling both callers share).
    fn query(&self, query: &str, budget: Duration) -> Result<WebReply, BackendFailure> {
        // Go's `url.Values.Encode` sorts by key: format first, then q.
        let endpoint = format!("{}{}", self.origin, self.path.trim_end_matches('/'));
        let url = format!("{endpoint}/search?format=json&q={}", query_escape(query));
        self.client
            .get(
                &url,
                &[("accept", "application/json")],
                SEARXNG_MAX_BODY,
                budget,
            )
            .map_err(|_| BackendFailure {
                identity: "search.searxng_unreachable".to_owned(),
            })
    }
}

impl SearchBackend for Searxng {
    fn name(&self) -> &str {
        "searxng"
    }

    fn paid(&self) -> bool {
        false
    }

    fn search(&self, query: &str) -> Result<Vec<Hit>, BackendFailure> {
        let reply = self.query(query, Duration::from_secs(WEB_SEARCH_TIMEOUT_SECS))?;
        if reply.status != 200 {
            return Err(BackendFailure {
                identity: searxng_status_code(reply.status).to_owned(),
            });
        }
        let body = String::from_utf8_lossy(&reply.body).into_owned();
        let Ok(parsed) = serde_json::from_str::<Value>(&body) else {
            return Err(BackendFailure {
                identity: "search.searxng_not_searxng".to_owned(),
            });
        };
        // An answer without the raw `results` key is not SearXNG's; an
        // empty list is "found nothing" (Go keeps those apart).
        let Some(Value::Array(rows)) = parsed.get("results") else {
            return Err(BackendFailure {
                identity: "search.searxng_not_searxng".to_owned(),
            });
        };
        let mut hits = Vec::new();
        for row in rows {
            let url = row.get("url").and_then(Value::as_str).unwrap_or_default();
            if url.is_empty() || hits.len() == SEARXNG_MAX_HITS {
                continue;
            }
            hits.push(Hit {
                title: row
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                url: url.to_owned(),
                snippet: truncate_bytes(
                    row.get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    SEARXNG_MAX_SNIPPET,
                )
                .to_owned(),
            });
        }
        if hits.is_empty() {
            return Err(BackendFailure {
                identity: "empty".to_owned(),
            });
        }
        Ok(hits)
    }
}

fn searxng_status_code(status: u16) -> &'static str {
    if status == 403 {
        "search.searxng_json_disabled"
    } else if (300..400).contains(&status) {
        "search.searxng_redirected"
    } else {
        "search.searxng_status"
    }
}

// --- searxng probe -------------------------------------------------------------

/// The one dial budget a probe carries (Go `searxngProbeTimeout`): a window
/// waits eight seconds for the verdict, not the ninety a real search gets.
const SEARXNG_PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Why a probe never dialed: the saved address does not validate (Go
/// `config.ErrBadSearxngURL`), which the route refuses instead of probing.
#[derive(Debug)]
pub struct InvalidSearxngAddress;

/// What one test query to an instance showed (Go `websearch.SearxngProbe`).
/// `code` is empty when the instance answered; `status` is the HTTP status
/// when that is what refused.
#[derive(Debug, Default, Serialize)]
pub struct SearxngProbe {
    pub ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub status: u16,
}

fn is_zero(value: &u16) -> bool {
    *value == 0
}

/// One test search to the address the user saved (Go
/// `websearch.ProbeSearxng`). The request names no address — what it reaches
/// is what the user saved, and a window saves the field first — the dial
/// follows no redirect and takes no proxy, and an answer with no hits still
/// proves the instance (Go's `FailEmpty` arm).
pub fn probe_searxng(saved: &str) -> Result<SearxngProbe, InvalidSearxngAddress> {
    let backend =
        Searxng::new(saved, Arc::new(WebClient::new(None))).ok_or(InvalidSearxngAddress)?;
    let reply = match backend.query("searxng", SEARXNG_PROBE_TIMEOUT) {
        Ok(reply) => reply,
        Err(failure) => {
            return Ok(SearxngProbe {
                code: failure.identity,
                ..SearxngProbe::default()
            });
        }
    };
    Ok(match reply.status {
        200 => {
            let answered = String::from_utf8_lossy(&reply.body)
                .parse::<Value>()
                .ok()
                .and_then(|parsed| parsed.get("results").and_then(Value::as_array).cloned())
                .is_some();
            if answered {
                SearxngProbe {
                    ok: true,
                    ..SearxngProbe::default()
                }
            } else {
                SearxngProbe {
                    code: "search.searxng_not_searxng".to_owned(),
                    ..SearxngProbe::default()
                }
            }
        }
        status => SearxngProbe {
            code: searxng_status_code(status).to_owned(),
            status,
            ..SearxngProbe::default()
        },
    })
}

// --- deepseek search api -------------------------------------------------------

struct DeepSeekSearch {
    api: DeepSeekApi,
    client: Arc<WebClient>,
}

impl SearchBackend for DeepSeekSearch {
    fn name(&self) -> &str {
        "deepseek_api"
    }

    fn paid(&self) -> bool {
        true
    }

    fn search(&self, query: &str) -> Result<Vec<Hit>, BackendFailure> {
        if self.api.api_key.is_empty() {
            return Err(BackendFailure {
                identity: "search.unauthorized".to_owned(),
            });
        }
        let bounded: String = query.chars().take(DEEPSEEK_QUERY_RUNES).collect();
        let body = serde_json::to_vec(&serde_json::json!({
            "query": bounded,
            "count": DEEPSEEK_COUNT,
        }))
        .expect("a string map encodes");
        let url = format!(
            "{}/v1/tools/search",
            self.api.base_url.trim_end_matches('/')
        );
        let auth = format!("Bearer {}", self.api.api_key);
        let reply = self
            .client
            .post(
                &url,
                &[
                    ("authorization", auth.as_str()),
                    ("content-type", "application/json"),
                ],
                &body,
                DEEPSEEK_MAX_BODY,
                DEEPSEEK_TIMEOUT,
            )
            .map_err(|_| BackendFailure {
                identity: "transport".to_owned(),
            })?;
        if reply.status != 200 {
            return Err(BackendFailure {
                identity: deepseek_status_code(reply.status).to_owned(),
            });
        }
        let parsed: Value = serde_json::from_slice(&reply.body).map_err(|_| BackendFailure {
            identity: "decode".to_owned(),
        })?;
        let mut hits = Vec::new();
        if let Some(Value::Array(rows)) = parsed.get("results") {
            for row in rows {
                let url = row.get("url").and_then(Value::as_str).unwrap_or_default();
                if url.is_empty() {
                    continue;
                }
                let mut snippet = row
                    .get("snippet")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if snippet.is_empty() {
                    snippet = row
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                }
                hits.push(Hit {
                    title: row
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    url: url.to_owned(),
                    snippet: truncate_bytes(&snippet, SEARXNG_MAX_SNIPPET).to_owned(),
                });
            }
        }
        if hits.is_empty() {
            return Err(BackendFailure {
                identity: "empty".to_owned(),
            });
        }
        Ok(hits)
    }
}

fn deepseek_status_code(status: u16) -> &'static str {
    match status {
        401 => "search.unauthorized",
        402 => "search.insufficient_balance",
        429 => "search.rate_limited",
        408 | 500 | 504 => "search.upstream_unavailable",
        _ if status >= 500 => "search.upstream_unavailable",
        _ => "search.bad_request",
    }
}
