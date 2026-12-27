//! Composition root wiring configuration, providers, tools, sessions, and
//! frontends into the runnable binaries.
//!
//! Parity target: `reference/.../internal/assembly` — the composition the
//! Studio kernel host drives: `host` builds what it binds and serves, `grants`
//! and `schedule` are its two helper modes. The Rust workspace keeps the same
//! position in the dependency graph (AGENTS.md 4.2): frontends and sessions
//! below, binaries above (ADR-0001).

#![forbid(unsafe_code)]

pub mod boot;
pub mod emit;
pub mod ext_providers;
pub mod ext_reload;
pub mod ext_runtime;
pub mod ext_surface;
pub mod grants;
pub mod host;
pub mod host_acp;
pub mod host_disk;
pub mod host_notify;
pub mod host_schedule;
pub mod host_telemetry;
pub mod host_tray;
pub mod jobs;
pub mod legacy_rescue;
pub mod market;
pub mod mcp_dial;
pub mod mcp_host;
pub mod mcp_live;
pub mod mcp_runtime;
pub mod peers;
pub mod permissions;
pub mod remote_dial;
pub mod roots_vet;
pub mod schedule;
pub mod schedule_tick;
pub mod subagents;
pub mod workspace_mcp;

pub use reasonix_platform::handle::{HandleKind, stdin_kind as platform_stdin_kind};
