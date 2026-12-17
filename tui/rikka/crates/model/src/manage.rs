//! 供应商与模型管理的中立契约
//!
//! 读取与选择仍走 [`ModelSpec`]；这里只补管理面：供应商是什么形状、哪些字段
//! 可改、哪些操作可用。字段支持由适配器声明，前端不按适配器名字分支

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::session::ModelSpec;

/// 一个供应商及其模型目录。`id` 是适配器侧的稳定标识，编辑时不可改
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderSpec {
    pub id: String,
    /// 对外显示名；空串表示沿用 `id`
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// 协议类型 id；可选项与显示名由 [`ProviderSupport::protocols`] 给
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// 适配器是否已持有该供应商的密钥；读取永不回传密钥本身
    #[serde(default)]
    pub has_key: bool,
    /// 这条供应商是否可以修改
    #[serde(default)]
    pub editable: bool,
    /// 这条供应商是否可以删除
    #[serde(default)]
    pub removable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelSpec>,
}

/// 协议类型的可选项；`id` 是适配器侧取值，`label` 由适配器给
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProtocolChoice {
    pub id: String,
    pub label: String,
}

/// 供应商级字段是否可编辑
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderFields {
    #[serde(default)]
    pub label: bool,
    #[serde(default)]
    pub protocol: bool,
    #[serde(default)]
    pub base_url: bool,
    #[serde(default)]
    pub headers: bool,
    /// 密钥只支持写入；读取状态看 [`ProviderSpec::has_key`]
    #[serde(default)]
    pub api_key: bool,
}

/// 模型级字段是否可编辑
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelFields {
    #[serde(default)]
    pub label: bool,
    #[serde(default)]
    pub context_window: bool,
    #[serde(default)]
    pub max_output_tokens: bool,
    /// 输入类型（文本/图片等）
    #[serde(default)]
    pub input: bool,
    #[serde(default)]
    pub efforts: bool,
}

/// 模型目录的管理面
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelSupport {
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub update: bool,
    #[serde(default)]
    pub remove: bool,
    /// 能否从端点拉取候选模型；不支持时前端隐藏「拉取模型」
    #[serde(default)]
    pub fetch: bool,
    #[serde(default)]
    pub fields: ModelFields,
}

/// 供应商目录的管理面
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderSupport {
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub update: bool,
    #[serde(default)]
    pub remove: bool,
    /// 能否用草稿参数探测端点并返回候选模型
    #[serde(default)]
    pub probe: bool,
    #[serde(default)]
    pub fields: ProviderFields,
    #[serde(default)]
    pub models: ModelSupport,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<ProtocolChoice>,
}

/// 当前适配器支持的管理形态
///
/// `provider` 为 `None` 表示没有供应商概念，前端只提供模型编辑；`models` 在
/// 供应商模式下只描述模型字段与增删，在兜底模式下描述整张模型表
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ManageSupport {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderSupport>,
    #[serde(default)]
    pub models: ModelSupport,
}

/// `provider.probe` 的结果：探测只产出候选，不落配置
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProviderProbeResult {
    /// 探测推荐的协议；`protocols` 是同一端点可能接受的其它选择
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<String>,
    /// 端点归一化后的地址；缺省表示沿用请求里的地址
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_round_trips_without_echoing_a_key() {
        let provider = ProviderSpec {
            id: "local".to_owned(),
            label: "Local".to_owned(),
            protocol: Some("openai".to_owned()),
            base_url: Some("http://127.0.0.1:8080/v1".to_owned()),
            headers: BTreeMap::from([("X-Team".to_owned(), "platform".to_owned())]),
            has_key: true,
            editable: true,
            removable: true,
            models: vec![ModelSpec {
                id: "m-1".to_owned(),
                label: "M1".to_owned(),
                provider: Some("local".to_owned()),
                description: None,
                is_default: true,
                efforts: vec!["default".to_owned(), "high".to_owned()],
                context_window: Some(128_000),
                max_output_tokens: Some(8_192),
                input: vec!["text".to_owned(), "image".to_owned()],
            }],
        };
        let value = serde_json::to_value(&provider).unwrap();
        assert_eq!(value["models"][0]["context_window"], 128_000);
        assert!(value.get("api_key").is_none());
        assert_eq!(
            serde_json::from_value::<ProviderSpec>(value).unwrap(),
            provider
        );
    }

    #[test]
    fn absent_support_flags_read_as_false() {
        let support: ManageSupport = serde_json::from_value(serde_json::json!({
            "provider": { "fields": { "base_url": true } }
        }))
        .unwrap();
        let provider = support.provider.expect("provider support");
        assert!(provider.fields.base_url);
        assert!(!provider.fields.api_key);
        assert!(!provider.models.update);
        assert!(!support.models.update);
    }
}
