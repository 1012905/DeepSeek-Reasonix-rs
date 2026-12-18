//! Whole-`[[providers]]` entry write path for the user config (CONFIG-028).
//!
//! The in-memory mutators own the `Config`; this module owns the provider-entry
//! TOML shape: it renders one entry and splices its block into a config body,
//! replacing a same-name block in place, appending a new one after the last
//! provider block, or removing the matched block. Every byte outside the
//! touched block is preserved exactly. Secrets live in the credential store:
//! only the `api_key_env` slot name is ever written.

use std::collections::BTreeMap;

use serde_json::Value as JsonValue;
use thiserror::Error;
use toml::Value;

use crate::provider::{Pricing, ProviderEntry, ProviderModelOverride};
use crate::toml_lex::{
    quote_toml_string, render_toml_key_part, toml_edit_section_header, toml_key_value,
    toml_line_spans, toml_structural_line_mask,
};

/// Why an extra-body map could not be stored.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ExtraBodyError {
    /// A nested field held a JSON null; TOML has no null and the kernel
    /// refuses it (`provider.extra_body_null`).
    #[error("provider.extra_body_null: field {path} cannot be null")]
    Null {
        /// Dot-separated object path, with array indices bracketed.
        path: String,
    },
}

impl ExtraBodyError {
    /// Stable kernel error code.
    pub fn ident(&self) -> &'static str {
        match self {
            Self::Null { .. } => "ProviderExtraBodyNull",
        }
    }
}

/// Converts a desktop JSON extra-body map into stored TOML values.
/// A JSON null is refused with the path of the offending key (the kernel
/// answers `provider.extra_body_null`), and the key path uses dots.
pub fn extra_body_from_json(
    map: &BTreeMap<String, JsonValue>,
) -> Result<BTreeMap<String, Value>, ExtraBodyError> {
    map.iter()
        .map(|(key, value)| Ok((key.clone(), json_value_to_toml(value, key)?)))
        .collect()
}

