//! A scripted loopback HTTP relay with deterministic connection lifetime.
//!
//! Scripted answers that promise keep-alive and then `shutdown()` park a dead
//! connection in the provider's pooled client, and a single unframed `read`
//! answers while the client's body is still in flight, turning the answer into
//! a reset. This relay drains every request, forces `Connection: close` on
//! every answer, keeps its listener for the life of the runtime, and answers
//! an over-dial with the typed `relay_script_exhausted` identity.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The typed identity an exhausted script answers an over-dial with.
pub const RELAY_SCRIPT_EXHAUSTED: &str = "relay_script_exhausted";

const READ_WINDOW: usize = 8192;
const MAX_HEAD: usize = 1 << 20;
const MAX_BODY: usize = 32 << 20;

/// The relay's address and per-connection captures, shared with the serving task.
#[derive(Clone)]
pub struct Relay {
    /// The `http://127.0.0.1:<port>` base handed to the client.
    pub base: String,
    /// Connections accepted — the tests' over-dial leak detector.
    pub count: Arc<AtomicUsize>,
    /// Complete request bytes, one entry per connection.
    pub raws: Arc<Mutex<Vec<Vec<u8>>>>,
    /// Request bodies with the transfer coding decoded.
    pub bodies: Arc<Mutex<Vec<Vec<u8>>>>,
    /// Lossy UTF-8 view of `bodies`, for `contains` assertions.
    pub texts: Arc<Mutex<Vec<String>>>,
}

impl Relay {
    fn bound(addr: std::net::SocketAddr) -> Self {
        Self {
            base: format!("http://{addr}"),
            count: Arc::new(AtomicUsize::new(0)),
            raws: Arc::new(Mutex::new(Vec::new())),
            bodies: Arc::new(Mutex::new(Vec::new())),
            texts: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

/// Serves each queued answer on one connection, then the typed over-dial
/// answer for as long as the runtime lives.
pub async fn scripted(responses: Vec<Vec<u8>>) -> Relay {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("relay bind");
    let relay = Relay::bound(listener.local_addr().expect("relay addr"));
    tokio::spawn(serve(listener, responses.into(), None, relay.clone()));
    relay
}

/// Serves the same answer on every connection, for callers whose request count
/// (retries, repoints) the test does not pin.
pub async fn repeating(response: Vec<u8>) -> Relay {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("relay bind");
    let relay = Relay::bound(listener.local_addr().expect("relay addr"));
    tokio::spawn(serve(
        listener,
        VecDeque::new(),
        Some(response),
        relay.clone(),
    ));
    relay
}

/// [`scripted`] for tests whose client builds its own runtime: the relay serves
/// on a dedicated thread, and the bound address is the readiness signal.
pub fn threaded(responses: Vec<Vec<u8>>) -> Relay {
    let (ready, bound) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("relay runtime");
        runtime.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("relay bind");
            let relay = Relay::bound(listener.local_addr().expect("relay addr"));
            if ready.send(relay.clone()).is_err() {
                return;
            }
            serve(listener, responses.into(), None, relay).await;
        });
    });
    bound.recv().expect("relay announces its address")
}

async fn serve(
    listener: TcpListener,
    mut pending: VecDeque<Vec<u8>>,
    every: Option<Vec<u8>>,
    relay: Relay,
) {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            break;
        };
        relay.count.fetch_add(1, Ordering::SeqCst);
        let raw = drain_request(&mut sock).await;
        let body = framed_body(&raw);
        relay.raws.lock().expect("relay raws").push(raw);
        relay
            .texts
            .lock()
            .expect("relay texts")
            .push(String::from_utf8_lossy(&body).into_owned());
        relay.bodies.lock().expect("relay bodies").push(body);
        let answer = match every.as_ref() {
            Some(body) => body.clone(),
            None => pending.pop_front().unwrap_or_else(exhausted_answer),
        };
        let answer = declare_close(answer);
        sock.write_all(&answer).await.ok();
        // The request is fully consumed, so this is an orderly FIN with no
        // unread data; it cannot reset an in-flight client send.
        sock.shutdown().await.ok();
    }
}

