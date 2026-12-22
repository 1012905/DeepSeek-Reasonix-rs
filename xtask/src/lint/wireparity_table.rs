//! Declared kernel↔desktop wire pairs for the `wire-parity` gate.
//!
//! The table derives from `tools/repolint/wireparity_table.go` and
//! `wireparity.go`. Each Ready row names the Rust struct that now carries the
//! same JSON names as the hand-written TypeScript mirror. Rows whose Rust
//! counterpart has not been ported yet stay declared in [`PENDING`]: they are
//! recorded exclusions, not pairs the gate silently dropped.
//!
//! Pairs are declared, never inferred: spelling alone does not make a
//! mirrored contract. Where several Go types collapsed into one Rust struct,
//! the row's reason says so.

/// A pair whose Rust side already carries the mirror.
pub(crate) struct ReadyPair {
    pub go_file: &'static str,
    pub go_type: &'static str,
    pub ts_file: &'static str,
    pub ts_type: &'static str,
    pub rust_file: &'static str,
    pub rust_type: &'static str,
    /// Mapping provenance for reviewers; the gate does not consume it at runtime.
    #[allow(dead_code)]
    pub reason: &'static str,
    /// Declared subset: only these names are compared both ways.
    pub fields: Option<&'static [&'static str]>,
}

/// A Go-origin pair whose Rust wire type has not been ported yet.
pub(crate) struct PendingRow {
    pub go_file: &'static str,
    pub go_type: &'static str,
    pub ts_file: &'static str,
    pub ts_type: &'static str,
}

const WIRE: &str = "GUI/desktop-tauri/src/port/wire.ts";
const PORT: &str = "GUI/desktop-tauri/src/port/port.ts";
const LEASE: &str = "GUI/desktop-tauri/src/port/workspace_lease.ts";
const BOUNDARY: &str = "GUI/desktop-tauri/src/port/boundary.ts";
const BOUNDARY_RS: &str = "Core/crates/serve/src/boundary.rs";
const REMOTE: &str = "GUI/desktop-tauri/src/port/remote.ts";
const SESSION: &str = "GUI/desktop-tauri/src/port/session.ts";
const SUBAGENT: &str = "GUI/desktop-tauri/src/port/subagent.ts";
const PROCESS: &str = "GUI/desktop-tauri/src/port/process.ts";
const VERSION: &str = "GUI/desktop-tauri/src/port/version.ts";
const MODEL: &str = "GUI/desktop-tauri/src/port/model.ts";
const MCP: &str = "GUI/desktop-tauri/src/port/mcp.ts";
const SCHEDULE: &str = "GUI/desktop-tauri/src/port/schedule.ts";
const REPLAY: &str = "GUI/desktop-tauri/src/port/surface_replay.ts";
const SHELL: &str = "GUI/desktop-tauri/src/port/shell.ts";
const SHARE: &str = "GUI/desktop-tauri/src/port/share.ts";
const PROVIDER: &str = "GUI/desktop-tauri/src/port/provider.ts";
const FEEDBACK: &str = "GUI/desktop-tauri/src/port/feedback.ts";
const WORKSPACE: &str = "GUI/desktop-tauri/src/port/workspace.ts";
const TERMINAL: &str = "GUI/desktop-tauri/src/port/terminal.ts";
const LOOK: &str = "GUI/desktop-tauri/src/port/look.ts";
const HUB: &str = "GUI/desktop-tauri/src/port/hub.ts";
const MUX: &str = "GUI/desktop-tauri/src/port/mux.ts";
const PLUGIN: &str = "GUI/desktop-tauri/src/port/plugin.ts";
const CHART: &str = "GUI/desktop-tauri/src/ui/chart/spec.ts";
const SURFACE: &str = "GUI/desktop-tauri/src/ui/surface/spec.ts";
const SURFACE_RICH: &str = "GUI/desktop-tauri/src/port/surface-rich.ts";
const SIDE: &str = "GUI/desktop-tauri/src/port/side.ts";
const SURFACE_PORT: &str = "GUI/desktop-tauri/src/port/surface.ts";
const ADJUDICATION: &str = "GUI/desktop-tauri/src/port/adjudication.ts";
const ATTACHMENT: &str = "GUI/desktop-tauri/src/port/attachment.ts";
const BACKUP: &str = "GUI/desktop-tauri/src/port/backup.ts";
const COMPOSITION: &str = "GUI/desktop-tauri/src/port/composition.ts";
const CONTEXT_COMPOSITION: &str = "GUI/desktop-tauri/src/port/context_composition.ts";
const HOOK: &str = "GUI/desktop-tauri/src/port/hook.ts";
const MARKET: &str = "GUI/desktop-tauri/src/port/market.ts";
const MEMORY: &str = "GUI/desktop-tauri/src/port/memory.ts";
const NETWORK: &str = "GUI/desktop-tauri/src/port/network.ts";
const SKILL: &str = "GUI/desktop-tauri/src/port/skill.ts";
const STORAGE: &str = "GUI/desktop-tauri/src/port/storage.ts";
const USAGE: &str = "GUI/desktop-tauri/src/port/usage.ts";
const KERNEL_I18N: &str = "GUI/desktop-tauri/src/i18n/kernel.ts";

