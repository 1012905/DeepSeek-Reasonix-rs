//! The CDP framing and its multiplexer, driven by what a browser can put on the
//! wire (`internal/platform/browser/{transport,cdp}.go`; ADR 0008).

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use reasonix_platform::browser::{
    BrowserError, Conn, Event, StreamTransport, Transport, WsTransport,
};
use serde_json::{Value, json};
use tungstenite::Message as WsMessage;
use tungstenite::WebSocket;

/// Server-to-client opcodes, so a scenario names the frame it means.
const OP_CONT: u8 = 0;
const OP_TEXT: u8 = 1;
const OP_CLOSE: u8 = 8;
const OP_PING: u8 = 9;

/// Payload sizes that land in each RFC 6455 length form: 7-bit, 16-bit, 64-bit.
const LENGTH_FORMS: [usize; 3] = [5, 127, 65_537];

/// One unmasked, minimally-encoded frame — the shape Chrome writes. Hand-building
/// them is what lets a test put a split read, a continuation or an oversize body on
/// the wire instead of asking a WebSocket to do it on the test's behalf.
fn frame(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![(if fin { 0x80 } else { 0 }) | opcode];
    let len = payload.len();
    if len < 126 {
        out.push(len as u8);
    } else if len <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn filler(len: usize) -> String {
    (0..len)
        .map(|index| (b'a' + (index % 26) as u8) as char)
        .collect()
}

/// The dial target an engine would build from a profile's `DevToolsActivePort`.
fn url(port: u16) -> String {
    format!("ws://127.0.0.1:{port}/devtools/browser/pinning")
}

/// One accepted client: the handshaked state to read what the kernel writes, and a
/// raw handle for bytes no `Message` would produce.
struct Peer {
    ws: WebSocket<TcpStream>,
    sink: TcpStream,
}

impl Peer {
    fn put(&mut self, bytes: &[u8]) {
        self.sink.write_all(bytes).expect("peer write");
        self.sink.flush().expect("peer flush");
    }

    fn text(&mut self, body: &str) {
        let bytes = frame(OP_TEXT, true, body.as_bytes());
        self.put(&bytes);
    }

    /// The next frame the kernel sends, or `None` once it has hung up.
    fn next(&mut self) -> Option<WsMessage> {
        self.ws.read().ok()
    }

    /// The JSON body of the next command, which is how a scenario answers in order.
    fn command(&mut self) -> Value {
        match self.next() {
            Some(WsMessage::Text(text)) => {
                serde_json::from_str(text.as_str()).expect("command is json")
            }
            other => panic!("expected a command, saw {other:?}"),
        }
    }
}

/// Accept one client and run `script` as the browser side of it.
fn serve<F, R>(script: F) -> (u16, thread::JoinHandle<R>)
where
    F: FnOnce(Peer) -> R + Send + 'static,
    R: Send + 'static,
{
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("ephemeral port").port();
    let handle = thread::spawn(move || {
        let (socket, _) = listener.accept().expect("accept");
        let _ = socket.set_nodelay(true);
        let ws: WebSocket<TcpStream> = tungstenite::accept(socket).expect("handshake");
        let sink = ws.get_ref().try_clone().expect("duplicate handle");
        script(Peer { ws, sink })
    });
    (port, handle)
}

fn dial(port: u16) -> WsTransport {
    WsTransport::dial(&url(port)).expect("dial loopback")
}

/// 1: one wire message out and back over a real loopback WebSocket.
#[test]
fn one_message_out_and_back() {
    let body = json!({"id": 7, "method": "Runtime.evaluate", "params": {"expression": "1+1"}});
    let wire = body.to_string();
    let reads = wire.clone();
    let reply = wire.clone();
    let (port, server) = serve(move |mut peer: Peer| {
        let seen: Value = serde_json::from_str(&peer.command().to_string()).expect("command json");
        assert_eq!(seen.to_string(), reads, "the browser reads what we wrote");
        peer.text(&reply);
    });
    let client = dial(port);
    client.write(wire.as_bytes()).expect("write command");
    let back = client.read().expect("read answer");
    assert_eq!(
        back,
        wire.as_bytes(),
        "the payload round-trips byte for byte"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&back).expect("answer is json"),
        body
    );
    drop(client);
    server.join().expect("browser side");
}