/// The over-dial answer: a typed identity, not silence and not a reset.
pub fn exhausted_answer() -> Vec<u8> {
    let body = format!(
        r#"{{"error":{{"code":"{RELAY_SCRIPT_EXHAUSTED}","message":"the relay script is exhausted"}}}}"#
    );
    format!(
        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Forces `Connection: close` into an answer's head, replacing any existing
/// `Connection` header: an answer that parks in the client's pool and is then
/// shut down is what the `connection_reset` flake needs.
pub fn declare_close(response: Vec<u8>) -> Vec<u8> {
    let Some(head_end) = head_end(&response) else {
        return response;
    };
    let mut out = Vec::with_capacity(response.len() + 20);
    for line in response[..head_end - 2].split_inclusive(|b| *b == b'\n') {
        if header_name(line).is_some_and(|name| name.eq_ignore_ascii_case(b"connection")) {
            continue;
        }
        out.extend_from_slice(line);
    }
    out.extend_from_slice(b"Connection: close\r\n");
    out.extend_from_slice(&response[head_end - 2..]);
    out
}

/// Consumes exactly one framed request: the head, then the body named by
/// `Content-Length` or framed by the chunked coding. Split writes are one
/// request, so framing — not a read count — says when it ends.
pub async fn drain_request(sock: &mut TcpStream) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; READ_WINDOW];
    loop {
        if let Some(total) = request_len(&buf)
            && buf.len() >= total
        {
            return buf;
        }
        if buf.len() > MAX_HEAD + MAX_BODY {
            return buf;
        }
        match sock.read(&mut chunk).await {
            Ok(0) | Err(_) => return buf,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// The request body with its transfer coding decoded.
pub fn framed_body(request: &[u8]) -> Vec<u8> {
    let Some(end) = head_end(request) else {
        return Vec::new();
    };
    if is_chunked(&request[..end]) {
        return decode_chunked(end, request);
    }
    let len = header_value(&request[..end], b"content-length")
        .and_then(|value| std::str::from_utf8(value).ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    request[end..end + len.min(request.len() - end)].to_vec()
}

/// Bytes of one complete request, or `None` while more are needed. Public
/// because a caller that frames writes itself asserts the same boundary.
pub fn request_len(buf: &[u8]) -> Option<usize> {
    let end = head_end(buf)?;
    if is_chunked(&buf[..end]) {
        return chunked_total(end, buf).map(|coded| end + coded);
    }
    match header_value(&buf[..end], b"content-length")
        .and_then(|value| std::str::from_utf8(value).ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
    {
        Some(len) => (buf.len() >= end + len).then_some(end + len),
        None => Some(end),
    }
}

/// One complete chunked body's coded length, or `None` while more are needed.
fn chunked_total(end: usize, buf: &[u8]) -> Option<usize> {
    let mut at = end;
    loop {
        let size = next_chunk_size(&mut at, buf)?;
        if size == 0 {
            return (buf.len() >= at + 2).then_some(at + 2 - end);
        }
        at = at.checked_add(size + 2)?;
        if buf.len() < at {
            return None;
        }
    }
}

/// Advances `at` past one chunk-size line, returning the named size.
fn next_chunk_size(at: &mut usize, buf: &[u8]) -> Option<usize> {
    let line_end = buf[*at..]
        .iter()
        .position(|b| *b == b'\n')
        .map(|p| *at + p)?;
    let hex = std::str::from_utf8(buf[*at..line_end].trim_ascii()).ok()?;
    let size = usize::from_str_radix(hex, 16).ok()?;
    *at = line_end + 1;
    Some(size)
}

fn decode_chunked(end: usize, buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = end;
    while let Some(size) = next_chunk_size(&mut at, buf) {
        if size == 0 {
            break;
        }
        let stop = (at + size).min(buf.len());
        out.extend_from_slice(&buf[at..stop]);
        at = stop + 2;
        if buf.len() < at {
            break;
        }
    }
    out
}

fn head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn is_chunked(head: &[u8]) -> bool {
    header_value(head, b"transfer-encoding")
        .and_then(|value| std::str::from_utf8(value).ok())
        .is_some_and(|value| value.trim_end().eq_ignore_ascii_case("chunked"))
}

/// The first value of `name` among the head's header lines.
fn header_value<'a>(head: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    head.split(|b| *b == b'\n').find_map(|line| {
        let colon = line.iter().position(|b| *b == b':')?;
        header_name(line).filter(|found| found.eq_ignore_ascii_case(name))?;
        let mut value = &line[colon + 1..];
        while let Some((first, rest)) = value.split_first() {
            if matches!(first, b' ' | b'\t' | b'\r') {
                value = rest;
            } else {
                break;
            }
        }
        Some(value)
    })
}

/// The header name of a line ending in CRLF; `None` on a status line.
fn header_name(line: &[u8]) -> Option<&[u8]> {
    let colon = line.iter().position(|b| *b == b':')?;
    let name = line[..colon].trim_ascii_start();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn dial(base: &str) -> TcpStream {
        let addr = base.trim_start_matches("http://");
        TcpStream::connect(addr).await.expect("dial relay")
    }

    async fn read_all(sock: &mut TcpStream) -> Vec<u8> {
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        while let Ok(n) = sock.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&chunk[..n]);
        }
        out
    }

    #[tokio::test]
    async fn an_over_dial_is_answered_with_the_typed_code() {
        let relay = scripted(Vec::new()).await;
        let mut sock = dial(&relay.base).await;
        sock.write_all(b"POST /v1/chat HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        let answer = String::from_utf8_lossy(&read_all(&mut sock).await).into_owned();
        assert!(answer.contains(RELAY_SCRIPT_EXHAUSTED), "{answer}");
        assert!(answer.contains("Connection: close"), "{answer}");
        assert_eq!(relay.count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn split_writes_are_drained_before_the_answer() {
        let relay = scripted(vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_vec(),
        ])
        .await;
        let mut sock = dial(&relay.base).await;
        sock.write_all(b"POST /v1/chat HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\n\r\nhe")
            .await
            .unwrap();
        sock.write_all(b"llo").await.unwrap();
        let answer = String::from_utf8_lossy(&read_all(&mut sock).await).into_owned();
        assert!(answer.starts_with("HTTP/1.1 200 OK"), "{answer}");
        let bodies = relay.bodies.lock().expect("bodies");
        assert_eq!(bodies[0], b"hello");
    }

    #[tokio::test]
    async fn a_chunked_upload_is_decoded_and_a_stale_close_is_replaced() {
        let relay = repeating(b"HTTP/1.1 200 OK\r\nConnection: keep-alive\r\n\r\n".to_vec()).await;
        let mut sock = dial(&relay.base).await;
        sock.write_all(
            b"POST /v1/chat HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
        )
        .await
        .unwrap();
        let answer = String::from_utf8_lossy(&read_all(&mut sock).await).into_owned();
        assert_eq!(answer.matches("Connection:").count(), 1, "{answer}");
        assert!(answer.contains("Connection: close"), "{answer}");
        let texts = relay.texts.lock().expect("texts");
        assert_eq!(texts[0], "hello");
    }
}
