//! Carrying whole CDP messages over one connection to a browser.
//!
//! Go's `internal/platform/browser/transport.go` names three implementations of
//! one interface — a WebSocket to a debugging port, a NUL-framed pipe on child
//! descriptors, and an endpoint the host supplies. They differ only in framing,
//! so this module keeps the interface and the two framings that need no
//! descriptor placement; the pipe arm stays unported, which is why `engine::USE_PIPE` is false.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tungstenite::HandshakeError;
use tungstenite::client::client_with_config;
use tungstenite::error::{CapacityError, Error as WsError, ProtocolError};
use tungstenite::protocol::{Message, Role, WebSocket, WebSocketConfig};

use super::fail::BrowserError;

/// The largest CDP message accepted by default. A `Page.captureScreenshot`
/// response is base64 inside JSON, so a full-page capture of a tall viewport is
/// the biggest thing this transport is expected to carry.
pub const MAX_CDP_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// A blocking read of a NUL-framed stream stops here rather than growing.
const STREAM_READ_CHUNK_BYTES: usize = 8 * 1024;

/// The DevTools port is chosen by a browser that is already running, so failing
/// to answer this fast means it is not there.
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);

/// Buffer sizes per direction of one connection.
const SOCKET_BUFFER_BYTES: usize = 64 * 1024;

/// What `write` says once the stream's end has been observed: the message did not
/// take effect, a fact the transport knows rather than infers from the socket.
const ENDED_DETAIL: &str = "the transport stream has ended";

/// One connection, whole messages each way.
///
/// A message is exactly one CDP frame's payload: control frames belong to the
/// transport and never reach a caller. Implementations are shared by the
/// multiplexer's reader thread and by every thread issuing a command, so the
/// read and the write paths must not wait on each other.
pub trait Transport: Send + Sync {
    /// The next whole message, blocking until one arrives or the connection dies.
    fn read(&self) -> Result<Vec<u8>, BrowserError>;

    /// Send one whole message. Concurrent calls may not interleave partial frames.
    fn write(&self, msg: &[u8]) -> Result<(), BrowserError>;

    /// End the connection. A transport that can block on a peer must also wake the
    /// reader parked there, because releasing a multiplexer waits on that thread.
    fn close(&self) -> Result<(), BrowserError>;
}

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The port endpoint: Chrome's `ws://127.0.0.1:<port>/devtools/browser/<id>`.
pub struct WsTransport {
    /// Read side of the handshake, so bytes the upgrade left buffered stay in the
    /// stream that owns them.
    reader: Mutex<WebSocket<Socket>>,
    /// A second protocol state over the same connection, used only for writing.
    writer: Mutex<WebSocket<Socket>>,
    /// The one handle every frame leaves through.
    sink: Arc<Sink>,
}

/// A connection's write end. Reads never take this lock, so a blocked reader
/// cannot stall a command.
struct Sink {
    socket: Mutex<TcpStream>,
    /// Observed end of the stream, shared so `write` refuses on every OS once a
    /// read has seen the peer go, not only once the kernel stops accepting bytes.
    ended: AtomicBool,
}

/// tungstenite's view of one direction pair of a single connection.
struct Socket {
    source: TcpStream,
    sink: Arc<Sink>,
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.source.read(buf)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // Consuming the whole buffer under one lock keeps a frame intact:
        // tungstenite flushes a pong and a command from two different states.
        let mut sink = lock(&self.sink.socket);
        sink.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        lock(&self.sink.socket).flush()
    }
}

impl WsTransport {
    /// Dial a browser's debugging socket with the default message cap.
    pub fn dial(url: &str) -> Result<Self, BrowserError> {
        Self::dial_with_cap(url, MAX_CDP_MESSAGE_BYTES)
    }

    /// Dial with an explicit cap, which is what a caller tightening the bound
    /// needs: the limit is enforced while reading, not after buffering.
    pub fn dial_with_cap(url: &str, cap: usize) -> Result<Self, BrowserError> {
        let socket = connect(url)?;
        let sink = Arc::new(Sink {
            socket: Mutex::new(socket.try_clone().map_err(clone_failed)?),
            ended: AtomicBool::new(false),
        });
        let config = ws_config(cap);
        let reader = Socket {
            source: socket.try_clone().map_err(clone_failed)?,
            sink: Arc::clone(&sink),
        };
        let writer = Socket {
            source: socket,
            sink: Arc::clone(&sink),
        };
        let (reader, _upgrade) = match client_with_config(url, reader, Some(config)) {
            Ok(handshaked) => handshaked,
            Err(HandshakeError::Interrupted(_)) => return Err(BrowserError::Closed),
            Err(HandshakeError::Failure(err)) => return Err(project_handshake(&err)),
        };
        Ok(Self {
            reader: Mutex::new(reader),
            writer: Mutex::new(WebSocket::from_raw_socket(
                writer,
                Role::Client,
                Some(config),
            )),
            sink,
        })
    }
}

