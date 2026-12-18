//! 管理面翻译：宿主 `/providers` 的 entry/协议/probe 应答 → 适配器协议。
//!
//! 宿主把一条配置叫 entry，entry 的显示名可以跨多条相同；v1 按 entry 逐条
//! 暴露为一条 `ProviderSpec`，`id` 就是宿主 `name`。保存时先取宿主当前
//! entry 作为基底，只把用户真正改过的字段合并回去：表单看不见的价格、
//! 预设、连接级窗口不会被这里抹掉，继承值也不会被固化成逐模型声明。

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::protocol::{
    DEFAULT_EFFORT, ManageSupport, ModelFields, ModelSpec, ModelSupport, ProtocolChoice,
    ProviderFields, ProviderProbeParams, ProviderProbeResult, ProviderSpec, ProviderSupport,
};

use super::wire::{ModelEfforts, ModelLimits, ProtocolEntry, ProviderEntry, ProviderProbe};

pub fn support(protocols: Vec<ProtocolEntry>) -> ManageSupport {
    let choices = protocols
        .into_iter()
        .map(|protocol| ProtocolChoice {
            id: protocol.kind.clone(),
            label: protocol.kind,
        })
        .collect();
    let fields = ModelFields {
        label: true,
        context_window: true,
        max_output_tokens: true,
        input: true,
        efforts: true,
    };
    let models = ModelSupport {
        create: true,
        update: true,
        remove: true,
        fetch: true,
        fields,
    };
    ManageSupport {
        provider: Some(ProviderSupport {
            create: true,
            update: true,
            remove: true,
            probe: true,
            fields: ProviderFields {
                label: true,
                protocol: true,
                base_url: true,
                // 额外请求头只能在宿主 entry 里维护，管理面不开放修改
                headers: false,
                api_key: true,
            },
            models,
            protocols: choices,
        }),
        models,
    }
}

pub fn map_provider(entry: &ProviderEntry) -> ProviderSpec {
    ProviderSpec {
        id: entry.name.clone(),
        label: entry.display_name.trim().to_owned(),
        protocol: non_empty(&entry.kind),
        base_url: non_empty(&entry.base_url),
        headers: entry.headers.clone(),
        has_key: entry.has_key,
        editable: true,
        removable: true,
        models: entry
            .models
            .iter()
            .map(|model| map_model(entry, model))
            .collect(),
    }
}

fn map_model(entry: &ProviderEntry, model: &str) -> ModelSpec {
    let label = entry
        .model_aliases
        .get(model)
        .filter(|label| !label.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| model.to_owned());
    let declared = entry.model_limits.get(model);
    let inherited = entry.inherited_limits.get(model);
    // 宿主逐字段回落：0 表示继承，负的输出上限是“不设上限”
    let context_window = declared
        .map(|limits| limits.context_window)
        .filter(|value| *value > 0)
        .or_else(|| {
            inherited
                .map(|limits| limits.context_window)
                .filter(|value| *value > 0)
        })
        .unwrap_or(entry.context_window);
    let max_output_tokens = declared
        .map(|limits| limits.max_output_tokens)
        .filter(|value| *value != 0)
        .or_else(|| {
            inherited
                .map(|limits| limits.max_output_tokens)
                .filter(|value| *value != 0)
        })
        .unwrap_or(entry.max_output_tokens);
    let efforts = with_default_effort(declared_efforts(entry, model));
    ModelSpec {
        id: model.to_owned(),
        label,
        provider: Some(entry.name.clone()),
        description: None,
        is_default: entry.default == model,
        efforts,
        context_window: (context_window > 0).then_some(context_window),
        max_output_tokens: (max_output_tokens > 0).then_some(max_output_tokens as u64),
        input: if entry.vision_models.iter().any(|vision| vision == model) {
            vec!["text".to_owned(), "image".to_owned()]
        } else {
            vec!["text".to_owned()]
        },
    }
}

fn declared_efforts(entry: &ProviderEntry, model: &str) -> Vec<String> {
    let declared = entry
        .model_efforts
        .get(model)
        .map(|efforts| efforts.supported_efforts.as_slice())
        .filter(|levels| !levels.is_empty());
    let inherited = entry
        .inherited_efforts
        .get(model)
        .map(|efforts| efforts.supported_efforts.as_slice())
        .filter(|levels| !levels.is_empty());
    declared
        .or(inherited)
        .unwrap_or(&entry.supported_efforts)
        .to_vec()
}

