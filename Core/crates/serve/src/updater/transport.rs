//! Outbound transport for the update catalog and artifacts.
//!
//! One hyper legacy client over a hand-wired TCP+rustls connector (the same
//! crypto line as the provider slice): rustls with the ring provider and the
//! Mozilla root bundle. Every URL is checked against the host allow-list
//! before dialing; non-allow-listed hosts are refused at the boundary, not
//! after the bytes arrive. A redirect is re-checked on the same terms at every
//! hop, so the chain never reaches a host the first request could not.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body as HttpBody, Frame};
use hyper::body::Incoming;
use hyper::rt::{Read as HyperRead, Write as HyperWrite};
use hyper::{Method, Request, Response, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};
use reasonix_safety::redirectguard::{
    FollowGuard, RedirectRefusal, TargetUrl, follow, same_origin,
};
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tower::Service;

use crate::updater::manifest::ManifestError;

/// Hosts release documents and artifacts may come from. `github.com` serves the
/// per-version release assets and their redirects; `raw.githubusercontent.com`
/// serves the two channel documents off the `studio-update` branch. The two asset
/// hosts a release redirect lands on are listed entries in their own right:
/// `release_redirect_guard()` registers every host here both bare and in its own
/// `.sub` form, so one host's subdomains never stand in for another's.
pub const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Longest redirect chain one fetch follows. GitHub answers a release asset
/// with one hop to a signed host, so a chain this long is already off-script.
const MAX_REDIRECT_HOPS: usize = 3;

/// Hard upper bound on every JSON document the updater reads — the channel
/// catalog, the rollback index, and one release's own manifest. A manifest is a
/// small document; the room above it is the index's couple of dozen rows.
const CATALOG_CAP: usize = 256 * 1024;
/// Hard upper bound on one downloaded artifact, independent of the catalog's
/// own size claim.
pub const ARTIFACT_HARD_CAP: u64 = 2 * 1024 * 1024 * 1024;
/// How long a download may stall before the move is refused.
const STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Header-phase timeout for a catalog request.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// Why an outbound call failed, carried as a dotted code the UI can classify.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("update.host_rejected: {0}")]
    HostRejected(String),
    #[error("update.redirect_refused: {0}")]
    RedirectRefused(String),
    #[error("update.catalog_unreachable: {0}")]
    CatalogUnreachable(String),
    /// The socket opened and the chain it presented was rejected by every root
    /// this system holds. Distinct from `CatalogUnreachable`, which says the
    /// host was never reached: retrying cannot fix a trust problem.
    #[error("update.catalog_tls_untrusted: {0}")]
    CatalogTlsUntrusted(String),
    #[error("update.download_failed: {0}")]
    DownloadFailed(String),
    #[error("update.too_large: artifact exceeds the size bound")]
    TooLarge,
    #[error("update.cancelled")]
    Cancelled,
}

impl TransportError {
    /// The wire-stable code the failure carries.
    pub fn code(&self) -> &'static str {
        match self {
            TransportError::HostRejected(_) => "update.host_rejected",
            TransportError::RedirectRefused(_) => "update.redirect_refused",
            TransportError::CatalogUnreachable(_) => "update.catalog_unreachable",
            TransportError::CatalogTlsUntrusted(_) => "update.catalog_tls_untrusted",
            TransportError::DownloadFailed(_) => "update.download_failed",
            TransportError::TooLarge => "update.too_large",
            TransportError::Cancelled => "update.cancelled",
        }
    }
}

impl From<ManifestError> for TransportError {
    fn from(err: ManifestError) -> Self {
        TransportError::CatalogUnreachable(err.to_string())
    }
}

/// sha256 lowercase hex of a byte slice.
pub fn digest_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

/// Public URL boundary check for tests: scheme + host allow-list.
pub fn validate_url(url: &str, allow_http_loopback: bool) -> Result<(), TransportError> {
    validate_url_parts(url, allow_http_loopback).map(|_| ())
}

