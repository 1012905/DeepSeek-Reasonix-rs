//! Adapter between the ext host UI hub and the session controller's surface
//! seam (Go `SetExtensionUI`).
//!
//! The ext uihub owns the live surface history; the controller only reads the
//! current list through [`ExtensionSurfaceProvider`]. This adapter holds the
//! hub by `Arc` and delegates the read, keeping the session crate below the
//! ext lane (ADR-0001 dependency direction).

use std::sync::Arc;

use reasonix_ext::uihub::Hub as ExtUiHub;
use reasonix_session::seams::{ExtensionSurface, ExtensionSurfaceProvider};

/// The session surface provider backed by the ext host UI hub.
#[derive(Clone)]
pub struct ExtHubSurfaceProvider {
    hub: Arc<ExtUiHub>,
}

impl ExtHubSurfaceProvider {
    /// Wraps one ext UI hub.
    pub fn new(hub: Arc<ExtUiHub>) -> Self {
        Self { hub }
    }
}

impl ExtensionSurfaceProvider for ExtHubSurfaceProvider {
    fn surfaces(&self) -> Vec<ExtensionSurface> {
        self.hub.surfaces()
    }
}