/// Pairs the gate enforces field-for-field today.
pub(crate) const READY: &[ReadyPair] = &[
    // the pinned-currency pane's read (GET /display-currency)
    ReadyPair {
        go_file: "internal/session/control/display_currency.go",
        go_type: "DisplayCurrencySettings",
        ts_file: BOUNDARY,
        ts_type: "DisplayCurrencySettings",
        rust_file: "Core/crates/serve/src/display_currency.rs",
        rust_type: "DisplayCurrencySettings",
        reason: "the pinned-currency pane's read (GET /display-currency)",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/config/unconverted_prices.go",
        go_type: "UnconvertedPrice",
        ts_file: BOUNDARY,
        ts_type: "UnconvertedPrice",
        rust_file: "Core/crates/config/src/pricing.rs",
        rust_type: "UnconvertedPrice",
        reason: "one card a pinned currency cannot show, on that read",
        fields: None,
    },
    // eventwire ask frame
    ReadyPair {
        go_file: "internal/contract/eventwire/ask.go",
        go_type: "AskQuestion",
        ts_file: WIRE,
        ts_type: "AskQuestion",
        rust_file: "Core/crates/contract/src/eventwire/ask.rs",
        rust_type: "AskQuestion",
        reason: "structured ask question",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "Ask",
        ts_file: WIRE,
        ts_type: "Ask",
        rust_file: "Core/crates/contract/src/eventwire/ask.rs",
        rust_type: "Ask",
        reason: "the ask frame",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "AskOption",
        ts_file: WIRE,
        ts_type: "AskOption",
        rust_file: "Core/crates/contract/src/eventwire/ask.rs",
        rust_type: "AskOption",
        reason: "one ask option",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "AskOrigin",
        ts_file: WIRE,
        ts_type: "AskOrigin",
        rust_file: "Core/crates/contract/src/eventwire/ask.rs",
        rust_type: "AskOrigin",
        reason: "where the ask came from",
        fields: None,
    },
    // eventwire tool frame
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "Tool",
        ts_file: WIRE,
        ts_type: "Tool",
        rust_file: "Core/crates/contract/src/eventwire/tool.rs",
        rust_type: "Tool",
        reason: "the tool frame",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "Bound",
        ts_file: WIRE,
        ts_type: "Bound",
        rust_file: "Core/crates/contract/src/eventwire/tool.rs",
        rust_type: "Bound",
        reason: "tool bound argument",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/provider/argument_normalization.go",
        go_type: "ArgumentNormalization",
        ts_file: WIRE,
        ts_type: "ArgumentNormalization",
        rust_file: "Core/crates/contract/src/eventwire/tool.rs",
        rust_type: "ArgumentNormalization",
        reason: "rewritten tool-call identity",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "ShellExecution",
        ts_file: WIRE,
        ts_type: "Execution",
        rust_file: "Core/crates/contract/src/eventwire/tool.rs",
        rust_type: "ShellExecution",
        reason: "shell execution record",
        fields: None,
    },
    // event event payloads
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "CompletionSummary",
        ts_file: WIRE,
        ts_type: "CompletionSummary",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "CompletionSummary",
        reason: "turn's own verdict",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "ContextMaintenance",
        ts_file: WIRE,
        ts_type: "ContextMaintenance",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "ContextMaintenance",
        reason: "context maintenance verdict",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "Compaction",
        ts_file: WIRE,
        ts_type: "Compaction",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "Compaction",
        reason: "what sent one fold",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "TodoProgress",
        ts_file: WIRE,
        ts_type: "TodoProgress",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "TodoProgress",
        reason: "plan rewriting counters",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/progress_watch.go",
        go_type: "ProgressWatch",
        ts_file: WIRE,
        ts_type: "ProgressWatch",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "ProgressWatch",
        reason: "stall report",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "StreamAttempt",
        ts_file: WIRE,
        ts_type: "StreamAttempt",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "StreamAttempt",
        reason: "one stream attempt",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "MemoryCitation",
        ts_file: WIRE,
        ts_type: "MemoryCitation",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "MemoryCitation",
        reason: "cited memory record",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "Via",
        ts_file: WIRE,
        ts_type: "Via",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "Via",
        reason: "message provenance",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/wire.go",
        go_type: "DecisionReceipt",
        ts_file: WIRE,
        ts_type: "DecisionReceipt",
        rust_file: "Core/crates/contract/src/eventwire/event.rs",
        rust_type: "DecisionReceipt",
        reason: "how a prompt was answered elsewhere",
        fields: None,
    },
    // extension surface
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionViewNode",
        ts_file: WIRE,
        ts_type: "ExtensionViewNode",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionViewNode",
        reason: "extension surface node",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionSurface",
        ts_file: WIRE,
        ts_type: "ExtensionSurface",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionSurface",
        reason: "extension surface",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionActionRef",
        ts_file: WIRE,
        ts_type: "ExtensionActionRef",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionActionRef",
        reason: "extension action reference",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionCard",
        ts_file: WIRE,
        ts_type: "ExtensionCard",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionCard",
        reason: "extension card",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionForm",
        ts_file: WIRE,
        ts_type: "ExtensionForm",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionForm",
        reason: "extension form",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionFormField",
        ts_file: WIRE,
        ts_type: "ExtensionFormField",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionFormField",
        reason: "extension form field",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionKeyValue",
        ts_file: WIRE,
        ts_type: "ExtensionKeyValue",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionKeyValue",
        reason: "extension key/value",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionNotification",
        ts_file: WIRE,
        ts_type: "ExtensionNotification",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionNotification",
        reason: "extension notification",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionPanel",
        ts_file: WIRE,
        ts_type: "ExtensionPanel",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionPanel",
        reason: "extension panel",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionStatus",
        ts_file: WIRE,
        ts_type: "ExtensionStatus",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionStatus",
        reason: "extension status",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/extension.go",
        go_type: "ExtensionView",
        ts_file: WIRE,
        ts_type: "ExtensionView",
        rust_file: "Core/crates/contract/src/eventwire/extension.rs",
        rust_type: "ExtensionView",
        reason: "extension view",
        fields: None,
    },
    // lease and attachment
    ReadyPair {
        go_file: "internal/contract/eventwire/workspace_lease.go",
        go_type: "WorkspaceLease",
        ts_file: LEASE,
        ts_type: "WorkspaceLease",
        rust_file: "Core/crates/contract/src/eventwire/lease.rs",
        rust_type: "WorkspaceLease",
        reason: "write lease",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/eventwire/attachment.go",
        go_type: "Attachment",
        ts_file: WIRE,
        ts_type: "StoredAttachment",
        rust_file: "Core/crates/contract/src/eventwire/lease.rs",
        rust_type: "Attachment",
        reason: "stored file a message references",
        fields: None,
    },
    // agent graph
    ReadyPair {
        go_file: "internal/contract/agentgraph/graph.go",
        go_type: "Node",
        ts_file: WIRE,
        ts_type: "GraphNode",
        rust_file: "Core/crates/contract/src/agentgraph.rs",
        rust_type: "Node",
        reason: "graph node",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/agentgraph/graph.go",
        go_type: "Edge",
        ts_file: WIRE,
        ts_type: "GraphEdge",
        rust_file: "Core/crates/contract/src/agentgraph.rs",
        rust_type: "Edge",
        reason: "graph edge",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/agentgraph/graph.go",
        go_type: "Delta",
        ts_file: WIRE,
        ts_type: "GraphDelta",
        rust_file: "Core/crates/contract/src/agentgraph.rs",
        rust_type: "Delta",
        reason: "graph delta",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/agentgraph/graph.go",
        go_type: "Graph",
        ts_file: WIRE,
        ts_type: "ExecutionGraph",
        rust_file: "Core/crates/contract/src/agentgraph.rs",
        rust_type: "Graph",
        reason: "snapshot graph, the execution model's authority",
        fields: None,
    },
    // delivery
    ReadyPair {
        go_file: "internal/contract/delivery/delivery.go",
        go_type: "File",
        ts_file: WORKSPACE,
        ts_type: "DeliveredFile",
        rust_file: "Core/crates/contract/src/delivery.rs",
        rust_type: "File",
        reason: "delivered file",
        fields: None,
    },
    // surface spec
    ReadyPair {
        go_file: "internal/contract/surfacespec/spec.go",
        go_type: "Spec",
        ts_file: SURFACE,
        ts_type: "SurfaceSpec",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Spec",
        reason: "surface protocol DTO",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/spec.go",
        go_type: "Node",
        ts_file: WIRE,
        ts_type: "ExtensionViewNode",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Node",
        reason: "spec node reused by the extension view",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/spec.go",
        go_type: "Field",
        ts_file: WIRE,
        ts_type: "SurfaceField",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Field",
        reason: "spec field",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/spec.go",
        go_type: "Diff",
        ts_file: WIRE,
        ts_type: "SurfaceDiff",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Diff",
        reason: "spec diff",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/spec.go",
        go_type: "Option",
        ts_file: WIRE,
        ts_type: "SurfaceOption",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "SpecOption",
        reason: "spec option; Go `Option` collapsed into Rust `SpecOption`",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/image.go",
        go_type: "Image",
        ts_file: SURFACE_RICH,
        ts_type: "SurfaceImage",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Image",
        reason: "spec image",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/rich.go",
        go_type: "Location",
        ts_file: SURFACE_RICH,
        ts_type: "SurfaceLocation",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Location",
        reason: "spec location",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/rich.go",
        go_type: "Fact",
        ts_file: SURFACE_RICH,
        ts_type: "SurfaceFact",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Fact",
        reason: "spec fact",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/rich.go",
        go_type: "Dataset",
        ts_file: SURFACE_RICH,
        ts_type: "SurfaceDataset",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Dataset",
        reason: "spec dataset",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/surfacespec/rich.go",
        go_type: "Series",
        ts_file: SURFACE_RICH,
        ts_type: "SurfaceSeries",
        rust_file: "Core/crates/contract/src/surfacespec.rs",
        rust_type: "Series",
        reason: "spec series",
        fields: None,
    },
    // boundary notice rule
    ReadyPair {
        go_file: "internal/contract/event/notice_payload.go",
        go_type: "DormantPermissionRule",
        ts_file: BOUNDARY,
        ts_type: "DormantPermissionRule",
        rust_file: "Core/crates/contract/src/eventwire/notice_payload.rs",
        rust_type: "DormantPermissionRule",
        reason: "saved rule no tool can match",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/event/notice_payload.go",
        go_type: "ContextComposition",
        ts_file: CONTEXT_COMPOSITION,
        ts_type: "ContextComposition",
        rust_file: "Core/crates/contract/src/eventwire/notice_payload.rs",
        rust_type: "ContextComposition",
        reason: "prompt held classes and their cost",
        fields: None,
    },
    // pricing
    ReadyPair {
        go_file: "internal/contract/pricing/money.go",
        go_type: "Money",
        ts_file: WIRE,
        ts_type: "Money",
        rust_file: "Core/crates/contract/src/pricing/mod.rs",
        rust_type: "Money",
        reason: "money amount",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/pricing/money.go",
        go_type: "Money",
        ts_file: USAGE,
        ts_type: "Money",
        rust_file: "Core/crates/contract/src/pricing/mod.rs",
        rust_type: "Money",
        reason: "same money amount reused by the usage panel",
        fields: None,
    },
    // composition
    ReadyPair {
        go_file: "internal/contract/agentcomposition/composition.go",
        go_type: "Definition",
        ts_file: COMPOSITION,
        ts_type: "AgentComposition",
        rust_file: "Core/crates/contract/src/agentcomposition/mod.rs",
        rust_type: "Definition",
        reason: "whole composition document",
        fields: None,
    },
    // chart spec
    ReadyPair {
        go_file: "internal/contract/chartspec/spec.go",
        go_type: "Spec",
        ts_file: CHART,
        ts_type: "ChartSpec",
        rust_file: "Core/crates/tools/src/builtin/chartspec.rs",
        rust_type: "Spec",
        reason: "render_chart spec",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/chartspec/spec.go",
        go_type: "Data",
        ts_file: CHART,
        ts_type: "ChartData",
        rust_file: "Core/crates/tools/src/builtin/chartspec.rs",
        rust_type: "Data",
        reason: "chart columns and rows",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/chartspec/spec.go",
        go_type: "Column",
        ts_file: CHART,
        ts_type: "ChartColumn",
        rust_file: "Core/crates/tools/src/builtin/chartspec.rs",
        rust_type: "Column",
        reason: "chart column",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/chartspec/spec.go",
        go_type: "Mark",
        ts_file: CHART,
        ts_type: "ChartMark",
        rust_file: "Core/crates/tools/src/builtin/chartspec.rs",
        rust_type: "Mark",
        reason: "chart mark",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/contract/chartspec/spec.go",
        go_type: "Axis",
        ts_file: CHART,
        ts_type: "ChartAxis",
        rust_file: "Core/crates/tools/src/builtin/chartspec.rs",
        rust_type: "Axis",
        reason: "chart axis",
        fields: None,
    },
    // execution snapshot
    ReadyPair {
        go_file: "internal/session/control/execution_graph.go",
        go_type: "ExecutionGraphSnapshot",
        ts_file: WIRE,
        ts_type: "ExecutionGraphSnapshot",
        rust_file: "Core/crates/session/src/execution/mod.rs",
        rust_type: "ExecutionGraphSnapshot",
        reason: "run graph read model",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/execution_graph.go",
        go_type: "ExecutionInterruption",
        ts_file: WIRE,
        ts_type: "ExecutionInterruption",
        rust_file: "Core/crates/session/src/execution/mod.rs",
        rust_type: "ExecutionInterruption",
        reason: "open execution nobody runs",
        fields: None,
    },
    // The bootstrap's own envelope: which conversation and which frame. The
    // snapshot half it crosses into the body has its own rows above, so this
    // pair compares the three names the envelope declaration states.
    ReadyPair {
        go_file: "internal/frontend/serve/executiongraph.go",
        go_type: "executionGraphView",
        ts_file: WIRE,
        ts_type: "ExecutionGraphView",
        rust_file: "Core/crates/serve/src/readmodels.rs",
        rust_type: "ExecutionGraphView",
        reason: "execution-graph bootstrap envelope",
        fields: None,
    },
    // peer directory
    ReadyPair {
        go_file: "internal/session/control/peer_mail_send.go",
        go_type: "PeerView",
        ts_file: BOUNDARY,
        ts_type: "PeerView",
        rust_file: "Core/crates/tools/src/builtin/peer.rs",
        rust_type: "PeerView",
        reason: "reachable peer",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/peer_mail_send.go",
        go_type: "PeerReceipt",
        ts_file: BOUNDARY,
        ts_type: "PeerReceipt",
        rust_file: "Core/crates/tools/src/builtin/peer.rs",
        rust_type: "PeerReceipt",
        reason: "message handed to the receiver's spool",
        fields: None,
    },
    // checkpoint rewind
    ReadyPair {
        go_file: "internal/state/checkpoint/types.go",
        go_type: "RewindResult",
        ts_file: SESSION,
        ts_type: "RewindResult",
        rust_file: "Core/crates/state/src/checkpoint/types.rs",
        rust_type: "RewindResult",
        reason: "rewind outcome",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/checkpoint/types.go",
        go_type: "RewindUndo",
        ts_file: SESSION,
        ts_type: "RewindUndo",
        rust_file: "Core/crates/state/src/checkpoint/types.rs",
        rust_type: "RewindUndo",
        reason: "undo of a rewind",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/checkpoint/types.go",
        go_type: "FileStage",
        ts_file: SESSION,
        ts_type: "RewindFileStage",
        rust_file: "Core/crates/state/src/checkpoint/types.rs",
        rust_type: "FileStage",
        reason: "one staged file in a rewind",
        fields: None,
    },
    // inbox subset mirrors (the page's hand-written copies)
    ReadyPair {
        go_file: "internal/state/sessioninbox/types.go",
        go_type: "InboxItemMeta",
        ts_file: PORT,
        ts_type: "QueueItem",
        rust_file: "Core/crates/state/src/sessioninbox/types.rs",
        rust_type: "InboxItemMeta",
        reason: "waiting line metadata; subset the panel decides from",
        fields: Some(&[
            "id",
            "intent",
            "origin",
            "state",
            "preview",
            "createdAt",
            "blockReason",
            "blockCode",
            "refs",
            "images",
        ]),
    },
    ReadyPair {
        go_file: "internal/state/sessioninbox/types.go",
        go_type: "InboxSnapshot",
        ts_file: PORT,
        ts_type: "Queue",
        rust_file: "Core/crates/state/src/sessioninbox/types.rs",
        rust_type: "InboxSnapshot",
        reason: "queue snapshot; subset the panel decides from",
        fields: Some(&[
            "revision",
            "paused",
            "readonly",
            "recoveredCount",
            "items",
            "capacity",
        ]),
    },
    ReadyPair {
        go_file: "internal/state/sessioninbox/types.go",
        go_type: "Capacity",
        ts_file: PORT,
        ts_type: "QueueCapacity",
        rust_file: "Core/crates/state/src/sessioninbox/types.rs",
        rust_type: "Capacity",
        reason: "queue byte/item budget",
        fields: Some(&["items", "maxItems", "bytes", "maxBytes"]),
    },
    // studio versions wire
    ReadyPair {
        go_file: "internal/platform/update/hub.go",
        go_type: "VersionHub",
        ts_file: VERSION,
        ts_type: "VersionHub",
        rust_file: "Core/crates/serve/src/updater/mod.rs",
        rust_type: "VersionHubBody",
        reason: "the hub answer, every field private on the wire struct",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/platform/update/hub.go",
        go_type: "VersionEntry",
        ts_file: VERSION,
        ts_type: "VersionEntry",
        rust_file: "Core/crates/serve/src/updater/mod.rs",
        rust_type: "VersionEntryBody",
        reason: "one release row",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/platform/update/hub.go",
        go_type: "WithdrawnNote",
        ts_file: VERSION,
        ts_type: "WithdrawnNote",
        rust_file: "Core/crates/serve/src/updater/mod.rs",
        rust_type: "WithdrawnBody",
        reason: "the running release was pulled",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/platform/update/notes.go",
        go_type: "VersionNotes",
        ts_file: VERSION,
        ts_type: "VersionNotes",
        rust_file: "Core/crates/serve/src/updater/mod.rs",
        rust_type: "VersionNotesBody",
        reason: "one release's notes",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/platform/update/progress.go",
        go_type: "Progress",
        ts_file: VERSION,
        ts_type: "UpdateProgress",
        rust_file: "Core/crates/serve/src/updater/mod.rs",
        rust_type: "UpdateProgressBody",
        reason: "one report from an install in flight",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/studio_logs.go",
        go_type: "studioLogs",
        ts_file: VERSION,
        ts_type: "StudioLogs",
        rust_file: "Core/crates/serve/src/studio_logs.rs",
        rust_type: "StudioLogs",
        reason: "where this install keeps its logs",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/studio_logs.go",
        go_type: "studioCrashes",
        ts_file: VERSION,
        ts_type: "StudioCrash",
        rust_file: "Core/crates/serve/src/studio_logs.rs",
        rust_type: "StudioCrash",
        reason: "one crash file the kernel left",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/fail.go",
        go_type: "Reason",
        ts_file: KERNEL_I18N,
        ts_type: "Reason",
        rust_file: "Core/crates/serve/src/refuse.rs",
        rust_type: "Reason",
        reason: "the refusal envelope every frontend says from",
        fields: None,
    },
    // usage reads: GET /usage and GET /usage/upload answer these shapes, and
    // the panel's hand-written mirror is held to the kernel's by name.
    ReadyPair {
        go_file: "internal/state/stats/query.go",
        go_type: "DailyTokens",
        ts_file: USAGE,
        ts_type: "UsageDay",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UsageDay",
        reason: "one day's token and cost tally",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/query.go",
        go_type: "HourlyTokens",
        ts_file: USAGE,
        ts_type: "UsageHour",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UsageHour",
        reason: "one hour bucket of a single-day window",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/query.go",
        go_type: "ModelUsage",
        ts_file: USAGE,
        ts_type: "UsageModel",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UsageModel",
        reason: "one model's slice of the window",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/query.go",
        go_type: "ProviderUsage",
        ts_file: USAGE,
        ts_type: "UsageProvider",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UsageProvider",
        reason: "one provider's slice of the window",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/query.go",
        go_type: "RangeStats",
        ts_file: USAGE,
        ts_type: "UsageReport",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UsageReport",
        reason: "the window's roll-up the panel heads with",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/upload.go",
        go_type: "UploadDay",
        ts_file: USAGE,
        ts_type: "UploadDay",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UploadDay",
        reason: "one day of the meter's own counts",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/upload.go",
        go_type: "UploadProvider",
        ts_file: USAGE,
        ts_type: "UploadProvider",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UploadProvider",
        reason: "one provider's metered request counts",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/stats/upload.go",
        go_type: "UploadStats",
        ts_file: USAGE,
        ts_type: "UploadReport",
        rust_file: "Core/crates/serve/src/usage.rs",
        rust_type: "UploadReport",
        reason: "the upload tallies the panel reads beside usage",
        fields: None,
    },
    // memory panel: GET /memory, /memory/save, /memory/revisions answer these,
    // and the shell's hand-written mirror is held to the kernel's by name.
    ReadyPair {
        go_file: "internal/frontend/serve/memory.go",
        go_type: "memoryEntry",
        ts_file: MEMORY,
        ts_type: "MemoryEntry",
        rust_file: "Core/crates/serve/src/memory.rs",
        rust_type: "MemoryEntry",
        reason: "one saved fact as the memory panel reads it",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/memory.go",
        go_type: "unreadableMemory",
        ts_file: MEMORY,
        ts_type: "UnreadableMemory",
        rust_file: "Core/crates/serve/src/memory.rs",
        rust_type: "UnreadableMemory",
        reason: "one fact file that is present but could not be read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/memory.go",
        go_type: "editable",
        ts_file: MEMORY,
        ts_type: "MemoryEdit",
        rust_file: "Core/crates/serve/src/memory.rs",
        rust_type: "MemoryEdit",
        reason: "what a person may change about a saved fact",
        fields: None,
    },
    // the `[agent]` boundary panes (serve/boundary.rs), one read view each
    ReadyPair {
        go_file: "internal/session/control/plan_approval_settings.go",
        go_type: "PlanApprovalSettings",
        ts_file: BOUNDARY,
        ts_type: "PlanApprovalSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "PlanApprovalView",
        reason: "whether a submitted plan runs without the click",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/default_mode_settings.go",
        go_type: "DefaultModeSettings",
        ts_file: BOUNDARY,
        ts_type: "DefaultModeSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "DefaultModeView",
        reason: "whether a new conversation starts in plan mode",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/subagent_claims.go",
        go_type: "SubagentClaimsSettings",
        ts_file: BOUNDARY,
        ts_type: "SubagentClaimsSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "SubagentClaimsView",
        reason: "how a sub-agent without write_paths holds its claim",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/write_lease_settings.go",
        go_type: "WriteLeaseSettings",
        ts_file: BOUNDARY,
        ts_type: "WriteLeaseSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "WriteLeaseView",
        reason: "the lease word and the wait that bounds it",
        fields: None,
    },
    // the three display panes (serve/boundary.rs), one drawing flag each
    ReadyPair {
        go_file: "internal/session/control/changed_files_settings.go",
        go_type: "ChangedFilesSettings",
        ts_file: BOUNDARY,
        ts_type: "ChangedFilesSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "ChangedFilesView",
        reason: "whether the changed-files pill is drawn above the composer",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/fold_work_settings.go",
        go_type: "FoldWorkSettings",
        ts_file: BOUNDARY,
        ts_type: "FoldWorkSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "FoldWorkView",
        reason: "whether a turn's intermediate work folds under one line",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/turn_narration_settings.go",
        go_type: "TurnNarrationSettings",
        ts_file: BOUNDARY,
        ts_type: "TurnNarrationSettings",
        rust_file: BOUNDARY_RS,
        rust_type: "TurnNarrationView",
        reason: "how much the model says between tool calls",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/adjudications.go",
        go_type: "adjudicationItem",
        ts_file: ADJUDICATION,
        ts_type: "AdjudicationEntry",
        rust_file: "Core/crates/serve/src/readmodels.rs",
        rust_type: "AdjudicationItem",
        reason: "one barrier's host state, read back rather than answered",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/adjudications.go",
        go_type: "adjudicationView",
        ts_file: ADJUDICATION,
        ts_type: "Adjudications",
        rust_file: "Core/crates/serve/src/readmodels.rs",
        rust_type: "AdjudicationView",
        reason: "the full replace behind adjudications_changed",
        fields: None,
    },
    // The catalogue rows `GET /skills` answers with (HOST-069).
    ReadyPair {
        go_file: "internal/frontend/serve/catalog.go",
        go_type: "skillEntry",
        ts_file: SKILL,
        ts_type: "SkillEntry",
        rust_file: "Core/crates/ext/src/adapters.rs",
        rust_type: "SkillEntry",
        reason: "one discoverable skill as the management pane reads it",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/skill_source.go",
        go_type: "skillSource",
        ts_file: SKILL,
        ts_type: "SkillSource",
        rust_file: "Core/crates/ext/src/skill/source.rs",
        rust_type: "SkillSource",
        reason: "where an installed copy came from, beside the row that cites it",
        fields: None,
    },
    // the network pane's read and save (GET|POST /network, hub_settings.go:31-32)
    ReadyPair {
        go_file: "internal/session/control/network.go",
        go_type: "NetworkSettings",
        ts_file: NETWORK,
        ts_type: "NetworkSettings",
        rust_file: "Core/crates/config/src/network.rs",
        rust_type: "NetworkSettings",
        reason: "the proxy projection; the secret is `hasPassword`, never a field",
        fields: None,
    },
    // HOST-080: the updater's plan, as `POST /skills/{name}/update/plan` answers it.
    ReadyPair {
        go_file: "internal/ext/skillupdate/skillupdate.go",
        go_type: "Change",
        ts_file: SKILL,
        ts_type: "SkillUpdateChange",
        rust_file: "Core/crates/ext/src/skillupdate/mod.rs",
        rust_type: "Change",
        reason: "one file an update would touch, with the diff the pane opens",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/skillupdate/skillupdate.go",
        go_type: "Plan",
        ts_file: SKILL,
        ts_type: "SkillUpdatePlan",
        rust_file: "Core/crates/ext/src/skillupdate/mod.rs",
        rust_type: "Plan",
        reason: "the whole plan the update pane shows before it applies",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/surface_history.go",
        go_type: "surfaceReplay",
        ts_file: REPLAY,
        ts_type: "ExtensionSurfaceReplay",
        rust_file: "Core/crates/serve/src/wirelog.rs",
        rust_type: "SurfaceReplay",
        reason: "the surface replay the replay pane re-attaches from the wire-log read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/wirelog.go",
        go_type: "trajectoryView",
        ts_file: WIRE,
        ts_type: "TrajectoryRead",
        rust_file: "Core/crates/serve/src/wirelog.rs",
        rust_type: "TrajectoryView",
        reason: "the trajectory read: frames plus the coverage that travels with them",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/history.go",
        go_type: "ToolOutputPage",
        ts_file: SESSION,
        ts_type: "ToolOutputPage",
        rust_file: "Core/crates/serve/src/history.rs",
        rust_type: "ToolOutputPage",
        reason: "one window onto one tool call's output, as the history carries it",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/history.go",
        go_type: "historyToolCall",
        ts_file: SESSION,
        ts_type: "HistoryToolCall",
        rust_file: "Core/crates/serve/src/history.rs",
        rust_type: "HistoryToolCall",
        reason: "one call inside a history message",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/history_page.go",
        go_type: "historyPageResponse",
        ts_file: SESSION,
        ts_type: "HistoryPage",
        rust_file: "Core/crates/serve/src/history.rs",
        rust_type: "HistoryPageResponse",
        reason: "one page of the session history listing",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/history_page.go",
        go_type: "historyPageToolContext",
        ts_file: SESSION,
        ts_type: "HistoryToolContext",
        rust_file: "Core/crates/serve/src/history.rs",
        rust_type: "HistoryPageToolContext",
        reason: "the tool context a history page carries",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/device_registry.go",
        go_type: "DeviceView",
        ts_file: SHARE,
        ts_type: "PairedDevice",
        rust_file: "Core/crates/serve/src/device.rs",
        rust_type: "DeviceView",
        reason: "one paired device in the share pane's roster",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/device_gate.go",
        go_type: "DeviceSelf",
        ts_file: SHARE,
        ts_type: "DeviceSelf",
        rust_file: "Core/crates/serve/src/device.rs",
        rust_type: "DeviceSelf",
        reason: "the host's own device record on the pairing read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/context_window.go",
        go_type: "contextView",
        ts_file: SHELL,
        ts_type: "ContextBreakdown",
        rust_file: "Core/crates/session/src/context_view.rs",
        rust_type: "ContextView",
        reason: "the context-window fill the shell chrome reads",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/runtime/agent/context_breakdown.go",
        go_type: "ContextHolder",
        ts_file: SHELL,
        ts_type: "ContextHolder",
        rust_file: "Core/crates/session/src/context_view.rs",
        rust_type: "ContextHolder",
        reason: "one message a context class is made of",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/hub_tree.go",
        go_type: "legacySkipView",
        ts_file: HUB,
        ts_type: "LegacySkip",
        rust_file: "Core/crates/serve/src/session_import.rs",
        rust_type: "LegacySkipView",
        reason: "one 1.x session the import could not read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/hub_tree.go",
        go_type: "legacyImportView",
        ts_file: HUB,
        ts_type: "LegacyImport",
        rust_file: "Core/crates/serve/src/session_import.rs",
        rust_type: "LegacyImportView",
        reason: "the import summary the hub pane shows",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/providers.go",
        go_type: "protocolView",
        ts_file: PROVIDER,
        ts_type: "Protocol",
        rust_file: "Core/crates/serve/src/providers/protocols.rs",
        rust_type: "ProtocolView",
        reason: "one wire format a provider source may be saved as",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/theme/theme.go",
        go_type: "Background",
        ts_file: LOOK,
        ts_type: "ThemeBackground",
        rust_file: "Core/crates/ext/src/theme/mod.rs",
        rust_type: "Background",
        reason: "the theme pack's background block",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/theme/theme.go",
        go_type: "SurfaceOpacities",
        ts_file: LOOK,
        ts_type: "ThemeSurfaceOpacities",
        rust_file: "Core/crates/ext/src/theme/mod.rs",
        rust_type: "SurfaceOpacities",
        reason: "the theme pack's surface opacity map",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/theme/theme.go",
        go_type: "SurfaceOpacity",
        ts_file: LOOK,
        ts_type: "ThemeSurfaceOpacity",
        rust_file: "Core/crates/ext/src/theme/mod.rs",
        rust_type: "SurfaceOpacity",
        reason: "one surface's opacity in the theme pack",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/theme/theme.go",
        go_type: "Sky",
        ts_file: LOOK,
        ts_type: "ThemeSky",
        rust_file: "Core/crates/ext/src/theme/mod.rs",
        rust_type: "Sky",
        reason: "the theme pack's sky block",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/theme/theme.go",
        go_type: "Recipes",
        ts_file: LOOK,
        ts_type: "ThemeRecipes",
        rust_file: "Core/crates/ext/src/theme/mod.rs",
        rust_type: "Recipes",
        reason: "the theme pack's recipe list",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/appearance.go",
        go_type: "appearanceView",
        ts_file: LOOK,
        ts_type: "Appearance",
        rust_file: "Core/crates/serve/src/appearance.rs",
        rust_type: "Appearance",
        reason: "the appearance read the studio shell renders",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/appearance.go",
        go_type: "wallpaperView",
        ts_file: LOOK,
        ts_type: "Wallpaper",
        rust_file: "Core/crates/serve/src/appearance.rs",
        rust_type: "Wallpaper",
        reason: "the wallpaper block of the appearance read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/state/agentpreset/catalog.go",
        go_type: "Catalog",
        ts_file: COMPOSITION,
        ts_type: "AgentPresetCatalog",
        rust_file: "Core/crates/state/src/agentpreset/catalog.rs",
        rust_type: "Catalog",
        reason: "the body GET /agent-presets answers",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/hooks.go",
        go_type: "hookEntry",
        ts_file: HOOK,
        ts_type: "HookEntry",
        rust_file: "Core/crates/serve/src/hook_routes.rs",
        rust_type: "HookEntry",
        reason: "one installed hook in the hook pane",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/hooks.go",
        go_type: "hookSource",
        ts_file: HOOK,
        ts_type: "HookSource",
        rust_file: "Core/crates/serve/src/hook_routes.rs",
        rust_type: "HookSource",
        reason: "one hook source the hook pane lists",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/hooks.go",
        go_type: "hookEventInfo",
        ts_file: HOOK,
        ts_type: "HookEventInfo",
        rust_file: "Core/crates/serve/src/hook_routes.rs",
        rust_type: "HookEventInfo",
        reason: "one hook event on the hook pane's list",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/hook/edit.go",
        go_type: "DryRunResult",
        ts_file: HOOK,
        ts_type: "HookDryRun",
        rust_file: "Core/crates/serve/src/hook_routes.rs",
        rust_type: "HookDryRun",
        reason: "the dry-run result the hook pane shows",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/appearance.go",
        go_type: "wallpaperLayerView",
        ts_file: LOOK,
        ts_type: "WallpaperLayer",
        rust_file: "Core/crates/serve/src/appearance.rs",
        rust_type: "WallpaperLayer",
        reason: "one wallpaper layer in the appearance read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/catalog.go",
        go_type: "draftServer",
        ts_file: MCP,
        ts_type: "McpDraftServer",
        rust_file: "Core/crates/serve/src/mcp_routes.rs",
        rust_type: "DraftServer",
        reason: "the MCP add-draft the settings sheet fills in",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/provider_model_limits.go",
        go_type: "modelLimitsView",
        ts_file: PROVIDER,
        ts_type: "ModelLimit",
        rust_file: "Core/crates/serve/src/providers/listing.rs",
        rust_type: "ModelLimitsView",
        reason: "the limits block of a model row",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/balance.go",
        go_type: "walletLine",
        ts_file: SESSION,
        ts_type: "WalletLine",
        rust_file: "Core/crates/serve/src/balance.rs",
        rust_type: "WalletLine",
        reason: "one currency's line on the balance read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/balance.go",
        go_type: "walletBody",
        ts_file: SESSION,
        ts_type: "WalletReading",
        rust_file: "Core/crates/serve/src/balance.rs",
        rust_type: "WalletBody",
        reason: "the balance body the wallet pane renders",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/appearance.go",
        go_type: "zoomRangeView",
        ts_file: LOOK,
        ts_type: "ZoomRange",
        rust_file: "Core/crates/serve/src/appearance.rs",
        rust_type: "Range",
        reason: "the width slider's bounds in the appearance read",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/appearance.go",
        go_type: "wallpaperAudioView",
        ts_file: LOOK,
        ts_type: "WallpaperAudioTrack",
        rust_file: "Core/crates/serve/src/appearance.rs",
        rust_type: "AudioTrack",
        reason: "one ambient track in the wallpaper block",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/catalog.go",
        go_type: "mcpHeld",
        ts_file: MCP,
        ts_type: "McpHeld",
        rust_file: "Core/crates/serve/src/mcp_routes.rs",
        rust_type: "HeldView",
        reason: "one withheld tool on the MCP catalog's held list",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/catalog.go",
        go_type: "draftRisk",
        ts_file: MCP,
        ts_type: "McpRisk",
        rust_file: "Core/crates/serve/src/mcp_routes.rs",
        rust_type: "RiskView",
        reason: "one risk the add-draft confirmation names",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/ext/plugin/install.go",
        go_type: "MCPInstallResult",
        ts_file: MCP,
        ts_type: "McpInstallResult",
        rust_file: "Core/crates/serve/src/mcp_routes.rs",
        rust_type: "InstallView",
        reason: "what the install did with a drafted server",
        fields: None,
    },
    // The same price body is mirrored twice: `provider.ts:ModelRate` reads the
    // provenance pair too, while `model.ts:ModelPrice` carries only the four
    // names the model row quotes from.
    ReadyPair {
        go_file: "internal/frontend/serve/modelcaps.go",
        go_type: "modelPrice",
        ts_file: MODEL,
        ts_type: "ModelPrice",
        rust_file: "Core/crates/serve/src/providers/listing.rs",
        rust_type: "ModelPriceView",
        reason: "model price; subset the model row quotes from",
        fields: Some(&["input", "output", "cacheHit", "currency"]),
    },
    ReadyPair {
        go_file: "internal/frontend/serve/provider_presets.go",
        go_type: "providerPresetView",
        ts_file: PROVIDER,
        ts_type: "ProviderPreset",
        rust_file: "Core/crates/serve/src/providers/presets.rs",
        rust_type: "PresetView",
        reason: "one curated source on the presets list",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/provider_check.go",
        go_type: "providerCheck",
        ts_file: PROVIDER,
        ts_type: "ProviderCheck",
        rust_file: "Core/crates/serve/src/providers/check.rs",
        rust_type: "CheckView",
        reason: "what re-probing a saved source found",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/providers.go",
        go_type: "providerRemovalView",
        ts_file: PROVIDER,
        ts_type: "ProviderRemoval",
        rust_file: "Core/crates/serve/src/providers/edit.rs",
        rust_type: "RemovalView",
        reason: "what a removal moved or cleared",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/provider_edit.go",
        go_type: "providerEditBody",
        ts_file: PROVIDER,
        ts_type: "ProviderEdit",
        rust_file: "Core/crates/serve/src/providers/edit.rs",
        rust_type: "EditBody",
        reason: "the whole edit the connection panel sends",
        fields: None,
    },
    // The idle-archiving pane's read (HOST-084): `GET`/`POST /auto-archive`.
    ReadyPair {
        go_file: "internal/session/control/auto_archive.go",
        go_type: "AutoArchiveSettings",
        ts_file: BOUNDARY,
        ts_type: "AutoArchiveSettings",
        rust_file: "Core/crates/serve/src/auto_archive.rs",
        rust_type: "AutoArchiveSettings",
        reason: "the pane's four keys, all of which the shell reads and sends",
        fields: None,
    },
    // The workspace-roots view (W4): the GET /workspace/roots read and the
    // edit answers over serve/src/workspace_roots.rs, whose view carries
    // every name boundary.ts declares (primary, extra, pending omitted while
    // nothing is rebuilt).
    ReadyPair {
        go_file: "internal/frontend/serve/workspace_roots.go",
        go_type: "workspaceRootsView",
        ts_file: BOUNDARY,
        ts_type: "WorkspaceRoots",
        rust_file: "Core/crates/serve/src/workspace_roots.rs",
        rust_type: "WorkspaceRootsView",
        reason: "the workspace-roots read and edit answers",
        fields: None,
    },
    // The six machine-config settings panes (HOST-085). The kernel views are
    // the pane modules' `*View` structs in settings_panes.rs; the shell mirror
    // is boundary.ts, which already declared every field.
    ReadyPair {
        go_file: "internal/session/control/persona_settings.go",
        go_type: "PersonaSettings",
        ts_file: BOUNDARY,
        ts_type: "PersonaSettings",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "PersonaView",
        reason: "the persona pane's five keys, presets included",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/runtime/persona/presets.go",
        go_type: "Preset",
        ts_file: BOUNDARY,
        ts_type: "PersonaPreset",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "PersonaPresetView",
        reason: "the preset cards the persona page fills the editor from",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/ask_timeout.go",
        go_type: "AskTimeoutSettings",
        ts_file: BOUNDARY,
        ts_type: "AskTimeoutSettings",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "AskTimeoutView",
        reason: "the ask-timeout pane's six keys, `invalid` sent only when set",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/session_ref_settings.go",
        go_type: "SessionRefSettings",
        ts_file: BOUNDARY,
        ts_type: "SessionRefSettings",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "SessionRefView",
        reason: "the session-reference pane's five keys",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/progress_watch_settings.go",
        go_type: "ProgressWatchSettings",
        ts_file: BOUNDARY,
        ts_type: "ProgressWatchSettings",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "ProgressWatchView",
        reason: "the progress-watch pane's six keys, defaults resolved",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/feedback_level_notice.go",
        go_type: "FeedbackLevelNoticeSettings",
        ts_file: BOUNDARY,
        ts_type: "FeedbackLevelNotices",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "FeedbackNoticesView",
        reason: "the feedback-notices toggle's two keys",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/changed_settings.go",
        go_type: "ChangedSettings",
        ts_file: BOUNDARY,
        ts_type: "ChangedSettings",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "ChangedSettingsView",
        reason: "the changed-from-defaults list's two keys",
        fields: None,
    },
    // The tool-boundary panes (HOST-086). Go's read is the registry catalogue
    // beside the user file's removals; this build answers the removals alone
    // and leaves requiredBy/byProject unset, so the optionals ride the sends
    // rather than a narrower declaration.
    ReadyPair {
        go_file: "internal/session/control/tool_settings.go",
        go_type: "ToolSettings",
        ts_file: BOUNDARY,
        ts_type: "ToolSettings",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "ToolSettingsView",
        reason: "the tools pane's list and the file it reads",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/tool_settings.go",
        go_type: "ToolSetting",
        ts_file: BOUNDARY,
        ts_type: "ToolSetting",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "ToolSettingView",
        reason: "one removal row, the requirement fields sent only when set",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/config_problem.go",
        go_type: "ConfigProblem",
        ts_file: BOUNDARY,
        ts_type: "ConfigProblem",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "ConfigProblemView",
        reason: "the file the loader refused, mirrored field for field",
        fields: None,
    },
    // Go's repair handler sends a map literal (config_file.go:36-38), so the
    // go side is named after the handler, not a struct the tree declares.
    ReadyPair {
        go_file: "internal/frontend/serve/config_file.go",
        go_type: "repairConfigFile",
        ts_file: BOUNDARY,
        ts_type: "ConfigRepair",
        rust_file: "Core/crates/serve/src/settings_panes.rs",
        rust_type: "ConfigRepairView",
        reason: "the backup the repair kept and the problem that is left",
        fields: None,
    },
    // The window/desktop config panes (HOST-088). The kernel views are the
    // `*View` structs in window_panes.rs; the shell mirrors in port.ts and
    // boundary.ts already declared every field the views answer.
    ReadyPair {
        go_file: "internal/frontend/serve/tray.go",
        go_type: "TrayPrefs",
        ts_file: PORT,
        ts_type: "TrayPrefs",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "TrayPrefsView",
        reason: "the tray pane's three keys, `live` the launch's own answer",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/notifications.go",
        go_type: "NotifyPrefs",
        ts_file: PORT,
        ts_type: "NotifyPrefs",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "NotifyPrefsView",
        reason: "the notification pane's seven switches and the phone half",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/notifications.go",
        go_type: "PhoneNotifyPrefs",
        ts_file: PORT,
        ts_type: "PhoneNotifyPrefs",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "PhoneNotifyPrefsView",
        reason: "the phone half's four keys",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/observability_settings.go",
        go_type: "ObservabilitySettings",
        ts_file: BOUNDARY,
        ts_type: "ObservabilitySettings",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "ObservabilitySettingsView",
        reason: "the trace-export pane's eight keys, `headerEnvSet` computed",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/mods.go",
        go_type: "ModsSettings",
        ts_file: BOUNDARY,
        ts_type: "ModsSettings",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "ModsSettingsView",
        reason: "the mods pane's five keys, `available` false until a runner exists",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/session/control/web_access_settings.go",
        go_type: "WebAccessSettings",
        ts_file: BOUNDARY,
        ts_type: "WebAccessSettings",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "WebAccessView",
        reason: "the web-access pane's eleven keys, the catalogues computed",
        fields: None,
    },
    // The two POST bodies are `Partial<Pick<...>>` aliases on the shell side,
    // which the parser cannot read through, so each pair names the parent
    // interface with the patchable subset declared; the view answers every
    // parent name and the route's body struct decodes the subset.
    ReadyPair {
        go_file: "internal/session/control/observability_settings.go",
        go_type: "ObservabilityPatch",
        ts_file: BOUNDARY,
        ts_type: "ObservabilitySettings",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "ObservabilitySettingsView",
        reason: "the POST body: the parent's five patchable names",
        fields: Some(&[
            "enabled",
            "endpoint",
            "headerName",
            "headerEnv",
            "serviceName",
        ]),
    },
    ReadyPair {
        go_file: "internal/session/control/web_access_settings.go",
        go_type: "WebAccessPatch",
        ts_file: BOUNDARY,
        ts_type: "WebAccessSettings",
        rust_file: "Core/crates/serve/src/window_panes.rs",
        rust_type: "WebAccessView",
        reason: "the POST body: the parent's six patchable names",
        fields: Some(&[
            "search_backends",
            "searxng_url",
            "search_paid_allowed",
            "fetch_backends",
            "fetch_paid_allowed",
            "video_url_passthrough",
        ]),
    },
    // The cross-project move's answer (HOST-092): Go writes the two names as
    // an anonymous map in `moveSessionTo`; the shell's interface and the
    // serve struct carry exactly them.
    ReadyPair {
        go_file: "internal/frontend/serve/session_moveto.go",
        go_type: "moveSessionTo",
        ts_file: HUB,
        ts_type: "MoveToResult",
        rust_file: "Core/crates/serve/src/session_flags.rs",
        rust_type: "MoveToResult",
        reason: "the move's arrived path and whether the original went with it",
        fields: None,
    },
    // The naming route's answer (HOST-093): Go writes it as an anonymous struct
    // in `autoNameSession`; the shell's interface and the serve struct carry the
    // one name. The route stores nothing, so this is the whole contract.
    ReadyPair {
        go_file: "internal/frontend/serve/hub_title.go",
        go_type: "autoNameSession",
        ts_file: HUB,
        ts_type: "AutoNameResult",
        rust_file: "Core/crates/serve/src/session_flags.rs",
        rust_type: "AutoNameResult",
        reason: "the title the model gave the conversation",
        fields: None,
    },
    // The workspace file surface (HOST-094): the read/save round trip, the ref the
    // preview pane sends, the descriptor it reads back, and the explorer listing.
    ReadyPair {
        go_file: "internal/frontend/serve/workspace_files.go",
        go_type: "workspaceFile",
        ts_file: WORKSPACE,
        ts_type: "WorkspaceFile",
        rust_file: "Core/crates/serve/src/workspace_files.rs",
        rust_type: "WorkspaceFile",
        reason: "the file read/save round trip (GET/PUT /workspace/file)",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/base/workspacefile/file.go",
        go_type: "Ref",
        ts_file: WORKSPACE,
        ts_type: "FileRef",
        rust_file: "Core/crates/serve/src/workspace_files.rs",
        rust_type: "FileRef",
        reason: "one workspace file: a slash path and an optional granted root",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/base/workspacefile/file.go",
        go_type: "Info",
        ts_file: WORKSPACE,
        ts_type: "PreviewInfo",
        rust_file: "Core/crates/serve/src/workspace_files.rs",
        rust_type: "PreviewInfo",
        reason: "the preview descriptor behind GET /workspace/preview/info",
        fields: None,
    },
    ReadyPair {
        go_file: "internal/frontend/serve/workspace_listing.go",
        go_type: "workspaceListing",
        ts_file: WORKSPACE,
        ts_type: "WorkspaceFiles",
        rust_file: "Core/crates/serve/src/workspace_listing.rs",
        rust_type: "WorkspaceListing",
        reason: "the explorer's two sorted lists (GET /workspace/files)",
        fields: None,
    },
];

