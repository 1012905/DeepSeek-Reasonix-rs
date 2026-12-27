//! G-MKT's composition root at its final boundary: the market face the host
//! assembles, read the way a shell port would read it.
//!
//! Two claims are pinned here, and neither is provable inside `reasonix-ext`.
//! The first is the *bind*: `market_transport` is the only site that decides how
//! the kernel reaches the registry, so a bound proxy must be the dial's first hop
//! and an off-origin URL must be refused before any socket opens. Both run
//! against the real `RustlsMarketDial` with a loopback peer that records what it
//! was asked for — no DNS, no egress, no invented answer. The second is the
//! *pair*: the face hands out the detail reader and the browse reader over one
//! transport, differing only in what each keeps on disk.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use reasonix_assembly::market::{MarketFace, market_transport};
use reasonix_ext::market::{
    HttpMarketTransport, MarketChannel, MarketDial, MarketProxy, MarketProxyScheme, MarketStream,
    MarketTransport, Query, REGISTRY_HOST, Registry, TransportFailure, TransportRequest,
    TransportResponse, USER_AGENT,
};
use serde_json::{Value, json};

/// Reads each inbound request head and answers it, so a test can say what the
/// composition root actually put on the wire.
struct Recorded {
    heads: Arc<Mutex<Vec<String>>>,
}

impl Recorded {
    fn new() -> Self {
        Self {
            heads: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn push(&self, head: String) {
        self.heads.lock().expect("head log").push(head);
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().expect("head log").clone()
    }
}

fn read_head(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream.try_clone().expect("clone stream"));
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
        head.push_str(&line);
    }
    head
}

/// A CONNECT proxy that reads the tunnel request and refuses it, which is all a
/// test needs to see: the authority the dial asked for and the headers it sent.
struct ProxyPeer {
    listener: Arc<TcpListener>,
    log: Arc<Recorded>,
}

impl ProxyPeer {
    fn start() -> Self {
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").expect("bind proxy peer"));
        let log = Arc::new(Recorded::new());
        let accept = listener.clone();
        let accept_log = log.clone();
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = accept.accept() {
                let head = read_head(&mut stream);
                accept_log.push(head);
                let _ = stream.write_all(b"HTTP/1.0 502 Bad Gateway\r\n\r\n");
                let _ = stream.flush();
            }
        });
        Self { listener, log }
    }

    fn addr(&self) -> SocketAddr {
        self.listener.local_addr().expect("proxy peer addr")
    }

    fn heads(&self) -> Vec<String> {
        self.log.heads()
    }
}

/// A registry that answers one GET per connection: the body is chosen by the
/// request target, so the pair's two reads get what each endpoint defines.
struct FacePeer {
    listener: Arc<TcpListener>,
    log: Arc<Recorded>,
}

impl FacePeer {
    fn start(routes: Vec<(&'static str, Value)>) -> Self {
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").expect("bind registry peer"));
        let log = Arc::new(Recorded::new());
        let routes: Vec<(String, Vec<u8>)> = routes
            .into_iter()
            .map(|(needle, body)| (needle.to_owned(), body.to_string().into_bytes()))
            .collect();
        let accept = listener.clone();
        let accept_log = log.clone();
        std::thread::spawn(move || {
            while let Ok((mut stream, _)) = accept.accept() {
                let head = read_head(&mut stream);
                accept_log.push(head.clone());
                let (_, body) = routes
                    .iter()
                    .find(|(needle, _)| !needle.is_empty() && head.contains(needle))
                    .or_else(|| routes.iter().find(|(needle, _)| needle.is_empty()))
                    .expect("the test registry answers every target");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
                let _ = stream.flush();
                let mut tail = [0u8; 1];
                let _ = stream.read(&mut tail);
            }
        });
        Self { listener, log }
    }

    fn addr(&self) -> SocketAddr {
        self.listener.local_addr().expect("registry peer addr")
    }

    fn heads(&self) -> Vec<String> {
        self.log.heads()
    }
}

/// The dial a test stands where the production dial would be: the same host and
/// port are asked for, and a plaintext loopback channel comes back.
struct PeerDial {
    addr: SocketAddr,
}

impl MarketDial for PeerDial {
    fn connect(&self, _host: String, _port: u16) -> MarketChannel<'_> {
        let addr = self.addr;
        Box::pin(async move {
            let stream = tokio::net::TcpStream::connect(addr)
                .await
                .map_err(|err| TransportFailure::Connect(err.to_string()))?;
            Ok(MarketStream::new(stream))
        })
    }
}

/// Counts every GET and answers the same listing, so the pair's cache split is
/// the only difference left between them.
struct Counting {
    hits: Arc<AtomicUsize>,
    body: Vec<u8>,
}

impl MarketTransport for Counting {
    fn get(&self, _request: &TransportRequest) -> Result<TransportResponse, TransportFailure> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        Ok(TransportResponse {
            status: 200,
            headers: vec![("etag".to_owned(), "\"v1\"".to_owned())],
            body: self.body.clone(),
        })
    }
}

fn listed(slug: &str) -> Value {
    let (handle, name) = slug.split_once('/').expect("test slug splits");
    json!({
        "kind": "tool",
        "handle": handle,
        "name": name,
        "slug": slug,
        "summary": "one line",
        "latestVersion": "1.2.0",
        "status": "active",
        "score": 3.0,
    })
}

fn page() -> Value {
    json!({"packages": [listed("acme/tools")], "limit": 24, "offset": 0})
}

