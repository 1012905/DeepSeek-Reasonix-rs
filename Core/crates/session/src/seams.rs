//! Controller callback seams for layer boundaries this crate does not own.
//!
//! The Go control package reaches across layer boundaries into the executor
//! context window, the ext uihub, the boot/assembly migration caller, and the
//! serve legacy-listings mount. This crate does not own those layers; the
//! traits below are the narrow contracts their owners plug into. A `None`
//! holder preserves the Go nil-callback semantics: the controller proceeds
//! without the cross-layer side effect.

pub use reasonix_contract::eventwire::extension::ExtensionSurface;
// ADR-0001 keeps `reasonix-provider` out of the composition root's reach, so the
// types [`ExtensionProviderSource`] carries are named here instead.
use reasonix_contract::provider::Message;
pub use reasonix_provider::error::ProviderError;
pub use reasonix_provider::port::{
    Provider, Resolver as ProviderPort, Selection as ProviderSelection,
};
use reasonix_state::sessioninbox::{InboxItemMeta, PromptEnvelope};
use std::sync::Arc;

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

/// An extension-hosted provider source the runtime open consults. Owned by the
/// composition root, which is the only layer that sees the sidecar catalogs;
/// `None` leaves every open on the endpoint the configuration resolved.
///
/// Three answers, three things to do next: the reference is the host catalog's
/// own (`Ok(None)`), a sidecar serves it (`Ok(Some)`), or the sidecar that owns
/// it refused (`Err`). A plugin ref never falls back to the configured endpoint,
/// because the person named that plugin's model.
pub trait ExtensionProviderSource: Send + Sync + 'static {
    /// Binds one catalog reference to its sidecar provider. `effort` empty
    /// leaves the sidecar's declared default.
    fn hosted_provider(
        &self,
        reference: &str,
        effort: &str,
    ) -> Result<Option<Arc<dyn Provider>>, ProviderError>;
}

/// Runs one MCP tool call on the server that published its catalog.
///
/// Owned by the composition root, which holds the connections and the wire
/// types; this crate names neither. A call crosses as plain data and returns the
/// text the model reads. `None` leaves every MCP card in the state it ships with
/// — an unbound dispatch — so a host without live servers still registers the
/// catalog and refuses the call by typed code.
pub trait McpDispatch: Send + Sync + 'static {
    fn call(
        &self,
        server: &str,
        raw_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<String, McpCallFailure>;
}

/// Why one MCP call did not run. Each variant is a different thing to do next;
/// the sentence carries the diagnosis and the dotted code carries the identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCallFailure {
    /// No connection serves that server any more.
    NotConnected { server: String },
    /// The connection refused or lost the call (composition pin, transport,
    /// deadline, protocol).
    Unavailable {
        server: String,
        tool: String,
        detail: String,
    },
    /// The server answered with `isError`; its own text is the payload.
    Reported {
        server: String,
        tool: String,
        detail: String,
    },
}

impl McpCallFailure {
    /// The dotted code a caller tells this failure apart by, across the wire.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConnected { .. } => "mcp.server_not_connected",
            Self::Unavailable { .. } => "mcp.call_unavailable",
            Self::Reported { .. } => "mcp.tool_reported_error",
        }
    }
}

impl std::fmt::Display for McpCallFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotConnected { server } => {
                write!(f, "{}: MCP server {server} is not serving", self.code())
            }
            Self::Unavailable {
                server,
                tool,
                detail,
            } => write!(
                f,
                "{}: MCP server {server} could not run {tool}: {detail}",
                self.code()
            ),
            Self::Reported {
                server,
                tool,
                detail,
            } => write!(
                f,
                "{}: MCP server {server} reported {tool} failed: {detail}",
                self.code()
            ),
        }
    }
}

impl std::error::Error for McpCallFailure {}

/// The dispatch port as a construction input: `Clone` and `Debug` so
/// [`RuntimeSpec`](crate::hub::RuntimeSpec) keeps its derives, and empty until a
/// composition root with live servers hands one over.
#[derive(Clone, Default)]
pub struct McpDispatchPort(Option<std::sync::Arc<dyn McpDispatch>>);

impl McpDispatchPort {
    pub fn new(dispatch: std::sync::Arc<dyn McpDispatch>) -> Self {
        Self(Some(dispatch))
    }

    pub fn get(&self) -> Option<std::sync::Arc<dyn McpDispatch>> {
        self.0.clone()
    }
}

impl std::fmt::Debug for McpDispatchPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("McpDispatchPort")
            .field(&self.0.as_ref().map(|_| "bound"))
            .finish()
    }
}
