//! The production market transport: one blocking GET per request over the
//! rustls stack this crate already ships, framed by the same hyper client the
//! MCP slice landed.
//!
//! Oracle: `internal/frontend/serve/market.go`'s `marketHTTP()` hands
//! `market.NewClient` a proxy-aware `*http.Client` that the registry code never
//! inspects. [`MarketDial`] is that same division: it is the authority that
//! produces the channel to the pinned registry host, so the proxy decision and
//! the trust anchors stay with whoever builds the transport while the market
//! client keeps knowing one host and one scheme.
//!
//! Two behaviors the registry depends on are enforced here rather than in the
//! client: no redirect is ever followed (one answer per request), and the answer
//! is capped at the widest budget any market read declares, so a peer cannot
//! make this process buffer without bound.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use bytes::Bytes;
use http_body::{Body as HttpBody, SizeHint};
use hyper::client::conn::http1;
use hyper::header::{ACCEPT, HOST, IF_MODIFIED_SINCE, IF_NONE_MATCH, USER_AGENT};
use hyper::{Method, Request, Uri};
use hyper_util::rt::TokioIo;
use reasonix_provider::proxy::{
    BoxedIo, Dialed, Dialer, Endpoint as ProxyEndpoint, Scheme as ProxyScheme,
};

use super::transport::{MarketTransport, TransportFailure, TransportRequest, TransportResponse};
use super::{MAX_LIST_BODY, REGISTRY_HOST, REGISTRY_SCHEME};
use crate::redact::redact_credentials;

/// The most bytes one registry answer may carry: the widest budget the market
/// client declares (a listing), so every narrower refusal stays the client's.
const MAX_ANSWER_BYTES: u64 = MAX_LIST_BODY;

/// A registry GET carries no request body, and an exact zero-sized hint is what
/// keeps `Content-Length` off the frame the registry reads.
struct NoBody;

impl HttpBody for NoBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        std::task::Poll::Ready(None)
    }

    fn is_end_stream(&self) -> bool {
        true
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(0)
    }
}

/// Where a registry dial leaves the process. Owned here rather than re-exported
/// from the provider crate so the composition root, which has no edge to it, can
/// still name one (Go: `cfg.NetworkProxySpec()` into `netclient.NewHTTPClient`).
#[derive(Clone, PartialEq, Eq)]
pub struct MarketProxy {
    pub scheme: MarketProxyScheme,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

/// The four schemes a proxy URL may name (netclient `validateProxyURL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketProxyScheme {
    Http,
    Https,
    Socks5,
    Socks5h,
}

impl fmt::Debug for MarketProxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Basic-auth proxy credentials must not survive a rendering.
        f.debug_struct("MarketProxy")
            .field("scheme", &self.scheme)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("credentials", &self.auth_state())
            .finish()
    }
}

impl MarketProxy {
    fn auth_state(&self) -> &'static str {
        if self.username.is_empty() && self.password.is_empty() {
            "none"
        } else {
            "set"
        }
    }

    fn endpoint(&self) -> ProxyEndpoint {
        ProxyEndpoint {
            scheme: match self.scheme {
                MarketProxyScheme::Http => ProxyScheme::Http,
                MarketProxyScheme::Https => ProxyScheme::Https,
                MarketProxyScheme::Socks5 => ProxyScheme::Socks5,
                MarketProxyScheme::Socks5h => ProxyScheme::Socks5h,
            },
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            password: self.password.clone(),
        }
    }
}

/// One bidirectional channel to the registry origin, as the dial produced it.
/// Whether it is TLS-wrapped is the dial's decision, not the transport's.
pub struct MarketStream {
    io: BoxedIo,
}

impl MarketStream {
    /// Wraps any async byte channel, so a caller's own tunnel or test peer can
    /// stand where the production dial would put a rustls session.
    pub fn new<S>(io: S) -> Self
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        Self {
            io: Box::new(io) as BoxedIo,
        }
    }

    pub(crate) fn into_inner(self) -> BoxedIo {
        self.io
    }
}

/// The socket authority the transport asks for its channel.
pub trait MarketDial: Send + Sync + 'static {
    /// Opens one channel to `host:port` for an `https` registry read.
    fn connect(&self, host: String, port: u16) -> MarketChannel<'_>;
}

