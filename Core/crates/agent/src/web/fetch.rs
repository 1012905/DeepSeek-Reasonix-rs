//! The production fetch host (Go `builtin/webfetch.go` + `builtin/webimage.go`
//! over the `WebHost` seam) and the `web_fetch` chain card (Go
//! `internal/tools/fetchchain`). Redirects are decided by the kernel's own
//! `safety::redirectguard::stay_on_origin` — the permitted scope for a
//! user-chosen address — and a hop that leaves it is refused before it dials.
//! The dial-time address table mirrors Go's `blockedFetchAddress` lexically:
//! loopback stays reachable, private, link-local, unspecified, CGNAT and
//! multicast literals refuse; DNS rebinding is the recorded gap (§PR chains).

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use reasonix_provider::web::{WebClient, WebReply};
use reasonix_safety::redirectguard::{TargetUrl, stay_on_origin};
use reasonix_tools::abi::Tool;
use reasonix_tools::builtin::conditional::{
    FetchBackend, FetchChain, FetchConsent, FetchPage as ChainPage, FetchVet,
};
use reasonix_tools::builtin::web::{
    FetchPage, ImageImportArgs, ImageReceipt, MSG_FETCH_INTERNAL_ADDRESS, WebHost,
    render_fetch_page, vet_fetch_url,
};
use reasonix_tools::refusal::Refusal;

use super::image;
use super::page::{self, looks_like_html, page_images, web_image_url};
use super::search::BackendFailure;
use super::{DeepSeekApi, WebInputs};

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const FETCH_MAX: usize = 1 << 20;
const IMAGE_TIMEOUT: Duration = Duration::from_secs(30);
const IMAGE_MAX: usize = 8 << 20;
const DEEPSEEK_FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const DEEPSEEK_FETCH_MAX_BODY: usize = 8 << 20;
const DEEPSEEK_FETCH_MAX_CONTENT: usize = 1 << 20;
const ACCEPT_HTML: (&str, &str) = (
    "accept",
    "text/html,text/plain,text/markdown,application/json,*/*;q=0.5",
);
const UA: (&str, &str) = ("user-agent", "reasonix-web-fetch/1.0");

/// A refused internal address, carried with Go's stable sentence so the chain
/// reports the same identity the builtin fetch always has.
#[derive(Debug)]
struct InternalAddress(String);

impl std::fmt::Display for InternalAddress {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{MSG_FETCH_INTERNAL_ADDRESS} {}", self.0)
    }
}

impl std::error::Error for InternalAddress {}

/// The host bound into `web_fetch` / `import_web_image` contexts.
pub struct NetHost {
    client: Arc<WebClient>,
    workspace_root: String,
}

impl NetHost {
    pub(super) fn new(client: Arc<WebClient>, workspace_root: String) -> Self {
        NetHost {
            client,
            workspace_root,
        }
    }
}

impl WebHost for NetHost {
    fn fetch_page(&self, url: &str) -> Result<FetchPage, Box<dyn std::error::Error + Send + Sync>> {
        let raw = self.fetch_raw(url, true, FETCH_MAX, FETCH_TIMEOUT)?;
        let body = String::from_utf8_lossy(&raw.reply.body).into_owned();
        let text = if raw.content_type.contains("text/html") || looks_like_html(&body) {
            let mut text = page::html_to_text(&body);
            let candidates = page_images(&body, &raw.final_url);
            if !candidates.is_empty() {
                text.push_str(&page::candidates_note(&candidates));
            }
            text
        } else {
            body
        };
        Ok(FetchPage {
            status: raw.reply.status as i64,
            status_text: status_text(&raw.reply),
            content_type: raw.content_type,
            bytes: raw.reply.body.len(),
            text: text.trim().to_owned(),
        })
    }

    fn import_image(
        &self,
        args: &ImageImportArgs,
    ) -> Result<ImageReceipt, Box<dyn std::error::Error + Send + Sync>> {
        let page = self.fetch_raw(&args.url, true, FETCH_MAX, IMAGE_TIMEOUT)?;
        let body = String::from_utf8_lossy(&page.reply.body).into_owned();
        let found = page_images(&body, &page.final_url)
            .into_iter()
            .any(|candidate| candidate.url == args.image_url);
        if !found {
            return Err(Box::new(std::io::Error::other(
                "image_url is not an observed image on the source page",
            )));
        }
        // Go reads limit+1 so the overflow is distinguishable from the body.
        let fetched = self.fetch_raw(&args.image_url, false, IMAGE_MAX + 1, IMAGE_TIMEOUT)?;
        if !(200..300).contains(&fetched.reply.status) {
            return Err(Box::new(std::io::Error::other(format!(
                "image source returned HTTP {}",
                fetched.reply.status
            ))));
        }
        if fetched.reply.spilled || fetched.reply.body.len() > IMAGE_MAX {
            return Err(Box::new(std::io::Error::other(format!(
                "image source exceeds {IMAGE_MAX} bytes",
            ))));
        }
        let data = fetched.reply.body;
        let sniffed = image::sniff(&data)
            .map_err(|reason| invalid_image(&reason))?;
        if sniffed.width < 1
            || sniffed.height < 1
            || sniffed.width * sniffed.height > 40_000_000
        {
            return Err(Box::new(std::io::Error::other(
                "image dimensions exceed limit",
            )));
        }
        if !image::extension_matches(&args.path, sniffed.format) {
            return Err(Box::new(std::io::Error::other(format!(
                "path extension must match {} image",
                sniffed.format
            ))));
        }
        image::save(&self.workspace_root, &args.path, &data)?;
        Ok(ImageReceipt {
            path: args.path.clone(),
            alt: args.alt.clone(),
            source: page.final_url,
            image_url: fetched.final_url,
            sha256: image::sha256_hex(&data),
            width: sniffed.width,
            height: sniffed.height,
        })
    }
}

