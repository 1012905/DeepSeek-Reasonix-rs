//! agent-tui 适配器线协议
//!
//! 独立镜像，不依赖主仓库 crate；类型形状以 `crates/protocol` 与 `crates/model` 为准

pub mod methods;
pub mod model;
pub mod rpc;

pub use methods::*;
pub use model::*;
pub use rpc::{
    ClientInfo, Frame, Limits, ProtocolError, ProtocolVersion, decode_line, error_code, error_line,
    notification_line, response_line,
};
