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
// The rescue counts cross [`LegacyMigrationRunner`] in the shape the frontend
// renders them from, so no implementer has to reach `reasonix-state` for the type.
pub use reasonix_state::rescue::RescueSummary;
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

    /// The bare `/migrate` rescue: config, memory, then sessions, counted for
    /// the summary the frontend emits (`RunLegacyRescue`, `migration.go:97-129`).
    /// A half that refused is a warning in the counts, never a dropped report.
    fn run_legacy_rescue(&self) -> RescueSummary;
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

/// One tool an installed extension runtime declares, as plain data. The ext lane
/// reads the manifest and the handshake; the tools card mints the `ext__` name and
/// digests the contract. This is the shape that crosses between them, so neither
/// crate names the other (ADR-0001 layer table, `xtask/src/deps.rs:97-103`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionToolDecl {
    /// The tool's bare name inside the plugin, before the `ext__` mint.
    pub name: String,
    /// The author-written description.
    pub description: String,
    /// The declared input schema.
    pub input_schema: serde_json::Value,
    /// The author's read-only claim; never inferred.
    pub read_only: bool,
}

/// One installed runtime and the declarations its cards mint from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionRuntimeDecl {
    /// The plugin id the runtime answers to, and the slug the name mints from.
    pub plugin_id: String,
    /// The tools this runtime registers, in declaration order.
    pub declarations: Vec<ExtensionToolDecl>,
    /// Go `runtime.dynamicTools`: the runtime activates tools its manifest never
    /// described, so the `connect_ext__` discovery card is owed alongside them.
    pub dynamic_tools: bool,
}

/// One extension call's answer, as plain data — tools' `ExtensionCall` twin. The
/// sidecar's own verdict has to reach the card, or a tool refusing reads as the
/// host failing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtensionRuntimeCall {
    /// Whether the sidecar reported the call as an error.
    pub is_error: bool,
    /// The content the sidecar returned (its error text when `is_error`).
    pub content: String,
}

/// Why one extension-runtime call did not run. Each variant is a different thing
/// to do next; the sentence carries the diagnosis and the dotted code carries the
/// identity, as [`McpCallFailure`] does for a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionRuntimeFailure {
    /// No installed, enabled runtime answers to that plugin id.
    NotRunning { plugin: String },
    /// The installed package is not the one the registered cards were minted
    /// from, so dispatching would run a binary nobody declared (Go
    /// `validateLiveCall`).
    PackageChanged { plugin: String },
    /// The runtime is live but does not activate that tool.
    NotServed { plugin: String, tool: String },
    /// Starting the runtime or running the call failed (exec contract, spawn,
    /// handshake, deadline, protocol).
    Unavailable { plugin: String, detail: String },
}

impl ExtensionRuntimeFailure {
    /// The dotted code a caller tells this failure apart by, across the wire.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotRunning { .. } => "extension.runtime_not_running",
            Self::PackageChanged { .. } => "extension.package_changed",
            Self::NotServed { .. } => "extension.tool_not_served",
            Self::Unavailable { .. } => "extension.call_unavailable",
        }
    }
}

impl std::fmt::Display for ExtensionRuntimeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotRunning { plugin } => {
                write!(
                    f,
                    "{}: {plugin} has no running extension runtime",
                    self.code()
                )
            }
            Self::PackageChanged { plugin } => write!(
                f,
                "{}: {plugin} changed or was disabled before dispatch; reload the extension runtime",
                self.code()
            ),
            Self::NotServed { plugin, tool } => write!(
                f,
                "{}: extension {plugin} does not activate tool {tool}",
                self.code()
            ),
            Self::Unavailable { plugin, detail } => {
                write!(f, "{}: {plugin}: {detail}", self.code())
            }
        }
    }
}

impl std::error::Error for ExtensionRuntimeFailure {}

/// Runs one tool call on the extension runtime that serves it, and answers what
/// that runtime declares right now.
///
/// Owned by the composition root, which holds the sidecar processes and the
/// protocol types; this crate names neither. The four answers are the whole
/// crossing: the live declarations are what a contract digest is rechecked
/// against, and a runtime that will not start never reaches the transport. `None`
/// leaves every `ext__` card unbound, so the declarations still reach the model
/// and only the call refuses.
pub trait ExtensionRuntimeDispatch: Send + Sync + 'static {
    /// The declarations the runtime advertises now, without starting it.
    fn declared_tools(&self, plugin_id: &str) -> Vec<ExtensionToolDecl>;

    /// Whether the runtime serves the named tool.
    fn serves_tool(&self, plugin_id: &str, tool_name: &str) -> bool;

    /// Brings the runtime up on demand and returns its advertised declarations.
    fn ensure_ready(
        &self,
        plugin_id: &str,
    ) -> Result<Vec<ExtensionToolDecl>, ExtensionRuntimeFailure>;

    /// Runs one call on the runtime that serves the tool.
    fn call_tool(
        &self,
        plugin_id: &str,
        tool_name: &str,
        arguments: &serde_json::Value,
    ) -> Result<ExtensionRuntimeCall, ExtensionRuntimeFailure>;
}