fn invalid_image(reason: &str) -> Box<dyn std::error::Error + Send + Sync> {
    Box::new(std::io::Error::other(format!(
        "unsupported or invalid raster image: {reason}"
    )))
}

fn status_text(reply: &WebReply) -> String {
    format!("{} {}", reply.status, reply.reason)
}

/// One answered request: the bytes, the final address the hops landed on, and
/// the lowered content type the response carried.
struct Raw {
    reply: WebReply,
    content_type: String,
    final_url: String,
}

impl NetHost {
    /// GETs with the page headers (or just the UA for images), following
    /// redirects only while `stay_on_origin` allows the hop, refusing
    /// internal-address targets at every dial the Go transport refuses.
    fn fetch_raw(
        &self,
        url: &str,
        html: bool,
        cap: usize,
        timeout: Duration,
    ) -> Result<Raw, Box<dyn std::error::Error + Send + Sync>> {
        let origin = TargetUrl::parse(url.trim())
            .ok_or_else(|| std::io::Error::other("url must be an absolute http(s) address"))?;
        let mut current = origin.to_url_string();
        let mut hops = 0usize;
        loop {
            let target = TargetUrl::parse(&current)
                .ok_or_else(|| std::io::Error::other("url must be an absolute http(s) address"))?;
            if blocked_fetch_host(target.hostname()) {
                return Err(Box::new(InternalAddress(target.hostname().to_owned())));
            }
            let headers: Vec<(&str, &str)> = if html {
                vec![UA, ACCEPT_HTML]
            } else {
                vec![UA]
            };
            let reply = self.client.get(&current, &headers, cap, timeout)?;
            let redirect = if (300..400).contains(&reply.status) {
                reply.header("location").unwrap_or_default().to_owned()
            } else {
                String::new()
            };
            if redirect.is_empty() {
                let content_type = reply
                    .header("content-type")
                    .unwrap_or_default()
                    .to_lowercase();
                return Ok(Raw {
                    final_url: current,
                    content_type,
                    reply,
                });
            }
            let next = web_image_url(&redirect, &current).ok_or_else(|| {
                std::io::Error::other(format!("invalid redirect URL {redirect:?}"))
            })?;
            let next_target =
                TargetUrl::parse(&next).ok_or_else(|| {
                    std::io::Error::other(format!("invalid redirect URL {next:?}"))
                })?;
            stay_on_origin().check(Some(&origin), Some(&next_target), hops)?;
            hops += 1;
            current = next;
        }
    }
}

/// Go `blockedFetchAddress`: loopback answers (the agent can reach localhost
/// via bash anyway); private, link-local, unspecified, CGNAT and multicast
/// refuse. Names pass — resolution belongs to the transport.
fn blocked_fetch_host(hostname: &str) -> bool {
    let host = hostname.trim_matches(['[', ']']);
    if let Some(v4) = host.parse::<std::net::Ipv4Addr>().ok() {
        let octets = v4.octets();
        return !v4.is_loopback()
            && (v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (octets[0] == 100 && (64..=127).contains(&octets[1])));
    }
    if let Ok(v6) = host.parse::<std::net::Ipv6Addr>() {
        if let Some(mapped) = v6.to_ipv4_mapped() {
            return blocked_fetch_host(&mapped.to_string());
        }
        return !v6.is_loopback()
            && (v6.is_unspecified()
                || v6.is_multicast()
                || is_v6_unique_local(&v6)
                || is_v6_link_local(&v6));
    }
    false
}

fn is_v6_unique_local(v6: &std::net::Ipv6Addr) -> bool {
    matches!(v6.octets()[0] & 0xfe, 0xfc)
}

fn is_v6_link_local(v6: &std::net::Ipv6Addr) -> bool {
    let o = v6.octets();
    o[0] == 0xfe && o[1] & 0xc0 == 0x80
}

// --- chain card ---------------------------------------------------------------