fn validate_url_parts(url: &str, allow_http_loopback: bool) -> Result<Uri, TransportError> {
    let uri: Uri = url
        .parse()
        .map_err(|_| TransportError::HostRejected(format!("invalid URL: {url}")))?;
    let scheme = uri.scheme_str().unwrap_or("");
    let host = uri
        .host()
        .ok_or_else(|| TransportError::HostRejected("URL has no host".to_owned()))?;
    let loopback = is_loopback_host(host);
    if scheme != "https" && !(allow_http_loopback && loopback) {
        return Err(TransportError::HostRejected(format!(
            "non-https URL refused: {url}"
        )));
    }
    if !loopback && !host_allowed(host) {
        return Err(TransportError::HostRejected(format!(
            "host {host} is not on the update allow-list"
        )));
    }
    Ok(uri)
}

fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host == "localhost" || host == "::1"
}

/// The redirect guard over the same hosts a first request may dial, each name
/// also in its `.sub` form so the chain reads one allow-list, not two.
fn release_redirect_guard() -> FollowGuard {
    let hosts: Vec<String> = ALLOWED_HOSTS
        .iter()
        .flat_map(|host| [(*host).to_string(), format!(".{host}")])
        .collect();
    follow(&hosts.iter().map(String::as_str).collect::<Vec<&str>>())
}

/// Whether `host` is on the allow-list, including subdomains of the listed
/// roots.
pub fn host_allowed(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    ALLOWED_HOSTS
        .iter()
        .any(|root| host == *root || host.ends_with(&format!(".{root}")))
}

/// One established connection: plain TCP or TLS-wrapped TCP.
enum Conn {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_flush(cx),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// The connector response the legacy client reads: hyper's IO traits over the
/// raw connection.
pub(crate) struct ConnIo {
    io: TokioIo<Conn>,
}

impl ConnIo {
    fn new(conn: Conn) -> Self {
        Self {
            io: TokioIo::new(conn),
        }
    }
}

impl HyperRead for ConnIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, buf)
    }
}

impl HyperWrite for ConnIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

impl Connection for ConnIo {
    fn connected(&self) -> Connected {
        Connected::new()
    }
}

/// Where a dial stopped. The phase is the identity the caller classifies on;
/// `io::Error` alone cannot say a refused socket from a rejected certificate.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("dns resolution for {host} failed")]
    Dns {
        host: String,
        #[source]
        source: io::Error,
    },
    #[error("no address resolved for {host}")]
    NoAddress { host: String },
    #[error("{host} is not a name TLS can present")]
    Name {
        host: String,
        #[source]
        source: io::Error,
    },
    #[error("tcp connect to {host}:{port} failed")]
    Tcp {
        host: String,
        port: u16,
        #[source]
        source: io::Error,
    },
    #[error("tls handshake with {host} failed")]
    Tls {
        host: String,
        #[source]
        source: io::Error,
    },
    #[error("{0} has no host")]
    NoHost(String),
}

/// Resolves, connects, and (for https) TLS-wraps one connection.
#[derive(Clone)]
pub(crate) struct Connector {
    tls: Arc<rustls::ClientConfig>,
}

impl Connector {
    pub(crate) fn new() -> Result<Connector, TransportError> {
        let config = reasonix_provider::tls::client_config(&[])
            .map_err(|err| TransportError::DownloadFailed(err.to_string()))?;
        Ok(Connector {
            tls: Arc::new(config),
        })
    }
}

