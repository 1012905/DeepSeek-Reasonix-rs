//! The outbound sink. One fixed production origin, one JSON POST per event,
//! and a failure that says whether retrying can help. The client is a value,
//! so a test can point it at a loopback endpoint without a second code path.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body::{Body as HttpBody, Frame};
use hyper::Uri;
use hyper::header::{CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, HOST};
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

use crate::telemetry::event::TelemetryEvent;

/// `workers/crash-report/wrangler.toml` binds this worker to this origin; the
/// route table in `workers/crash-report/src/index.ts` serves `/v1/ping` and
/// `/v1/metrics`. No contract document names a different telemetry origin.
#[cfg_attr(debug_assertions, allow(dead_code))]
pub const DEFAULT_BASE: &str = "https://crash.reasonix.io";
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct SinkFailure {
    pub retryable: bool,
    pub message: String,
}

impl SinkFailure {
    pub fn retryable(message: impl Into<String>) -> SinkFailure {
        SinkFailure {
            retryable: true,
            message: message.into(),
        }
    }

    pub fn permanent(message: impl Into<String>) -> SinkFailure {
        SinkFailure {
            retryable: false,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for SinkFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub trait Sink: Send + Sync {
    fn send<'a>(
        &'a self,
        event: &'a TelemetryEvent,
    ) -> Pin<Box<dyn Future<Output = Result<(), SinkFailure>> + Send + 'a>>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    base: String,
}

impl Endpoint {
    pub fn from_base(base: &str) -> Result<Endpoint, SinkFailure> {
        let trimmed = base.trim().trim_end_matches('/');
        let uri: Uri = trimmed
            .parse()
            .map_err(|error| SinkFailure::permanent(format!("telemetry endpoint: {error}")))?;
        let scheme = uri
            .scheme_str()
            .ok_or_else(|| SinkFailure::permanent("telemetry endpoint names no scheme"))?;
        if scheme != "http" && scheme != "https" {
            return Err(SinkFailure::permanent(format!(
                "telemetry endpoint names {scheme}:"
            )));
        }
        if uri.host().is_none_or(str::is_empty) {
            return Err(SinkFailure::permanent("telemetry endpoint names no host"));
        }
        if uri
            .path_and_query()
            .is_some_and(|path| path.as_str() != "/")
        {
            return Err(SinkFailure::permanent(
                "telemetry endpoint must be an origin, not a path",
            ));
        }
        Ok(Endpoint {
            base: trimmed.to_owned(),
        })
    }

    #[cfg_attr(debug_assertions, allow(dead_code))]
    pub fn production() -> Endpoint {
        Endpoint::from_base(DEFAULT_BASE).expect("the production origin is a valid origin")
    }

    fn url(&self, event: &TelemetryEvent) -> String {
        match event {
            TelemetryEvent::Ping(_) => format!("{}/v1/ping", self.base),
            TelemetryEvent::Metrics(_) => format!("{}/v1/metrics", self.base),
        }
    }
}

pub struct HttpSink {
    endpoint: Endpoint,
    client: HttpClient,
}

impl HttpSink {
    pub fn new(endpoint: Endpoint) -> Result<HttpSink, SinkFailure> {
        Ok(HttpSink {
            endpoint,
            client: HttpClient::new()?,
        })
    }
}

impl Sink for HttpSink {
    fn send<'a>(
        &'a self,
        event: &'a TelemetryEvent,
    ) -> Pin<Box<dyn Future<Output = Result<(), SinkFailure>> + Send + 'a>> {
        Box::pin(async move {
            let body = event
                .wire_json()
                .map_err(|error| SinkFailure::permanent(format!("telemetry payload: {error}")))?;
            let status = self
                .client
                .post(
                    &self.endpoint.url(event),
                    body.into_bytes(),
                    REQUEST_TIMEOUT,
                )
                .await?;
            classify(status)
        })
    }
}

/// 202 is the worker's answer to a new row; 2xx is success. 429 and the 5xx
/// family are the worker asking for another attempt; every other 4xx is the
/// request itself being wrong, and retrying it forever would only poison the
/// queue.
pub fn classify(status: u16) -> Result<(), SinkFailure> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    if status == 408 || status == 429 || status >= 500 {
        return Err(SinkFailure::retryable(format!(
            "telemetry endpoint answered {status}"
        )));
    }
    Err(SinkFailure::permanent(format!(
        "telemetry endpoint refused with {status}"
    )))
}

#[derive(Clone)]
struct HttpClient {
    tls: Arc<rustls::ClientConfig>,
}

