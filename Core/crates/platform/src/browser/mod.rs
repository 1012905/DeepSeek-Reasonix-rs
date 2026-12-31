//! The browser wave's platform floor: carrying whole CDP messages to a browser, multiplexing one
//! connection into commands and per-session events, and the engine those ride — launched here or
//! attached from a host. Nothing here owns a tab, and ADR 0008 records the framing.

pub mod conn;
pub mod discover;
pub mod endpoint;
pub mod engine;
pub mod fail;
pub mod localpath;
pub mod policy;
pub mod pool;
pub mod transport;

pub use conn::{Conn, Event, Subscription};
pub use discover::{discover, installed_candidates, is_executable_file};
pub use endpoint::{Endpoint, EndpointDialer, attach_endpoint};
pub use engine::{
    CLOSE_TIMEOUT, Engine, LAUNCH_TIMEOUT, LaunchSpec, Listener, USE_PIPE, launch, launch_args,
    read_active_port,
};
pub use fail::{BrowserError, LaunchCause};
pub use pool::Pool;
pub use transport::{MAX_CDP_MESSAGE_BYTES, StreamTransport, Transport, WsTransport};
