//! Outbound transport for the update catalog and artifacts.
//!
//! One hyper legacy client over a hand-wired TCP+rustls connector (the same
//! crypto line as the provider slice): rustls with the ring provider and the
//! Mozilla root bundle. Every URL is checked against the host allow-list
//! before dialing; non-allow-listed hosts are refused at the boundary, not
//! after the bytes arrive.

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
use hyper::{Method, Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tower::Service;

use crate::updater::manifest::ManifestError;

/// Hosts release artifacts may come from. `github.com` serves the catalog and
/// release redirects; the two `*.githubusercontent.com` hosts carry the asset
/// bytes behind the redirect.
pub const ALLOWED_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Hard upper bound on a catalog body: the manifest is a small JSON document.
const CATALOG_CAP: usize = 64 * 1024;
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
    #[error("update.catalog_unreachable: {0}")]
    CatalogUnreachable(String),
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
            TransportError::CatalogUnreachable(_) => "update.catalog_unreachable",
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
    let loopback = host == "127.0.0.1" || host == "localhost" || host == "::1";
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
struct ConnIo {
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

/// Resolves, connects, and (for https) TLS-wraps one connection.
#[derive(Clone)]
struct Connector {
    tls: Arc<rustls::ClientConfig>,
}

impl Connector {
    fn new() -> Result<Connector, TransportError> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|err| {
                TransportError::DownloadFailed(format!("rustls protocol versions: {err}"))
            })?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Connector {
            tls: Arc::new(config),
        })
    }
}

impl Service<Uri> for Connector {
    type Response = ConnIo;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<ConnIo, io::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let tls = self.tls.clone();
        Box::pin(async move {
            let scheme = dst.scheme_str().unwrap_or("https");
            let host = dst
                .host()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no host"))?
                .to_owned();
            let port = dst
                .port_u16()
                .unwrap_or(if scheme == "https" { 443 } else { 80 });
            let addr = tokio::net::lookup_host((host.as_str(), port))
                .await?
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no addresses"))?;
            let tcp = TcpStream::connect(addr).await?;
            tcp.set_nodelay(true).ok();
            let conn = if scheme != "https" {
                Conn::Plain(tcp)
            } else {
                let server_name = ServerName::try_from(host.clone()).map_err(|err| {
                    io::Error::new(io::ErrorKind::InvalidInput, format!("dns name: {err}"))
                })?;
                let connector = tokio_rustls::TlsConnector::from(tls);
                let session = connector.connect(server_name, tcp).await?;
                Conn::Tls(Box::new(session))
            };
            Ok(ConnIo::new(conn))
        })
    }
}

/// A one-shot GET transport for catalog and artifact bytes.
#[derive(Clone)]
pub struct Transport {
    client: Client<Connector, OnceBody>,
    /// Test/drill only: permit plain http to a loopback address. Production
    /// always dials https.
    allow_http_loopback: bool,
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
        })
    }

    /// Validates the URL against the scheme and host allow-lists before dialing.
    fn validate(&self, url: &str) -> Result<Uri, TransportError> {
        validate_url_parts(url, self.allow_http_loopback)
    }

    /// Fetches the catalog body. `etag` is sent as `If-None-Match`; a 304 is
    /// reported back as `NotModified` so the caller keeps its cached copy.
    pub async fn get_catalog(
        &self,
        url: &str,
        etag: Option<&str>,
    ) -> Result<CatalogResponse, TransportError> {
        let uri = self.validate(url)?;
        let mut builder = Request::builder().method(Method::GET).uri(uri);
        if let Some(tag) = etag {
            builder = builder.header("if-none-match", tag);
        }
        let request = builder
            .body(OnceBody(None))
            .map_err(|_| TransportError::DownloadFailed("build catalog request".to_owned()))?;
        let response =
            match tokio::time::timeout(HEADER_TIMEOUT, self.client.request(request)).await {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => return Err(TransportError::CatalogUnreachable(err.to_string())),
                Err(_) => {
                    return Err(TransportError::CatalogUnreachable(
                        "timeout waiting for catalog headers".to_owned(),
                    ));
                }
            };
        let status = response.status();
        if status == hyper::StatusCode::NOT_MODIFIED {
            return Ok(CatalogResponse::NotModified);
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
        let bytes = read_bounded(&mut body, CATALOG_CAP, &AtomicBool::new(false)).await?;
        Ok(CatalogResponse::Changed { etag, body: bytes })
    }

    /// Fetches a small bounded body (a signature file, release notes).
    pub async fn get_bytes(&self, url: &str, cap: usize) -> Result<Vec<u8>, TransportError> {
        let uri = self.validate(url)?;
        let request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(OnceBody(None))
            .map_err(|_| TransportError::DownloadFailed("build request".to_owned()))?;
        let response =
            match tokio::time::timeout(HEADER_TIMEOUT, self.client.request(request)).await {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => return Err(TransportError::DownloadFailed(err.to_string())),
                Err(_) => {
                    return Err(TransportError::DownloadFailed(
                        "timeout waiting for headers".to_owned(),
                    ));
                }
            };
        if !response.status().is_success() {
            return Err(TransportError::DownloadFailed(format!(
                "answered HTTP {}",
                response.status()
            )));
        }
        let mut body = response.into_body();
        read_bounded(&mut body, cap, &AtomicBool::new(false)).await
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
        let request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(OnceBody(None))
            .map_err(|_| TransportError::DownloadFailed("build download request".to_owned()))?;
        let response =
            match tokio::time::timeout(HEADER_TIMEOUT, self.client.request(request)).await {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => return Err(TransportError::DownloadFailed(err.to_string())),
                Err(_) => {
                    return Err(TransportError::DownloadFailed(
                        "timeout waiting for artifact headers".to_owned(),
                    ));
                }
            };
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

/// The catalog fetch outcome against the cached ETag.
pub enum CatalogResponse {
    Changed { etag: Option<String>, body: Vec<u8> },
    NotModified,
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
