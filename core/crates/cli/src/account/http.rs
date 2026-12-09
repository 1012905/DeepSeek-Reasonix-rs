//! One-shot JSON transport to the identity service.
//!
//! The service is `workers/accounts`: `/device/start`, `/device/poll`, `/me`,
//! and `/auth/logout`, refusing with `{"error":{"code","message"}}`. Hyper
//! never follows a redirect here, so a token-bearing call cannot be replayed
//! somewhere else; a 3xx is just a non-200 answer.

use std::convert::Infallible;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body as HttpBody, Frame, SizeHint};
use hyper::body::Incoming;
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue, USER_AGENT};
use hyper::rt::{Read as HyperRead, Write as HyperWrite};
use hyper::{Method, Request, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tower::Service;

use super::AccountError;

/// How long one request may take, headers through the last body byte.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// A JSON answer the identity service sends is far smaller than this.
const MAX_REPLY_BODY: usize = 1024 * 1024;
const USER_AGENT_TEXT: &str = concat!("reasonix-cli/", env!("CARGO_PKG_VERSION"));

/// One answered request: the status and the body as it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

impl Reply {
    pub(crate) fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub(crate) fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }

    pub(crate) fn error_code(&self) -> Option<String> {
        self.json()?
            .get("error")?
            .get("code")?
            .as_str()
            .map(str::to_owned)
    }

    pub(crate) fn error_message(&self) -> Option<String> {
        self.json()?
            .get("error")?
            .get("message")?
            .as_str()
            .map(str::to_owned)
    }

    /// The service's own words, falling back to the status when it said nothing
    /// this build can read.
    pub(crate) fn error_text(&self) -> String {
        match (self.error_code(), self.error_message()) {
            (Some(code), Some(message)) => format!("{message} ({code})"),
            (Some(code), None) => code,
            (None, Some(message)) => message,
            (None, None) => format!("HTTP status {}", self.status),
        }
    }
}

/// The identity client. The base URL is the service origin, optionally under a
/// path prefix.
pub(crate) struct HttpClient {
    base: String,
    client: Client<Connector, OnceBody>,
}

impl HttpClient {
    pub(crate) fn new(base: &str) -> Result<Self, AccountError> {
        let base = base.trim().trim_end_matches('/');
        validate_base(base)?;
        let connector = Connector::new().map_err(AccountError::Failed)?;
        let client = Client::builder(TokioExecutor::new()).build(connector);
        Ok(Self {
            base: base.to_owned(),
            client,
        })
    }

    pub(crate) async fn post_json(
        &self,
        path: &str,
        body: Option<String>,
        bearer: Option<&str>,
    ) -> Result<Reply, AccountError> {
        self.request(Method::POST, path, body, bearer).await
    }

    pub(crate) async fn get(
        &self,
        path: &str,
        bearer: Option<&str>,
    ) -> Result<Reply, AccountError> {
        self.request(Method::GET, path, None, bearer).await
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
        bearer: Option<&str>,
    ) -> Result<Reply, AccountError> {
        let url = format!("{}/{}", self.base, path.trim_start_matches('/'));
        let uri: Uri = url.parse().map_err(|_| {
            AccountError::Failed(format!("the account service URL {url:?} is not a URL"))
        })?;
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, USER_AGENT_TEXT);
        if let Some(token) = bearer {
            let value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                AccountError::Failed(
                    "the stored session token cannot be sent as a header".to_owned(),
                )
            })?;
            builder = builder.header(AUTHORIZATION, value);
        }
        let body = OnceBody::new(body.map(Bytes::from).unwrap_or_default());
        let request = builder
            .body(body)
            .map_err(|err| AccountError::Failed(format!("cannot build the request: {err}")))?;

        let response =
            match tokio::time::timeout(REQUEST_TIMEOUT, self.client.request(request)).await {
                Ok(Ok(response)) => response,
                Ok(Err(err)) => {
                    return Err(AccountError::Unreachable(format!(
                        "the connection failed: {err}"
                    )));
                }
                Err(_) => {
                    return Err(AccountError::Unreachable(
                        "the identity service did not answer in time".to_owned(),
                    ));
                }
            };
        let status = response.status().as_u16();
        let body = read_body(response.into_body()).await?;
        Ok(Reply { status, body })
    }
}

