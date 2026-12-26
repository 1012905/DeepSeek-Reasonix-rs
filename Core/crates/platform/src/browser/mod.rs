//! The browser wave's platform floor: carrying whole CDP messages to a browser
//! and multiplexing one connection into commands and per-session events.
//!
//! Nothing here launches a browser, owns a tab, or decides what a page may do —
//! that is the engine and the session on top of it. The dial target is a
//! loopback DevTools endpoint, and the framing decision is recorded in
//! `docs/adr/0008-browser-transport.md`.

pub mod conn;
pub mod fail;
pub mod transport;

pub use conn::{Conn, Event, Subscription};
pub use fail::BrowserError;
pub use transport::{MAX_CDP_MESSAGE_BYTES, StreamTransport, Transport, WsTransport};