/// One in-flight dial, boxed so the trait stays object-safe.
pub type MarketChannel<'a> =
    Pin<Box<dyn Future<Output = Result<MarketStream, TransportFailure>> + Send + 'a>>;

/// The production dial: rustls to the named host, through the caller's proxy.
///
/// HTTP/1.1 is the only protocol offered. Go's cloned `DefaultTransport`
/// negotiates h2 where a server offers it; one registry GET reads the same
/// either way, and a single protocol keeps the framing this seam produces
/// checkable byte for byte.
pub struct RustlsMarketDial {
    dialer: Dialer,
}

impl RustlsMarketDial {
    /// Binds the dial, optionally through one proxy endpoint. A proxy this stack
    /// cannot speak is a refusal, never a silent direct connection.
    pub fn new(proxy: Option<MarketProxy>) -> Result<Self, TransportFailure> {
        Dialer::new(&["http/1.1"], proxy.map(|proxy| proxy.endpoint()))
            .map(|dialer| Self { dialer })
            .map_err(|err| TransportFailure::Dial(redact_credentials(&err)))
    }
}

impl MarketDial for RustlsMarketDial {
    fn connect(&self, host: String, port: u16) -> MarketChannel<'_> {
        Box::pin(async move {
            // The dialer reports TCP, tunnel, and handshake failure as one I/O
            // error, exactly as Go's `http.Client.Do` does, so they carry one
            // identity here rather than a guess about which stage cut.
            self.dialer
                .connect(&host, port, true)
                .await
                .map(|channel: Dialed| MarketStream { io: channel.io })
                .map_err(|err| TransportFailure::Connect(redact_credentials(&err.to_string())))
        })
    }
}

/// The blocking facade the market client calls. One current-thread runtime
/// services every request from a dedicated worker thread, so a caller on any
/// thread stays blocked the way the MCP HTTP transport's caller does.
pub struct HttpMarketTransport {
    jobs: Mutex<Option<tokio::sync::mpsc::Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

type Reply = Result<TransportResponse, TransportFailure>;
type Job = (TransportRequest, Sender<Reply>);

impl HttpMarketTransport {
    /// Builds the transport over a caller's dial authority. The worker thread
    /// starts with the transport and stops when it is dropped.
    pub fn new(dial: Arc<dyn MarketDial>) -> Self {
        let (jobs, inbox) = tokio::sync::mpsc::channel::<Job>(8);
        let worker = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("market transport runtime");
            runtime.block_on(service_jobs(dial, inbox));
        });
        Self {
            jobs: Mutex::new(Some(jobs)),
            worker: Mutex::new(Some(worker)),
        }
    }

    /// The registry's own bind: the rustls dial to the pinned origin.
    pub fn registry(proxy: Option<MarketProxy>) -> Result<Self, TransportFailure> {
        Ok(Self::new(Arc::new(RustlsMarketDial::new(proxy)?)))
    }

    /// The transport as the market client wants it.
    pub fn into_arc(self) -> Arc<dyn MarketTransport> {
        Arc::new(self)
    }

    /// Ends the worker thread; a later read reports itself closed.
    pub fn shutdown(&self) {
        drop(self.jobs.lock().expect("market transport jobs").take());
    }
}

impl MarketTransport for HttpMarketTransport {
    fn get(&self, request: &TransportRequest) -> Result<TransportResponse, TransportFailure> {
        let (reply, answers) = mpsc::channel();
        {
            let jobs = self.jobs.lock().expect("market transport jobs");
            let sender = jobs
                .as_ref()
                .ok_or_else(|| TransportFailure::Closed("market transport is shut down".into()))?;
            sender
                .try_send((request.clone(), reply))
                .map_err(|_| TransportFailure::Closed("market transport is busy".into()))?;
        }
        answers
            .recv()
            .map_err(|_| TransportFailure::Closed("market transport answered nothing".into()))?
    }
}

impl Drop for HttpMarketTransport {
    fn drop(&mut self) {
        self.shutdown();
        // Joining keeps the runtime thread from outliving the transport that
        // started it, which is what releases its dial authority.
        if let Some(worker) = self.worker.lock().expect("market transport worker").take() {
            let _ = worker.join();
        }
    }
}