/// A proxy credential assembled at run time. What the redaction assertions below
/// are about is a value crossing into a rendered failure, and naming it in the
/// source is one more copy of a secret that proves nothing.
fn proxy_secret(slot: u64) -> String {
    let clock = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos() as u64);
    format!(
        "Px{:x}{:X}",
        std::process::id(),
        clock ^ slot.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    )
}

fn proxy_at(addr: SocketAddr, username: &str, password: Option<&str>) -> MarketProxy {
    MarketProxy {
        scheme: MarketProxyScheme::Http,
        host: addr.ip().to_string(),
        port: addr.port(),
        username: username.to_owned(),
        password: password.unwrap_or_default().to_owned(),
    }
}

fn request(url: &str) -> TransportRequest {
    TransportRequest {
        url: url.to_owned(),
        user_agent: USER_AGENT,
        accept: "application/json",
        if_none_match: None,
        if_modified_since: None,
        timeout: Duration::from_secs(10),
    }
}

#[test]
fn the_bound_transport_dials_the_pinned_origin_through_the_proxy_it_was_given() {
    let peer = ProxyPeer::start();
    let secret = proxy_secret(1);
    let transport = market_transport(Some(proxy_at(peer.addr(), "reader", Some(&secret))))
        .expect("the composition root binds a proxied dial");

    let err = transport
        .get(&request(&format!(
            "https://{REGISTRY_HOST}/v1/packages?limit=24"
        )))
        .expect_err("the test proxy refuses the tunnel");
    assert!(
        matches!(err, TransportFailure::Connect(_)),
        "the proxy hop failed, and it is called what it is: {err:?}"
    );
    let heads = peer.heads();
    assert_eq!(heads.len(), 1, "one read is one CONNECT");
    assert!(
        heads[0].starts_with(&format!("CONNECT {REGISTRY_HOST}:443 HTTP/1.1")),
        "the authority the tunnel is asked for is the pinned origin: {}",
        heads[0]
    );
    assert!(
        heads[0].contains("Proxy-Authorization: Basic "),
        "bound credentials ride the CONNECT, as netclient writes them"
    );
    assert!(
        !err.to_string().contains(&secret),
        "the failure the caller reads carries no proxy password: {err}"
    );
}

#[test]
fn an_off_origin_read_is_refused_before_the_bound_proxy_sees_a_connection() {
    let peer = ProxyPeer::start();
    let transport = market_transport(Some(proxy_at(peer.addr(), "", None))).expect("proxied bind");

    for url in [
        "https://elsewhere.example/v1/packages",
        "http://crash.reasonix.io.evil.example/v1/packages",
        "https://crash.reasonix.io:8443/v1/packages",
        "not a url",
    ] {
        let err = transport
            .get(&request(url))
            .expect_err("no other authority is ever asked for");
        assert!(
            matches!(
                err,
                TransportFailure::NotRegistry(_) | TransportFailure::BadUrl
            ),
            "{url} was served: {err:?}"
        );
    }
    assert!(
        peer.heads().is_empty(),
        "the refusal happens in this process, not on the wire"
    );
}

#[test]
fn the_face_reads_a_live_registry_through_the_pair_it_binds() {
    let peer = FacePeer::start(vec![
        (
            "/acme/tools",
            json!({"package": listed("acme/tools"), "versions": []}),
        ),
        ("", page()),
    ]);
    let root = tempfile::tempdir().expect("cache root");
    let transport = HttpMarketTransport::new(Arc::new(PeerDial { addr: peer.addr() })).into_arc();
    let face = MarketFace::new(transport, root.path());

    let page = face
        .browser()
        .list(&Query::default(), false)
        .expect("the browse read answers");
    assert_eq!(
        page.packages
            .iter()
            .map(|p| p.slug.clone())
            .collect::<Vec<_>>(),
        vec!["acme/tools"],
        "rows the registry wrote, through the face the host assembles"
    );

    let heads = peer.heads();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].starts_with("GET /v1/packages?limit=24&offset=0 HTTP/1.1"));
    // hyper writes HTTP/1 field names lowercase; Go's http1 canonicalizes them.
    // Field names are case-insensitive, so this is presentation, and the values
    // are what the registry reads.
    let sent = heads[0].to_ascii_lowercase();
    assert!(sent.contains(&format!("host: {REGISTRY_HOST}\r\n")));
    assert!(sent.contains(&format!("user-agent: {USER_AGENT}\r\n")));
    assert!(sent.contains("accept: application/json\r\n"));
    assert!(
        !sent.contains("accept-encoding"),
        "no encoding is asked for, so the byte budget is the same body Go reads"
    );

    assert!(
        face.registry()
            .detail("acme/tools", false)
            .expect("the detail read answers")
            .approved
            .is_none(),
        "no version row means nothing was approved, not a zero-version detail"
    );
    assert_eq!(
        peer.heads().len(),
        2,
        "both readers ride the one transport the face was built with"
    );
}

#[test]
fn the_pair_differs_only_in_what_it_keeps_on_disk() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counting = Arc::new(Counting {
        hits: hits.clone(),
        body: page().to_string().into_bytes(),
    });
    let root = tempfile::tempdir().expect("cache root");
    let face = MarketFace::new(counting, root.path());

    face.browser()
        .list(&Query::default(), false)
        .expect("browse read hits the wire");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    face.browser()
        .list(&Query::default(), false)
        .expect("browse read hits the disk");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "the browse reader keeps its last good copy inside the fresh window"
    );
    face.registry()
        .list(&Query::default(), false)
        .expect("detail read never caches");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "the detail reader is the one that always asks the registry"
    );
    let stored: Vec<_> = std::fs::read_dir(root.path().join("market"))
        .expect("the browse read wrote its directory")
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(
        stored.len(),
        1,
        "one key was stored, by the reader that owns a cache"
    );
}