fn ws_config(cap: usize) -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(SOCKET_BUFFER_BYTES)
        .write_buffer_size(SOCKET_BUFFER_BYTES)
        .max_message_size(Some(cap))
        .max_frame_size(Some(cap))
}

fn connect(url: &str) -> Result<TcpStream, BrowserError> {
    let authority = target_authority(url)?;
    let address = authority
        .to_socket_addrs()
        .map_err(|err| unreachable(&authority, &err))?
        .next()
        .ok_or_else(|| BrowserError::Unreachable {
            detail: format!("{authority} names no address"),
        })?;
    TcpStream::connect_timeout(&address, DIAL_TIMEOUT).map_err(|err| unreachable(&authority, &err))
}

/// The host:port a `ws://` URL dials, with the default port filled in.
fn target_authority(url: &str) -> Result<String, BrowserError> {
    let uri: tungstenite::http::Uri =
        url.parse()
            .map_err(
                |err: tungstenite::http::uri::InvalidUri| BrowserError::Unreachable {
                    detail: err.to_string(),
                },
            )?;
    match uri.scheme_str() {
        Some("ws") => {}
        Some("wss") => {
            return Err(BrowserError::Unreachable {
                detail: "TLS is not compiled in: the DevTools endpoint is loopback".to_string(),
            });
        }
        other => {
            return Err(BrowserError::Unreachable {
                detail: format!("unsupported scheme {}", other.unwrap_or("none")),
            });
        }
    }
    let authority = uri.authority().ok_or_else(|| BrowserError::Unreachable {
        detail: format!("{url} names no host"),
    })?;
    Ok(match authority.port_u16() {
        Some(_) => authority.as_str().to_string(),
        None => format!("{}:80", authority.as_str()),
    })
}

fn unreachable(target: &str, err: &io::Error) -> BrowserError {
    BrowserError::Unreachable {
        detail: format!("{target}: {err}"),
    }
}

/// A handle could not be duplicated, so the connection has no usable direction.
fn clone_failed(err: io::Error) -> BrowserError {
    BrowserError::Unreachable {
        detail: err.to_string(),
    }
}

impl Transport for WsTransport {
    fn read(&self) -> Result<Vec<u8>, BrowserError> {
        let mut ws = lock(&self.reader);
        loop {
            match ws.read() {
                Ok(msg @ (Message::Text(_) | Message::Binary(_))) => {
                    return Ok(msg.into_data().to_vec());
                }
                // tungstenite has already queued the pong; a control frame is not
                // a message a caller of this trait asked for.
                Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)) => continue,
                Ok(Message::Close(_)) => {
                    // The reply to the peer's close is queued inside this state, so
                    // drive it out before the socket goes away; otherwise the browser
                    // sees an EOF where a handshake should be.
                    let _ = ws.flush();
                    drop(ws);
                    self.mark_ended();
                    let _ = self.shutdown_socket();
                    return Err(BrowserError::Closed);
                }
                Err(err) => {
                    let projected = project_read(&err);
                    if matches!(projected, BrowserError::Closed) {
                        self.mark_ended();
                    }
                    return Err(projected);
                }
            }
        }
    }

    fn write(&self, msg: &[u8]) -> Result<(), BrowserError> {
        if self.sink.ended.load(Ordering::Acquire) {
            return Err(BrowserError::WriteFailed {
                detail: ENDED_DETAIL.to_string(),
            });
        }
        let frame = match std::str::from_utf8(msg) {
            Ok(text) => Message::text(text.to_owned()),
            Err(_) => Message::binary(msg.to_vec()),
        };
        let mut ws = lock(&self.writer);
        match ws.write(frame).and_then(|()| ws.flush()) {
            Ok(()) => Ok(()),
            Err(err) => Err(project_write(&err)),
        }
    }

    fn close(&self) -> Result<(), BrowserError> {
        // Best effort, and never through `reader`: that lock is held by a read
        // that this call exists to wake.
        self.mark_ended();
        if let Ok(mut ws) = self.writer.lock() {
            let _ = ws.close(None);
        }
        self.shutdown_socket()
    }
}

impl WsTransport {
    fn mark_ended(&self) {
        self.sink.ended.store(true, Ordering::Release);
    }
    fn shutdown_socket(&self) -> Result<(), BrowserError> {
        match lock(&self.sink.socket).shutdown(std::net::Shutdown::Both) {
            // A socket the peer already tore down holds nothing left to close, so
            // its kind is the state `close` promises rather than a new failure.
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotConnected | io::ErrorKind::ConnectionReset
                ) =>
            {
                Ok(())
            }
            Err(err) => Err(BrowserError::WriteFailed {
                detail: err.to_string(),
            }),
            Ok(()) => Ok(()),
        }
    }
}