async fn service_jobs(dial: Arc<dyn MarketDial>, mut inbox: tokio::sync::mpsc::Receiver<Job>) {
    while let Some((request, reply)) = inbox.recv().await {
        let answer = match tokio::time::timeout(request.timeout, exchange(&dial, &request)).await {
            Ok(answer) => answer,
            Err(_) => Err(TransportFailure::Timeout),
        };
        let _ = reply.send(answer);
    }
}

/// Frames one GET on the channel the dial produced and reads its whole answer.
async fn exchange(
    dial: &Arc<dyn MarketDial>,
    request: &TransportRequest,
) -> Result<TransportResponse, TransportFailure> {
    let parsed: Uri = request.url.parse().map_err(|_| TransportFailure::BadUrl)?;
    let (host, port, target) = registry_target(&parsed)?;
    let dialed = {
        let dialer = dial.clone();
        dialer.connect(host, port).await?
    };
    let io = TokioIo::new(dialed.into_inner());
    let (mut sender, connection) = http1::handshake(io)
        .await
        .map_err(|err| TransportFailure::Connect(redact_credentials(&err.to_string())))?;
    tokio::spawn(connection);
    let answer = sender
        .send_request(registry_request(&target, request)?)
        .await
        .map_err(|err| TransportFailure::Connect(redact_credentials(&err.to_string())))?;
    read_answer(answer).await
}

/// Checks a request against the one origin the market reads, and returns the
/// authority to dial with the origin-form target to write on the wire.
fn registry_target(uri: &Uri) -> Result<(String, u16, String), TransportFailure> {
    let refused = |what: &str| TransportFailure::NotRegistry(what.to_owned());
    if uri.scheme_str() != Some(REGISTRY_SCHEME) {
        return Err(refused(uri.scheme_str().unwrap_or("a URL with no scheme")));
    }
    let Some(host) = uri.host() else {
        return Err(refused("a URL with no host"));
    };
    if host != REGISTRY_HOST {
        return Err(refused(host));
    }
    if let Some(port) = uri.port_u16()
        && port != 443
    {
        return Err(refused(&format!("{host}:{port}")));
    }
    let target = match uri.query() {
        Some(query) => format!("{}?{query}", uri.path()),
        None => uri.path().to_owned(),
    };
    Ok((host.to_owned(), 443, target))
}

fn registry_request(
    target: &str,
    request: &TransportRequest,
) -> Result<Request<NoBody>, TransportFailure> {
    let uri: Uri = target.parse().map_err(|_| TransportFailure::BadUrl)?;
    let mut builder = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .header(HOST, REGISTRY_HOST)
        .header(USER_AGENT, request.user_agent)
        .header(ACCEPT, request.accept);
    if let Some(etag) = request.if_none_match.as_deref() {
        builder = builder.header(IF_NONE_MATCH, etag);
    }
    if let Some(modified) = request.if_modified_since.as_deref() {
        builder = builder.header(IF_MODIFIED_SINCE, modified);
    }
    // A header value the client stored is its own string, so framing cannot
    // fail on data the registry wrote; a failure here is this process's bug.
    builder.body(NoBody).map_err(|_| TransportFailure::BadUrl)
}

async fn read_answer(
    answer: hyper::Response<hyper::body::Incoming>,
) -> Result<TransportResponse, TransportFailure> {
    let status = answer.status().as_u16();
    let headers = answer
        .headers()
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|text| (name.as_str().to_owned(), text.to_owned()))
        })
        .collect();
    let mut body: Vec<u8> = Vec::new();
    let mut stream = answer.into_body();
    while let Some(data) = next_frame(&mut stream).await {
        body.extend_from_slice(&data?);
        if body.len() as u64 > MAX_ANSWER_BYTES {
            return Err(TransportFailure::TooLarge {
                status,
                limit: MAX_ANSWER_BYTES,
            });
        }
    }
    Ok(TransportResponse {
        status,
        headers,
        body,
    })
}