fn with_default_effort(mut efforts: Vec<String>) -> Vec<String> {
    if !efforts.is_empty() && !efforts.iter().any(|level| level == DEFAULT_EFFORT) {
        efforts.insert(0, DEFAULT_EFFORT.to_owned());
    }
    efforts
}

pub fn map_probe(params: &ProviderProbeParams, got: &ProviderProbe) -> ProviderProbeResult {
    let efforts = with_default_effort(got.efforts.clone());
    let mut warnings = Vec::new();
    if got.ambiguous {
        warnings.push("宿主无法唯一判定协议，请手动选择".to_owned());
    }
    ProviderProbeResult {
        protocol: non_empty(&got.kind),
        protocols: got.kinds.clone(),
        base_url: non_empty(&got.base_url),
        models: got
            .models
            .iter()
            .map(|model| ModelSpec {
                id: model.clone(),
                label: model.clone(),
                provider: params.provider.clone(),
                description: None,
                is_default: got.default == *model,
                efforts: efforts.clone(),
                context_window: None,
                max_output_tokens: None,
                input: if got.vision.iter().any(|vision| vision == model) {
                    vec!["text".to_owned(), "image".to_owned()]
                } else {
                    vec!["text".to_owned()]
                },
            })
            .collect(),
        warnings,
    }
}

/// 新建整条 entry；宿主这条路由不收 `modelAliases`/`modelLimits`/`modelEfforts`，
/// 这些差异由保存后的第二次 edit 补
pub fn create_body(provider: &ProviderSpec, api_key: Option<&str>) -> Value {
    let mut body = json!({
        "name": provider.id.trim(),
        "kind": provider.protocol.as_deref().unwrap_or("openai"),
        "baseUrl": provider.base_url.as_deref().unwrap_or(""),
        "models": model_ids(provider),
        "default": default_model(provider),
        "vision": vision_models(provider),
        "headers": &provider.headers,
        "contextWindow": 0,
        "maxOutputTokens": 0,
        "authHeader": false,
        "noProxy": false,
        "effort": "",
    });
    put_key(&mut body, api_key);
    body
}

/// 用宿主当前 entry 作基底，只把 `previous → next` 的差异合并进去
pub fn merge_body(
    base: &ProviderEntry,
    previous: &ProviderSpec,
    next: &ProviderSpec,
    api_key: Option<&str>,
) -> Value {
    let models = model_ids(next);
    let mut body = json!({
        "name": next.id.trim(),
        "models": models,
        "default": default_after_edit(base, next),
        "vision": vision_models(next),
        "headers": &next.headers,
        "modelAliases": merged_aliases(base, previous, next),
        "modelLimits": merged_limits(base, previous, next),
        "modelEfforts": merged_efforts(base, previous, next),
    });
    // 连接字段按“上次可见值 → 本次草稿”判断：表单打开后宿主自己改过的不回写
    let before_kind = previous.protocol.as_deref().unwrap_or_default();
    if let Some(kind) = next.protocol.as_deref().map(str::trim)
        && !kind.is_empty()
        && kind != before_kind
    {
        body["kind"] = json!(kind);
    }
    let before_base_url = previous.base_url.as_deref().unwrap_or_default();
    if let Some(base_url) = next.base_url.as_deref().map(str::trim)
        && !base_url.is_empty()
        && base_url != before_base_url
    {
        body["baseUrl"] = json!(base_url);
    }
    put_key(&mut body, api_key);
    body
}

/// 宿主 probe 只认 `baseUrl` 与 `apiKey`；headers/协议由保存时再落
pub fn probe_body(params: &ProviderProbeParams) -> Value {
    json!({
        "baseUrl": params.base_url.trim(),
        "apiKey": params.api_key.as_deref().unwrap_or(""),
    })
}

/// 新建后宿主还没带上的逐模型差异是否需要补一次 edit
pub fn needs_model_edit(previous: &ProviderSpec, next: &ProviderSpec) -> bool {
    previous.models != next.models
}

