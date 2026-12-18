//! MCP 注入面：进程级集合、状态投影与会话级集合

use std::collections::BTreeSet;

use serde_json::Value;
use tui_model::{McpServerSpec, McpTransport, caps};
use tui_protocol::{
    McpApplyParams, McpApplyResult, McpListParams, McpListResult, ResponseError, error_code,
};

use super::{Control, Server, decode_params, reply, to_value};

impl Server {
    pub(super) fn mcp_list(&self, params: Value) -> Result<Control, ResponseError> {
        let _: McpListParams = decode_params(params)?;
        self.require_cap(caps::MCP_LIST, None)?;
        let servers = self.state.lock().unwrap().mcp_states();
        Ok(reply(to_value(&McpListResult { servers }), Vec::new()))
    }

    /// 整份对齐：不在 `servers` 里的即从进程级集合撤掉。会话级集合不归这里管，
    /// 它在 `session.create` 那一刻就定下了
    pub(super) fn mcp_apply(&self, params: Value) -> Result<Control, ResponseError> {
        let params: McpApplyParams = decode_params(params)?;
        self.require_cap(caps::MCP_LIST, None)?;
        self.require_cap(caps::MCP_MANAGE, None)?;
        check_servers(&params.servers)?;
        let mut state = self.state.lock().unwrap();
        state.mcp = params.servers;
        let servers = state.mcp_states();
        Ok(reply(to_value(&McpApplyResult { servers }), Vec::new()))
    }
}

/// 清单本身的形状检查：id 必填且不重名。端点缺字段不算错——那一条会在投影里
/// 落成 `failed`，不该拖垮整份对齐
pub(super) fn check_servers(servers: &[McpServerSpec]) -> Result<(), ResponseError> {
    let mut seen = BTreeSet::new();
    for server in servers {
        let id = server.id.trim();
        if id.is_empty() {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                "mcp server id is required",
            ));
        }
        if !seen.insert(id) {
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("mcp server `{id}` is declared twice"),
            ));
        }
        if matches!(server.transport, McpTransport::Sse) {
            // mock 不接 sse：让客户端早点知道，别等连不上才发现
            return Err(ResponseError::new(
                error_code::INVALID_PARAMS,
                format!("mcp server `{id}` uses an unsupported transport"),
            ));
        }
    }
    Ok(())
}
