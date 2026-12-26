//! A browser a host provides in place of one this package launches (Go `endpoint.go`). The host
//! carries whole protocol messages each way and owns what they drive, so only the bytes' origin
//! differs from a launched browser: the connection, the fan-out and the handshake are the same.

use std::sync::Arc;

use super::engine::{Engine, LAUNCH_TIMEOUT, LaunchSpec};
use super::fail::{BrowserError, LaunchCause};
use super::transport::Transport;

/// A browser a host provides in place of one this package launches: the host carries
/// whole protocol messages each way and owns what they drive.
pub trait Endpoint: Send + Sync {
    /// The next whole message, blocking until one arrives or the host hangs up.
    fn read_message(&self) -> Result<Vec<u8>, BrowserError>;

    /// Hand one whole message to the host.
    fn write_message(&self, msg: &[u8]) -> Result<(), BrowserError>;

    /// End the pipe. A reader parked in `read_message` must wake, because releasing the
    /// connection waits on that thread.
    fn close(&self) -> Result<(), BrowserError>;
}

/// Reaches the host's browser for a profile. [`BrowserError::NoHost`] means no host is
/// attached right now, so a browser is launched instead.
pub trait EndpointDialer: Send + Sync {
    /// The host's message pipe for `profile`.
    fn dial(&self, profile: &str) -> Result<Box<dyn Endpoint>, BrowserError>;
}

/// Go's `EndpointDialer` is a function type, so a closure is a dialer too.
impl<F> EndpointDialer for F
where
    F: Fn(&str) -> Result<Box<dyn Endpoint>, BrowserError> + Send + Sync,
{
    fn dial(&self, profile: &str) -> Result<Box<dyn Endpoint>, BrowserError> {
        self(profile)
    }
}

/// Go's `endpointTransport`: the host's message pipe wearing the transport seam.
struct EndpointTransport {
    endpoint: Box<dyn Endpoint>,
}

impl Transport for EndpointTransport {
    fn read(&self) -> Result<Vec<u8>, BrowserError> {
        self.endpoint.read_message()
    }

    fn write(&self, msg: &[u8]) -> Result<(), BrowserError> {
        self.endpoint.write_message(msg)
    }

    fn close(&self) -> Result<(), BrowserError> {
        self.endpoint.close()
    }
}

/// Drive a hosted browser with the same connection a launched one gets, and make the
/// same demands of it before it counts as started (Go `attachEndpoint`). No process is
/// launched, and nothing here can end the one the host keeps.
pub fn attach_endpoint(
    spec: &LaunchSpec,
    endpoint: Box<dyn Endpoint>,
) -> Result<Arc<Engine>, BrowserError> {
    let engine = Engine::hosted(spec.clone(), Box::new(EndpointTransport { endpoint }))?;
    if let Some((method, reason)) = engine.negotiate(LAUNCH_TIMEOUT) {
        engine.kill();
        return Err(BrowserError::EngineFailed {
            cause: LaunchCause::HostRefused,
            detail: format!("the host browser did not answer {method}: {reason}"),
        });
    }
    Ok(engine)
}