pub(crate) fn ready_count() -> usize {
    READY.len()
}

pub(crate) fn pending_count() -> usize {
    PENDING.len()
}

pub(crate) fn retired_lines() -> Vec<String> {
    RETIRED
        .iter()
        .map(|r| {
            format!(
                "  {}:{} ↔ {}:{} — {}",
                r.go_file, r.go_type, r.other_file, r.other_type, r.reason
            )
        })
        .collect()
}

/// One recorded exclusion per pending pair, for the strict report.
pub(crate) fn pending_lines() -> Vec<String> {
    PENDING
        .iter()
        .map(|p| {
            format!(
                "  {}:{} → {}:{} (Rust wire counterpart not ported yet)",
                p.go_file, p.go_type, p.ts_file, p.ts_type
            )
        })
        .collect()
}

/// A Go-internal read mirror that retires with the Go tree: neither side has a
/// desktop TS mirror, and no Rust counterpart is expected.
pub(crate) struct RetiredRow {
    pub go_file: &'static str,
    pub go_type: &'static str,
    pub other_file: &'static str,
    pub other_type: &'static str,
    pub reason: &'static str,
}

/// Go-internal readers the Rust gate has no kernel↔desktop pair for.
pub(crate) const RETIRED: &[RetiredRow] = &[RetiredRow {
    go_file: "cmd/e2ebench/main.go",
    go_type: "runMetrics",
    other_file: "internal/frontend/cli/run_metrics.go",
    other_type: "RunMetrics",
    reason: "Go-internal benchmark reader; retires with the Go tree, no Rust/TS mirror",
}];

