//! The extension system.
//!
//! Parity target: `reference/.../internal/ext` — MCP clients (stdio and
//! HTTP), plugins, skills, hooks, and themes, plus the extension protocol v2
//! surface: manifest, handshake, stream, UI, drain, and receipt
//! (AGENTS.md 5.1).
//! Contents land slice by slice (see `docs/parity/LEDGER.md`).
//!
//! EXT-001..005 carry the Extension Protocol v2 wire boundary: NDJSON
//! framing, the initialize handshake, content refs, interception, and
//! streaming providers (docs/contracts/ext.md §1-5).

#![forbid(unsafe_code)]

extern crate alloc;

pub mod adapters;
pub mod builder;
pub mod capability;
pub mod catalog;
pub mod component_status;
pub mod content;
pub mod contributor;
pub mod dependency;
pub mod dispatch;
pub mod dto_fields;
pub mod effectscope;
pub mod embedder;
pub mod enums;
pub mod error;
pub mod file_compensate;
pub mod framing;
pub mod host_stream;
pub mod intercept;
pub mod lifecycle;
pub mod lifecycle_registry;
pub mod limits;
pub mod market;
pub mod mcp;
pub mod mcpproxy;
pub mod message_dedup;
pub mod metrics;
pub mod modpreview;
pub mod protocolgen;
pub mod provider;
pub mod providerconv;
pub mod providerext;
pub mod proxy;
pub mod rawjson;
pub mod receipt_store;
pub mod recovery_policy;
pub mod redact;
pub mod registry;
pub mod replace;
pub mod rpcwire;
pub mod runtime;
pub mod runtime_owner;
pub mod runtimeplan;
pub mod runtimeset;
pub mod scope_resources;
pub mod session;
pub mod sessionstate;
pub mod sidecar;
pub mod skill;
pub mod skilllock;
pub mod skillupdate;
pub mod snapshot;
pub mod source;
pub mod stability;
pub mod stale;
pub mod theme;
pub mod tools;
pub mod ui;
pub mod uihub;
