//! # reasonix-acp
//!
//! Agent Client Protocol server-side protocol surface. This crate is a pure
//! synchronous library: frame codecs work on byte slices, JSON-RPC types are
//! plain serde structs, and dispatch routes through injectable handler traits.
//! No stdio runtime, no async executor, no subprocess spawning lives here.
//!
//! Modules follow the wire domain:
//!
//! * [`frame`] — NDJSON framing, 32 MiB per-line byte budget.
//! * [`errors`] — typed JSON-RPC error codes and the cancelled rewrite.
//! * [`jsonrpc`] — envelope classification and outbound frame builders.
//! * [`caps`] — `initialize` capabilities, `authenticate`, client capability parsing.
//! * [`wire`] — inbound session DTOs and MCP spec dual-shape decoding.
//! * [`fs_api`] — asymmetric filesystem proxy degradation.
//! * [`terminal`] — terminal lifecycle request shapes and exit classification.
//! * [`update`] — `session/update` variants.
//! * [`permission`] — permission round-trip, option kinds, posture ceiling.
//! * [`elicitation`] — `elicitation/create` URL/form params and reply shape.
//! * [`lifecycle`] — session state machine, lease code table, control-axis rules.
//! * [`extensions`] — vendor method registry, notification opt-in, inbox refusal map.
//! * [`dispatch`] — handler registry and event → update mapping table.
//! * [`cancel`] — in-flight request cancellation set and rewrite condition.
//!
//! Real session storage, lease acquisition, controller subprocesses, and the
//! agent event stream are runtime concerns outside this protocol crate; the
//! pure decision tables they consume are implemented here.

#![forbid(unsafe_code)]

pub mod agent_composition;
pub mod available_commands;
pub mod cancel;
pub mod caps;
pub mod client_io;
pub mod dirs_vet;
pub mod dispatch;
pub mod elicitation;
pub mod errors;
pub mod extensions;
pub mod frame;
pub mod fs_api;
pub mod gating;
pub mod goal;
pub mod inbox;
pub mod jsonrpc;
pub mod lifecycle;
pub mod mcp_control;
pub mod mcp_handlers;
pub mod message_ids;
pub mod methods;
pub mod permission;
pub mod serve;
pub mod session_cancel;
pub mod session_close;
pub mod session_config_option;
pub mod session_delete;
pub mod session_id;
pub mod session_info;
pub mod session_list;
pub mod session_mode;
pub mod session_new;
pub mod session_open;
pub mod session_prompt;
pub mod session_rebuild;
pub mod session_registry;
pub mod session_state;
pub mod session_steer;
pub mod sidecar;
pub mod status;
pub mod status_telemetry;
pub mod terminal;
pub mod terminal_runner;
pub mod tool_admission;
pub mod transport;
pub mod tool_approval;
pub mod update;
pub mod update_sink;
pub mod usage;
pub mod usage_quote;
pub mod vendor_router;
pub mod wire;

// wave36-acp-b: ACP-038/040/041/043/045 modules, appended without touching the
// existing module list above.
pub mod authority;
pub mod drift;
pub mod mcp_spec;
pub mod reload_extensions;
pub mod replay;
pub mod warnings;
