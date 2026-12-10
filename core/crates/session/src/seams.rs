//! Controller callback seams for layer boundaries this crate does not own.
//!
//! The Go control package reaches across layer boundaries into the executor
//! context window, the ext uihub, the boot/assembly migration caller, and the
//! serve legacy-listings mount. This crate does not own those layers; the
//! traits below are the narrow contracts their owners plug into. A `None`
//! holder preserves the Go nil-callback semantics: the controller proceeds
//! without the cross-layer side effect.

pub use reasonix_contract::eventwire::extension::ExtensionSurface;
use reasonix_contract::provider::Message;
use reasonix_state::sessioninbox::{InboxItemMeta, PromptEnvelope};

/// Re-validate the context projection after an intentional history rewrite
/// (rewind, undo, a recovered conversation, compaction). Owned by the
/// executor / context-window layer this crate does not own.
pub trait ProjectionRevalidator: Send + Sync + 'static {
    fn revalidate_projection(&self);
}

/// Supplies the installed extension surfaces to the controller's read
/// accessor. Owned by the ext uihub, which boot/assembly constructs and
/// installs (Go `SetExtensionUI`).
pub trait ExtensionSurfaceProvider: Send + Sync + 'static {
    fn surfaces(&self) -> Vec<ExtensionSurface>;
}

/// One-time legacy v0.x session migration caller. Owned by boot/assembly
/// (Go `migrateLegacySources` in `internal/assembly/boot/build.go`).
pub trait LegacyMigrationRunner: Send + Sync + 'static {
    fn migrate_legacy_sessions(&self) -> Result<usize, String>;
}

/// Background legacy-listings frontend mount. Owned by the serve/boot lane.
pub trait LegacyListingsMount: Send + Sync + 'static {
    fn mount_legacy_listings(&self);
}

/// Persistence seam a conversation applier drives through the controller
/// session: keep the cut conversation as a superseded version, flush the
/// transcript after a rewrite, and drop the version a restore made
/// redundant. Ordering mirrors Go `conversationApplier`
/// (`internal/session/control/rewind.go:35-85`).
pub trait RewindSaveSeam: Send + Sync + 'static {
    /// Persist the conversation about to be cut as a superseded version.
    /// Best-effort: a version the rewind cannot keep must not block the
    /// rewrite.
    fn keep_superseded(&self, msgs: &[Message]);

    /// Re-validate the projection and persist the rewritten transcript (Go
    /// `RevalidateProjection` then `SnapshotRewrite`). The applier
    /// compensates on failure.
    fn revalidate_and_flush(&self) -> Result<(), String>;

    /// Drop the superseded version that matches a restored conversation.
    /// Best-effort.
    fn drop_restored_version(&self, msgs: &[Message]);
}

/// Turn-execution callback for the inbox FIFO runner. The turn-loop owner
/// plugs this in: the runner owns durable inbox state, active ownership and
/// acknowledgement; this callback owns composition and the actual turn run.
pub trait InboxTurnRunner: Send + Sync + 'static {
    fn run_inbox_item(
        &self,
        item_id: &str,
        meta: &InboxItemMeta,
        envelope: &PromptEnvelope,
    ) -> Result<(), String>;
}

/// Resolves the construction spec a runtime is built from: the one an open
/// reads as the configuration stands (Go builds every runtime from current
/// config), and the one a runtime on the unconfigured placeholder migrates
/// onto once the host has a source (Go `leaveNoProvider`). Owned by the
/// composition root, which is the only layer that can read configuration;
/// `None` leaves every open on the installed spec and every placeholder as
/// it is.
///
/// `model_ref` is the reference the save just wrote (Go
/// `firstModelRef`), so the runtime lands on the source the person added
/// rather than on whatever the profile happened to point at. An empty
/// reference resolves the profile's own default.
pub trait ProviderSpecResolver: Send + Sync + 'static {
    fn runtime_spec(&self, model_ref: &str) -> Option<crate::hub::RuntimeSpec>;

    /// The same resolution for a session rooted at `root`. An owner that
    /// layers project configuration by directory overrides this; the default
    /// answers what [`runtime_spec`](Self::runtime_spec) answers.
    fn runtime_spec_for(&self, _root: &str, model_ref: &str) -> Option<crate::hub::RuntimeSpec> {
        self.runtime_spec(model_ref)
    }
}