/// 2: a message whose TCP bytes arrive split across several reads.
#[test]
fn a_message_split_across_tcp_reads_stays_one_message() {
    let payload = filler(90_000);
    let expected = payload.clone();
    let (port, server) = serve(move |mut peer: Peer| {
        // Chunked writes with a flush each: the client must not read a prefix and
        // call it a message.
        let bytes = frame(OP_TEXT, true, payload.as_bytes());
        for chunk in bytes.chunks(4096) {
            peer.put(chunk);
        }
    });
    let client = dial(port);
    let got = client.read().expect("read the whole body");
    assert_eq!(got.len(), expected.len(), "no truncation at a tcp boundary");
    assert_eq!(got, expected.into_bytes());
    drop(client);
    server.join().expect("browser side");
}

/// 3: the 16-bit and 64-bit extended length forms.
#[test]
fn each_extended_length_form_decodes() {
    let (port, server) = serve(move |mut peer: Peer| {
        for size in LENGTH_FORMS {
            let bytes = frame(OP_TEXT, true, filler(size).as_bytes());
            // The second byte is the 7-bit length field, so it carries the size
            // itself up to 125 and the escape marker above it.
            let marker = if size < 126 {
                size as u8
            } else if size <= 65_535 {
                126
            } else {
                127
            };
            assert_eq!(
                bytes[1], marker,
                "a {size}-byte body uses the {marker} form"
            );
            peer.put(&bytes);
        }
    });
    let client = dial(port);
    for size in LENGTH_FORMS {
        let got = client.read().expect("read a length form");
        assert_eq!(got, filler(size).into_bytes(), "size {size}");
    }
    drop(client);
    server.join().expect("browser side");
}

/// 4: a continuation-framed message reassembled in order.
#[test]
fn a_fragmented_message_reassembles_in_order() {
    let whole: &[u8] = br#"{"id":1,"result":{"x":42}}"#;
    let (port, server) = serve(move |mut peer: Peer| {
        peer.put(&frame(OP_TEXT, false, &whole[..9]));
        peer.put(&frame(OP_CONT, false, &whole[9..20]));
        peer.put(&frame(OP_CONT, true, &whole[20..]));
    });
    let client = dial(port);
    assert_eq!(client.read().expect("reassembled"), whole);
    drop(client);
    server.join().expect("browser side");
}

/// 5: ping and close control frames are handled, and the read then reports the
/// typed shutdown rather than a message.
#[test]
fn control_frames_are_not_messages_and_close_ends_the_read() {
    let answer: &[u8] = br#"{"id":9,"result":{"ok":true}}"#;
    let (port, server) = serve(move |mut peer: Peer| {
        peer.put(&frame(OP_PING, true, b"keepalive"));
        peer.text(std::str::from_utf8(answer).expect("utf8"));
        // The reply to a ping is driven by the read that saw it, so a transport that
        // surfaced control frames as messages would never get this far.
        match peer.next() {
            Some(WsMessage::Pong(payload)) => assert_eq!(payload.as_ref(), b"keepalive"),
            other => panic!("the transport owes a pong, saw {other:?}"),
        }
        peer.put(&frame(OP_CLOSE, true, &[]));
    });
    let client = dial(port);
    assert_eq!(
        client
            .read()
            .expect("the ping is skipped, the message is not"),
        answer
    );
    let ended = client
        .read()
        .expect_err("a closed connection answers no message");
    assert_eq!(ended, BrowserError::Closed, "close reads as a typed death");
    let again = client.read().expect_err("the death is not a fresh event");
    assert_eq!(again, BrowserError::Closed);
    server.join().expect("browser side");
}

/// 6: an oversize message is refused by the cap, on the WebSocket framing.
#[test]
fn an_oversize_message_is_refused_at_the_cap() {
    let (port, server) = serve(move |mut peer: Peer| {
        peer.put(&frame(OP_TEXT, true, &vec![b'x'; 4096]));
        let _ = peer.next();
    });
    let client = WsTransport::dial_with_cap(&url(port), 1024).expect("dial with a cap");
    let refused = client.read().expect_err("4 KiB does not fit a 1 KiB cap");
    assert_eq!(refused, BrowserError::FrameTooLarge { limit: 1024 });
    client.close().expect("close");
    server.join().expect("browser side");
}

