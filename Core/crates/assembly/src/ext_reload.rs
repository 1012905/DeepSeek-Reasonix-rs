//! The composition root's extension-reload seam (Go `serve.reloadExtensions`):
//! the one object that can stop this launch's sidecars and re-read the installed
//! state, because it holds both the open machine and the bridge.
//!
//! Parity target: `internal/frontend/serve/serve.go`'s reload — refuse while work
//! is admitted, persist each runtime, rebuild from the state on disk. The
//! rebuild's Rust form is retire-and-reread: an already open runtime keeps the
//! `ext__` cards it registered and picks the new ones up when it next opens,
//! because no same-root remount verb exists in the hub.

use std::sync::Arc;

use reasonix_serve::plugin_store::ExtensionsReloadError;
use reasonix_session::hub::Hub;
use reasonix_session::model::RuntimeId;

use crate::ext_runtime::ExtensionRuntimeBridge;

/// The reloader a launch binds, over the hub it opened and the bridge it built.
pub struct ExtensionReloader {
    hub: Arc<Hub>,
    bridge: Option<Arc<ExtensionRuntimeBridge>>,
}

impl ExtensionReloader {
    /// A reloader over one open machine. `bridge` is `None` for a launch that
    /// could not name its home, which still answers the route: its runtimes are
    /// persisted and re-read, and no sidecar of ours is live.
    pub fn new(hub: Arc<Hub>, bridge: Option<Arc<ExtensionRuntimeBridge>>) -> Self {
        Self { hub, bridge }
    }
}

impl reasonix_serve::plugin_store::ExtensionsReload for ExtensionReloader {
    fn reload(&self) -> Result<(), ExtensionsReloadError> {
        let live: Vec<_> = self
            .hub
            .runtimes()
            .iter()
            .filter_map(|row| self.hub.turn_controller(RuntimeId(row.id.clone())))
            .collect();
        for controller in &live {
            controller
                .while_idle(|| ())
                .map_err(|_| ExtensionsReloadError::Busy)?;
        }
        for controller in &live {
            // Go warns and carries on: a save the person can retry later is not
            // a reason to refuse the reload they asked for.
            let _ = controller.snapshot();
        }
        if let Some(bridge) = self.bridge.as_ref() {
            bridge.retire_all();
            bridge
                .reread()
                .map_err(|_| ExtensionsReloadError::Unreadable)?;
        }
        Ok(())
    }
}