/// Only https, or plain http to the loopback the local worker runs on; a
/// credential does not travel in the clear anywhere else.
fn validate_base(base: &str) -> Result<(), AccountError> {
    let uri: Uri = base.parse().map_err(|_| {
        AccountError::Failed(format!("the account service URL {base:?} is not a URL"))
    })?;
    let scheme = uri.scheme_str().unwrap_or("");
    let host = uri.host().unwrap_or("");
    let loopback = matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]");
    if scheme == "https" || (scheme == "http" && loopback) {
        return Ok(());
    }
    Err(AccountError::Failed(format!(
        "the account service URL {base:?} must be https, or http on the loopback"
    )))
}

async fn read_body(body: Incoming) -> Result<Vec<u8>, AccountError> {
    let mut body = body;
    let mut out = Vec::new();
    loop {
        let frame = {
            let mut pinned = Pin::new(&mut body);
            std::future::poll_fn(|cx| pinned.as_mut().poll_frame(cx)).await
        };
        let Some(frame) = frame else { break };
        let frame = frame
            .map_err(|err| AccountError::Unreachable(format!("the answer was cut short: {err}")))?;
        if let Ok(data) = frame.into_data() {
            out.extend_from_slice(&data);
            if out.len() > MAX_REPLY_BODY {
                return Err(AccountError::Failed(
                    "the identity service sent an oversized answer".to_owned(),
                ));
            }
        }
    }
    Ok(out)
}

/// A request body with a known length, so hyper sends `Content-Length` rather
/// than chunked framing.
pub(crate) struct OnceBody(Option<Bytes>);

impl OnceBody {
    fn new(data: Bytes) -> Self {
        Self(Some(data))
    }
}

impl HttpBody for OnceBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(self.0.take().map(|data| Ok(Frame::data(data))))
    }

    fn is_end_stream(&self) -> bool {
        self.0.as_ref().is_none_or(Bytes::is_empty)
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.0.as_ref().map_or(0, |data| data.len() as u64))
    }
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
            Conn::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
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
            Conn::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

/// hyper's IO traits over one connection, HTTP/1.1 only.
struct ConnIo(TokioIo<Conn>);

impl HyperRead for ConnIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_read(cx, buf)
    }
}

impl HyperWrite for ConnIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().0).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().0).poll_shutdown(cx)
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
    fn new() -> Result<Connector, String> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|err| format!("cannot configure TLS: {err}"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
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
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, "no addresses for the host")
                })?;
            let tcp = TcpStream::connect(addr).await?;
            tcp.set_nodelay(true).ok();
            let conn = if scheme == "https" {
                let server_name = ServerName::try_from(host.clone()).map_err(|err| {
                    io::Error::new(io::ErrorKind::InvalidInput, format!("dns name: {err}"))
                })?;
                let session = tokio_rustls::TlsConnector::from(tls)
                    .connect(server_name, tcp)
                    .await?;
                Conn::Tls(Box::new(session))
            } else {
                Conn::Plain(tcp)
            };
            Ok(ConnIo(TokioIo::new(conn)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_base_url_must_be_https_or_loopback_http() {
        assert!(validate_base("https://id.reasonix.io").is_ok());
        assert!(validate_base("http://127.0.0.1:8787").is_ok());
        assert!(validate_base("http://localhost:8787").is_ok());
        assert!(validate_base("http://id.reasonix.io").is_err());
        assert!(validate_base("ftp://id.reasonix.io").is_err());
        assert!(validate_base("not a url").is_err());
    }

    #[test]
    fn error_bodies_carry_the_service_code_and_message() {
        let reply = Reply {
            status: 403,
            body: br#"{"error":{"code":"access_denied","message":"Denied."}}"#.to_vec(),
        };
        assert_eq!(reply.error_code().as_deref(), Some("access_denied"));
        assert_eq!(reply.error_text(), "Denied. (access_denied)");
        let bare = Reply {
            status: 500,
            body: b"oops".to_vec(),
        };
        assert_eq!(bare.error_text(), "HTTP status 500");
        assert!(!bare.ok());
    }
}