impl Service<Uri> for Connector {
    type Response = ConnIo;
    type Error = ConnectError;
    type Future = Pin<Box<dyn Future<Output = Result<ConnIo, ConnectError>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let tls = self.tls.clone();
        Box::pin(async move {
            let scheme = dst.scheme_str().unwrap_or("https");
            let host = dst
                .host()
                .ok_or_else(|| ConnectError::NoHost(dst.to_string()))?
                .to_owned();
            let port = dst
                .port_u16()
                .unwrap_or(if scheme == "https" { 443 } else { 80 });
            let addr = tokio::net::lookup_host((host.as_str(), port))
                .await
                .map_err(|err| ConnectError::Dns {
                    host: host.clone(),
                    source: err,
                })?
                .next()
                .ok_or_else(|| ConnectError::NoAddress { host: host.clone() })?;
            let tcp = TcpStream::connect(addr)
                .await
                .map_err(|err| ConnectError::Tcp {
                    host: host.clone(),
                    port,
                    source: err,
                })?;
            tcp.set_nodelay(true).ok();
            let conn =
                if scheme != "https" {
                    Conn::Plain(tcp)
                } else {
                    let server_name =
                        ServerName::try_from(host.clone()).map_err(|err| ConnectError::Name {
                            host: host.clone(),
                            source: io::Error::new(io::ErrorKind::InvalidInput, err),
                        })?;
                    let connector = tokio_rustls::TlsConnector::from(tls);
                    let session = connector.connect(server_name, tcp).await.map_err(|err| {
                        ConnectError::Tls {
                            host: host.clone(),
                            source: err,
                        }
                    })?;
                    Conn::Tls(Box::new(session))
                };
            Ok(ConnIo::new(conn))
        })
    }
}

/// Decides what a failed dial means: an untrusted chain is a different answer
/// from a socket that never opened, and only the connector knows which it was.
pub(crate) fn connect_refusal(
    err: &(dyn std::error::Error + 'static),
    failure: fn(String) -> TransportError,
) -> TransportError {
    match untrusted_chain(err) {
        Some(detail) => TransportError::CatalogTlsUntrusted(detail),
        None => failure(dial_reason(err)),
    }
}

/// The reason a dial failed, with every cause the chain carries. hyper_util's
/// own Display stops at `client error (Connect)`, which cannot tell a name that
/// did not resolve from a chain this system does not trust.
fn dial_reason(err: &(dyn std::error::Error + 'static)) -> String {
    let mut reason = String::new();
    for cause in cause_chain(err) {
        if !reason.is_empty() {
            reason.push_str(": ");
        }
        reason.push_str(&cause.to_string());
    }
    reason
}

/// Recovers the certificate verdict structurally: the connector's variant names
/// the dial phase and rustls' error names the verdict, so no prose is read as a
/// classifier. A TLS failure that is not about trust stays a transport failure.
pub(crate) fn untrusted_chain(err: &(dyn std::error::Error + 'static)) -> Option<String> {
    let mut host: Option<&str> = None;
    for current in cause_chain(err) {
        if let Some(connect) = current.downcast_ref::<ConnectError>() {
            match connect {
                ConnectError::Tls { host: name, .. } => host = Some(name),
                _ => return None,
            }
        }
        if let Some(rustls::Error::InvalidCertificate(verdict)) =
            current.downcast_ref::<rustls::Error>()
        {
            return Some(match host {
                Some(name) => format!("{name}: certificate rejected ({verdict})"),
                None => format!("certificate rejected ({verdict})"),
            });
        }
    }
    None
}

/// The error and each cause it reports, bounded so a hand-built cycle cannot
/// spin a UI path forever.
fn cause_chain<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> impl Iterator<Item = &'a (dyn std::error::Error + 'static)> {
    std::iter::successors(Some(err), |current| next_cause(*current)).take(8)
}

/// The next link in a cause chain. `io::Error` hands out its payload through
/// `get_ref` and never as a `source`, so a walk that reads only `source` stops
/// exactly where a TLS verdict is.
fn next_cause<'a>(
    err: &'a (dyn std::error::Error + 'static),
) -> Option<&'a (dyn std::error::Error + 'static)> {
    if let Some(payload) = err.downcast_ref::<io::Error>().and_then(io::Error::get_ref) {
        return Some(payload);
    }
    err.source()
}

/// A one-shot GET transport for catalog and artifact bytes.
#[derive(Clone)]
pub struct Transport {
    client: Client<Connector, OnceBody>,
    /// Test/drill only: permit plain http to a loopback address. Production
    /// always dials https.
    allow_http_loopback: bool,
    /// The release-host redirect guard, armed with `ALLOWED_HOSTS`.
    redirects: FollowGuard,
}

/// A single empty request body.
struct OnceBody(Option<Bytes>);

impl HttpBody for OnceBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(self.0.take().map(|data| Ok(Frame::data(data))))
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_none()
    }
}

