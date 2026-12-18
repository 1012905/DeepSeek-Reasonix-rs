//! MCP 服务器与技能注入：清单条目、agent 侧投影与写入口
//!
//! 清单意图归前端，适配器只负责把它落到自己的通道上。`McpState` 是 agent 侧
//! 的投影，拿不到的字段省略而不是伪造；技能的管理字段同理，报得出才填

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// MCP 传输方式。`sse` 只有部分后端认，按声明过滤比事后报错便宜
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
    Http,
    Sse,
}

/// 清单里的一条，也是注入时传下去的形状
///
/// `stdio` 看 `command`/`args`/`env`，`http` 与 `sse` 看 `url`/`headers`；
/// 与 `transport` 对不上的字段适配器忽略，不因此拒绝整条
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct McpServerSpec {
    /// 注入后在 agent 侧的名字，也是差异比较与删除的键
    pub id: String,
    pub transport: McpTransport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// 注入但不连接；缺省为启用
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

/// `enabled` 的缺省值：清单里没写就是启用
const fn enabled_by_default() -> bool {
    true
}

/// agent 侧的连接状态。五态是各家状态的最小公共集
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpStatus {
    Connected,
    /// 连上了但工具清单还没就绪
    Pending,
    Failed,
    /// 已登记、按配置不连接
    Disabled,
    NeedsAuth,
}

/// agent 侧的一行投影。`title`/`tools`/`error` 报不出就省略
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct McpState {
    pub id: String,
    pub status: McpStatus,
    /// 服务自报的显示标题
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// 工具数
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 技能作用域。会话级激活走 `skill.invoke`，不在注入面里出现
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkillScope {
    Project,
    User,
}

/// 新建或覆盖一个技能。`body` 是 `SKILL.md` 正文，不含 frontmatter；
/// `name` 与 `description` 由适配器写进 frontmatter
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillDraft {
    pub name: String,
    /// 空串合法，但会削弱模型侧的选择
    pub description: String,
    pub body: String,
    pub scope: SkillScope,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn enabled_defaults_to_true_and_survives_the_wire() {
        let spec: McpServerSpec = serde_json::from_value(json!({
            "id": "probe",
            "transport": "stdio",
            "command": "node"
        }))
        .unwrap();
        assert!(spec.enabled, "缺省即启用");
        assert_eq!(spec.transport, McpTransport::Stdio);
        assert!(spec.args.is_empty() && spec.env.is_empty());
        assert_eq!(serde_json::to_value(&spec).unwrap()["transport"], "stdio");

        let off = McpServerSpec {
            enabled: false,
            ..spec
        };
        let value = serde_json::to_value(&off).unwrap();
        assert_eq!(value["enabled"], false);
        assert_eq!(
            serde_json::from_value::<McpServerSpec>(value).unwrap(),
            off,
            "显式关闭要能回读"
        );
    }

    #[test]
    fn unknown_capable_fields_stay_out_of_the_state_row() {
        let bare = McpState {
            id: "probe".to_owned(),
            status: McpStatus::Connected,
            title: None,
            tools: None,
            error: None,
        };
        assert_eq!(
            serde_json::to_value(&bare).unwrap(),
            json!({ "id": "probe", "status": "connected" })
        );

        let rich = McpState {
            title: Some("Probe".to_owned()),
            tools: Some(3),
            ..bare
        };
        let value = serde_json::to_value(&rich).unwrap();
        assert_eq!(value["title"], "Probe");
        assert_eq!(value["tools"], 3);
        assert!(value.get("error").is_none(), "没有错误就不带 error");
    }

    #[test]
    fn skill_injection_metadata_is_optional() {
        let spec: crate::command::SkillSpec = serde_json::from_value(json!({
            "name": "probe",
            "description": ""
        }))
        .unwrap();
        let value = serde_json::to_value(&spec).unwrap();
        assert_eq!(value, json!({ "name": "probe", "description": "" }));

        let injected = crate::command::SkillSpec {
            scope: Some(SkillScope::User),
            enabled: Some(false),
            injected: true,
            ..spec
        };
        let value = serde_json::to_value(&injected).unwrap();
        assert_eq!(value["scope"], "user");
        assert_eq!(value["enabled"], false);
        assert_eq!(value["injected"], true);
    }
}