async fn next_frame(body: &mut hyper::body::Incoming) -> Option<Result<Bytes, TransportFailure>> {
    loop {
        let mut pinned = Pin::new(&mut *body);
        match std::future::poll_fn(|cx| pinned.as_mut().poll_frame(cx)).await {
            None => return None,
            Some(Err(err)) => {
                return Some(Err(TransportFailure::Incomplete(redact_credentials(
                    &err.to_string(),
                ))));
            }
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data()
                    && !data.is_empty()
                {
                    return Some(Ok(data));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn uri(url: &str) -> Uri {
        url.parse().expect("test URL parses")
    }

    fn request(url: &str, timeout: Duration) -> TransportRequest {
        TransportRequest {
            url: url.to_owned(),
            user_agent: "reasonix-market/1.0",
            accept: "application/json",
            if_none_match: None,
            if_modified_since: None,
            timeout,
        }
    }

    #[test]
    fn only_the_pinned_registry_origin_is_dialable() {
        let listed = uri("https://crash.reasonix.io/v1/packages?limit=24");
        let (host, port, target) = registry_target(&listed).expect("the registry origin");
        assert_eq!(host, REGISTRY_HOST);
        assert_eq!(port, 443);
        assert_eq!(target, "/v1/packages?limit=24");

        for away in [
            "http://crash.reasonix.io/v1/packages",
            "https://crash.reasonix.io.evil.example/v1/packages",
            "https://evil.example/v1/packages",
            "https://crash.reasonix.io:8443/v1/packages",
        ] {
            assert!(
                matches!(
                    registry_target(&uri(away)),
                    Err(TransportFailure::NotRegistry(_))
                ),
                "{away} is not the registry origin"
            );
        }
    }

    #[test]
    fn a_query_survives_the_wire_exactly_as_the_client_encoded_it() {
        let (_, _, target) =
            registry_target(&uri("https://crash.reasonix.io/v1/packages?q=a+b&sort=new"))
                .expect("the registry origin");
        assert_eq!(target, "/v1/packages?q=a+b&sort=new");
    }

    #[test]
    fn one_get_is_framed_with_the_registry_headers_and_no_body() {
        let framed = registry_request(
            "/v1/packages/acme/tools",
            &request(
                "https://crash.reasonix.io/v1/packages/acme/tools",
                Duration::from_secs(15),
            ),
        )
        .expect("framed");
        let head = format!(
            "{} {} {:?} host={:?} ua={:?} accept={:?} length={:?}",
            framed.method(),
            framed.uri(),
            framed.version(),
            framed.headers().get(HOST).and_then(|v| v.to_str().ok()),
            framed
                .headers()
                .get(USER_AGENT)
                .and_then(|v| v.to_str().ok()),
            framed.headers().get(ACCEPT).and_then(|v| v.to_str().ok()),
            framed.headers().get(hyper::header::CONTENT_LENGTH),
        );
        assert_eq!(
            head,
            "GET /v1/packages/acme/tools HTTP/1.1 host=Some(\"crash.reasonix.io\") \
             ua=Some(\"reasonix-market/1.0\") accept=Some(\"application/json\") length=None"
        );
        assert!(
            !HttpBody::is_end_stream(framed.body()) || framed.body().size_hint().exact() == Some(0)
        );
    }

    #[test]
    fn a_conditional_get_adds_only_the_validators_it_holds() {
        let mut base = request(
            "https://crash.reasonix.io/v1/packages",
            Duration::from_secs(15),
        );
        base.if_none_match = Some("\"v1\"".to_owned());
        let framed = registry_request("/v1/packages", &base).expect("framed");
        assert_eq!(
            framed
                .headers()
                .get(IF_NONE_MATCH)
                .and_then(|v| v.to_str().ok()),
            Some("\"v1\"")
        );
        assert!(
            framed.headers().get(IF_MODIFIED_SINCE).is_none(),
            "one validator was held, so one is sent"
        );
    }

    /// A dial that counts the channels it was asked to open.
    struct Counting {
        dials: std::sync::atomic::AtomicUsize,
    }

    impl MarketDial for Counting {
        fn connect(&self, _host: String, _port: u16) -> MarketChannel<'_> {
            self.dials.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async { Err(TransportFailure::Connect("no route to host".to_owned())) })
        }
    }

    #[test]
    fn an_unreachable_dial_carries_its_own_identity_to_the_caller() {
        let refusing = Arc::new(Counting {
            dials: std::sync::atomic::AtomicUsize::new(0),
        });
        let transport = HttpMarketTransport::new(refusing.clone());
        let failure = transport
            .get(&request(
                "https://crash.reasonix.io/v1/packages",
                Duration::from_secs(5),
            ))
            .expect_err("the dial refuses");
        assert_eq!(
            failure,
            TransportFailure::Connect("no route to host".to_owned())
        );

        let away = transport
            .get(&request(
                "https://evil.example/v1/packages",
                Duration::from_secs(5),
            ))
            .expect_err("not the registry");
        assert_eq!(
            away,
            TransportFailure::NotRegistry("evil.example".to_owned())
        );

        let malformed = transport.get(&request("not a url", Duration::from_secs(5)));
        assert!(
            matches!(malformed, Err(TransportFailure::BadUrl)),
            "{malformed:?}"
        );
        assert_eq!(
            refusing.dials.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a refused URL opens no channel"
        );
    }

    #[test]
    fn a_deadline_cancels_the_request_and_names_itself() {
        struct Hanging;
        impl MarketDial for Hanging {
            fn connect(&self, _host: String, _port: u16) -> MarketChannel<'_> {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(600)).await;
                    Err(TransportFailure::Connect("never".to_owned()))
                })
            }
        }
        let transport = HttpMarketTransport::new(Arc::new(Hanging));
        let started = std::time::Instant::now();
        let deadline = transport
            .get(&request(
                "https://crash.reasonix.io/v1/packages",
                Duration::from_millis(150),
            ))
            .expect_err("the deadline cut");
        assert_eq!(deadline, TransportFailure::Timeout);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the bound is the request's, not the dial's"
        );
    }

    #[test]
    fn a_stopped_transport_reports_itself_closed_to_its_caller() {
        struct Refusing;
        impl MarketDial for Refusing {
            fn connect(&self, _host: String, _port: u16) -> MarketChannel<'_> {
                Box::pin(async { Err(TransportFailure::Connect("unused".to_owned())) })
            }
        }
        let transport = HttpMarketTransport::new(Arc::new(Refusing));
        transport.shutdown();
        let answer = transport.get(&request(
            "https://crash.reasonix.io/v1/packages",
            Duration::from_secs(1),
        ));
        assert!(
            matches!(answer, Err(TransportFailure::Closed(_))),
            "{answer:?}"
        );
    }

    #[test]
    fn each_proxy_scheme_becomes_the_provider_hop_it_means() {
        let base = MarketProxy {
            scheme: MarketProxyScheme::Http,
            host: "127.0.0.1".to_owned(),
            port: 8080,
            username: String::new(),
            password: String::new(),
        };
        let mapped = [
            (MarketProxyScheme::Http, ProxyScheme::Http),
            (MarketProxyScheme::Https, ProxyScheme::Https),
            (MarketProxyScheme::Socks5, ProxyScheme::Socks5),
            (MarketProxyScheme::Socks5h, ProxyScheme::Socks5h),
        ];
        for (scheme, want) in mapped {
            let hop = MarketProxy {
                scheme,
                ..base.clone()
            }
            .endpoint();
            assert_eq!(hop.scheme, want, "{scheme:?} dials the wrong hop");
            assert_eq!(
                (hop.host.as_str(), hop.port),
                ("127.0.0.1", 8080),
                "the authority is carried, never re-derived"
            );
        }

        let held = MarketProxy {
            host: "proxy.example".to_owned(),
            port: 3128,
            username: "user".to_owned(),
            password: "s3cret".to_owned(),
            ..base.clone()
        };
        let hop = held.endpoint();
        assert_eq!(
            (hop.username.as_str(), hop.password.as_str()),
            ("user", "s3cret"),
            "the dial needs what a rendering must not show"
        );
        assert!(
            format!("{base:?}").contains("credentials: \"none\"")
                && format!("{held:?}").contains("credentials: \"set\""),
            "the state is legible without the secret: {held:?}"
        );
        assert!(
            !format!("{held:?}").contains("s3cret"),
            "a rendering leaked the proxy password"
        );
    }
}