impl Transport {
    pub fn new(allow_http_loopback: bool) -> Result<Transport, TransportError> {
        let connector = Connector::new()?;
        let client = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Transport {
            client,
            allow_http_loopback,
            redirects: release_redirect_guard(),
        })
    }

    /// Validates the URL against the scheme and host allow-lists before dialing.
    fn validate(&self, url: &str) -> Result<Uri, TransportError> {
        validate_url_parts(url, self.allow_http_loopback)
    }

    /// GETs `uri`, following a bounded redirect chain, and returns the final
    /// response whatever its status. `failure` classes a transport-level error
    /// for the caller: the catalog path and the artifact path answer with
    /// different codes, and a redirect refusal always speaks for itself.
    async fn send_following(
        &self,
        uri: Uri,
        etag: Option<&str>,
        cancel: &AtomicBool,
        failure: fn(String) -> TransportError,
    ) -> Result<Response<Incoming>, TransportError> {
        let mut current = uri;
        let mut etag = etag;
        let mut tried: Vec<Uri> = Vec::new();
        let mut hops = 0usize;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(TransportError::Cancelled);
            }
            tried.push(current.clone());
            let mut builder = Request::builder().method(Method::GET).uri(current.clone());
            if let Some(tag) = etag {
                builder = builder.header("if-none-match", tag);
            }
            let request = builder
                .body(OnceBody(None))
                .map_err(|_| failure("build request".to_owned()))?;
            let response =
                match tokio::time::timeout(HEADER_TIMEOUT, self.client.request(request)).await {
                    Ok(Ok(response)) => response,
                    Ok(Err(err)) => return Err(connect_refusal(&err, failure)),
                    Err(_) => return Err(failure("timeout waiting for headers".to_owned())),
                };
            if !is_redirect(response.status()) {
                return Ok(response);
            }
            let location = response
                .headers()
                .get(hyper::header::LOCATION)
                .and_then(|value| value.to_str().ok());
            let next = self.next_target(&current, location, hops)?;
            etag = carried_header(etag, current.host(), next.host());
            if tried.contains(&next) {
                return Err(TransportError::RedirectRefused(
                    "redirect chain returned to a URL already requested".to_owned(),
                ));
            }
            hops += 1;
            current = next;
        }
    }

    /// Decides one hop. The target joins against the request that produced it
    /// and then holds to the terms that request was dialled under, so a
    /// redirect cannot reach a host, scheme, or port the catalog URL could not.
    pub(crate) fn next_target(
        &self,
        current: &Uri,
        location: Option<&str>,
        hops: usize,
    ) -> Result<Uri, TransportError> {
        if hops >= MAX_REDIRECT_HOPS {
            return Err(TransportError::RedirectRefused(format!(
                "redirect chain exceeded {MAX_REDIRECT_HOPS} hops"
            )));
        }
        let refused = |reason: String| TransportError::RedirectRefused(reason);
        let raw = location
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .ok_or_else(|| refused("redirect answered 3xx with no Location".to_owned()))?;
        let joined = join_target(current, raw)?;
        let uri: Uri = joined
            .parse()
            .map_err(|_| refused("redirect Location is not a URL".to_owned()))?;
        let current_host = current.host().unwrap_or_default();
        if self.allow_http_loopback && is_loopback_host(current_host) {
            // The guard describes release hosts — HTTPS, no port. A drill
            // mirror is neither, so it may only ever point back at itself.
            return if same_origin(&current.to_string(), &joined) {
                Ok(uri)
            } else {
                Err(refused(format!("drill redirect left {current_host}")))
            };
        }
        let target = TargetUrl::parse(&joined)
            .ok_or_else(|| refused("redirect Location is not a URL".to_owned()))?;
        self.redirects
            .check(Some(&target), hops)
            .map_err(|refusal| refused(refusal_text(refusal)))?;
        Ok(uri)
    }

    /// Fetches one bounded JSON document: the channel catalog, the rollback
    /// index, or a release's own manifest. `etag` is sent as `If-None-Match`; a
    /// 304 is reported back as `NotModified` so the caller keeps its cached copy,
    /// and a 404 as `Absent` so the caller keeps its history rather than its bytes.
    /// Every other non-success status is a failed read.
    pub async fn get_catalog(
        &self,
        url: &str,
        etag: Option<&str>,
    ) -> Result<CatalogResponse, TransportError> {
        let uri = self.validate(url)?;
        let cancel = AtomicBool::new(false);
        let response = self
            .send_following(uri, etag, &cancel, TransportError::CatalogUnreachable)
            .await?;
        let status = response.status();
        if status == hyper::StatusCode::NOT_MODIFIED {
            return Ok(CatalogResponse::NotModified);
        }
        if status == hyper::StatusCode::NOT_FOUND {
            return Ok(CatalogResponse::Absent);
        }
        if !status.is_success() {
            return Err(TransportError::CatalogUnreachable(format!(
                "catalog answered HTTP {status}"
            )));
        }
        let etag = response
            .headers()
            .get(hyper::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let mut body = response.into_body();
        let bytes = read_bounded(&mut body, CATALOG_CAP, &cancel).await?;
        Ok(CatalogResponse::Changed { etag, body: bytes })
    }

    /// Fetches a small bounded body (a signature file, release notes).
    pub async fn get_bytes(&self, url: &str, cap: usize) -> Result<Vec<u8>, TransportError> {
        let uri = self.validate(url)?;
        let cancel = AtomicBool::new(false);
        let response = self
            .send_following(uri, None, &cancel, TransportError::DownloadFailed)
            .await?;
        if !response.status().is_success() {
            return Err(TransportError::DownloadFailed(format!(
                "answered HTTP {}",
                response.status()
            )));
        }
        let mut body = response.into_body();
        read_bounded(&mut body, cap, &cancel).await
    }

    /// Downloads an artifact to `dest`, computing its sha256 while streaming.
    /// Returns the byte count and the lowercase hex digest. The size claim from
    /// the catalog is enforced as an upper bound; the hard cap applies on top.
    pub async fn download_to_file(
        &self,
        url: &str,
        dest: &std::path::Path,
        expected_size: u64,
        cancel: &Arc<AtomicBool>,
        mut on_progress: impl FnMut(u64, u64),
    ) -> Result<(u64, String), TransportError> {
        let uri = self.validate(url)?;
        let response = self
            .send_following(uri, None, cancel, TransportError::DownloadFailed)
            .await?;
        if !response.status().is_success() {
            return Err(TransportError::DownloadFailed(format!(
                "artifact answered HTTP {}",
                response.status()
            )));
        }
        let mut body = response.into_body();
        let mut file = std::fs::File::create(dest)
            .map_err(|err| TransportError::DownloadFailed(format!("stage file: {err}")))?;
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        let mut stall = tokio::time::interval(STALL_TIMEOUT);
        loop {
            let frame = tokio::select! {
                biased;
                _ = cancel_wait(cancel) => return Err(TransportError::Cancelled),
                _ = stall.tick() => return Err(TransportError::DownloadFailed("download stalled".to_owned())),
                frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)) => frame,
            };
            match frame {
                None => break,
                Some(Err(err)) => return Err(TransportError::DownloadFailed(err.to_string())),
                Some(Ok(frame)) => {
                    let Ok(data) = frame.into_data() else {
                        continue;
                    };
                    received += data.len() as u64;
                    if received > expected_size || received > ARTIFACT_HARD_CAP {
                        return Err(TransportError::TooLarge);
                    }
                    hasher.update(&data);
                    on_progress(received, expected_size);
                    std::io::Write::write_all(&mut file, &data).map_err(|err| {
                        TransportError::DownloadFailed(format!("stage write: {err}"))
                    })?;
                    stall.reset();
                }
            }
        }
        std::io::Write::flush(&mut file)
            .map_err(|err| TransportError::DownloadFailed(format!("stage flush: {err}")))?;
        Ok((received, hex_encode(&hasher.finalize())))
    }
}

