//! The v0.x `~/.reasonix/config.json` document and what it carries forward
//! (migrate.go legacyConfig / legacyPlugins / migrateLegacyBaseURL, §10.27).

use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;

use crate::model::Config;
use crate::plugin::{
    PluginEntry, normalize_plugin_command_line, should_split_plugin_command,
    split_plugin_command_line,
};

/// The v0.x config fields this import carries forward. Dropped on purpose:
/// desktop tab state (frontend-owned) and skills (already in a shared root).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LegacyConfig {
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub lang: String,
    /// Pre-`mcpServers` `--mcp`-format strings.
    pub mcp: Vec<String>,
    pub mcp_servers: BTreeMap<String, LegacyMcpServer>,
    pub mcp_env: BTreeMap<String, BTreeMap<String, String>>,
    pub mcp_disabled: Vec<String>,
}

/// One `mcpServers` value as the TypeScript line wrote it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LegacyMcpServer {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub transport: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub disabled: bool,
}

/// The built-in endpoint DeepSeek publishes on the Anthropic wire.
const DEEPSEEK_ANTHROPIC_BASE_URL: &str = "https://api.deepseek.com/anthropic";

/// Parses a v0.x body, tolerating the byte-order mark some editors add.
pub fn parse_legacy_config(body: &[u8]) -> Result<LegacyConfig, serde_json::Error> {
    serde_json::from_slice(strip_utf8_bom(body))
}

fn strip_utf8_bom(body: &[u8]) -> &[u8] {
    if body.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &body[3..]
    } else {
        body
    }
}

/// Reads a v0.x file: absent, unreadable or malformed answers `None`, because a
/// stale legacy file must never block anything.
pub fn read_legacy_config(path: &Path) -> Option<LegacyConfig> {
    let body = reasonix_core::fileencoding::read_file_utf8(path).ok()?;
    parse_legacy_config(&body).ok()
}

/// The name a v0.x spec that carried no `name=` gets: its position, one-based.
pub fn anonymous_mcp_name(index: usize) -> String {
    format!("mcp-{}", index + 1)
}

/// One `--mcp` string to an entry (parseLegacyMCPSpec): an optional `name=`
/// prefix, then a streamable or SSE URL, else a command line.
pub fn parse_legacy_mcp_spec(raw: &str) -> Option<PluginEntry> {
    let mut body = raw.trim().to_owned();
    let mut name = String::new();
    if let Some((prefix, rest)) = legacy_spec_name(&body) {
        name = prefix;
        body = rest.trim().to_owned();
    }
    if body.is_empty() {
        return None;
    }
    let lower = body.to_lowercase();
    if lower.starts_with("streamable+http://") || lower.starts_with("streamable+https://") {
        return Some(PluginEntry {
            name,
            kind: "http".to_owned(),
            url: body["streamable+".len()..].to_owned(),
            ..PluginEntry::default()
        });
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(PluginEntry {
            name,
            kind: "sse".to_owned(),
            url: body,
            ..PluginEntry::default()
        });
    }
    let parts = split_plugin_command_line(&body).filter(|found| !found.is_empty())?;
    let entry = if should_split_plugin_command(&body, &parts[0]) {
        PluginEntry {
            name,
            command: parts[0].clone(),
            args: parts[1..].to_vec(),
            ..PluginEntry::default()
        }
    } else {
        PluginEntry {
            name,
            command: body,
            ..PluginEntry::default()
        }
    };
    Some(normalize_plugin_command_line(&entry).0)
}

/// The `name=` prefix, read as structure: a bare identifier, then `=`, then the
/// body to the end of the line.
fn legacy_spec_name(body: &str) -> Option<(String, String)> {
    if body.contains('\n') {
        return None;
    }
    let (head, rest) = body.split_once('=')?;
    let first = head.chars().next()?;
    let identifier = (first == '_' || first.is_ascii_alphabetic())
        && head
            .chars()
            .all(|ch| ch == '_' || ch == '-' || ch.is_ascii_alphanumeric());
    identifier.then(|| (head.to_owned(), rest.to_owned()))
}

/// The v0.x transport names as v1+ plugin types. stdio is the default, so it
/// answers empty and the renderer omits the field.
pub fn normalize_transport(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "http" | "streamable-http" => "http".to_owned(),
        "sse" => "sse".to_owned(),
        _ => String::new(),
    }
}

fn merge_env(
    base: &BTreeMap<String, String>,
    overlay: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = base.clone();
    out.extend(overlay.clone());
    out
}

fn first_non_empty(primary: &str, fallback: &str) -> String {
    if primary.trim().is_empty() {
        fallback.to_owned()
    } else {
        primary.to_owned()
    }
}