/// The same bound on the NUL framing a pipe endpoint uses, where the count is ours.
#[test]
fn the_stream_framing_bounds_what_it_buffers() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("ephemeral port").port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept");
        socket.write_all(&vec![b'y'; 4096]).expect("peer write");
        socket.flush().expect("peer flush");
        let mut spill = [0u8; 8];
        // Drain until the peer hangs up, so no reset races the read under test.
        while socket.read(&mut spill).unwrap_or(0) > 0 {}
    });
    let socket = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let transport = StreamTransport::with_cap(socket.try_clone().expect("clone"), socket, 64);
    let refused = transport
        .read()
        .expect_err("no delimiter arrives within the cap");
    assert_eq!(refused, BrowserError::FrameTooLarge { limit: 64 });
    transport.close().expect("close");
    assert_eq!(
        transport
            .read()
            .expect_err("a closed transport reads nothing"),
        BrowserError::Closed
    );
    drop(transport);
    server.join().expect("peer side");
}

/// The pipe seam end to end: NUL framing in both directions, split across writes.
#[test]
fn the_stream_framing_carries_whole_messages_both_ways() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("ephemeral port").port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept");
        let request = read_until_nul(&mut socket);
        let sent: Value = serde_json::from_slice(&request).expect("the peer reads our command");
        assert_eq!(sent["method"], json!("Target.getBrowserContexts"));
        assert!(
            sent.get("sessionId").is_none(),
            "the browser session is absent, not empty"
        );
        let answer = br#"{"id":1,"result":{"via":"pipe"}}"#;
        // Split the body's bytes: the delimiter may arrive on a read of its own.
        socket.write_all(&answer[..12]).expect("half");
        socket.flush().expect("flush half");
        socket.write_all(&answer[12..]).expect("rest");
        socket.write_all(&[0]).expect("delimiter");
        socket.flush().expect("flush whole");
        // A stream `close` cannot wake the reader, so the peer stops itself rather
        // than waiting for a hang-up that only the handle drop will cause.
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .expect("read timeout");
        let mut spill = [0u8; 8];
        while socket.read(&mut spill).unwrap_or(0) > 0 {}
    });
    let socket = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let transport = StreamTransport::new(socket.try_clone().expect("clone"), socket);
    let conn = Conn::new(Box::new(transport));
    let got = conn
        .call(
            "",
            "Target.getBrowserContexts",
            None,
            Some(Duration::from_secs(5)),
        )
        .expect("answer over the pipe framing");
    assert_eq!(got["via"], json!("pipe"));
    assert_eq!(conn.deliver("S1", probe_event()).expect("delivered"), 0);
    conn.close().expect("close");
    // The sockets go only with the connection, which is what hangs up the peer.
    drop(conn);
    server.join().expect("peer side");
}

fn probe_event() -> Event {
    Event {
        method: "Page.javascriptDialogOpening".to_string(),
        params: json!({"message": "leave?"}),
    }
}

fn read_until_nul(source: &mut TcpStream) -> Vec<u8> {
    let mut msg = Vec::new();
    let mut byte = [0u8; 1];
    while source.read(&mut byte).expect("peer read") == 1 && byte[0] != 0 {
        msg.push(byte[0]);
    }
    msg
}

/// 7a: concurrent commands are answered by id, and the ids are ours to allocate.
#[test]
fn concurrent_commands_are_answered_by_id_not_by_order() {
    let (port, server) = serve(move |mut peer: Peer| {
        let mut seen = Vec::new();
        for _ in 0..3 {
            let msg = peer.command();
            seen.push((
                msg["id"].as_i64().expect("an id on every command"),
                msg["params"]["n"].as_i64().expect("params ride along"),
                msg.get("sessionId").cloned(),
            ));
        }
        for (id, n, session) in seen.iter().rev() {
            let echoed = session.clone().unwrap_or_else(|| json!(""));
            peer.text(&json!({"id": id, "result": {"echo": n, "session": echoed}}).to_string());
        }
        let _ = peer.next();
        seen
    });
    let conn = Arc::new(Conn::new(Box::new(dial(port))));
    let callers: Vec<_> = (1..=3i64)
        .map(|n| {
            let conn = Arc::clone(&conn);
            thread::spawn(move || {
                let session = if n == 2 { "S1" } else { "" };
                let answered = conn
                    .call(
                        session,
                        "Page.navigate",
                        Some(&json!({"n": n})),
                        Some(Duration::from_secs(5)),
                    )
                    .expect("an answer");
                (n, answered["echo"].as_i64(), answered["session"].clone())
            })
        })
        .collect();
    let mut answers: Vec<_> = callers
        .into_iter()
        .map(|handle| handle.join().expect("caller"))
        .collect();
    answers.sort_by_key(|(n, _, _)| *n);
    assert_eq!(
        answers,
        vec![
            (1, Some(1), json!("")),
            (2, Some(2), json!("S1")),
            (3, Some(3), json!("")),
        ],
        "each caller reads its own answer, whatever order the answers arrived in"
    );
    let seen = {
        // The hang-up is what ends the peer's fourth read, so it goes before the join.
        conn.close().expect("close");
        server.join().expect("browser side")
    };
    let mut ids: HashMap<i64, i64> = HashMap::new();
    for (id, n, _) in &seen {
        assert!(
            ids.insert(*id, *n).is_none(),
            "one connection never hands two commands the same id: {seen:?}"
        );
    }
    assert_eq!(ids.len(), 3, "three commands, three allocated ids");
}