fn json_value_to_toml(value: &JsonValue, path: &str) -> Result<Value, ExtraBodyError> {
    match value {
        JsonValue::Null => Err(ExtraBodyError::Null {
            path: path.to_owned(),
        }),
        JsonValue::Bool(boolean) => Ok(Value::Boolean(*boolean)),
        JsonValue::String(string) => Ok(Value::String(string.clone())),
        JsonValue::Number(number) => {
            if let Some(integer) = number.as_i64() {
                Ok(Value::Integer(integer))
            } else {
                Ok(Value::Float(number.as_f64().unwrap_or(f64::NAN)))
            }
        }
        JsonValue::Array(array) => {
            let items = array
                .iter()
                .enumerate()
                .map(|(index, item)| {
                    let child_path = format!("{path}[{index}]");
                    json_value_to_toml(item, &child_path)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Value::Array(items))
        }
        JsonValue::Object(object) => {
            let table: toml::map::Map<String, Value> = object
                .iter()
                .map(|(key, item)| {
                    let child_path = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    Ok((key.clone(), json_value_to_toml(item, &child_path)?))
                })
                .collect::<Result<_, _>>()?;
            Ok(Value::Table(table))
        }
    }
}

/// Renders one entry as a `[[providers]]` TOML block. Only fields that differ
/// from the entry default are emitted; runtime-only fields never are.
pub fn render_provider_entry(entry: &ProviderEntry) -> String {
    let mut out = String::from("[[providers]]\n");

    line_str(&mut out, "name", &entry.name);
    line_str(&mut out, "display_name", &entry.display_name);
    line_str(&mut out, "kind", &entry.kind);
    line_str(&mut out, "base_url", &entry.base_url);
    line_str(&mut out, "chat_url", &entry.chat_url);
    line_str(&mut out, "request_url", &entry.request_url);

    if !entry.models.is_empty() {
        out.push_str(&format!(
            "models = {}\n",
            crate::render_scope::render_string_array(&entry.models)
        ));
    }
    line_str(&mut out, "default", &entry.default);
    line_str(&mut out, "model", &entry.model);
    line_str(&mut out, "models_url", &entry.models_url);
    line_str(&mut out, "api_key_env", &entry.api_key_env);

    if !entry.model_aliases.is_empty() {
        out.push_str(&format!(
            "model_aliases = {}\n",
            crate::render_scope::render_string_map(&entry.model_aliases)
        ));
    }
    line_bool(&mut out, "hide_model_prefix", entry.hide_model_prefix);
    line_str(&mut out, "preset_id", &entry.preset_id);
    line_i64(&mut out, "preset_version", entry.preset_version);

    if !entry.headers.is_empty() {
        out.push_str(&format!(
            "headers = {}\n",
            crate::render_scope::render_string_map(&entry.headers)
        ));
    }
    if !entry.extra_body.is_empty() {
        out.push_str(&format!(
            "extra_body = {}\n",
            render_extra_body(&entry.extra_body)
        ));
    }
    line_bool(&mut out, "auth_header", entry.auth_header);
    line_str(&mut out, "responses_mode", &entry.responses_mode);
    line_opt_bool(&mut out, "responses_stateful", &entry.responses_stateful);
    line_str(&mut out, "balance_format", &entry.balance_format);
    line_str(&mut out, "balance_url", &entry.balance_url);
    line_i64(&mut out, "context_window", entry.context_window);
    line_i64(&mut out, "max_output_tokens", entry.max_output_tokens);
    line_opt_i64(
        &mut out,
        "perseveration_retries",
        &entry.perseveration_retries,
    );

    if let Some(price) = &entry.price {
        out.push_str(&format!("price = {}\n", render_pricing(price)));
    }
    if !entry.prices.is_empty() {
        out.push_str(&format!("prices = {}\n", render_pricing_map(&entry.prices)));
    }
    line_str(&mut out, "billing_currency", &entry.billing_currency);
    line_str(&mut out, "billing_mode", &entry.billing_mode);
    line_str(&mut out, "thinking", &entry.thinking);
    line_str(&mut out, "effort", &entry.effort);
    line_bool(&mut out, "vision", entry.vision);

    if !entry.vision_models.is_empty() {
        out.push_str(&format!(
            "vision_models = {}\n",
            crate::render_scope::render_string_array(&entry.vision_models)
        ));
    }
    if !entry.video_models.is_empty() {
        out.push_str(&format!(
            "video_models = {}\n",
            crate::render_scope::render_string_array(&entry.video_models)
        ));
    }
    line_str(&mut out, "video_protocol", &entry.video_protocol);
    line_str(&mut out, "vision_detail", &entry.vision_detail);
    line_opt_bool(&mut out, "web_search", &entry.web_search);
    line_str(&mut out, "reasoning_protocol", &entry.reasoning_protocol);
    if !entry.supported_efforts.is_empty() {
        out.push_str(&format!(
            "supported_efforts = {}\n",
            crate::render_scope::render_string_array(&entry.supported_efforts)
        ));
    }
    line_str(&mut out, "default_effort", &entry.default_effort);
    if !entry.model_overrides.is_empty() {
        out.push_str(&format!(
            "model_overrides = {}\n",
            render_override_map(&entry.model_overrides)
        ));
    }
    line_bool(&mut out, "no_proxy", entry.no_proxy);
    line_i64(&mut out, "cache_ttl_minutes", entry.cache_ttl_minutes);
    line_i64(&mut out, "idle_timeout_seconds", entry.idle_timeout_seconds);

    out
}

/// Replaces the `[[providers]]` block whose `name` matches, else appends one.
/// Every other byte of `body` is preserved exactly.
pub fn upsert_provider_table(body: &str, entry: &ProviderEntry) -> String {
    let rendered = render_provider_entry(entry);
    let rendered = rendered.trim_end_matches(&['\n', '\r'][..]);

    if let Some(block) = find_provider_block(body, &entry.name) {
        let content_end = block_content_end(body, &block);
        return format!(
            "{}{}\n{}",
            &body[..block.start],
            rendered,
            &body[content_end..]
        );
    }

    let anchor = last_provider_block_end(body);
    let mut prefix: String;
    let suffix: &str;
    match anchor {
        Some(end) => {
            prefix = body[..end].trim_end_matches(&['\n', '\r'][..]).to_owned();
            suffix = &body[end..];
        }
        None => {
            prefix = body.trim_end_matches(&['\n', '\r'][..]).to_owned();
            suffix = "";
        }
    }
    if !prefix.is_empty() {
        prefix.push_str("\n\n");
    }
    prefix.push_str(rendered);
    prefix.push('\n');
    prefix.push_str(suffix);
    prefix
}

/// Removes the `[[providers]]` block whose `name` matches; a body without one
/// comes back unchanged.
pub fn remove_provider_table(body: &str, name: &str) -> String {
    let Some(block) = find_provider_block(body, name) else {
        return body.to_owned();
    };
    let content_end = block_content_end(body, &block);
    format!(
        "{}\n{}",
        body[..block.start].trim_end_matches(&['\n', '\r'][..]),
        &body[content_end..]
    )
}

struct ProviderBlock {
    start: usize,
    end: usize,
}

/// Locates the `[[providers]]` block whose decoded `name` equals `name`.
fn find_provider_block(body: &str, name: &str) -> Option<ProviderBlock> {
    let blocks = provider_blocks(body);
    for block in blocks {
        let block_name = block_name(body, &block);
        if block_name.as_deref() == Some(name) {
            return Some(block);
        }
    }
    None
}

/// Byte span of every `[[providers]]` block: header line start to the next
/// structural header line start (or body end).
fn provider_blocks(body: &str) -> Vec<ProviderBlock> {
    let spans = toml_line_spans(body);
    let structural = toml_structural_line_mask(&spans);
    let mut headers: Vec<usize> = Vec::new();

    for (i, span) in spans.iter().enumerate() {
        if !structural[i] {
            continue;
        }
        let (section, is_array, ok) = toml_edit_section_header(&span.text);
        if ok && is_array && section == "providers" {
            headers.push(i);
        }
    }

    let mut blocks = Vec::new();
    for (order, &header) in headers.iter().enumerate() {
        let start = spans[header].start;
        let end = headers
            .get(order + 1)
            .map(|&next| spans[next].start)
            .unwrap_or(body.len());
        blocks.push(ProviderBlock { start, end });
    }
    blocks
}

/// The byte offset just past the last `[[providers]]` block, if any.
fn last_provider_block_end(body: &str) -> Option<usize> {
    provider_blocks(body)
        .last()
        .map(|block| block_content_end(body, block))
}

/// Offset just past the block's last content line. Trailing blank and comment
/// lines after a block are gap and stay in the suffix, so they are preserved
/// by a replace or remove.
fn block_content_end(body: &str, block: &ProviderBlock) -> usize {
    let spans = toml_line_spans(body);
    let mut last = block.start;
    for span in spans.iter() {
        if span.start < block.start || span.start >= block.end {
            continue;
        }
        let trimmed = span.text.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            last = span.end;
        }
    }
    last
}