/// Whether a status means "ask the URL in Location instead". 304 is absent on
/// purpose: it is the caller's cache answer, not a move.
fn is_redirect(status: hyper::StatusCode) -> bool {
    matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
}

/// The conditional header one hop may carry. An ETag names the body the
/// answered host holds; sent to another authority it can return 304 for bytes
/// no fetch in this chain ever had.
pub(crate) fn carried_header<'a>(
    etag: Option<&'a str>,
    from: Option<&str>,
    to: Option<&str>,
) -> Option<&'a str> {
    if from == to { etag } else { None }
}

/// Why a hop was refused, in one line the panel may show. The target URL is
/// never quoted: a release redirect carries a signed query, and that query is
/// a bearer credential for as long as the signature holds.
fn refusal_text(refusal: RedirectRefusal) -> String {
    match refusal {
        RedirectRefusal::Refused | RedirectRefusal::NoTargetUrl | RedirectRefusal::NoOrigin => {
            "redirect with no usable Location".to_owned()
        }
        RedirectRefusal::TooManyHops { .. } => "redirect chain too long".to_owned(),
        RedirectRefusal::NotHttps { .. } | RedirectRefusal::DowngradesHttps { .. } => {
            "redirect target is not HTTPS".to_owned()
        }
        RedirectRefusal::CarriesCredentials { .. } => {
            "redirect target carries credentials".to_owned()
        }
        RedirectRefusal::NoHostname { .. } => "redirect target has no hostname".to_owned(),
        RedirectRefusal::UntrustedHost { host } => {
            format!("redirect host {host} is not on the update allow-list")
        }
        RedirectRefusal::OriginLeft { from, to } => format!("redirect left {from} for {to}"),
    }
}