/// 7b: an event goes to the subscribers of its own session and to nobody else.
#[test]
fn an_event_reaches_only_the_subscribers_of_its_session() {
    let (port, server) = serve(move |mut peer: Peer| {
        let msg = peer.command();
        let id = msg["id"].as_i64().expect("an id");
        peer.text(&json!({"id": id, "result": {}}).to_string());
        peer.text(
            &json!({"method": "Page.loadEventFired", "sessionId": "A", "params": {"ts": 1}})
                .to_string(),
        );
        peer.text(
            &json!({"method": "Page.loadEventFired", "sessionId": "B", "params": {"ts": 2}})
                .to_string(),
        );
        peer.text(
            &json!({"method": "Browser.downloadWillBegin", "params": {"url": "u"}}).to_string(),
        );
        let _ = peer.next();
    });
    let conn = Conn::new(Box::new(dial(port)));
    let mut first = conn.subscribe("A").expect("watch A");
    let mut other = conn.subscribe("B").expect("watch B");
    let mut browser = conn.subscribe("").expect("watch the browser session");
    conn.call("", "Page.enable", None, Some(Duration::from_secs(5)))
        .expect("enable");
    assert_eq!(first.session_id(), "A");
    let arrived = first.recv().expect("A's event");
    assert_eq!(arrived.method, "Page.loadEventFired");
    assert_eq!(arrived.params, json!({"ts": 1}));
    assert_eq!(
        browser.recv().expect("the browser's event").method,
        "Browser.downloadWillBegin"
    );
    assert_eq!(other.recv().expect("B's event").params, json!({"ts": 2}));
    assert!(
        first.try_recv().is_none(),
        "no other session's event is queued for A"
    );
    assert!(
        browser.try_recv().is_none(),
        "an event is delivered once per queue"
    );
    conn.close().expect("close");
    server.join().expect("browser side");
}

/// A reply the browser answers with a CDP error keeps its code.
#[test]
fn a_refused_command_keeps_its_code() {
    let (port, server) = serve(move |mut peer: Peer| {
        let msg = peer.command();
        let answer = json!({"id": msg["id"], "error": {"code": -32601, "message": "not found"}});
        peer.text(&answer.to_string());
        let _ = peer.next();
    });
    let conn = Conn::new(Box::new(dial(port)));
    let refused = conn
        .call("", "Page.bogus", None, Some(Duration::from_secs(5)))
        .expect_err("the browser refused the command");
    assert_eq!(
        refused,
        BrowserError::Protocol {
            code: -32601,
            message: "not found".to_string(),
        },
        "a refusal is not a connection failure"
    );
    assert!(
        !conn.is_closed(),
        "one refused command leaves the live parts live"
    );
    conn.close().expect("close");
    server.join().expect("browser side");
}

/// An expired deadline is its own identity, and it is not a dead connection.
#[test]
fn a_deadline_expires_as_a_timeout() {
    let (port, server) = serve(move |mut peer: Peer| {
        let _ = peer.next();
        let _ = peer.next();
    });
    let conn = Conn::new(Box::new(dial(port)));
    let late = conn
        .call(
            "",
            "Page.captureScreenshot",
            Some(&json!({"format": "png"})),
            Some(Duration::from_millis(80)),
        )
        .expect_err("no answer arrives");
    assert_eq!(late, BrowserError::Timeout);
    assert!(
        !conn.is_closed(),
        "a reply that is merely slow is not a transport death"
    );
    conn.close().expect("close");
    server.join().expect("browser side");
}

