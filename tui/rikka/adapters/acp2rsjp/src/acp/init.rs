//! 初始化与能力协商

use std::time::Duration;

use agent_client_protocol_schema::ProtocolVersion;
use agent_client_protocol_schema::v1::{
    ClientCapabilities, ClientSessionCapabilities, ElicitationCapabilities,
    ElicitationFormCapabilities, Implementation, InitializeRequest, InitializeResponse,
    NoticeCapabilities,
};

use super::{Connection, Error, decode, encode};

pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(8);

/// 只声明桥真正实现的：elicitation 表单与会话通知；fs 与 terminal 不声明
pub fn default_capabilities() -> ClientCapabilities {
    ClientCapabilities::new()
        .elicitation(ElicitationCapabilities::new().form(ElicitationFormCapabilities::new()))
        .session(ClientSessionCapabilities::new().notices(NoticeCapabilities::new()))
}

pub fn initialize(
    conn: &Connection,
    name: &str,
    version: &str,
) -> Result<InitializeResponse, Error> {
    initialize_raw(conn, name, version).map(|(response, _)| response)
}

/// 同时返回原始应答：unstable 能力字段（如 `sessionCapabilities.title`）只能按原始 JSON 探测
pub fn initialize_raw(
    conn: &Connection,
    name: &str,
    version: &str,
) -> Result<(InitializeResponse, serde_json::Value), Error> {
    let request = InitializeRequest::new(ProtocolVersion::V1)
        .client_capabilities(default_capabilities())
        .client_info(Implementation::new(name, version));
    let value = conn.call("initialize", encode(&request)?, HANDSHAKE_TIMEOUT)?;
    let response: InitializeResponse = decode(value.clone())?;
    if response.protocol_version != ProtocolVersion::V1 {
        return Err(Error::Protocol(format!(
            "agent negotiated protocol {}, only version 1 is supported",
            response.protocol_version
        )));
    }
    Ok((response, value))
}