impl HttpClient {
    fn new() -> Result<HttpClient, SinkFailure> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|error| {
                SinkFailure::permanent(format!("telemetry: rustls protocol versions: {error}"))
            })?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(HttpClient {
            tls: Arc::new(config),
        })
    }

    async fn post(&self, url: &str, body: Vec<u8>, timeout: Duration) -> Result<u16, SinkFailure> {
        match tokio::time::timeout(timeout, self.post_inner(url, body)).await {
            Ok(result) => result,
            Err(_) => Err(SinkFailure::retryable("telemetry request timed out")),
        }
    }

    async fn post_inner(&self, url: &str, body: Vec<u8>) -> Result<u16, SinkFailure> {
        let uri: Uri = url
            .parse()
            .map_err(|error| SinkFailure::permanent(format!("telemetry url: {error}")))?;
        let scheme = uri
            .scheme_str()
            .ok_or_else(|| SinkFailure::permanent("telemetry url names no scheme"))?;
        let host = uri
            .host()
            .ok_or_else(|| SinkFailure::permanent("telemetry url names no host"))?
            .to_owned();
        let port = uri
            .port_u16()
            .unwrap_or(if scheme == "https" { 443 } else { 80 });
        let authority = uri
            .authority()
            .ok_or_else(|| SinkFailure::permanent("telemetry url names no authority"))?
            .to_string();

        let tcp = TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|error| {
                SinkFailure::retryable(format!("telemetry connect {host}:{port}: {error}"))
            })?;
        tcp.set_nodelay(true).ok();
        let connection = if scheme == "https" {
            let server_name = ServerName::try_from(host.clone()).map_err(|error| {
                SinkFailure::permanent(format!("telemetry server name {host}: {error}"))
            })?;
            let connector = tokio_rustls::TlsConnector::from(self.tls.clone());
            Conn::Tls(Box::new(
                connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|error| SinkFailure::retryable(format!("telemetry tls: {error}")))?,
            ))
        } else {
            Conn::Plain(tcp)
        };

        let (mut sender, driver) = hyper::client::conn::http1::handshake(TokioIo::new(connection))
            .await
            .map_err(|error| SinkFailure::retryable(format!("telemetry http: {error}")))?;
        tokio::spawn(async move {
            let _ = driver.await;
        });

        let path = uri
            .path_and_query()
            .map(|path| path.as_str())
            .unwrap_or("/")
            .to_owned();
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HOST, authority)
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_LENGTH, body.len().to_string())
            .header(CONNECTION, "close")
            .body(OnceBody(Some(Bytes::from(body))))
            .map_err(|error| SinkFailure::permanent(format!("telemetry request: {error}")))?;
        let response = sender
            .send_request(request)
            .await
            .map_err(|error| SinkFailure::retryable(format!("telemetry send: {error}")))?;
        Ok(response.status().as_u16())
    }
}

enum Conn {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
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
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Conn::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_is_the_only_endpoint_shape_accepted() {
        for base in [
            "https://crash.reasonix.io",
            "http://127.0.0.1:8080",
            "https://crash.reasonix.io/",
        ] {
            assert!(Endpoint::from_base(base).is_ok(), "{base}");
        }
        for base in [
            "",
            "crash.reasonix.io",
            "ftp://crash.reasonix.io",
            "https://",
            "https://crash.reasonix.io/v1/ping",
        ] {
            assert!(Endpoint::from_base(base).is_err(), "{base}");
        }
    }

    #[test]
    fn each_event_kind_uses_its_own_route() {
        let endpoint = Endpoint::production();
        let ping = TelemetryEvent::Ping(crate::telemetry::event::Ping::now(
            "0123456789abcdef0123456789abcdef",
            "1.0.0",
        ));
        let metrics = TelemetryEvent::Metrics(crate::telemetry::event::Metrics::market_install(
            "1.0.0", "plugin",
        ));
        assert_eq!(endpoint.url(&ping), "https://crash.reasonix.io/v1/ping");
        assert_eq!(
            endpoint.url(&metrics),
            "https://crash.reasonix.io/v1/metrics"
        );
    }

    #[test]
    fn the_status_ladder_separates_retry_from_a_permanent_refusal() {
        for status in [200, 201, 202, 204] {
            assert!(classify(status).is_ok(), "{status}");
        }
        for status in [408, 429, 500, 503] {
            assert!(classify(status).unwrap_err().retryable, "{status}");
        }
        for status in [400, 401, 403, 404, 413] {
            assert!(!classify(status).unwrap_err().retryable, "{status}");
        }
    }
}
