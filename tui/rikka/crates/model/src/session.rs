//! 会话元数据、模型与 agent 目录、权限档位

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::ids::{SessionId, TimestampMs};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Working,
    Waiting,
    Error,
}

/// 保留的思考等级 id：跟随适配器或 provider 的默认档。适配器把它作为一档
/// 写进 `ModelSpec.efforts`，`SessionMeta.effort` 不报它 —— 没有显式等级时
/// 该字段缺省，状态行也就不画等级段
pub const DEFAULT_EFFORT: &str = "default";

/// One selectable model published by an adapter. `is_default` marks the
/// adapter's preferred model for new sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModelSpec {
    pub id: String,
    pub label: String,
    /// 供应商 id；目录能分出供应商时填，选择器按它分节，缺省则平铺
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    /// 该模型可选的思考等级，按适配器给的顺序排列；空表示没有可调档位。
    /// 只列 id，显示文本就是 id —— 等级名本来就是模型自带的词（`low`、`high`），
    /// 唯一的例外是保留档 [`DEFAULT_EFFORT`]，由前端自己本地化
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// 上下文窗口 token 数；适配器不报或未知时缺省
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// 单次输出 token 上限；缺省表示未知或由 agent 自己决定
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// 模型接受的输入类型（`text`、`image` 等）；空表示未声明
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<String>,
}

/// One selectable agent published by an adapter. `is_default` marks the
/// adapter's preferred agent for new sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSpec {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

/// 一个可选权限档位：`id` 是适配器交给宿主的值，`label` 是展示名（兜底）。
/// 档位集合由适配器定义，前端不枚举；只对认识的 id 本地化，其余原样用 `label`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionMode {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// 会话当前权限：`mode` 是生效档位，`modes` 是可选档位，顺序即展示顺序
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PermissionState {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<PermissionMode>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SessionMeta {
    pub id: SessionId,
    pub title: String,
    pub cwd: Option<String>,
    pub status: SessionStatus,
    pub updated_at_ms: TimestampMs,
    /// Effective model id; adapters resolve a create-time `None` to their
    /// default and keep this current in every session snapshot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Effective agent id, with the same create-time resolution as `model`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// 当前生效的思考等级 id，只报显式选择过的档位：跟随默认或缺省时不填，
    /// 状态行据此决定要不要画等级段
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 当前权限档位与可选档位；声明 `interaction.permission` 时给出
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<PermissionState>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Usage {
    /// 输入总量；命中和未命中两部分相加应等于它（适配器不报缓存时未知）
    pub input_tokens: u64,
    /// 缓存命中的输入；适配器不报缓存时省略，不用 0 冒充
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_hit_tokens: Option<u64>,
    /// 未命中缓存的输入，含写入缓存的新 token
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_miss_tokens: Option<u64>,
    pub output_tokens: u64,
    pub cost_usd: Option<f64>,
}