fn project_handshake(err: &WsError) -> BrowserError {
    match err {
        WsError::Io(detail) => BrowserError::Unreachable {
            detail: detail.to_string(),
        },
        WsError::Url(detail) => BrowserError::Unreachable {
            detail: detail.to_string(),
        },
        other => project_read(other),
    }
}

fn project_read(err: &WsError) -> BrowserError {
    if let Some(projected) = projected(err) {
        return projected;
    }
    match err {
        WsError::Io(_) => BrowserError::Closed,
        other => BrowserError::Framing {
            detail: other.to_string(),
        },
    }
}

fn project_write(err: &WsError) -> BrowserError {
    if let Some(projected) = projected(err) {
        return projected;
    }
    match err {
        WsError::Io(io) => BrowserError::WriteFailed {
            detail: io.to_string(),
        },
        other => BrowserError::Framing {
            detail: other.to_string(),
        },
    }
}

/// The identities both directions share, so a death reads the same whichever way
/// the socket noticed it.
fn projected(err: &WsError) -> Option<BrowserError> {
    match err {
        WsError::ConnectionClosed | WsError::AlreadyClosed => Some(BrowserError::Closed),
        // A socket torn down under a reader never delivers a close frame, so the
        // handshake it skipped says nothing the caller can act on beyond a death.
        WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
            Some(BrowserError::Closed)
        }
        WsError::Capacity(CapacityError::MessageTooLong { max_size, .. }) => {
            Some(BrowserError::FrameTooLarge { limit: *max_size })
        }
        WsError::Http(response) => Some(BrowserError::HandshakeRejected {
            detail: response.status().to_string(),
        }),
        _ => None,
    }
}

/// A transport over a caller-owned byte pair, framing messages with a trailing
/// NUL — the shape of Chrome's `--remote-debugging-pipe` and of a host that
/// carries the bytes itself.
pub struct StreamTransport<R: Read, W: Write> {
    source: Mutex<BufReader<R>>,
    sink: Mutex<W>,
    /// Bytes of message body accepted before the delimiter.
    cap: usize,
    /// Set once the stream's end is observed — a read reaching EOF or `close` — so
    /// `write` refuses from this state, never from the sink's willingness to buffer.
    ended: AtomicBool,
}

impl<R: Read, W: Write> StreamTransport<R, W> {
    /// Wrap a byte pair with the default message cap.
    pub fn new(read: R, write: W) -> Self {
        Self::with_cap(read, write, MAX_CDP_MESSAGE_BYTES)
    }

    /// Wrap a byte pair with an explicit message cap.
    pub fn with_cap(read: R, write: W, cap: usize) -> Self {
        Self {
            source: Mutex::new(BufReader::with_capacity(STREAM_READ_CHUNK_BYTES, read)),
            sink: Mutex::new(write),
            cap,
            ended: AtomicBool::new(false),
        }
    }
}

impl<R: Read + Send, W: Write + Send> Transport for StreamTransport<R, W> {
    fn read(&self) -> Result<Vec<u8>, BrowserError> {
        if self.ended.load(Ordering::Acquire) {
            return Err(BrowserError::Closed);
        }
        let mut source = lock(&self.source);
        let mut msg: Vec<u8> = Vec::new();
        loop {
            let filled = match source.fill_buf() {
                Ok(filled) => filled,
                Err(_) => {
                    self.ended.store(true, Ordering::Release);
                    return Err(BrowserError::Closed);
                }
            };
            if filled.is_empty() {
                self.ended.store(true, Ordering::Release);
                return Err(BrowserError::Closed);
            }
            let through = filled
                .iter()
                .position(|byte| *byte == 0)
                .map_or(filled.len(), |end| end + 1);
            msg.extend_from_slice(&filled[..through]);
            source.consume(through);
            if msg.last() == Some(&0) {
                msg.pop();
                return Ok(msg);
            }
            if msg.len() > self.cap {
                return Err(BrowserError::FrameTooLarge { limit: self.cap });
            }
        }
    }

    fn write(&self, msg: &[u8]) -> Result<(), BrowserError> {
        if self.ended.load(Ordering::Acquire) {
            return Err(BrowserError::WriteFailed {
                detail: ENDED_DETAIL.to_string(),
            });
        }
        let mut sink = lock(&self.sink);
        sink.write_all(msg)
            .and_then(|()| sink.write_all(&[0]))
            .and_then(|()| sink.flush())
            .map_err(|err| BrowserError::WriteFailed {
                detail: err.to_string(),
            })
    }

    /// Mark the seam ended and flush what is queued.
    ///
    /// `Read + Write` cannot duplicate a descriptor, so a reader parked in `read`
    /// stays there until the peer hangs up; a pipe transport wakes it the way
    /// [`WsTransport`] does, with a second handle it shuts down.
    fn close(&self) -> Result<(), BrowserError> {
        self.ended.store(true, Ordering::Release);
        lock(&self.sink)
            .flush()
            .map_err(|err| BrowserError::WriteFailed {
                detail: err.to_string(),
            })
    }
}