/// Resolves a `Location` against the URI that was answered. An absolute URL is
/// taken as spelled; a server-path reference keeps the answered authority. A
/// reference relative to the base directory is refused rather than joined,
/// because no release redirect uses one and the join is where `..` escapes.
fn join_target(current: &Uri, raw: &str) -> Result<String, TransportError> {
    let refused = || TransportError::RedirectRefused("redirect Location is not usable".to_owned());
    let scheme = current.scheme_str().ok_or_else(refused)?;
    if scheme != "https" && scheme != "http" {
        return Err(refused());
    }
    if raw.starts_with("//") {
        return Ok(format!("{scheme}:{raw}"));
    }
    let absolute = raw
        .parse::<Uri>()
        .ok()
        .filter(|target| target.scheme_str().is_some() && target.host().is_some());
    if absolute.is_some() {
        return Ok(raw.to_owned());
    }
    if let Some(path) = raw.strip_prefix('/') {
        let authority = current.authority().ok_or_else(refused)?.as_str();
        return Ok(format!("{scheme}://{authority}/{path}"));
    }
    Err(refused())
}

/// The catalog fetch outcome against the cached ETag.
#[derive(Debug)]
pub enum CatalogResponse {
    Changed {
        etag: Option<String>,
        body: Vec<u8>,
    },
    NotModified,
    /// The origin answered that this document does not exist (HTTP 404). An
    /// answer, not a failure: a channel that has never published a rollback index
    /// reads here, and a reader that folds it in with a dropped socket cannot tell
    /// "nothing was published" from "we could not look". `absent` and `000` are the
    /// same pair `scripts/studio-update-channel.sh` separates on.
    Absent,
}

async fn cancel_wait(cancel: &Arc<AtomicBool>) {
    while !cancel.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Reads a response body up to `cap`, honoring a cancel flag. Used for small
/// non-streaming bodies (catalog, signature).
async fn read_bounded(
    body: &mut Incoming,
    cap: usize,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, TransportError> {
    let mut out = Vec::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(TransportError::Cancelled);
        }
        let frame = std::future::poll_fn(|cx| Pin::new(&mut *body).poll_frame(cx)).await;
        match frame {
            None => break,
            Some(Err(err)) => return Err(TransportError::DownloadFailed(err.to_string())),
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else {
                    continue;
                };
                out.extend_from_slice(&data);
                if out.len() > cap {
                    return Err(TransportError::TooLarge);
                }
            }
        }
    }
    Ok(out)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}