/// Decodes the `name` key declared inside a provider block.
fn block_name(body: &str, block: &ProviderBlock) -> Option<String> {
    let spans = toml_line_spans(body);
    for span in spans.iter() {
        if span.start < block.start || span.start >= block.end {
            continue;
        }
        let (key, raw, ok) = toml_key_value(&span.text);
        if !ok || key != "name" {
            continue;
        }
        let probe = format!("name = {raw}");
        let map: BTreeMap<String, String> = toml::from_str(&probe).ok()?;
        return map.get("name").cloned();
    }
    None
}

fn line_str(out: &mut String, key: &str, value: &str) {
    if !value.is_empty() {
        out.push_str(&format!("{key} = {}\n", quote_toml_string(value)));
    }
}

fn line_bool(out: &mut String, key: &str, value: bool) {
    if value {
        out.push_str(&format!("{key} = true\n"));
    }
}

fn line_i64(out: &mut String, key: &str, value: i64) {
    if value != 0 {
        out.push_str(&format!("{key} = {value}\n"));
    }
}

fn line_opt_bool(out: &mut String, key: &str, value: &Option<bool>) {
    if let Some(value) = value {
        out.push_str(&format!("{key} = {value}\n"));
    }
}

fn line_opt_i64(out: &mut String, key: &str, value: &Option<i64>) {
    if let Some(value) = value {
        out.push_str(&format!("{key} = {value}\n"));
    }
}