/// The servers the old file declared: the `mcp` list first, then `mcpServers` by
/// name. The map wins a name collision because that is what v0.x applied last,
/// and a name the old disable list — or the server itself — marked is stopped.
pub fn legacy_plugins(legacy: &LegacyConfig) -> Vec<PluginEntry> {
    let disabled: BTreeMap<&str, bool> = legacy
        .mcp_disabled
        .iter()
        .map(|name| (name.as_str(), true))
        .collect();
    let empty = BTreeMap::new();
    let mut out: Vec<PluginEntry> = Vec::new();
    let mut placed: BTreeMap<String, usize> = BTreeMap::new();
    for (i, raw) in legacy.mcp.iter().enumerate() {
        let Some(mut entry) = parse_legacy_mcp_spec(raw) else {
            continue;
        };
        if entry.name.is_empty() {
            entry.name = anonymous_mcp_name(i);
        } else if !entry.command.is_empty() {
            entry.env = merge_env(&empty, legacy.mcp_env.get(&entry.name).unwrap_or(&empty));
        }
        let off = disabled.contains_key(entry.name.as_str());
        place(&mut out, &mut placed, entry, off);
    }
    for (name, server) in &legacy.mcp_servers {
        let entry = PluginEntry {
            name: name.clone(),
            kind: normalize_transport(&first_non_empty(&server.kind, &server.transport)),
            command: server.command.clone(),
            args: server.args.clone(),
            env: merge_env(&server.env, legacy.mcp_env.get(name).unwrap_or(&empty)),
            url: server.url.clone(),
            headers: server.headers.clone(),
            ..PluginEntry::default()
        };
        let off = server.disabled || disabled.contains_key(name.as_str());
        place(&mut out, &mut placed, entry, off);
    }
    out
}

fn place(
    out: &mut Vec<PluginEntry>,
    placed: &mut BTreeMap<String, usize>,
    entry: PluginEntry,
    off: bool,
) {
    let mut entry = entry;
    if off {
        entry.auto_start = Some(false);
    }
    let (entry, _) = normalize_plugin_command_line(&entry);
    if let Some(existing) = placed.get(&entry.name).copied() {
        out[existing] = entry;
        return;
    }
    placed.insert(entry.name.clone(), out.len());
    out.push(entry);
}

/// Repoints the built-in DeepSeek entries at the endpoint the old file named:
/// the official root onto the Anthropic wire the current template uses, any
/// other address kept as the OpenAI-compatible gateway it already was.
pub fn migrate_legacy_base_url(cfg: &mut Config, base_url: &str) {
    let base_url = base_url.trim();
    if base_url.is_empty() {
        return;
    }
    let official = is_official_deepseek_openai_endpoint(base_url);
    for entry in &mut cfg.providers {
        if entry.api_key_env != "DEEPSEEK_API_KEY" {
            continue;
        }
        if official {
            entry.kind = "anthropic".to_owned();
            entry.base_url = DEEPSEEK_ANTHROPIC_BASE_URL.to_owned();
            continue;
        }
        entry.kind = "openai".to_owned();
        entry.base_url = base_url.to_owned();
        entry.thinking = String::new();
        entry.web_search = None;
        entry.supported_efforts = Vec::new();
        entry.default_effort = String::new();
        entry.model_overrides = BTreeMap::new();
    }
}

/// Whether `raw` is the official OpenAI-compatible root: scheme, host and the
/// bare or `/v1` path, with nothing else an address could carry.
pub fn is_official_deepseek_openai_endpoint(raw: &str) -> bool {
    deepseek_openai_endpoint_path(raw).is_some_and(|path| path.is_empty() || path == "/v1")
}