/// 7c: transport death completes every pending waiter with the typed failure.
#[test]
fn transport_death_completes_every_pending_waiter() {
    let (port, server) = serve(move |mut peer: Peer| {
        for _ in 0..2 {
            let _ = peer.next();
        }
        // Hang up without answering: the drop closes the socket under the client.
    });
    let conn = Arc::new(Conn::new(Box::new(dial(port))));
    let callers: Vec<_> = (0..2)
        .map(|_| {
            let conn = Arc::clone(&conn);
            thread::spawn(move || {
                conn.call(
                    "",
                    "Runtime.evaluate",
                    Some(&json!({"expression": "1"})),
                    None,
                )
            })
        })
        .collect();
    for handle in callers {
        let answered = handle.join().expect("caller");
        assert_eq!(
            answered,
            Err(BrowserError::Closed),
            "a waiter is released with the reason, not left parked"
        );
    }
    assert!(conn.is_closed());
    assert_eq!(
        conn.call("", "Browser.getVersion", None, None),
        Err(BrowserError::Closed),
        "a command after the death is refused, not queued forever"
    );
    assert_eq!(
        conn.subscribe("A")
            .expect_err("a dead connection subscribes to nothing"),
        BrowserError::Closed
    );
    assert_eq!(
        conn.deliver("A", probe_event())
            .expect_err("a dead connection delivers nothing"),
        BrowserError::Closed
    );
    server.join().expect("browser side");
}

/// A write that cannot reach the peer is a write identity, not a silent queue.
#[test]
fn a_command_that_cannot_be_written_reports_the_write() {
    let conn = Conn::new(Box::new(StreamTransport::new(Blocked, DeadWriter)));
    let refused = conn
        .call(
            "S1",
            "Page.navigate",
            Some(&json!({"url": "about:blank"})),
            Some(Duration::from_millis(500)),
        )
        .expect_err("the sink is gone");
    assert!(
        matches!(refused, BrowserError::WriteFailed { .. }),
        "a dead write end reads as {refused:?}"
    );
    assert!(
        !conn.is_closed(),
        "the reader has not noticed the loss, so no death is invented"
    );
}

/// Bytes that are not a CDP message are skipped rather than answered.
#[test]
fn bytes_that_are_not_a_message_are_skipped() {
    let (port, server) = serve(move |mut peer: Peer| {
        let msg = peer.command();
        peer.text("chrome wrote a line of prose");
        peer.text(&json!({"id": msg["id"], "result": {"kept": true}}).to_string());
        let _ = peer.next();
    });
    let conn = Conn::new(Box::new(dial(port)));
    let got = conn
        .call("", "Target.getTargets", None, Some(Duration::from_secs(5)))
        .expect("the real answer still arrives");
    assert_eq!(got, json!({"kept": true}));
    conn.close().expect("close");
    server.join().expect("browser side");
}

/// A subscription that goes away stops being a destination, and an unwatched
/// delivery is a count rather than an error.
#[test]
fn delivering_counts_the_queues_that_took_it() {
    let (port, server) = serve(move |mut peer: Peer| {
        let _ = peer.next();
        let _ = peer.next();
    });
    let conn = Conn::new(Box::new(dial(port)));
    let event = probe_event();
    assert_eq!(
        conn.deliver("A", event.clone()).expect("delivered"),
        0,
        "nobody watches A yet"
    );
    let mut watcher = conn.subscribe("A").expect("subscribe");
    assert_eq!(conn.deliver("A", event.clone()).expect("delivered"), 1);
    assert_eq!(watcher.recv().expect("queued").method, event.method);
    drop(watcher);
    assert_eq!(
        conn.deliver("A", event).expect("dropped again"),
        0,
        "dropping a subscription retires its registration, so `SubscriberGone` \
         has no producer a test can reach: it answers the race between a receiver \
         dying and its own `Drop` running"
    );
    conn.close().expect("close");
    server.join().expect("browser side");
}

/// A target this transport cannot speak to is refused by identity, before any
/// socket is opened.
#[test]
fn dial_refuses_a_target_it_cannot_honor() {
    for target in [
        "127.0.0.1:9222/devtools/browser/x",
        "http://127.0.0.1:9222/devtools/browser/x",
        "wss://127.0.0.1:9222/devtools/browser/x",
        "ws:/devtools/browser/x",
        "ws://exa mple.invalid/x",
    ] {
        let refused = match WsTransport::dial(target) {
            Err(refused) => refused,
            Ok(_) => panic!("{target} must not dial"),
        };
        assert!(
            matches!(refused, BrowserError::Unreachable { .. }),
            "{target} reads as {refused:?}"
        );
    }
    // Positive control: the same helper dials a live loopback endpoint and writes.
    let (port, server) = serve(move |mut peer: Peer| {
        let _ = peer.next();
    });
    let client = dial(port);
    let _ = client.write(b"{\"id\":1,\"method\":\"Browser.getVersion\"}");
    drop(client);
    let _ = server.join();
}

