//! 会话与回合方法

use std::path::{Path, PathBuf};
use std::time::Duration;

use agent_client_protocol_schema::v1::{
    CancelNotification, CloseSessionRequest, ContentBlock, DeleteSessionRequest,
    ListSessionsRequest, ListSessionsResponse, LoadSessionRequest, McpServer, NewSessionRequest,
    NewSessionResponse, PromptRequest, PromptResponse, ResumeSessionRequest, ResumeSessionResponse,
    SessionId, SetSessionConfigOptionRequest, SetSessionModeRequest,
};
use serde_json::Value;

use super::{Connection, Error, decode, encode};

pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);

/// 回合可能跑几分钟，由调用方给超时
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub fn new_session(
    conn: &Connection,
    cwd: &Path,
    mcp_servers: Vec<McpServer>,
) -> Result<NewSessionResponse, Error> {
    new_session_with_timeout(conn, cwd, mcp_servers, CALL_TIMEOUT)
}

/// 建会话可能连 MCP，前端只给 10s 命令预算；桥内用更短的上限
pub fn new_session_with_timeout(
    conn: &Connection,
    cwd: &Path,
    mcp_servers: Vec<McpServer>,
    timeout: Duration,
) -> Result<NewSessionResponse, Error> {
    let request = NewSessionRequest::new(cwd).mcp_servers(mcp_servers);
    let value = conn.call("session/new", encode(&request)?, timeout)?;
    decode(value)
}

/// 恢复会话并等它把历史推完；返回响应与入站标记，标记用于确认回放已处理
pub fn load_session(
    conn: &Connection,
    session: &SessionId,
    cwd: &Path,
    mcp_servers: Vec<McpServer>,
    timeout: Duration,
) -> Result<(Value, u64), Error> {
    let request = LoadSessionRequest::new(session.clone(), cwd).mcp_servers(mcp_servers);
    conn.call_marked("session/load", encode(&request)?, timeout)
}

pub fn list_sessions(
    conn: &Connection,
    cwd: Option<&Path>,
    cursor: Option<&str>,
) -> Result<ListSessionsResponse, Error> {
    list_sessions_with_timeout(conn, cwd, cursor, CALL_TIMEOUT)
}

/// 翻页由调用方按总预算分摊超时，避免每页各给一份 `CALL_TIMEOUT`
pub fn list_sessions_with_timeout(
    conn: &Connection,
    cwd: Option<&Path>,
    cursor: Option<&str>,
    timeout: Duration,
) -> Result<ListSessionsResponse, Error> {
    let mut request = ListSessionsRequest::new();
    if let Some(cwd) = cwd {
        request = request.cwd(PathBuf::from(cwd));
    }
    if let Some(cursor) = cursor {
        request = request.cursor(cursor.to_owned());
    }
    let value = conn.call("session/list", encode(&request)?, timeout)?;
    decode(value)
}

pub fn delete_session(conn: &Connection, session: &SessionId) -> Result<(), Error> {
    let request = DeleteSessionRequest::new(session.clone());
    conn.call("session/delete", encode(&request)?, CALL_TIMEOUT)?;
    Ok(())
}

pub fn close_session(conn: &Connection, session: &SessionId) -> Result<(), Error> {
    let request = CloseSessionRequest::new(session.clone());
    conn.call("session/close", encode(&request)?, CALL_TIMEOUT)?;
    Ok(())
}

pub fn resume_session(
    conn: &Connection,
    session: &SessionId,
    cwd: &Path,
    mcp_servers: Vec<McpServer>,
    timeout: Duration,
) -> Result<ResumeSessionResponse, Error> {
    let request = ResumeSessionRequest::new(session.clone(), cwd).mcp_servers(mcp_servers);
    let value = conn.call("session/resume", encode(&request)?, timeout)?;
    decode(value)
}

pub fn set_mode(
    conn: &Connection,
    session: &SessionId,
    mode: &str,
    timeout: Duration,
) -> Result<(), Error> {
    let request = SetSessionModeRequest::new(session.clone(), mode.to_owned());
    conn.call("session/set_mode", encode(&request)?, timeout)?;
    Ok(())
}

pub fn set_config_option(
    conn: &Connection,
    session: &SessionId,
    config: &str,
    value: &str,
    timeout: Duration,
) -> Result<(), Error> {
    let request = SetSessionConfigOptionRequest::new(session.clone(), config.to_owned(), value);
    conn.call("session/set_config_option", encode(&request)?, timeout)?;
    Ok(())
}

pub fn prompt(
    conn: &Connection,
    session: &SessionId,
    blocks: Vec<ContentBlock>,
    timeout: Duration,
) -> Result<PromptResponse, Error> {
    prompt_marked(conn, session, blocks, timeout).map(|(response, _)| response)
}

/// 同 [`prompt`]，并返回响应标记，供桥等待该响应之前的会话更新
pub fn prompt_marked(
    conn: &Connection,
    session: &SessionId,
    blocks: Vec<ContentBlock>,
    timeout: Duration,
) -> Result<(PromptResponse, u64), Error> {
    let request = PromptRequest::new(session.clone(), blocks);
    let (value, token) = conn.call_marked("session/prompt", encode(&request)?, timeout)?;
    Ok((decode(value)?, token))
}

pub fn cancel(conn: &Connection, session: &SessionId) -> Result<(), Error> {
    let notification = CancelNotification::new(session.clone());
    conn.notify("session/cancel", encode(&notification)?)
}

/// ACP 认证由 agent 自己完成（可能拉起浏览器）；超时由调用方给
pub fn authenticate(conn: &Connection, method: &str, timeout: Duration) -> Result<(), Error> {
    conn.call(
        "authenticate",
        serde_json::json!({ "methodId": method }),
        timeout,
    )?;
    Ok(())
}

pub fn logout(conn: &Connection, timeout: Duration) -> Result<(), Error> {
    conn.call("logout", serde_json::json!({}), timeout)?;
    Ok(())
}

/// `session/set_title` 仍在 unstable；直接发原始参数，避免开启 schema 的 unstable feature
pub fn set_title(
    conn: &Connection,
    session: &SessionId,
    title: &str,
    timeout: Duration,
) -> Result<String, Error> {
    let value = conn.call(
        "session/set_title",
        serde_json::json!({ "sessionId": session, "title": title }),
        timeout,
    )?;
    let stored = value
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(title);
    Ok(stored.to_owned())
}

/// 文本提示的便捷构造
pub fn text_prompt(text: &str) -> ContentBlock {
    ContentBlock::Text(agent_client_protocol_schema::v1::TextContent::new(text))
}