/// Go-origin pairs whose Rust wire type has not been ported yet. Each stays
/// declared so the gate can say so explicitly; flip the row to [`READY`] when
/// the Rust struct lands.
pub(crate) const PENDING: &[PendingRow] = &[
    PendingRow {
        go_file: "internal/frontend/serve/side.go",
        go_type: "SideProgress",
        ts_file: SIDE,
        ts_type: "SideProgress",
    },
    PendingRow {
        go_file: "internal/platform/worktree/source.go",
        go_type: "Source",
        ts_file: WORKSPACE,
        ts_type: "WorktreeSource",
    },
    PendingRow {
        go_file: "internal/frontend/serve/workspace_source.go",
        go_type: "worktreeSourcesView",
        ts_file: WORKSPACE,
        ts_type: "WorktreeSources",
    },
    PendingRow {
        go_file: "internal/frontend/serve/workspace_source.go",
        go_type: "worktreeSelection",
        ts_file: WORKSPACE,
        ts_type: "WorktreeSelection",
    },
    PendingRow {
        go_file: "internal/session/control/workspace_preparation.go",
        go_type: "WorkspacePreparationStatus",
        ts_file: WORKSPACE,
        ts_type: "WorktreePreparation",
    },
    PendingRow {
        go_file: "internal/contract/surfacespec/action_message.go",
        go_type: "Action",
        ts_file: SURFACE_PORT,
        ts_type: "SurfaceAction",
    },
    PendingRow {
        go_file: "internal/session/control/surface_actions.go",
        go_type: "SurfaceActionRequest",
        ts_file: SURFACE_PORT,
        ts_type: "SurfaceActionRequest",
    },
    PendingRow {
        go_file: "internal/session/control/surface_actions.go",
        go_type: "SurfaceActionRecord",
        ts_file: SURFACE_PORT,
        ts_type: "SurfaceActionRecord",
    },
    PendingRow {
        go_file: "internal/contract/event/event.go",
        go_type: "AskAnswer",
        ts_file: WIRE,
        ts_type: "AskAnswer",
    },
    PendingRow {
        go_file: "internal/frontend/serve/branch.go",
        go_type: "workspaceBranchesView",
        ts_file: WORKSPACE,
        ts_type: "WorkspaceBranches",
    },
    PendingRow {
        go_file: "internal/platform/gitstatus/branches.go",
        go_type: "Branch",
        ts_file: WORKSPACE,
        ts_type: "WorkspaceBranch",
    },
    PendingRow {
        go_file: "internal/frontend/serve/changes.go",
        go_type: "workspaceGitView",
        ts_file: WORKSPACE,
        ts_type: "WorkspaceGit",
    },
    PendingRow {
        go_file: "internal/frontend/serve/changes.go",
        go_type: "gitHistoryView",
        ts_file: WORKSPACE,
        ts_type: "GitHistory",
    },
    PendingRow {
        go_file: "internal/platform/gitstatus/history.go",
        go_type: "Commit",
        ts_file: WORKSPACE,
        ts_type: "GitCommit",
    },
    PendingRow {
        go_file: "internal/session/control/goal_runtime_view.go",
        go_type: "GoalRuntimeView",
        ts_file: SESSION,
        ts_type: "GoalRuntime",
    },
    PendingRow {
        go_file: "internal/frontend/serve/todos.go",
        go_type: "todoItem",
        ts_file: SESSION,
        ts_type: "HostTodo",
    },
    PendingRow {
        go_file: "internal/frontend/serve/session_usage.go",
        go_type: "SessionUsage",
        ts_file: SESSION,
        ts_type: "SessionUsage",
    },
    PendingRow {
        go_file: "internal/frontend/serve/jobs.go",
        go_type: "JobOutput",
        ts_file: SESSION,
        ts_type: "JobOutput",
    },
    PendingRow {
        go_file: "internal/tools/jobs/jobs_view.go",
        go_type: "View",
        ts_file: SESSION,
        ts_type: "JobEntry",
    },
    PendingRow {
        go_file: "internal/frontend/serve/subagents.go",
        go_type: "subagentRunView",
        ts_file: SUBAGENT,
        ts_type: "SubagentRun",
    },
    PendingRow {
        go_file: "internal/frontend/serve/processes.go",
        go_type: "processView",
        ts_file: PROCESS,
        ts_type: "ProcessEntry",
    },
    PendingRow {
        go_file: "internal/frontend/serve/subagents.go",
        go_type: "subagentTranscriptView",
        ts_file: SUBAGENT,
        ts_type: "SubagentTranscript",
    },
    PendingRow {
        go_file: "internal/frontend/serve/session_usage.go",
        go_type: "SourceUsage",
        ts_file: SESSION,
        ts_type: "SourceUsage",
    },
    PendingRow {
        go_file: "internal/frontend/serve/session_usage.go",
        go_type: "ColdStartUsage",
        ts_file: SESSION,
        ts_type: "ColdStartUsage",
    },
    PendingRow {
        go_file: "internal/platform/browser/session.go",
        go_type: "TabInfo",
        ts_file: SESSION,
        ts_type: "BrowserTab",
    },
    PendingRow {
        go_file: "internal/frontend/serve/history.go",
        go_type: "historyMessage",
        ts_file: SESSION,
        ts_type: "HistoryMessage",
    },
    PendingRow {
        go_file: "internal/frontend/serve/device_share.go",
        go_type: "ShareStatus",
        ts_file: SHARE,
        ts_type: "ShareStatus",
    },
    PendingRow {
        go_file: "internal/frontend/serve/device_share.go",
        go_type: "ShareAddress",
        ts_file: SHARE,
        ts_type: "ShareAddress",
    },
    PendingRow {
        go_file: "internal/frontend/serve/device_share.go",
        go_type: "ShareOffer",
        ts_file: SHARE,
        ts_type: "ShareOffer",
    },
    PendingRow {
        go_file: "internal/session/control/boundary.go",
        go_type: "PermissionLists",
        ts_file: BOUNDARY,
        ts_type: "PermissionLists",
    },
    PendingRow {
        go_file: "internal/session/control/boundary.go",
        go_type: "PermissionRules",
        ts_file: BOUNDARY,
        ts_type: "PermissionRules",
    },
    PendingRow {
        go_file: "internal/session/control/boundary.go",
        go_type: "SandboxSettings",
        ts_file: BOUNDARY,
        ts_type: "SandboxSettings",
    },
    PendingRow {
        go_file: "internal/session/control/browser_settings.go",
        go_type: "BrowserToolsSettings",
        ts_file: BOUNDARY,
        ts_type: "BrowserToolsSettings",
    },
    PendingRow {
        go_file: "internal/session/control/present_files_settings.go",
        go_type: "PresentFilesSettings",
        ts_file: BOUNDARY,
        ts_type: "PresentFilesSettings",
    },
    // The approval-mode save answers 204 with no body (Go settings.go:147),
    // so the pair has no interface to mirror: the request shape is `{mode}`
    // and the shell's `ApprovalMode` is a string union, which resolves as no
    // fields. Declared pending until the desktop declares a request body.
    PendingRow {
        go_file: "internal/frontend/serve/settings.go",
        go_type: "toolApprovalMode",
        ts_file: SESSION,
        ts_type: "ApprovalMode",
    },
    PendingRow {
        go_file: "internal/session/control/peer_settings.go",
        go_type: "PeersSettings",
        ts_file: BOUNDARY,
        ts_type: "PeersSettings",
    },
    PendingRow {
        go_file: "internal/session/control/peer_settings.go",
        go_type: "PeerReleased",
        ts_file: BOUNDARY,
        ts_type: "PeerProject",
    },
    PendingRow {
        go_file: "internal/session/control/mods.go",
        go_type: "ModStatus",
        ts_file: BOUNDARY,
        ts_type: "ModStatus",
    },
    PendingRow {
        go_file: "internal/session/control/mods.go",
        go_type: "ModRuntime",
        ts_file: BOUNDARY,
        ts_type: "ModRuntime",
    },
    PendingRow {
        go_file: "internal/ext/modpreview/types.go",
        go_type: "Preview",
        ts_file: PLUGIN,
        ts_type: "ModPreview",
    },
    PendingRow {
        go_file: "internal/ext/modpreview/types.go",
        go_type: "Event",
        ts_file: PLUGIN,
        ts_type: "ModPreviewEvent",
    },
    PendingRow {
        go_file: "internal/ext/modpreview/types.go",
        go_type: "Call",
        ts_file: PLUGIN,
        ts_type: "ModPreviewCall",
    },
    PendingRow {
        go_file: "internal/ext/modpreview/types.go",
        go_type: "Import",
        ts_file: PLUGIN,
        ts_type: "ModPreviewImport",
    },
    PendingRow {
        go_file: "internal/ext/modpreview/types.go",
        go_type: "Finding",
        ts_file: PLUGIN,
        ts_type: "ModPreviewFinding",
    },
    PendingRow {
        go_file: "internal/frontend/serve/catalog.go",
        go_type: "mcpEntry",
        ts_file: MCP,
        ts_type: "McpEntry",
    },
    PendingRow {
        go_file: "internal/session/control/compaction_settings.go",
        go_type: "CompactionSettings",
        ts_file: MODEL,
        ts_type: "CompactionSettings",
    },
    PendingRow {
        go_file: "internal/session/control/model_modes.go",
        go_type: "ModelModeView",
        ts_file: MODEL,
        ts_type: "ModelMode",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleDraft",
        ts_file: SCHEDULE,
        ts_type: "ScheduleDraft",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleView",
        ts_file: SCHEDULE,
        ts_type: "ScheduleView",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleRunView",
        ts_file: SCHEDULE,
        ts_type: "ScheduleRunView",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "SchedulePolicyView",
        ts_file: SCHEDULE,
        ts_type: "SchedulePolicyView",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleBoard",
        ts_file: SCHEDULE,
        ts_type: "ScheduleBoard",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleFolder",
        ts_file: SCHEDULE,
        ts_type: "ScheduleFolder",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleCurrent",
        ts_file: SCHEDULE,
        ts_type: "ScheduleCurrent",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "SchedulePreview",
        ts_file: SCHEDULE,
        ts_type: "SchedulePreview",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "SchedulePendingView",
        ts_file: SCHEDULE,
        ts_type: "SchedulePendingView",
    },
    PendingRow {
        go_file: "internal/session/control/schedules.go",
        go_type: "ScheduleResultView",
        ts_file: SCHEDULE,
        ts_type: "ScheduleResultView",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_remote.go",
        go_type: "RemoteHostView",
        ts_file: REMOTE,
        ts_type: "RemoteHost",
    },
    PendingRow {
        go_file: "internal/frontend/serve/remote_browse.go",
        go_type: "RemoteListing",
        ts_file: REMOTE,
        ts_type: "RemoteListing",
    },
    PendingRow {
        go_file: "internal/frontend/serve/remote_browse.go",
        go_type: "RemoteFolder",
        ts_file: REMOTE,
        ts_type: "RemoteFolder",
    },
    PendingRow {
        go_file: "internal/frontend/serve/remote_book.go",
        go_type: "WSLDistros",
        ts_file: REMOTE,
        ts_type: "WSLDistros",
    },
    PendingRow {
        go_file: "internal/frontend/serve/remote_book.go",
        go_type: "WSLDistro",
        ts_file: REMOTE,
        ts_type: "WSLDistro",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_mux.go",
        go_type: "muxOpened",
        ts_file: MUX,
        ts_type: "MuxOpened",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_mux.go",
        go_type: "muxAttachRequest",
        ts_file: MUX,
        ts_type: "MuxAttachRequest",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_mux.go",
        go_type: "muxEnvelopeView",
        ts_file: MUX,
        ts_type: "MuxEnvelope",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_tree_types.go",
        go_type: "treeSession",
        ts_file: HUB,
        ts_type: "TreeSession",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_tree_types.go",
        go_type: "treeWorkspace",
        ts_file: HUB,
        ts_type: "TreeWorkspace",
    },
    PendingRow {
        go_file: "internal/session/control/decisions.go",
        go_type: "Decision",
        ts_file: SESSION,
        ts_type: "Decision",
    },
    PendingRow {
        go_file: "internal/session/control/decisions.go",
        go_type: "DecisionQuestion",
        ts_file: SESSION,
        ts_type: "DecisionQuestion",
    },
    PendingRow {
        go_file: "internal/session/control/decisions.go",
        go_type: "DecisionOption",
        ts_file: SESSION,
        ts_type: "DecisionOption",
    },
    PendingRow {
        go_file: "internal/frontend/serve/providers.go",
        go_type: "providerView",
        ts_file: PROVIDER,
        ts_type: "ProviderEntry",
    },
    PendingRow {
        go_file: "internal/model/providerhealth/check.go",
        go_type: "Reading",
        ts_file: PROVIDER,
        ts_type: "ProviderHealth",
    },
    PendingRow {
        go_file: "internal/session/control/provider_health.go",
        go_type: "ProviderHealthSettings",
        ts_file: PROVIDER,
        ts_type: "ProviderHealthSettings",
    },
    PendingRow {
        go_file: "internal/frontend/serve/provider_check.go",
        go_type: "providerModelCheck",
        ts_file: PROVIDER,
        ts_type: "ProviderModelCheck",
    },
    PendingRow {
        go_file: "internal/frontend/serve/settings.go",
        go_type: "modelEntry",
        ts_file: MODEL,
        ts_type: "ModelEntry",
    },
    PendingRow {
        go_file: "internal/frontend/serve/roles.go",
        go_type: "rolesResponse",
        ts_file: MODEL,
        ts_type: "RoleAssignments",
    },
    PendingRow {
        go_file: "internal/frontend/serve/roles.go",
        go_type: "roleOverride",
        ts_file: MODEL,
        ts_type: "RoleOverride",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Env",
        ts_file: FEEDBACK,
        ts_type: "FeedbackEnvInfo",
    },
    PendingRow {
        go_file: "internal/platform/feedback/env_memory.go",
        go_type: "ProcessMemory",
        ts_file: FEEDBACK,
        ts_type: "FeedbackProcessMemory",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Limits",
        ts_file: FEEDBACK,
        ts_type: "FeedbackLimits",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Receipt",
        ts_file: FEEDBACK,
        ts_type: "FeedbackReceipt",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Item",
        ts_file: FEEDBACK,
        ts_type: "FeedbackItem",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Reply",
        ts_file: FEEDBACK,
        ts_type: "FeedbackReply",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "ReplyReceipt",
        ts_file: FEEDBACK,
        ts_type: "FeedbackReplyReceipt",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Mine",
        ts_file: FEEDBACK,
        ts_type: "FeedbackMine",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Profile",
        ts_file: FEEDBACK,
        ts_type: "FeedbackProfile",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "Promotion",
        ts_file: FEEDBACK,
        ts_type: "FeedbackPromotion",
    },
    PendingRow {
        go_file: "internal/platform/feedback/types.go",
        go_type: "EffectiveLimits",
        ts_file: FEEDBACK,
        ts_type: "FeedbackEffectiveLimits",
    },
    PendingRow {
        go_file: "internal/frontend/serve/feedback.go",
        go_type: "feedbackEnvView",
        ts_file: FEEDBACK,
        ts_type: "FeedbackEnv",
    },
    PendingRow {
        go_file: "internal/frontend/serve/feedback.go",
        go_type: "feedbackSubmitBody",
        ts_file: FEEDBACK,
        ts_type: "FeedbackRequest",
    },
    PendingRow {
        go_file: "internal/frontend/serve/feedback.go",
        go_type: "feedbackImageBody",
        ts_file: FEEDBACK,
        ts_type: "FeedbackImage",
    },
    PendingRow {
        go_file: "internal/session/control/commit.go",
        go_type: "CommitProposal",
        ts_file: WORKSPACE,
        ts_type: "CommitProposal",
    },
    PendingRow {
        go_file: "internal/session/control/commit.go",
        go_type: "CommitRequest",
        ts_file: WORKSPACE,
        ts_type: "CommitRequest",
    },
    PendingRow {
        go_file: "internal/session/control/commit.go",
        go_type: "CommitResult",
        ts_file: WORKSPACE,
        ts_type: "CommitResult",
    },
    PendingRow {
        go_file: "internal/session/control/commit.go",
        go_type: "StageRequest",
        ts_file: WORKSPACE,
        ts_type: "StageRequest",
    },
    PendingRow {
        go_file: "internal/platform/gitcommit/gitcommit.go",
        go_type: "File",
        ts_file: WORKSPACE,
        ts_type: "CommitFile",
    },
    PendingRow {
        go_file: "internal/session/control/discard.go",
        go_type: "DiscardRequest",
        ts_file: WORKSPACE,
        ts_type: "DiscardRequest",
    },
    PendingRow {
        go_file: "internal/session/control/git_push.go",
        go_type: "PushRequest",
        ts_file: WORKSPACE,
        ts_type: "PushRequest",
    },
    PendingRow {
        go_file: "internal/platform/gitpush/plan.go",
        go_type: "Plan",
        ts_file: WORKSPACE,
        ts_type: "PushPlan",
    },
    PendingRow {
        go_file: "internal/platform/gitpush/push.go",
        go_type: "Result",
        ts_file: WORKSPACE,
        ts_type: "PushResult",
    },
    PendingRow {
        go_file: "internal/frontend/serve/changes.go",
        go_type: "gitRepoRow",
        ts_file: WORKSPACE,
        ts_type: "GitRepoRow",
    },
    PendingRow {
        go_file: "internal/platform/terminal/terminal.go",
        go_type: "Info",
        ts_file: TERMINAL,
        ts_type: "TerminalInfo",
    },
    PendingRow {
        go_file: "internal/platform/terminal/shells.go",
        go_type: "Shell",
        ts_file: TERMINAL,
        ts_type: "ShellChoice",
    },
    PendingRow {
        go_file: "internal/frontend/serve/terminals.go",
        go_type: "terminalFrame",
        ts_file: TERMINAL,
        ts_type: "TerminalFrame",
    },
    PendingRow {
        go_file: "internal/frontend/serve/changes.go",
        go_type: "gitReposView",
        ts_file: WORKSPACE,
        ts_type: "GitRepos",
    },
    PendingRow {
        go_file: "internal/platform/gitstatus/commitdetail.go",
        go_type: "CommitFile",
        ts_file: WORKSPACE,
        ts_type: "GitCommitFile",
    },
    PendingRow {
        go_file: "internal/frontend/serve/git_commit_detail.go",
        go_type: "commitFilesView",
        ts_file: WORKSPACE,
        ts_type: "GitCommitFiles",
    },
    PendingRow {
        go_file: "internal/frontend/serve/themes.go",
        go_type: "themeView",
        ts_file: LOOK,
        ts_type: "ThemePack",
    },
    PendingRow {
        go_file: "internal/ext/theme/install.go",
        go_type: "Installed",
        ts_file: LOOK,
        ts_type: "ThemeImport",
    },
    PendingRow {
        go_file: "internal/frontend/serve/drop.go",
        go_type: "droppedRef",
        ts_file: ATTACHMENT,
        ts_type: "DroppedRef",
    },
    // tail: backup
    PendingRow {
        go_file: "internal/ext/configbackup/snapshot.go",
        go_type: "CategoryInfo",
        ts_file: BACKUP,
        ts_type: "BackupCategoryInfo",
    },
    PendingRow {
        go_file: "internal/ext/configbackup/snapshot.go",
        go_type: "Omission",
        ts_file: BACKUP,
        ts_type: "BackupOmission",
    },
    PendingRow {
        go_file: "internal/ext/configbackup/paths.go",
        go_type: "PathRef",
        ts_file: BACKUP,
        ts_type: "BackupPathRef",
    },
    PendingRow {
        go_file: "internal/ext/configbackup/plan.go",
        go_type: "PlanItem",
        ts_file: BACKUP,
        ts_type: "BackupPlanItem",
    },
    PendingRow {
        go_file: "internal/ext/configbackup/plan.go",
        go_type: "Plan",
        ts_file: BACKUP,
        ts_type: "BackupPlan",
    },
    PendingRow {
        go_file: "internal/ext/configbackup/apply.go",
        go_type: "PluginRef",
        ts_file: BACKUP,
        ts_type: "BackupPluginRef",
    },
    // tail: boundary
    PendingRow {
        go_file: "internal/session/control/peer_mail.go",
        go_type: "PeerHeld",
        ts_file: BOUNDARY,
        ts_type: "PeerHeld",
    },
    PendingRow {
        go_file: "internal/session/control/peer_threads.go",
        go_type: "PeerThread",
        ts_file: BOUNDARY,
        ts_type: "PeerThread",
    },
    PendingRow {
        go_file: "internal/tools/websearch/searxng_probe.go",
        go_type: "SearxngProbe",
        ts_file: BOUNDARY,
        ts_type: "SearxngProbe",
    },
    // tail: composition
    // tail: hook
    // tail: hub
    PendingRow {
        go_file: "internal/frontend/serve/hub_contract.go",
        go_type: "RuntimeView",
        ts_file: HUB,
        ts_type: "RuntimeView",
    },
    PendingRow {
        go_file: "internal/platform/openwith/openwith.go",
        go_type: "Status",
        ts_file: HUB,
        ts_type: "OpenWithTarget",
    },
    PendingRow {
        go_file: "internal/frontend/serve/history_search.go",
        go_type: "historySearchHit",
        ts_file: HUB,
        ts_type: "HistoryHit",
    },
    // tail: look
    // tail: market
    PendingRow {
        go_file: "internal/frontend/serve/market.go",
        go_type: "marketInstalled",
        ts_file: MARKET,
        ts_type: "MarketInstalled",
    },
    PendingRow {
        go_file: "internal/ext/market/client.go",
        go_type: "Version",
        ts_file: MARKET,
        ts_type: "MarketVersion",
    },
    PendingRow {
        go_file: "internal/ext/market/cache.go",
        go_type: "CacheNote",
        ts_file: MARKET,
        ts_type: "MarketCache",
    },
    PendingRow {
        go_file: "internal/frontend/serve/market.go",
        go_type: "marketDetailView",
        ts_file: MARKET,
        ts_type: "MarketDetail",
    },
    PendingRow {
        go_file: "internal/ext/market/install.go",
        go_type: "Request",
        ts_file: MARKET,
        ts_type: "MarketRequest",
    },
    // tail: mcp
    PendingRow {
        go_file: "internal/frontend/serve/catalog.go",
        go_type: "mcpTool",
        ts_file: MCP,
        ts_type: "McpTool",
    },
    PendingRow {
        go_file: "internal/session/control/capability_scope.go",
        go_type: "CapabilityScope",
        ts_file: MCP,
        ts_type: "CapabilityScope",
    },
    // tail: model
    PendingRow {
        go_file: "internal/session/control/slash.go",
        go_type: "SlashItem",
        ts_file: MODEL,
        ts_type: "CompletionItem",
    },
    PendingRow {
        go_file: "internal/session/control/slash.go",
        go_type: "SlashArg",
        ts_file: MODEL,
        ts_type: "CompletionArg",
    },
    PendingRow {
        go_file: "internal/session/control/complete.go",
        go_type: "Completion",
        ts_file: MODEL,
        ts_type: "Completion",
    },
    // tail: network — `NetworkSettings` moved to READY with the GET|POST /network
    // mount; the probe pair stays pending because POST /network/diagnose is not
    // mounted, so nothing on this side sends those bytes.
    PendingRow {
        go_file: "internal/base/netclient/diagnose.go",
        go_type: "Probe",
        ts_file: NETWORK,
        ts_type: "NetworkProbe",
    },
    // tail: plugin
    PendingRow {
        go_file: "internal/frontend/serve/plugins.go",
        go_type: "pluginItem",
        ts_file: PLUGIN,
        ts_type: "PluginItem",
    },
    PendingRow {
        go_file: "internal/frontend/serve/plugins.go",
        go_type: "pluginHook",
        ts_file: PLUGIN,
        ts_type: "PluginHook",
    },
    PendingRow {
        go_file: "internal/frontend/serve/plugins.go",
        go_type: "pluginServer",
        ts_file: PLUGIN,
        ts_type: "PluginServer",
    },
    PendingRow {
        go_file: "internal/frontend/serve/plugins.go",
        go_type: "pluginRuntime",
        ts_file: PLUGIN,
        ts_type: "PluginRuntime",
    },
    PendingRow {
        go_file: "internal/ext/pluginpkg/pluginpkg.go",
        go_type: "CompatibilityIssue",
        ts_file: PLUGIN,
        ts_type: "PluginSkipped",
    },
    PendingRow {
        go_file: "internal/frontend/serve/plugins.go",
        go_type: "pluginView",
        ts_file: PLUGIN,
        ts_type: "PluginPackage",
    },
    // tail: port
    PendingRow {
        go_file: "internal/session/control/input.go",
        go_type: "InvocationRequest",
        ts_file: PORT,
        ts_type: "InvocationRequest",
    },
    // tail: provider
    PendingRow {
        go_file: "internal/frontend/serve/provider_check.go",
        go_type: "providerModelCheckRequest",
        ts_file: PROVIDER,
        ts_type: "ProviderModelCheckRequest",
    },
    PendingRow {
        go_file: "internal/frontend/serve/provider_model_prices.go",
        go_type: "modelPriceView",
        ts_file: PROVIDER,
        ts_type: "ModelRate",
    },
    PendingRow {
        go_file: "internal/frontend/serve/provider_model_effort.go",
        go_type: "modelEffortView",
        ts_file: PROVIDER,
        ts_type: "ModelEffort",
    },
    PendingRow {
        go_file: "internal/frontend/serve/provider_setup.go",
        go_type: "providerSetupState",
        ts_file: PROVIDER,
        ts_type: "ProviderSetup",
    },
    // tail: remote
    PendingRow {
        go_file: "internal/frontend/serve/hub_remote.go",
        go_type: "RemoteProbeRoute",
        ts_file: REMOTE,
        ts_type: "RemoteRoute",
    },
    PendingRow {
        go_file: "internal/frontend/serve/hub_remote.go",
        go_type: "RemoteProbe",
        ts_file: REMOTE,
        ts_type: "RemoteProbe",
    },
    // tail: session
    PendingRow {
        go_file: "internal/session/control/approval_orchestration.go",
        go_type: "PostureReport",
        ts_file: SESSION,
        ts_type: "ApprovalDefault",
    },
    // tail: shell
    PendingRow {
        go_file: "internal/session/control/shell.go",
        go_type: "ShellOption",
        ts_file: SHELL,
        ts_type: "ShellOption",
    },
    PendingRow {
        go_file: "internal/session/control/shell.go",
        go_type: "ShellSettings",
        ts_file: SHELL,
        ts_type: "ShellSettings",
    },
    // tail: skill
    // `skillEntry` and `skillSource` moved to READY with the `GET /skills` mount:
    // the removal writer (EXT-051) and the install-source sidecar (EXT-052) supply
    // the three names that used to fail a whole-body comparison. The enclosing
    // `SkillCatalog` declares no pair, so its `implicit` and `scope` halves stay
    // HOST-069's ledger record rather than a wire comparison. `Change` and `Plan`
    // moved with the updater's own mount (HOST-080), which sends both bodies and
    // the shell reads every name.
    // tail: storage
    PendingRow {
        go_file: "internal/frontend/serve/storage.go",
        go_type: "storageRoot",
        ts_file: STORAGE,
        ts_type: "StorageRoot",
    },
    PendingRow {
        go_file: "internal/frontend/serve/storage.go",
        go_type: "storageMove",
        ts_file: STORAGE,
        ts_type: "StorageMove",
    },
    PendingRow {
        go_file: "internal/frontend/serve/storage.go",
        go_type: "storageRefusal",
        ts_file: STORAGE,
        ts_type: "StorageRefusal",
    },
    PendingRow {
        go_file: "internal/frontend/serve/storage.go",
        go_type: "storagePlan",
        ts_file: STORAGE,
        ts_type: "StoragePlan",
    },
    // tail: workspace
    PendingRow {
        go_file: "internal/platform/gitstatus/gitstatus.go",
        go_type: "Change",
        ts_file: WORKSPACE,
        ts_type: "WorkspaceChange",
    },
];

