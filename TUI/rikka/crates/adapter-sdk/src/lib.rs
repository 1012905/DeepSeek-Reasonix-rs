//! Rust SDK for adapter authors. Non-Rust adapters use the JSON schema from
//! `tui-protocol` instead.

pub use tui_model::*;
pub use tui_protocol::*;

/// Minimal adapter surface. The process still owns the stdio transport.
pub trait Adapter {
    fn initialize(&mut self, params: InitializeParams) -> Result<InitializeResult, ProtocolError>;

    fn handle(&mut self, command: AdapterCommand) -> Vec<AdapterEvent>;
}