fn render_extra_body(map: &BTreeMap<String, Value>) -> String {
    let entries: Vec<(&str, String)> = map
        .iter()
        .map(|(key, value)| (key.as_str(), render_value(value)))
        .collect();
    render_inline_map(&entries)
}

fn render_pricing_map(map: &BTreeMap<String, Pricing>) -> String {
    let entries: Vec<(&str, String)> = map
        .iter()
        .map(|(model, price)| (model.as_str(), render_pricing(price)))
        .collect();
    render_inline_map(&entries)
}

fn render_pricing(price: &Pricing) -> String {
    let mut entries: Vec<(&str, String)> = Vec::new();
    if price.cache_hit != 0.0 {
        entries.push(("cache_hit", format_float(price.cache_hit)));
    }
    if price.input != 0.0 {
        entries.push(("input", format_float(price.input)));
    }
    if price.output != 0.0 {
        entries.push(("output", format_float(price.output)));
    }
    if !price.currency.is_empty() {
        entries.push(("currency", quote_toml_string(&price.currency)));
    }
    if !price.source_url.is_empty() {
        entries.push(("source_url", quote_toml_string(&price.source_url)));
    }
    if !price.checked.is_empty() {
        entries.push(("checked", quote_toml_string(&price.checked)));
    }
    render_inline_map(&entries)
}

fn render_override_map(map: &BTreeMap<String, ProviderModelOverride>) -> String {
    let entries: Vec<(&str, String)> = map
        .iter()
        .map(|(model, override_)| (model.as_str(), render_override(override_)))
        .collect();
    render_inline_map(&entries)
}

fn render_override(override_: &ProviderModelOverride) -> String {
    let mut entries: Vec<(&str, String)> = Vec::new();
    if !override_.reasoning_protocol.is_empty() {
        entries.push((
            "reasoning_protocol",
            quote_toml_string(&override_.reasoning_protocol),
        ));
    }
    if !override_.supported_efforts.is_empty() {
        entries.push((
            "supported_efforts",
            crate::render_scope::render_string_array(&override_.supported_efforts),
        ));
    }
    if !override_.default_effort.is_empty() {
        entries.push((
            "default_effort",
            quote_toml_string(&override_.default_effort),
        ));
    }
    if let Some(vision) = &override_.vision {
        entries.push(("vision", format!("{vision}")));
    }
    if override_.context_window != 0 {
        entries.push(("context_window", format!("{}", override_.context_window)));
    }
    if override_.max_output_tokens != 0 {
        entries.push((
            "max_output_tokens",
            format!("{}", override_.max_output_tokens),
        ));
    }
    render_inline_map(&entries)
}

fn render_inline_map(entries: &[(&str, String)]) -> String {
    if entries.is_empty() {
        return "{}".to_owned();
    }
    let parts: Vec<String> = entries
        .iter()
        .map(|(key, value)| format!("{} = {value}", render_toml_key_part(key)))
        .collect();
    format!("{{ {} }}", parts.join(", "))
}