/// The `web_fetch` chain the config's `web_fetch_backends` names; no usable
/// backend means no card, and the builtin host tool keeps its position.
pub(super) fn resolve_chain(
    inputs: &WebInputs,
    host: &Arc<dyn WebHost>,
    client: Arc<WebClient>,
) -> Option<Arc<dyn Tool>> {
    let mut backends: Vec<Arc<dyn FetchBackend>> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for raw in &inputs.fetch_backends {
        let name = raw.trim();
        if seen.iter().any(|known| known == name) {
            continue;
        }
        seen.push(name.to_owned());
        match name {
            "local" => backends.push(Arc::new(LocalBackend {
                host: Arc::clone(host),
            })),
            "deepseek_api" => {
                if let Some(api) = &inputs.deepseek {
                    backends.push(Arc::new(DeepSeekFetch {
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
    // The sinks (fallback/billed notices) are the recorded residual: their
    // host-side event surface belongs to another slice.
    Some(Arc::new(FetchChain::new(
        backends,
        Some(Arc::new(SsrfVet)),
        Some(Arc::new(AllowedConsent {
            allowed: inputs.paid_fetch_allowed.clone(),
        })),
        None,
        None,
    )))
}

struct LocalBackend {
    host: Arc<dyn WebHost>,
}

impl FetchBackend for LocalBackend {
    fn name(&self) -> &str {
        "local"
    }

    fn paid(&self) -> bool {
        false
    }

    fn fetch(&self, url: &str) -> Result<ChainPage, Box<dyn std::error::Error + Send + Sync>> {
        let page = self.host.fetch_page(url)?;
        if !(200..=299).contains(&(page.status as i32)) {
            return Err(Box::new(BackendFailure::status(page.status as u16)));
        }
        if page.text.is_empty() {
            return Err(Box::new(BackendFailure::empty()));
        }
        let rendered = render_fetch_page(&page);
        Ok(ChainPage {
            title: String::new(),
            text: page.text.clone(),
            status: page.status as i32,
            rendered,
        })
    }
}

/// Reuses the tool layer's URL vetting identities verbatim (`web.url_*`,
/// `web.internal_address`) for the paid path (Go `fetchchain` vets before
/// billing).
struct SsrfVet;

impl FetchVet for SsrfVet {
    fn vet(&self, url: &str) -> Result<(), Refusal> {
        vet_fetch_url(url)
    }
}

struct AllowedConsent {
    allowed: Vec<String>,
}

impl FetchConsent for AllowedConsent {
    fn consent(&self, backend: &str, _url: &str) -> bool {
        self.allowed.iter().any(|name| name == backend)
    }
}

struct DeepSeekFetch {
    api: DeepSeekApi,
    client: Arc<WebClient>,
}

impl FetchBackend for DeepSeekFetch {
    fn name(&self) -> &str {
        "deepseek_api"
    }

    fn paid(&self) -> bool {
        true
    }

    fn fetch(&self, url: &str) -> Result<ChainPage, Box<dyn std::error::Error + Send + Sync>> {
        if self.api.api_key.is_empty() {
            return Err(Box::new(BackendFailure::code("fetch.unauthorized")));
        }
        let body = serde_json::to_vec(&serde_json::json!({ "url": url }))
            .expect("a string map encodes");
        let endpoint = format!("{}/v1/tools/fetch", self.api.base_url.trim_end_matches('/'));
        let auth = format!("Bearer {}", self.api.api_key);
        let reply = self
            .client
            .post(
                &endpoint,
                &[
                    ("authorization", auth.as_str()),
                    ("content-type", "application/json"),
                ],
                &body,
                DEEPSEEK_FETCH_MAX_BODY,
                DEEPSEEK_FETCH_TIMEOUT,
            )
            .map_err(|_| BackendFailure::transport())?;
        if reply.status != 200 {
            return Err(Box::new(BackendFailure::code(fetch_status_code(
                reply.status,
            ))));
        }
        let parsed: Value = serde_json::from_slice(&reply.body)
            .map_err(|_| BackendFailure::decode())?;
        let mut text = parsed
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if text.is_empty() {
            return Err(Box::new(BackendFailure::empty()));
        }
        if text.len() > DEEPSEEK_FETCH_MAX_CONTENT {
            text = format!(
                "{}\n\n(truncated)",
                truncate_bytes(&text, DEEPSEEK_FETCH_MAX_CONTENT)
            );
        }
        Ok(ChainPage {
            title: parsed
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_owned(),
            text,
            status: 200,
            rendered: String::new(),
        })
    }
}

fn fetch_status_code(status: u16) -> &'static str {
    match status {
        401 => "fetch.unauthorized",
        402 => "fetch.insufficient_balance",
        403 => "fetch.refused_by_policy",
        404 => "fetch.no_content",
        429 => "fetch.rate_limited",
        408 | 500 | 504 => "fetch.upstream_unavailable",
        _ if status >= 500 => "fetch.upstream_unavailable",
        _ => "fetch.bad_request",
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
