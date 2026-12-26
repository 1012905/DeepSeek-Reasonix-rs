//! The line a person decides on, plus everything else the item will write that
//! changes what runs or where data goes, so consent is given to the whole of it
//! and not its first line: Go's `internal/ext/configbackup/describe.go`.

use std::collections::BTreeMap;

use serde_json::value::RawValue;

use crate::backup::items::{
    GeneralData, HookData, MemoryData, PluginData, StatuslineData, decode_composition_item,
    decode_toml, strip_url_secrets,
};
use crate::backup::paths::{PathRef, abs_paths, command_paths};
use crate::backup::snapshot::{Item, kind};
use crate::plugin::PluginEntry;
use crate::provider::ProviderEntry;

/// Go `maxShownContent` (describe.go:14): the bound on the file body a preview
/// carries for reading.
const MAX_SHOWN_CONTENT: usize = 16 << 10;

/// Go `describe` (describe.go:18): the command that will run, the endpoint a key
/// goes to, the file that will be written.
pub fn describe(item: &Item) -> (String, Vec<PathRef>) {
    match item.kind.as_str() {
        kind::AGENT_PRESET => decode_composition_item(item).ok().map(|data| {
            (
                format!("{} · {}", data.definition.name, data.definition.description),
                Vec::new(),
            )
        }),
        kind::PROVIDER => decode_toml::<ProviderEntry>(item).map(|entry| {
            let endpoint = reasonix_core::secrets::redact_endpoint(&first_non_empty(&[
                &entry.request_url,
                &entry.base_url,
                &entry.chat_url,
            ]));
            (
                format!("{} {endpoint}", entry.kind).trim().to_owned(),
                Vec::new(),
            )
        }),
        kind::MCP => decode_toml::<PluginEntry>(item).map(|entry| {
            if entry.command.trim().is_empty() {
                return (
                    reasonix_core::secrets::redact_endpoint(&entry.url),
                    Vec::new(),
                );
            }
            let args = reasonix_core::secrets::redact_args(&entry.args);
            let line = format!("{} {}", entry.command, args.join(" "))
                .trim()
                .to_owned();
            let words: Vec<&str> = std::iter::once(entry.command.as_str())
                .chain(args.iter().map(String::as_str))
                .collect();
            (line, abs_paths(&words))
        }),
        kind::HOOK => item.decode_data::<HookData>().map(|data| {
            let paths = command_paths(&data.hook.command)
                .into_iter()
                .chain(abs_paths(&[
                    data.hook.cwd.as_str(),
                    data.hook.context_file.as_str(),
                ]))
                .collect();
            (data.hook.command, paths)
        }),
        kind::STATUSLINE => item
            .decode_data::<StatuslineData>()
            .map(|data| (data.command.clone(), command_paths(&data.command))),
        kind::PLUGIN => item.decode_data::<PluginData>().map(|data| {
            (
                format!("{} {}", data.source, data.version)
                    .trim()
                    .to_owned(),
                abs_paths(&[data.source.as_str()]),
            )
        }),
        kind::GENERAL => item
            .decode_data::<GeneralData>()
            .map(|data| (data.default_model, Vec::new())),
        kind::SECRET => Some(("••••••".to_owned(), Vec::new())),
        kind::MEMORY => item
            .decode_data::<MemoryData>()
            .map(|data| (data.file.path, Vec::new())),
        _ => None,
    }
    .unwrap_or_default()
}

/// Go `details` (describe.go:72): the rest of what this item writes, as labels and
/// an optional body.
pub fn details(item: &Item) -> (Vec<String>, String) {
    match item.kind.as_str() {
        kind::AGENT_PRESET => Some((Vec::new(), raw_text(item.data.as_deref()))),
        kind::PROVIDER => decode_toml::<ProviderEntry>(item).map(|entry| {
            let mut out = labelled(&[
                ("base_url", &strip_url_secrets(&entry.base_url)),
                ("request_url", &strip_url_secrets(&entry.request_url)),
                ("chat_url", &strip_url_secrets(&entry.chat_url)),
                ("models_url", &strip_url_secrets(&entry.models_url)),
                ("balance_url", &strip_url_secrets(&entry.balance_url)),
                ("api_key_env", &entry.api_key_env),
            ]);
            out.extend(pairs("header", &entry.headers));
            (out, String::new())
        }),
        kind::MCP => decode_toml::<PluginEntry>(item).map(|entry| {
            let mut out = labelled(&[
                ("type", &entry.kind),
                ("url", &reasonix_core::secrets::redact_endpoint(&entry.url)),
            ]);
            out.extend(pairs("env", &entry.env));
            out.extend(pairs("header", &entry.headers));
            (out, String::new())
        }),
        kind::HOOK => item.decode_data::<HookData>().map(|data| {
            let mut out = labelled(&[
                ("event", &data.event),
                ("match", &data.hook.matcher),
                ("cwd", &data.hook.cwd),
                ("contextFile", &data.hook.context_file),
                ("description", &data.hook.description),
            ]);
            if data.hook.timeout != 0 {
                out.push(format!("timeout: {} ms", data.hook.timeout));
            }
            out.extend(pairs("env", &data.hook.env));
            (out, String::new())
        }),
        kind::MEMORY => item.decode_data::<MemoryData>().map(|data| {
            let body = &data.file.data;
            let shown = &body[..body.len().min(MAX_SHOWN_CONTENT)];
            (Vec::new(), String::from_utf8_lossy(shown).into_owned())
        }),
        _ => None,
    }
    .unwrap_or_default()
}

/// Go `labelled` (describe.go:115): a pair is shown only when its value is not
/// blank, and the value keeps its own spacing.
fn labelled(entries: &[(&str, &str)]) -> Vec<String> {
    entries
        .iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(label, value)| format!("{label}: {value}"))
        .collect()
}

/// Go `pairs` (describe.go:126): one line per map entry, credential-bearing values
/// projected by the secrets rule and the set ordered by key.
fn pairs(label: &str, map: &BTreeMap<String, String>) -> Vec<String> {
    let Some(redacted) = reasonix_core::secrets::redact_config_map(Some(map)) else {
        return Vec::new();
    };
    redacted
        .into_iter()
        .map(|(key, value)| format!("{label}: {key}={value}"))
        .collect()
}

/// Go `firstNonEmpty` (describe.go:139).
fn first_non_empty(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.trim().is_empty())
        .map_or_else(String::new, |value| (*value).to_owned())
}

/// Go's `string(it.Data)`: an absent payload is the empty string, not `null`.
fn raw_text(raw: Option<&RawValue>) -> String {
    raw.map_or_else(String::new, |value| value.get().to_owned())
}