#[cfg(test)]
mod tests {
    use super::{PENDING, READY, RETIRED};

    type Keys = (&'static str, &'static str, &'static str, &'static str);

    /// A promoted row left in `PENDING` keeps being reported as an unenforced
    /// exclusion, and an unported row sharing a declared key reads as covered
    /// without the gate ever opening it.
    #[test]
    fn no_pair_is_declared_in_more_than_one_array() {
        let mut declared: Vec<(Keys, &'static str)> = Vec::new();
        for pair in READY {
            declared.push((
                (pair.go_file, pair.go_type, pair.ts_file, pair.ts_type),
                "READY",
            ));
        }
        for row in PENDING {
            declared.push((
                (row.go_file, row.go_type, row.ts_file, row.ts_type),
                "PENDING",
            ));
        }
        let mut clashes: Vec<String> = Vec::new();
        for index in 1..declared.len() {
            for earlier in 0..index {
                if declared[index].0 == declared[earlier].0 {
                    let (go_file, go_type, ts_file, ts_type) = declared[index].0;
                    clashes.push(format!(
                        "{ts_file}:{ts_type} ↔ {go_file}:{go_type} in both {} and {}",
                        declared[earlier].1, declared[index].1
                    ));
                }
            }
        }
        assert!(
            clashes.is_empty(),
            "duplicated wire rows:\n{}",
            clashes.join("\n")
        );
    }

    /// A retired row is the claim that no mirror of either half exists to compare,
    /// so the same identity cannot also sit in an enforced or excluded array.
    #[test]
    fn retired_rows_are_not_also_declared_as_pairs() {
        let declared = READY
            .iter()
            .map(|p| ((p.go_file, p.go_type, p.ts_file, p.ts_type), "READY"))
            .chain(
                PENDING
                    .iter()
                    .map(|r| ((r.go_file, r.go_type, r.ts_file, r.ts_type), "PENDING")),
            );
        for row in RETIRED {
            for (key, array) in declared.clone() {
                let (go_file, go_type, ts_file, ts_type) = key;
                assert!(
                    (row.go_file, row.go_type) != (go_file, go_type)
                        && (row.other_file, row.other_type) != (ts_file, ts_type),
                    "{}:{} is retired yet declared in {array} as {ts_file}:{ts_type}",
                    row.go_file,
                    row.go_type
                );
            }
        }
    }
}