/// 显示名差异同样只看上次列表的可见值；没有快照才退回宿主当前值。
/// 新 entry 没有“上次”，非空草稿就是要设置的显示名
pub fn label_changed(
    base: Option<&ProviderEntry>,
    previous: Option<&ProviderSpec>,
    next: &ProviderSpec,
) -> bool {
    let after = next.label.trim();
    match (base, previous) {
        (None, _) => !after.is_empty(),
        (Some(_), Some(previous)) => previous.label.trim() != after,
        (Some(base), None) => base.display_name.trim() != after,
    }
}

fn merged_aliases(
    base: &ProviderEntry,
    previous: &ProviderSpec,
    next: &ProviderSpec,
) -> BTreeMap<String, String> {
    let ids = model_ids(next);
    let mut aliases = base.model_aliases.clone();
    aliases.retain(|model, _| ids.iter().any(|id| id == model));
    for model in &next.models {
        let id = model.id.trim();
        let before = model_label(previous, id);
        let after = model.label.trim();
        if before == after {
            // 用户没碰显示名：保持基底里的写法，别把自动短名固化成别名
            continue;
        }
        if after.is_empty() || after == id {
            aliases.remove(id);
        } else {
            aliases.insert(id.to_owned(), after.to_owned());
        }
    }
    aliases
}

fn merged_limits(
    base: &ProviderEntry,
    previous: &ProviderSpec,
    next: &ProviderSpec,
) -> BTreeMap<String, ModelLimits> {
    let ids = model_ids(next);
    let mut limits = base.model_limits.clone();
    limits.retain(|model, _| ids.iter().any(|id| id == model));
    for model in &next.models {
        let id = model.id.trim();
        let Some(before) = previous.models.iter().find(|old| old.id == id) else {
            // 新加的模型：用户在表单里填了就声明，没填就继承
            match (model.context_window, model.max_output_tokens) {
                (None, None) => {}
                (context_window, max_output_tokens) => {
                    limits.insert(
                        id.to_owned(),
                        ModelLimits {
                            context_window: context_window.unwrap_or(0),
                            max_output_tokens: max_output_tokens
                                .map(|value| value as i64)
                                .unwrap_or(0),
                        },
                    );
                }
            }
            continue;
        };
        let declared = base.model_limits.get(id);
        if before.context_window == model.context_window
            && before.max_output_tokens == model.max_output_tokens
        {
            continue;
        }
        // 单侧没改就保留原声明（缺省 0 即继承），别把读出来的继承值固化
        let context_window = if before.context_window == model.context_window {
            declared.map(|limits| limits.context_window).unwrap_or(0)
        } else {
            model.context_window.unwrap_or(0)
        };
        let max_output_tokens = if before.max_output_tokens == model.max_output_tokens {
            declared.map(|limits| limits.max_output_tokens).unwrap_or(0)
        } else {
            model
                .max_output_tokens
                .map(|value| value as i64)
                .unwrap_or(0)
        };
        if context_window == 0 && max_output_tokens == 0 {
            limits.remove(id);
        } else {
            limits.insert(
                id.to_owned(),
                ModelLimits {
                    context_window,
                    max_output_tokens,
                },
            );
        }
    }
    limits
}

fn merged_efforts(
    base: &ProviderEntry,
    previous: &ProviderSpec,
    next: &ProviderSpec,
) -> BTreeMap<String, ModelEfforts> {
    let ids = model_ids(next);
    let mut efforts = base.model_efforts.clone();
    efforts.retain(|model, _| ids.iter().any(|id| id == model));
    for model in &next.models {
        let id = model.id.trim();
        let Some(before) = previous.models.iter().find(|old| old.id == id) else {
            let levels = real_efforts(&model.efforts);
            if levels.is_empty() {
                efforts.remove(id);
            } else {
                efforts.insert(
                    id.to_owned(),
                    ModelEfforts {
                        supported_efforts: levels,
                        default_effort: String::new(),
                    },
                );
            }
            continue;
        };
        if before.efforts == model.efforts {
            continue;
        }
        let levels = real_efforts(&model.efforts);
        if levels.is_empty() {
            efforts.remove(id);
            continue;
        }
        // 宿主记得的默认档只在仍然存在时保留，否则交回宿主自己挑
        let default = efforts
            .get(id)
            .map(|stored| stored.default_effort.clone())
            .filter(|level| levels.iter().any(|candidate| candidate == level))
            .unwrap_or_default();
        efforts.insert(
            id.to_owned(),
            ModelEfforts {
                supported_efforts: levels,
                default_effort: default,
            },
        );
    }
    efforts
}

