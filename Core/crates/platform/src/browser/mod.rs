//! The browser wave's platform floor: carrying whole CDP messages to a browser, multiplexing one
//! connection into commands and per-session events, and the install probe naming the browser to
//! drive. Nothing here owns a tab, and ADR 0008 records the framing.

pub mod conn;
pub mod discover;
pub mod fail;
pub mod transport;

pub use conn::{Conn, Event, Subscription};
pub use discover::{discover, installed_candidates, is_executable_file};
pub use fail::{BrowserError, LaunchCause};
pub use transport::{MAX_CDP_MESSAGE_BYTES, StreamTransport, Transport, WsTransport};