/// The extension-runtime port as a construction input, shaped to keep
/// [`RuntimeSpec`](crate::hub::RuntimeSpec) derives, empty until a composition
/// root with installed runtimes hands one over.
#[derive(Clone, Default)]
pub struct ExtensionRuntimePort(Option<Arc<dyn ExtensionRuntimeDispatch>>);

impl ExtensionRuntimePort {
    pub fn new(dispatch: Arc<dyn ExtensionRuntimeDispatch>) -> Self {
        Self(Some(dispatch))
    }

    pub fn get(&self) -> Option<Arc<dyn ExtensionRuntimeDispatch>> {
        self.0.clone()
    }
}

impl std::fmt::Debug for ExtensionRuntimePort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ExtensionRuntimePort")
            .field(&self.0.as_ref().map(|_| "bound"))
            .finish()
    }
}

// The three binds below mirror [`McpDispatchPort`]: a construction input the
// composition root fills, empty until then. `reasonix-tools` owns the managers;
// this crate names only the holders so the hub can read them.

/// The peer directory as a construction input: `Clone` and `Debug` so
/// [`RuntimeSpec`](crate::hub::RuntimeSpec) keeps its derives. Empty until the
/// composition root binds a session that listens for peer messages.
#[derive(Clone, Default)]
pub struct PeerDirectoryPort(
    Option<std::sync::Arc<dyn reasonix_tools::builtin::peer::PeerDirectory>>,
);

impl PeerDirectoryPort {
    pub fn new(dir: std::sync::Arc<dyn reasonix_tools::builtin::peer::PeerDirectory>) -> Self {
        Self(Some(dir))
    }

    pub fn get(&self) -> Option<std::sync::Arc<dyn reasonix_tools::builtin::peer::PeerDirectory>> {
        self.0.clone()
    }
}

impl std::fmt::Debug for PeerDirectoryPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PeerDirectoryPort")
            .field(&self.0.as_ref().map(|_| "bound"))
            .finish()
    }
}

/// The browser host as a construction input; empty until the runtime owns a
/// browser session. A read with no host answers like Go's nil controller:
/// the tab list is empty and an open fails with the port's own typed reason.
#[derive(Clone, Default)]
pub struct BrowserHostPort(
    Option<std::sync::Arc<dyn reasonix_tools::builtin::browser::BrowserHost>>,
);

impl BrowserHostPort {
    pub fn new(host: std::sync::Arc<dyn reasonix_tools::builtin::browser::BrowserHost>) -> Self {
        Self(Some(host))
    }

    pub fn get(&self) -> Option<std::sync::Arc<dyn reasonix_tools::builtin::browser::BrowserHost>> {
        self.0.clone()
    }
}

impl std::fmt::Debug for BrowserHostPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("BrowserHostPort")
            .field(&self.0.as_ref().map(|_| "bound"))
            .finish()
    }
}

/// The job table as a construction input: the same `Arc` the tools' call
/// bindings carry, handed to the hub for the panel reads (`peek_for_session`,
/// `request_cancel_for_session`, `processes_for_session`).
#[derive(Clone, Default)]
pub struct JobTablePort(Option<std::sync::Arc<reasonix_tools::builtin::jobs::Manager>>);

impl JobTablePort {
    pub fn new(table: std::sync::Arc<reasonix_tools::builtin::jobs::Manager>) -> Self {
        Self(Some(table))
    }

    /// The host-wide table one launch builds (Go `boot.startSessionRuntime`,
    /// which takes `Options.Jobs` before it would construct one). Session owns
    /// this construction because ADR-0001 gives the composition root no
    /// `reasonix-tools` edge; the root still decides the lifetime.
    pub fn host_table() -> Self {
        // `None` is Go's discard sink: no production `JobSink` impl exists yet,
        // so a stalled or finished job registers nothing on the fan-out.
        Self(Some(std::sync::Arc::new(
            reasonix_tools::builtin::jobs::Manager::new(None),
        )))
    }

    pub fn get(&self) -> Option<std::sync::Arc<reasonix_tools::builtin::jobs::Manager>> {
        self.0.clone()
    }
}

impl std::fmt::Debug for JobTablePort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("JobTablePort")
            .field(&self.0.as_ref().map(|_| "bound"))
            .finish()
    }
}