fn real_efforts(efforts: &[String]) -> Vec<String> {
    efforts
        .iter()
        .filter(|level| *level != DEFAULT_EFFORT)
        .cloned()
        .collect()
}

fn model_label(spec: &ProviderSpec, id: &str) -> String {
    spec.models
        .iter()
        .find(|model| model.id.trim() == id)
        .map(|model| model.label.trim().to_owned())
        .unwrap_or_else(|| id.to_owned())
}

fn model_ids(provider: &ProviderSpec) -> Vec<String> {
    provider
        .models
        .iter()
        .map(|model| model.id.trim().to_owned())
        .filter(|id| !id.is_empty())
        .collect()
}

fn default_model(provider: &ProviderSpec) -> String {
    provider
        .models
        .iter()
        .find(|model| model.is_default)
        .or_else(|| provider.models.first())
        .map(|model| model.id.trim().to_owned())
        .unwrap_or_default()
}

/// 用户没选默认时保留宿主原来的默认，避免把“没选”写成第一个模型
fn default_after_edit(base: &ProviderEntry, next: &ProviderSpec) -> String {
    if let Some(model) = next.models.iter().find(|model| model.is_default) {
        return model.id.trim().to_owned();
    }
    let ids = model_ids(next);
    if ids.contains(&base.default) {
        base.default.clone()
    } else {
        String::new()
    }
}

fn vision_models(provider: &ProviderSpec) -> Vec<String> {
    provider
        .models
        .iter()
        .filter(|model| model.input.iter().any(|kind| kind == "image"))
        .map(|model| model.id.trim().to_owned())
        .collect()
}

pub fn find<'a>(entries: &'a [ProviderEntry], id: &str) -> Option<&'a ProviderEntry> {
    entries.iter().find(|entry| entry.name == id)
}

fn put_key(body: &mut Value, api_key: Option<&str>) {
    if let Some(key) = api_key.filter(|key| !key.is_empty()) {
        body["apiKey"] = json!(key);
    }
}

