//! 反向请求的应答面：权限、elicitation、未知方法

use std::collections::BTreeMap;

use agent_client_protocol_schema::v1::{
    CreateElicitationResponse, ElicitationAcceptAction, ElicitationAction, ElicitationContentValue,
    PermissionOptionId, RequestId, RequestPermissionOutcome, RequestPermissionResponse,
    SelectedPermissionOutcome,
};

use super::{Connection, Error, encode};

pub const METHOD_NOT_FOUND: i64 = -32601;

pub fn permission_selected(conn: &Connection, id: &RequestId, option: &str) -> Result<(), Error> {
    let outcome =
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(option.to_owned()));
    let response = RequestPermissionResponse::new(outcome);
    conn.respond(id, encode(&response)?)
}

pub fn permission_cancelled(conn: &Connection, id: &RequestId) -> Result<(), Error> {
    let response = RequestPermissionResponse::new(RequestPermissionOutcome::Cancelled);
    conn.respond(id, encode(&response)?)
}

pub fn elicitation_accept(
    conn: &Connection,
    id: &RequestId,
    content: BTreeMap<String, ElicitationContentValue>,
) -> Result<(), Error> {
    let action = ElicitationAcceptAction::new().content(content);
    let response = CreateElicitationResponse::new(ElicitationAction::Accept(action));
    conn.respond(id, encode(&response)?)
}

pub fn elicitation_decline(conn: &Connection, id: &RequestId) -> Result<(), Error> {
    let response = CreateElicitationResponse::new(ElicitationAction::Decline);
    conn.respond(id, encode(&response)?)
}

pub fn elicitation_cancel(conn: &Connection, id: &RequestId) -> Result<(), Error> {
    let response = CreateElicitationResponse::new(ElicitationAction::Cancel);
    conn.respond(id, encode(&response)?)
}

pub fn method_not_found(conn: &Connection, id: &RequestId, method: &str) -> Result<(), Error> {
    conn.respond_error(id, METHOD_NOT_FOUND, &format!("method not found: {method}"))
}

/// 权限选项的会话侧标识；与 ACP 的 `PermissionOptionId` 同值
pub fn option_id(option: &str) -> PermissionOptionId {
    PermissionOptionId::new(option)
}