/// The delegated-run registry as a construction input: the hub's own
/// `HubDelegation` is the only object that knows which references this process
/// holds, so it answers `/subagents` and the sub-agent half of `/processes`.
#[derive(Clone, Default)]
pub struct SubagentRunPort(
    Option<std::sync::Arc<dyn reasonix_tools::builtin::delegate::SubagentRunRegistry>>,
);

impl SubagentRunPort {
    pub fn new(
        registry: std::sync::Arc<dyn reasonix_tools::builtin::delegate::SubagentRunRegistry>,
    ) -> Self {
        Self(Some(registry))
    }

    pub fn get(
        &self,
    ) -> Option<std::sync::Arc<dyn reasonix_tools::builtin::delegate::SubagentRunRegistry>> {
        self.0.clone()
    }
}

impl std::fmt::Debug for SubagentRunPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SubagentRunPort")
            .field(&self.0.as_ref().map(|_| "bound"))
            .finish()
    }
}

#[cfg(test)]
mod port_tests {
    use super::*;
    use reasonix_tools::builtin::peer::{PeerDirectory, PeerReceipt, PeerView};
    use std::sync::Arc;

    struct NoPeers;

    struct NoRuns;

    impl reasonix_tools::builtin::delegate::SubagentRunRegistry for NoRuns {
        fn runs(
            &self,
            _parent_session: &str,
            _workspace_root: &str,
        ) -> Result<
            Vec<reasonix_tools::builtin::delegate::SubagentRun>,
            reasonix_tools::builtin::delegate::DelegationError,
        > {
            Ok(Vec::new())
        }

        fn live_runs(
            &self,
            parent_session: &str,
            workspace_root: &str,
        ) -> Result<
            Vec<reasonix_tools::builtin::delegate::SubagentRun>,
            reasonix_tools::builtin::delegate::DelegationError,
        > {
            self.runs(parent_session, workspace_root)
        }

        fn transcript(
            &self,
            reference: &str,
            _parent_session: &str,
            _workspace_root: &str,
            _after: i64,
            _limit: i64,
        ) -> Result<
            reasonix_tools::builtin::delegate::SubagentRunTranscript,
            reasonix_tools::builtin::delegate::DelegationError,
        > {
            Err(
                reasonix_tools::builtin::delegate::DelegationError::NotFound {
                    reference: reference.to_owned(),
                },
            )
        }
    }

    impl PeerDirectory for NoPeers {
        fn peers(&self) -> Vec<PeerView> {
            Vec::new()
        }
        fn send_peer_message(
            &self,
            _to: &str,
            _text: &str,
        ) -> Result<PeerReceipt, Box<dyn std::error::Error + Send + Sync>> {
            Ok(PeerReceipt::default())
        }
    }

    #[test]
    fn ports_start_empty_and_round_trip_their_binding() {
        let empty = PeerDirectoryPort::default();
        assert!(empty.get().is_none());
        let dir: Arc<dyn PeerDirectory> = Arc::new(NoPeers);
        let bound = PeerDirectoryPort::new(dir.clone());
        assert!(Arc::ptr_eq(&bound.get().unwrap(), &dir));

        let jobs = JobTablePort::default();
        assert!(jobs.get().is_none());
        let table = Arc::new(reasonix_tools::builtin::jobs::Manager::new(None));
        let bound = JobTablePort::new(table.clone());
        assert!(Arc::ptr_eq(&bound.get().unwrap(), &table));

        let browser = BrowserHostPort::default();
        assert!(browser.get().is_none());

        let runs = SubagentRunPort::default();
        assert!(runs.get().is_none(), "no registry is not an empty one");
        let registry: Arc<dyn reasonix_tools::builtin::delegate::SubagentRunRegistry> =
            Arc::new(NoRuns);
        let bound = SubagentRunPort::new(registry.clone());
        assert!(Arc::ptr_eq(&bound.get().unwrap(), &registry));
    }

    #[test]
    fn debug_names_binding_without_leaking_state() {
        assert_eq!(
            format!("{:?}", PeerDirectoryPort::default()),
            "PeerDirectoryPort(None)"
        );
        let bound = PeerDirectoryPort::new(Arc::new(NoPeers));
        assert_eq!(format!("{bound:?}"), "PeerDirectoryPort(Some(\"bound\"))");
        assert_eq!(
            format!("{:?}", SubagentRunPort::default()),
            "SubagentRunPort(None)"
        );
        let bound = SubagentRunPort::new(Arc::new(NoRuns));
        assert_eq!(format!("{bound:?}"), "SubagentRunPort(Some(\"bound\"))");
    }
}