fn render_value(value: &Value) -> String {
    match value {
        Value::String(string) => quote_toml_string(string),
        Value::Integer(integer) => format!("{integer}"),
        Value::Float(float) => format_float(*float),
        Value::Boolean(boolean) => format!("{boolean}"),
        Value::Array(array) => {
            let items: Vec<String> = array.iter().map(render_value).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Table(table) => {
            let entries: Vec<(&str, String)> = table
                .iter()
                .map(|(key, inner)| (key.as_str(), render_value(inner)))
                .collect();
            render_inline_map(&entries)
        }
        Value::Datetime(datetime) => datetime.to_string(),
    }
}

fn format_float(value: f64) -> String {
    let rendered = format!("{value}");
    if rendered.contains(['.', 'e', 'E', 'n', 'N']) {
        rendered
    } else {
        format!("{rendered}.0")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Config;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn temp_dir(name: &str) -> TempDir {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        fs::create_dir_all(&base).expect("create test-tmp base");
        let dir = base.join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        tempfile::Builder::new()
            .tempdir_in(&base)
            .expect("create config test temp dir")
    }

    fn full_entry() -> ProviderEntry {
        let mut headers = BTreeMap::new();
        headers.insert("X-Auth".to_owned(), "Bearer token".to_owned());
        let mut aliases = BTreeMap::new();
        aliases.insert("mini".to_owned(), "deepseek-v4-mini".to_owned());
        let mut extra_body = BTreeMap::new();
        extra_body.insert("top_p".to_owned(), Value::Float(0.9));
        extra_body.insert(
            "nested".to_owned(),
            Value::Table(toml::map::Map::from_iter([(
                "flag".to_owned(),
                Value::Boolean(true),
            )])),
        );
        let mut prices = BTreeMap::new();
        prices.insert(
            "deepseek-v4".to_owned(),
            Pricing {
                cache_hit: 0.1,
                input: 0.2,
                output: 0.8,
                currency: "USD".to_owned(),
                source_url: "https://example.com/rates".to_owned(),
                checked: "2026-01-01".to_owned(),
            },
        );
        let mut overrides = BTreeMap::new();
        overrides.insert(
            "vision-model".to_owned(),
            ProviderModelOverride {
                reasoning_protocol: "anthropic".to_owned(),
                supported_efforts: vec!["low".to_owned(), "high".to_owned()],
                default_effort: "high".to_owned(),
                vision: Some(true),
                context_window: 128_000,
                max_output_tokens: 32_768,
            },
        );

        ProviderEntry {
            name: "gateway".to_owned(),
            display_name: "Gateway".to_owned(),
            kind: "openai".to_owned(),
            base_url: "https://example.com/v1".to_owned(),
            chat_url: "https://example.com/chat".to_owned(),
            request_url: "https://example.com/request".to_owned(),
            model: "deepseek-v4".to_owned(),
            models: vec!["deepseek-v4".to_owned(), "deepseek-v4-mini".to_owned()],
            model_aliases: aliases,
            hide_model_prefix: true,
            models_url: "https://example.com/models".to_owned(),
            default: "deepseek-v4".to_owned(),
            api_key_env: "GATEWAY_API_KEY".to_owned(),
            preset_id: "ds-official".to_owned(),
            preset_version: 3,
            headers,
            extra_body,
            auth_header: true,
            responses_mode: "stateful".to_owned(),
            responses_stateful: Some(false),
            balance_format: "deepseek".to_owned(),
            balance_url: "https://example.com/balance".to_owned(),
            context_window: 256_000,
            max_output_tokens: 65_536,
            perseveration_retries: Some(2),
            price: Some(Pricing {
                cache_hit: 0.05,
                input: 0.1,
                output: 0.4,
                currency: "USD".to_owned(),
                source_url: String::new(),
                checked: String::new(),
            }),
            prices,
            billing_currency: "USD".to_owned(),
            billing_mode: "payg".to_owned(),
            thinking: "enabled".to_owned(),
            effort: "high".to_owned(),
            vision: true,
            vision_models: vec!["vision-model".to_owned()],
            video_models: vec!["video-model".to_owned()],
            video_protocol: "inline_data_url".to_owned(),
            vision_detail: "high".to_owned(),
            web_search: Some(true),
            reasoning_protocol: "deepseek".to_owned(),
            supported_efforts: vec!["low".to_owned(), "high".to_owned()],
            default_effort: "high".to_owned(),
            model_overrides: overrides,
            no_proxy: true,
            cache_ttl_minutes: 15,
            idle_timeout_seconds: 300,
            ..ProviderEntry::default()
        }
    }

    fn write_and_load(body: &str) -> Config {
        let dir = temp_dir("provider-write-roundtrip");
        let path = dir.path().join("reasonix.toml");
        fs::write(&path, body).expect("write fixture");
        Config::load(&[path]).expect("config loads")
    }

    #[test]
    fn roundtrip_rendered_entry_reloads_equal() {
        let entry = full_entry();
        let rendered = render_provider_entry(&entry);
        let loaded = write_and_load(&rendered);
        assert!(
            loaded.load_warnings.is_empty(),
            "{:?}",
            loaded.load_warnings
        );
        let got = loaded
            .providers
            .iter()
            .find(|existing| existing.name == entry.name)
            .expect("entry present");
        assert_eq!(got, &entry);
    }

    #[test]
    fn byte_preservation_outside_the_touched_block() {
        let body = concat!(
            "# header comment\n",
            "language = \"zh\"\n",
            "\n",
            "[ui]\n",
            "theme = \"dark\"\n",
            "\n",
            "[[providers]]\n",
            "name = \"first\"\n",
            "kind = \"openai\"\n",
            "base_url = \"https://first.example.com/v1\"\n",
            "models = [\"m1\"]\n",
            "\n",
            "[[providers]]\n",
            "name = \"second\"\n",
            "kind = \"openai\"\n",
            "base_url = \"https://second.example.com/v1\"\n",
            "models = [\"m2\"]\n",
            "\n",
            "# trailing comment\n"
        );
        let mut replacement = full_entry();
        replacement.name = "second".to_owned();
        let out = upsert_provider_table(body, &replacement);

        // Everything outside the replaced second block is byte-identical.
        let kept_first = "[[providers]]\nname = \"first\"\nkind = \"openai\"\nbase_url = \"https://first.example.com/v1\"\nmodels = [\"m1\"]\n";
        let kept_head = "# header comment\nlanguage = \"zh\"\n\n[ui]\ntheme = \"dark\"\n\n";
        let kept_tail = "\n# trailing comment\n";
        assert!(out.starts_with(kept_head));
        assert!(out.contains(kept_first));
        assert!(out.ends_with(kept_tail));
        assert!(out.contains("name = \"first\""));
        assert!(out.contains("name = \"second\""));
    }

    #[test]
    fn same_name_entry_is_replaced_in_place() {
        let body = concat!(
            "[[providers]]\n",
            "name = \"first\"\n",
            "base_url = \"https://first.example.com/v1\"\n",
            "\n",
            "[[providers]]\n",
            "name = \"second\"\n",
            "base_url = \"https://second.example.com/v1\"\n",
        );
        let mut replacement = full_entry();
        replacement.name = "second".to_owned();
        let out = upsert_provider_table(body, &replacement);

        let names: Vec<&str> = out
            .lines()
            .filter(|line| line.starts_with("name = "))
            .map(|line| line.trim_start_matches("name = "))
            .collect();
        assert_eq!(names, vec!["\"first\"", "\"second\""]);
        assert_eq!(out.matches("[[providers]]").count(), 2);
    }

    #[test]
    fn append_after_last_provider_when_missing() {
        let body = concat!(
            "[[providers]]\n",
            "name = \"first\"\n",
            "base_url = \"https://first.example.com/v1\"\n",
        );
        let entry = full_entry();
        let out = upsert_provider_table(body, &entry);
        assert_eq!(out.matches("[[providers]]").count(), 2);
        let loaded = write_and_load(&out);
        assert_eq!(loaded.providers.len(), 2);
        assert!(loaded.providers.iter().any(|p| p.name == "gateway"));
    }

    #[test]
    fn append_at_body_end_when_no_providers() {
        let body = "language = \"zh\"\n";
        let entry = full_entry();
        let out = upsert_provider_table(body, &entry);
        let loaded = write_and_load(&out);
        assert_eq!(loaded.providers.len(), 1);
        assert_eq!(loaded.providers[0].name, "gateway");
    }

    #[test]
    fn remove_drops_only_the_matching_block() {
        let body = concat!(
            "[[providers]]\n",
            "name = \"first\"\n",
            "base_url = \"https://first.example.com/v1\"\n",
            "\n",
            "[[providers]]\n",
            "name = \"second\"\n",
            "base_url = \"https://second.example.com/v1\"\n",
            "\n",
            "# keep me\n"
        );
        let out = remove_provider_table(body, "first");
        assert!(out.contains("name = \"second\""));
        assert!(!out.contains("first.example.com"));
        assert!(out.contains("# keep me"));

        // Unknown name returns the body unchanged.
        assert_eq!(remove_provider_table(body, "nope"), body);
    }

    #[test]
    fn escaping_survives_newlines_quotes_backslashes() {
        let mut entry = full_entry();
        entry.base_url = "https://example.com/a?b=\"x\"\\y".to_owned();
        entry.display_name = "line one\nline two \"quoted\"".to_owned();
        let rendered = render_provider_entry(&entry);
        let loaded = write_and_load(&rendered);
        let got = loaded
            .providers
            .iter()
            .find(|existing| existing.name == entry.name)
            .expect("entry present");
        assert_eq!(got.base_url, entry.base_url);
        assert_eq!(got.display_name, entry.display_name);
    }

    #[test]
    fn no_secret_reaches_the_rendered_toml() {
        let mut entry = full_entry();
        entry.resolved_api_key = "sk-live-secret".to_owned();
        entry.resolved_source = Some(crate::credential_source::CredentialSource {
            kind: crate::credential_source::CredentialSourceKind::Environment,
            path: None,
        });
        let rendered = render_provider_entry(&entry);
        assert!(!rendered.contains("sk-live-secret"));
        assert!(!rendered.contains("resolved_api_key"));
        assert!(!rendered.contains("resolved_source"));
        // The slot name is the only credential reference written.
        assert!(rendered.contains("api_key_env = \"GATEWAY_API_KEY\""));
    }

    #[test]
    fn default_fields_are_omitted() {
        let rendered = render_provider_entry(&ProviderEntry::default());
        assert_eq!(rendered, "[[providers]]\n");
    }

    #[test]
    fn extra_body_converts_json_recursively() {
        let mut json = BTreeMap::new();
        json.insert(
            "top_p".to_owned(),
            JsonValue::Number(serde_json::Number::from_f64(0.9).unwrap()),
        );
        json.insert(
            "count".to_owned(),
            JsonValue::Number(serde_json::Number::from(42)),
        );
        json.insert("flag".to_owned(), JsonValue::Bool(true));
        json.insert("label".to_owned(), JsonValue::String("gateway".to_owned()));
        json.insert(
            "tags".to_owned(),
            JsonValue::Array(vec![
                JsonValue::String("a".to_owned()),
                JsonValue::String("b".to_owned()),
            ]),
        );
        let mut nested = serde_json::Map::new();
        nested.insert("deep".to_owned(), JsonValue::Bool(false));
        json.insert("nested".to_owned(), JsonValue::Object(nested));

        let converted = extra_body_from_json(&json).expect("converts");
        assert_eq!(converted["count"], Value::Integer(42));
        assert_eq!(converted["top_p"], Value::Float(0.9));
        assert_eq!(converted["flag"], Value::Boolean(true));
        assert_eq!(converted["label"], Value::String("gateway".to_owned()));
        assert_eq!(
            converted["tags"],
            Value::Array(vec![
                Value::String("a".to_owned()),
                Value::String("b".to_owned())
            ])
        );
        let Value::Table(table) = &converted["nested"] else {
            panic!("nested object stays a table");
        };
        assert_eq!(table["deep"], Value::Boolean(false));
    }

    #[test]
    fn extra_body_refuses_json_null_with_path() {
        let mut json = BTreeMap::new();
        json.insert("keep".to_owned(), JsonValue::Bool(true));
        let mut nested = serde_json::Map::new();
        nested.insert("gone".to_owned(), JsonValue::Null);
        json.insert("nested".to_owned(), JsonValue::Object(nested));

        let err = extra_body_from_json(&json).expect_err("null refused");
        assert_eq!(err.ident(), "ProviderExtraBodyNull");
        assert_eq!(
            err.to_string(),
            "provider.extra_body_null: field nested.gone cannot be null"
        );

        let mut array_null = BTreeMap::new();
        array_null.insert("items".to_owned(), JsonValue::Array(vec![JsonValue::Null]));
        let err = extra_body_from_json(&array_null).expect_err("array null refused");
        assert_eq!(
            err.to_string(),
            "provider.extra_body_null: field items[0] cannot be null"
        );
    }
}
