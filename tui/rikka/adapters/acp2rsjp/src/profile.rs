//! 启动画像：把 agent 的差异收敛到 TOML
//!
//! 画像只覆盖“桥怎么跑”和“哪些差异要兜住”，不按产品名写分支；声明不出的
//! 能力仍然不声明

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub agent: Agent,
    pub timeouts: Timeouts,
    pub limits: Limits,
    pub capabilities: Capabilities,
    pub catalog: Catalog,
    pub session: Session,
    pub title: Title,
    pub auth: Auth,
}

/// 启动命令；命令行给出的值优先
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// 相对路径按画像文件所在目录解析
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Timeouts {
    pub create_ms: Option<u64>,
    pub set_ms: Option<u64>,
    pub cancel_grace_ms: Option<u64>,
    pub permission_ms: Option<u64>,
    pub shutdown_grace_ms: Option<u64>,
    /// 交互式登录可能等浏览器，默认比普通调用长
    pub auth_ms: Option<u64>,
    /// 历史回放要把整段会话推回来，比普通调用长
    pub load_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    /// 同时进行的 ACP 提示数；0 表示不设闸门
    pub max_concurrent_turns: Option<u32>,
    pub replay_max_events: Option<usize>,
    pub replay_max_bytes: Option<usize>,
    /// 单张图片的上限；最终还会与前端声明的 `max_blob_bytes` 取小
    pub blob_max_bytes: Option<u64>,
    /// 每会话图片缓存上限，超了按最早写入淘汰
    pub blob_cache_bytes: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capabilities {
    /// 不声明这些能力位；未声明的能力对应方法会返回能力错误
    pub disable: Vec<String>,
}

/// agent 省略 `category` 时，按 option id 归类
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Catalog {
    pub model_option: Vec<String>,
    pub mode_option: Vec<String>,
    pub effort_option: Vec<String>,
    /// 启动时建临时会话探测目录；缺省 `true`，关掉后目录等首个会话再提取
    pub probe: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Title {
    /// agent 声明 `sessionCapabilities.title` 时是否同步改名
    pub sync: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Session {
    /// 会话列表的数据源；缺省 `acp`
    pub list: Option<SessionListSource>,
    /// 从 agent 列表恢复会话的策略；缺省 `auto`
    pub restore: Option<SessionRestore>,
    /// `session/list` 是否下发 cwd 作过滤条件；缺省 `true`
    pub list_cwd: Option<bool>,
}

/// `session.list` 从哪儿取：agent 的持久列表，还是桥自己的内存表
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum SessionListSource {
    Acp,
    Local,
}

/// 恢复策略：`auto` 按 agent 能力接入，`off` 只列本进程建过的会话
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum SessionRestore {
    Auto,
    Off,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Auth {
    /// 启动后调用的 ACP 认证方法 id
    pub method: Option<String>,
}

impl Profile {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read profile {}: {error}", path.display()))?;
        let profile: Self = toml::from_str(&text)
            .map_err(|error| format!("invalid profile {}: {error}", path.display()))?;
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Profile, toml::de::Error> {
        toml::from_str(text)
    }

    #[test]
    fn full_profile_parses() {
        let profile = parse(
            r#"
[agent]
command = "opencode"
args = ["acp"]
env = { OPENCODE_DISABLE_AUTOUPDATE = "1" }
cwd = "work"

[timeouts]
create_ms = 12000
auth_ms = 180000

[limits]
max_concurrent_turns = 2
replay_max_events = 500
replay_max_bytes = 1048576
blob_max_bytes = 2097152
blob_cache_bytes = 4194304

[capabilities]
disable = ["status.cost", "chat.images"]

[catalog]
model_option = ["model"]
mode_option = ["mode"]
effort_option = ["thought_level"]
probe = false

[session]
list_cwd = false

[title]
sync = false

[auth]
method = "oauth"
"#,
        )
        .expect("valid profile");
        assert_eq!(profile.agent.command.as_deref(), Some("opencode"));
        assert_eq!(profile.agent.args, vec!["acp"]);
        assert_eq!(profile.timeouts.create_ms, Some(12000));
        assert_eq!(profile.limits.max_concurrent_turns, Some(2));
        assert_eq!(
            profile.capabilities.disable,
            vec!["status.cost", "chat.images"]
        );
        assert_eq!(profile.catalog.effort_option, vec!["thought_level"]);
        assert_eq!(profile.catalog.probe, Some(false));
        assert_eq!(profile.session.list_cwd, Some(false));
        assert_eq!(profile.title.sync, Some(false));
        assert_eq!(profile.auth.method.as_deref(), Some("oauth"));
    }

    #[test]
    fn missing_sections_use_defaults() {
        let profile = parse("").expect("empty profile");
        assert!(profile.agent.command.is_none());
        assert!(profile.limits.max_concurrent_turns.is_none());
        assert!(profile.timeouts.auth_ms.is_none());
    }

    #[test]
    fn unknown_field_is_rejected() {
        let error = parse("[agent]\ncommnad = \"typo\"\n").expect_err("unknown field");
        assert!(error.to_string().contains("commnad"), "{error}");
    }
}