/// An upgrade the browser answers with an HTTP status is a handshake identity.
#[test]
fn a_rejected_upgrade_is_a_handshake_identity() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
    let port = listener.local_addr().expect("ephemeral port").port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().expect("accept");
        let mut seen = Vec::new();
        let mut byte = [0u8; 1];
        while socket.read(&mut byte).unwrap_or(0) == 1 {
            seen.push(byte[0]);
            if seen.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        assert!(
            seen.starts_with(b"GET /devtools/browser/"),
            "the upgrade names the endpoint it was given"
        );
        socket
            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n")
            .expect("refusal");
        socket.flush().expect("flush");
    });
    let refused = match WsTransport::dial(&url(port)) {
        Err(refused) => refused,
        Ok(_) => panic!("an upgrade that fails must not dial"),
    };
    assert!(
        matches!(refused, BrowserError::HandshakeRejected { .. }),
        "a status answer reads as {refused:?}"
    );
    server.join().expect("browser side");
}

/// A connection the peer drops is a death, and a write into it is not a success a
/// caller can believe.
#[test]
fn a_peer_that_vanishes_ends_the_read_and_the_write() {
    let (port, server) = serve(move |mut peer: Peer| {
        peer.put(&frame(OP_CLOSE, true, &[]));
    });
    let client = dial(port);
    assert_eq!(
        client.read().expect_err("the peer closed"),
        BrowserError::Closed
    );
    let written = client
        .write(b"{\"id\":2,\"method\":\"Browser.close\"}")
        .expect_err("nothing is left to write into");
    assert!(
        matches!(written, BrowserError::WriteFailed { .. }),
        "a write onto a shut socket reads as {written:?}"
    );
    // The socket is already gone, which is the state this call promises: a late
    // hang-up is not a failure of the caller who asked for the end.
    client.close().expect("close after the peer hung up");
    server.join().expect("browser side");
}

/// A sink that accepts every byte, so a `write`'s outcome is a pure function of the
/// transport's own state and never of an OS socket buffer — the macOS/Linux case.
struct Accepts;

impl Write for Accepts {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A source that reports EOF at once — a peer that has already hung up.
struct HungUp;

impl Read for HungUp {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Ok(0)
    }
}

/// The same guarantee as [`a_peer_that_vanishes_ends_the_read_and_the_write`], but
/// pinned without RST timing: once a read observes the end, the next `write` fails
/// from the transport's state. A sink that buffers the bytes is exactly the trunk-red
/// OS condition, reproduced deterministically on any host.
#[test]
fn a_write_after_an_observed_end_fails_without_trusting_the_socket() {
    let transport = StreamTransport::new(HungUp, Accepts);
    assert_eq!(
        transport.read().expect_err("the peer hung up"),
        BrowserError::Closed
    );
    let written = transport
        .write(b"{\"id\":2,\"method\":\"Browser.close\"}")
        .expect_err("a sink that buffers nothing is not a delivery");
    assert!(
        matches!(written, BrowserError::WriteFailed { .. }),
        "a write after the end reads as {written:?}"
    );
    // `read` after the end stays `Closed`, and `close` after it stays success.
    assert_eq!(
        transport.read().expect_err("still ended"),
        BrowserError::Closed
    );
    transport.close().expect("close after the end");
}

/// `close` is the call that wakes a blocked reader, which is what a shutdown
/// sequence needs.
#[test]
fn closing_wakes_a_blocked_reader() {
    let (port, server) = serve(move |mut peer: Peer| {
        let _ = peer.next();
        let _ = peer.next();
    });
    let client = Arc::new(dial(port));
    let reader = Arc::clone(&client);
    let blocked = thread::spawn(move || reader.read().expect_err("woken, not answered"));
    client
        .write(b"{\"id\":1,\"method\":\"Browser.getVersion\"}")
        .expect("write the command that keeps the peer reading");
    client.close().expect("close");
    assert_eq!(blocked.join().expect("reader"), BrowserError::Closed);
    server.join().expect("browser side");
}

/// A reader that never answers, so a `Conn` stays open while its sink fails.
struct Blocked;

impl Read for Blocked {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        thread::sleep(Duration::from_secs(3600));
        Ok(0)
    }
}

/// A sink whose first frame cannot go out.
struct DeadWriter;

impl Write for DeadWriter {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("no such descriptor"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