fn deepseek_openai_endpoint_path(raw: &str) -> Option<String> {
    let (scheme, rest) = raw.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let cut = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..cut];
    if authority.is_empty()
        || authority.contains(':')
        || authority.contains('@')
        || !authority.eq_ignore_ascii_case("api.deepseek.com")
    {
        return None;
    }
    let path = &rest[cut..];
    if path.contains('?') || path.contains('#') {
        return None;
    }
    Some(path.trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderEntry;

    fn scratch(name: &str) -> std::path::PathBuf {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/legacy")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn server(command: &str) -> LegacyMcpServer {
        LegacyMcpServer {
            command: command.to_owned(),
            ..LegacyMcpServer::default()
        }
    }

    #[test]
    fn the_document_reads_the_shape_the_old_line_wrote() {
        let body =
            br#"{"apiKey":"sk-1","baseUrl":"https://api.deepseek.com","model":"deepseek-chat",
            "lang":"zh","mcp":["npx -y a"],"mcpServers":{"fs":{"command":"mcp-server-filesystem"}},
            "mcpEnv":{"fs":{"K":"V"}},"mcpDisabled":["gone"]}"#;
        let legacy = parse_legacy_config(body).unwrap();
        assert_eq!(legacy.api_key, "sk-1");
        assert_eq!(legacy.base_url, "https://api.deepseek.com");
        assert_eq!(legacy.model, "deepseek-chat");
        assert_eq!(legacy.lang, "zh");
        assert_eq!(legacy.mcp, vec!["npx -y a".to_owned()]);
        assert_eq!(legacy.mcp_servers["fs"].command, "mcp-server-filesystem");
        assert_eq!(legacy.mcp_env["fs"]["K"], "V");
        assert_eq!(legacy.mcp_disabled, vec!["gone".to_owned()]);
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_the_document() {
        let mut body = vec![0xEF, 0xBB, 0xBF];
        body.extend_from_slice(br#"{"model":"m"}"#);
        assert_eq!(parse_legacy_config(&body).unwrap().model, "m");
    }

    #[test]
    fn an_absent_or_malformed_file_reads_as_nothing() {
        assert_eq!(read_legacy_config(Path::new("no/such/config.json")), None);
        let dir = scratch("malformed");
        let path = dir.join("config.json");
        std::fs::write(&path, b"{ not json").unwrap();
        assert_eq!(read_legacy_config(&path), None);
    }

    #[test]
    fn a_streamable_url_becomes_http_and_a_plain_one_sse() {
        let http = parse_legacy_mcp_spec("streamable+https://x/mcp").unwrap();
        assert_eq!(http.kind, "http");
        assert_eq!(http.url, "https://x/mcp");
        let sse = parse_legacy_mcp_spec("HTTP://x/sse").unwrap();
        assert_eq!(sse.kind, "sse");
        assert_eq!(
            sse.url, "HTTP://x/sse",
            "the test is case-folded, the value is kept as written"
        );
    }

    #[test]
    fn a_named_spec_keeps_its_prefix_and_an_anonymous_name_is_the_position() {
        let named = parse_legacy_mcp_spec("tools=npx -y @a/b").unwrap();
        assert_eq!(named.name, "tools");
        assert_eq!(named.command, "npx");
        assert_eq!(named.args, vec!["-y".to_owned(), "@a/b".to_owned()]);
        assert_eq!(anonymous_mcp_name(0), "mcp-1");
        assert_eq!(anonymous_mcp_name(2), "mcp-3");
    }

    #[test]
    fn a_prefix_that_is_not_an_identifier_is_part_of_the_command() {
        let entry = parse_legacy_mcp_spec("2fa=run").unwrap();
        assert_eq!(entry.name, "", "a name cannot start with a digit");
        assert_eq!(entry.command, "2fa=run");
        assert!(parse_legacy_mcp_spec("   ").is_none());
        assert!(parse_legacy_mcp_spec("name=").is_none());
    }

    #[test]
    fn the_map_wins_a_name_collision_and_orders_after_the_list() {
        let legacy = LegacyConfig {
            mcp: vec!["dup=first-cmd".to_owned()],
            mcp_servers: BTreeMap::from([
                ("zeta".to_owned(), server("z")),
                ("dup".to_owned(), server("second-cmd")),
            ]),
            ..Default::default()
        };
        let out = legacy_plugins(&legacy);
        assert_eq!(
            out.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["dup", "zeta"]
        );
        assert_eq!(
            out[0].command, "second-cmd",
            "mcpServers overrides the mcp list, matching v0.x"
        );
    }

    #[test]
    fn a_disabled_name_starts_stopped_whether_list_or_map_named_it() {
        let legacy = LegacyConfig {
            mcp: vec!["off=npx -y a".to_owned()],
            mcp_servers: BTreeMap::from([(
                "off2".to_owned(),
                LegacyMcpServer {
                    command: "cmd".to_owned(),
                    disabled: true,
                    ..Default::default()
                },
            )]),
            mcp_disabled: vec!["off".to_owned()],
            ..Default::default()
        };
        let out = legacy_plugins(&legacy);
        assert_eq!(out[0].auto_start, Some(false));
        assert_eq!(out[1].auto_start, Some(false));
    }

    #[test]
    fn mcp_env_overlays_the_specs_own_env() {
        let legacy = LegacyConfig {
            mcp: vec!["fs=npx -y a".to_owned()],
            mcp_env: BTreeMap::from([(
                "fs".to_owned(),
                BTreeMap::from([("K".to_owned(), "V".to_owned())]),
            )]),
            ..Default::default()
        };
        assert_eq!(legacy_plugins(&legacy)[0].env["K"], "V");

        let mut with_env = server("cmd");
        with_env.env = BTreeMap::from([("K".to_owned(), "old".to_owned())]);
        let legacy = LegacyConfig {
            mcp_servers: BTreeMap::from([("srv".to_owned(), with_env)]),
            mcp_env: BTreeMap::from([(
                "srv".to_owned(),
                BTreeMap::from([("K".to_owned(), "new".to_owned())]),
            )]),
            ..Default::default()
        };
        assert_eq!(
            legacy_plugins(&legacy)[0].env["K"],
            "new",
            "mcpEnv wins, as v0.x did"
        );
    }

    #[test]
    fn the_transport_names_collapse_to_what_the_renderer_wants() {
        assert_eq!(normalize_transport(" Streamable-HTTP "), "http");
        assert_eq!(normalize_transport("SSE"), "sse");
        assert_eq!(normalize_transport("stdio"), "", "the default is omitted");
        assert_eq!(normalize_transport(""), "");
        let legacy = LegacyConfig {
            mcp_servers: BTreeMap::from([(
                "t".to_owned(),
                LegacyMcpServer {
                    transport: "sse".to_owned(),
                    url: "u".to_owned(),
                    ..Default::default()
                },
            )]),
            ..Default::default()
        };
        assert_eq!(
            legacy_plugins(&legacy)[0].kind,
            "sse",
            "the older transport key names the same thing"
        );
    }

    #[test]
    fn the_official_endpoint_is_the_root_or_v1_and_nothing_else() {
        assert!(is_official_deepseek_openai_endpoint(
            "https://api.deepseek.com"
        ));
        assert!(is_official_deepseek_openai_endpoint(
            "https://api.deepseek.com/"
        ));
        assert!(is_official_deepseek_openai_endpoint(
            "https://API.DeepSeek.COM/v1"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "http://api.deepseek.com/v1"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "https://api.deepseek.com/anthropic"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "https://api.deepseek.com:8443/v1"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "https://user@api.deepseek.com/v1"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "https://api.deepseek.com/v1?key=1"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "https://api.deepseek.com/v1#x"
        ));
        assert!(!is_official_deepseek_openai_endpoint(
            "https://deepseek.com/v1"
        ));
        assert!(!is_official_deepseek_openai_endpoint("api.deepseek.com/v1"));
    }

    fn two_providers() -> Config {
        let mut cfg = Config::builtin_defaults();
        cfg.providers = vec![
            ProviderEntry {
                name: "deepseek".to_owned(),
                api_key_env: "DEEPSEEK_API_KEY".to_owned(),
                kind: "openai".to_owned(),
                base_url: "https://api.deepseek.com".to_owned(),
                thinking: "enabled".to_owned(),
                web_search: Some(true),
                supported_efforts: vec!["high".to_owned()],
                default_effort: "high".to_owned(),
                model_overrides: BTreeMap::from([(
                    "m".to_owned(),
                    crate::provider::ProviderModelOverride::default(),
                )]),
                ..Default::default()
            },
            ProviderEntry {
                name: "relay".to_owned(),
                api_key_env: "RELAY_KEY".to_owned(),
                base_url: "https://relay.internal".to_owned(),
                ..Default::default()
            },
        ];
        cfg
    }

    #[test]
    fn an_official_url_moves_the_deepseek_entries_onto_the_anthropic_wire() {
        let mut cfg = two_providers();
        migrate_legacy_base_url(&mut cfg, "https://api.deepseek.com/v1");
        let deep = &cfg.providers[0];
        assert_eq!(deep.kind, "anthropic");
        assert_eq!(deep.base_url, DEEPSEEK_ANTHROPIC_BASE_URL);
        assert_eq!(
            deep.thinking, "enabled",
            "the official route keeps what the template declared"
        );
        assert_eq!(
            cfg.providers[1].base_url, "https://relay.internal",
            "an entry with its own key env is not the user's DeepSeek one"
        );
    }

    #[test]
    fn a_custom_gateway_keeps_openai_and_clears_the_anthropic_defaults() {
        let mut cfg = two_providers();
        migrate_legacy_base_url(&mut cfg, "https://gateway.internal/v1");
        let deep = &cfg.providers[0];
        assert_eq!(deep.kind, "openai");
        assert_eq!(deep.base_url, "https://gateway.internal/v1");
        assert!(deep.thinking.is_empty());
        assert_eq!(deep.web_search, None);
        assert!(deep.supported_efforts.is_empty());
        assert!(deep.default_effort.is_empty());
        assert!(deep.model_overrides.is_empty());
    }

    #[test]
    fn a_blank_url_changes_nothing() {
        let cfg = two_providers();
        let mut same = cfg.clone();
        migrate_legacy_base_url(&mut same, "   ");
        assert_eq!(cfg, same);
    }
}