fn non_empty(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::DEFAULT_EFFORT;

    fn entry() -> ProviderEntry {
        ProviderEntry {
            name: "acme".into(),
            display_name: "Acme".into(),
            kind: "openai".into(),
            base_url: "https://api.acme.test/v1".into(),
            models: vec!["m1".into(), "m2".into()],
            model_aliases: BTreeMap::from([("m1".into(), "Fast".into())]),
            vision_models: vec!["m2".into()],
            model_limits: BTreeMap::from([(
                "m1".into(),
                ModelLimits {
                    context_window: 64_000,
                    max_output_tokens: 8_192,
                },
            )]),
            inherited_limits: BTreeMap::from([(
                "m2".into(),
                ModelLimits {
                    context_window: 128_000,
                    max_output_tokens: 16_384,
                },
            )]),
            model_efforts: BTreeMap::from([(
                "m1".into(),
                ModelEfforts {
                    supported_efforts: vec!["low".into(), "high".into()],
                    default_effort: "high".into(),
                },
            )]),
            inherited_efforts: BTreeMap::from([(
                "m2".into(),
                ModelEfforts {
                    supported_efforts: vec!["low".into(), "high".into()],
                    default_effort: "low".into(),
                },
            )]),
            supported_efforts: vec!["low".into(), "high".into()],
            default: "m1".into(),
            has_key: true,
            headers: BTreeMap::from([("X-Tenant".into(), "t".into())]),
            context_window: 128_000,
            max_output_tokens: 16_384,
        }
    }

    fn model(id: &str, label: &str) -> ModelSpec {
        ModelSpec {
            id: id.into(),
            label: label.into(),
            provider: Some("acme".into()),
            description: None,
            is_default: false,
            efforts: vec![DEFAULT_EFFORT.into(), "low".into(), "high".into()],
            context_window: None,
            max_output_tokens: None,
            input: vec!["text".into()],
        }
    }

    #[test]
    fn reading_maps_declared_and_inherited_values_apart() {
        let spec = map_provider(&entry());
        assert_eq!(spec.label, "Acme");
        assert_eq!(spec.models[0].label, "Fast");
        assert_eq!(spec.models[1].label, "m2");
        assert_eq!(spec.models[0].context_window, Some(64_000));
        // m2 没声明，读到的是继承后的生效值
        assert_eq!(spec.models[1].context_window, Some(128_000));
        assert_eq!(spec.models[1].max_output_tokens, Some(16_384));
        assert_eq!(spec.models[1].input, ["text", "image"]);
        assert_eq!(spec.models[0].efforts, ["default", "low", "high"]);
        assert!(spec.models[0].is_default);
    }

    #[test]
    fn reading_falls_back_per_limit_field_to_the_inherited_value() {
        let mut host = entry();
        host.model_limits.insert(
            "m2".into(),
            ModelLimits {
                context_window: 0,
                max_output_tokens: 8_192,
            },
        );
        let spec = map_provider(&host);
        // m2 只声明了输出上限，窗口仍取继承值
        assert_eq!(spec.models[1].context_window, Some(128_000));
        assert_eq!(spec.models[1].max_output_tokens, Some(8_192));

        host.model_limits.insert(
            "m2".into(),
            ModelLimits {
                context_window: 64_000,
                max_output_tokens: 0,
            },
        );
        let spec = map_provider(&host);
        // 反过来：只声明窗口，输出上限仍取继承值
        assert_eq!(spec.models[1].context_window, Some(64_000));
        assert_eq!(spec.models[1].max_output_tokens, Some(16_384));
    }

    #[test]
    fn a_negative_output_cap_is_read_as_unspecified() {
        let host: ProviderEntry = serde_json::from_value(json!({
            "name": "acme",
            "models": ["m1"],
            "modelLimits": {"m1": {"maxOutputTokens": -1}}
        }))
        .expect("negative cap deserializes");
        assert_eq!(host.model_limits["m1"].max_output_tokens, -1);

        let spec = map_provider(&host);
        assert_eq!(spec.models[0].context_window, None);
        assert_eq!(spec.models[0].max_output_tokens, None);
    }

    #[test]
    fn saving_merges_only_the_changed_fields_into_the_host_entry() {
        let before = entry();
        let previous = map_provider(&before);
        // 表单打开后宿主自己改过连接字段：草稿没动它们，不能回写
        let mut base = before;
        base.kind = "anthropic".into();
        base.base_url = "https://api.acme.test/v2".into();
        let mut next = previous.clone();
        next.models[0].label = "Fastest".into();
        next.models[0].efforts = vec![DEFAULT_EFFORT.into(), "low".into()];
        next.models[1].input = vec!["text".into()];
        next.models[1].context_window = None;
        next.models[1].max_output_tokens = None;
        let mut added = model("m3", "New");
        added.context_window = Some(32_000);
        added.efforts = vec![DEFAULT_EFFORT.into(), "medium".into()];
        next.models.push(added);
        next.models[0].is_default = false;
        next.models[2].is_default = true;

        let body = merge_body(&base, &previous, &next, Some("sk-secret"));

        assert_eq!(
            body,
            json!({
                "name": "acme",
                "models": ["m1", "m2", "m3"],
                "default": "m3",
                "vision": [],
                "headers": {"X-Tenant": "t"},
                "modelAliases": {"m1": "Fastest", "m3": "New"},
                // m2 只是继承，清空后不能留下一条逐模型声明
                "modelLimits": {"m1": {"contextWindow": 64_000, "maxOutputTokens": 8_192},
                                "m3": {"contextWindow": 32_000, "maxOutputTokens": 0}},
                // m1 原来的默认档 high 不在新列表里，交回宿主自己挑
                "modelEfforts": {"m1": {"supportedEfforts": ["low"], "defaultEffort": ""},
                                 "m3": {"supportedEfforts": ["medium"], "defaultEffort": ""}},
                "apiKey": "sk-secret",
            })
        );
        assert!(body.get("kind").is_none(), "没改协议就不发");
        assert!(body.get("baseUrl").is_none(), "没改地址就不发");
        assert!(
            body.get("contextWindow").is_none(),
            "连接级窗口不能被子表单抹掉"
        );
    }

    #[test]
    fn saving_one_limit_field_keeps_the_other_declaration_state() {
        let base = entry();
        let previous = map_provider(&base);
        let mut next = previous.clone();
        // m1 只改窗口：已声明的输出上限保留
        next.models[0].context_window = Some(32_000);
        // m2 只改窗口：输出上限仍是继承，不能固化成逐模型声明
        next.models[1].context_window = Some(64_000);
        let body = merge_body(&base, &previous, &next, None);
        assert_eq!(
            body["modelLimits"],
            json!({
                "m1": {"contextWindow": 32_000, "maxOutputTokens": 8_192},
                "m2": {"contextWindow": 64_000, "maxOutputTokens": 0}
            })
        );
    }

    #[test]
    fn saving_an_untouched_entry_sends_back_the_same_declarations() {
        let base = entry();
        let previous = map_provider(&base);
        let body = merge_body(&base, &previous, &previous, None);

        assert_eq!(body["default"], "m1");
        assert_eq!(body["vision"], json!(["m2"]));
        assert_eq!(body["modelAliases"], json!({"m1": "Fast"}));
        assert_eq!(
            body["modelLimits"],
            json!({"m1": {"contextWindow": 64_000, "maxOutputTokens": 8_192}})
        );
        assert_eq!(
            body["modelEfforts"],
            json!({"m1": {"supportedEfforts": ["low", "high"], "defaultEffort": "high"}})
        );
        assert!(body.get("apiKey").is_none(), "空密钥保持原值");
        assert!(body.get("kind").is_none());
        assert!(body.get("baseUrl").is_none());
    }

    #[test]
    fn renaming_is_measured_from_the_last_seen_label() {
        let base = entry();
        let previous = map_provider(&base);
        let mut external = base.clone();
        external.display_name = "Acme 2".into();

        // 草稿没碰显示名：宿主自己改过的不回写
        assert!(!label_changed(Some(&external), Some(&previous), &previous));

        let mut next = previous.clone();
        next.label = "Mine".into();
        assert!(label_changed(Some(&external), Some(&previous), &next));

        // 没有快照：退回宿主当前值
        assert!(!label_changed(Some(&base), None, &previous));
        assert!(label_changed(Some(&external), None, &previous));

        // 新 entry：非空草稿就是要设置的显示名
        assert!(label_changed(None, None, &next));
        next.label.clear();
        assert!(!label_changed(None, None, &next));
    }

    #[test]
    fn creating_sends_only_what_the_host_accepts() {
        let mut one = model("m1", "One");
        one.input = vec!["text".into(), "image".into()];
        let provider = ProviderSpec {
            id: "new".into(),
            label: "New".into(),
            protocol: None,
            base_url: Some("https://api.new.test/v1".into()),
            headers: BTreeMap::new(),
            has_key: false,
            editable: true,
            removable: true,
            models: vec![one],
        };
        let body = create_body(&provider, Some("sk-new"));

        assert_eq!(body["name"], "new");
        assert_eq!(body["kind"], "openai");
        assert_eq!(body["baseUrl"], "https://api.new.test/v1");
        assert_eq!(body["models"], json!(["m1"]));
        assert_eq!(body["default"], "m1");
        assert_eq!(body["vision"], json!(["m1"]));
        assert_eq!(body["contextWindow"], 0);
        assert_eq!(body["apiKey"], "sk-new");
        assert!(body.get("modelAliases").is_none());
        assert!(body.get("modelLimits").is_none());
        assert!(body.get("modelEfforts").is_none());
    }

    #[test]
    fn probe_reports_an_ambiguous_protocol_as_a_warning() {
        let got = ProviderProbe {
            kind: "openai".into(),
            base_url: "https://api.acme.test/v1".into(),
            kinds: vec!["openai".into(), "anthropic".into()],
            models: vec!["m1".into()],
            default: "m1".into(),
            efforts: vec!["low".into()],
            vision: vec!["m1".into()],
            ambiguous: true,
        };
        let params = ProviderProbeParams {
            provider: Some("acme".into()),
            protocol: None,
            base_url: "https://api.acme.test/v1".into(),
            headers: BTreeMap::new(),
            api_key: None,
        };
        let result = map_probe(&params, &got);
        assert_eq!(result.protocol.as_deref(), Some("openai"));
        assert_eq!(result.protocols, ["openai", "anthropic"]);
        assert_eq!(result.models[0].efforts, ["default", "low"]);
        assert_eq!(result.models[0].input, ["text", "image"]);
        assert_eq!(result.models[0].provider.as_deref(), Some("acme"));
        assert_eq!(result.warnings.len(), 1);
    }
}
