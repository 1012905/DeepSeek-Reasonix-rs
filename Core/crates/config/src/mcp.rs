//! `.mcp.json` load, merge, upsert and remove (docs/contracts/config.md §10.21;
//! mcpjson.go), plus the source routing and install/remove orchestration for
//! MCP entries (edit.go: `MCPConfigPathForEntry`, `UpsertPluginInSourceForRoot`,
//! `InstallUserPluginForRoot`, `removePluginFromSourceForRootLocked`,
//! `RemovePluginFromEffectiveSourceForRoot`).
//!
//! The project-root `.mcp.json` is Claude Code compatible: an `mcpServers` map
//! whose specs map field-for-field onto `PluginEntry`. This slice parses the
//! document, merges it over the TOML-declared plugins, and rewrites one server
//! while preserving unrelated top-level fields and unknown per-server fields.
//! The activation store itself lives outside this crate: the install path
//! reaches it through the `activate` closure parameter, so the restore-on-failure
//! ordering can be exercised with a recording closure.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use reasonix_core::fileencoding::read_file_utf8;
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::legacy::{LegacySourceError, apply_config_source_edits, plan_legacy_mcp_disable};
use crate::model::Config;
use crate::plugin::{
    PluginEntry, PluginSource, merge_disabled_tool_policies, normalize_plugin_command_line,
    plugin_entry_by_name, validate_disabled_tools,
};
use crate::render_scope::render_string_array;
use crate::roots::RootEnv;
use crate::surgery::{remove_toml_section, replace_toml_section};
use crate::toml_lex::quote_toml_string;
use crate::write::{WriteError, write_config_file};

/// The project-root file Claude Code calls `.mcp.json`.
pub const MCP_JSON_FILE: &str = ".mcp.json";

/// Why a `.mcp.json` document could not be parsed or rewritten.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum McpJsonError {
    /// The body is not valid JSON, or is not an object where one was expected.
    #[error("mcp config: {message}")]
    Parse { message: String },
    /// `mcpServers` is present but is not an object.
    #[error("mcp config: mcpServers must be an object")]
    ServersNotObject,
    /// One named server entry is present but is not an object.
    #[error("mcp config: server {name:?} is not an object")]
    ServerNotObject { name: String },
    /// The entry fails transport or field validation.
    #[error("plugin {name:?}: {message}")]
    Plugin { name: String, message: String },
}

/// One `mcpServers` spec, mirroring the subset of `PluginEntry` the JSON file
/// carries (mcpjson.go mcpServerSpec).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct McpServerSpec {
    #[serde(rename = "type")]
    kind: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    url: String,
    headers: BTreeMap<String, String>,
    startup_timeout_seconds: i64,
    call_timeout_seconds: i64,
    tool_timeout_seconds: BTreeMap<String, i64>,
    disabled_tools: Vec<String>,
    auto_start: Option<bool>,
    #[serde(rename = "alwaysLoad")]
    always_load: bool,
}

fn spec_to_entry(name: &str, spec: McpServerSpec) -> PluginEntry {
    let mut entry = PluginEntry {
        name: name.to_owned(),
        kind: spec.kind,
        command: spec.command,
        args: spec.args,
        env: spec.env,
        url: spec.url,
        headers: spec.headers,
        startup_timeout_seconds: spec.startup_timeout_seconds,
        call_timeout_seconds: spec.call_timeout_seconds,
        tool_timeout_seconds: spec.tool_timeout_seconds,
        disabled_tools: spec.disabled_tools,
        auto_start: spec.auto_start,
        ..PluginEntry::default()
    };
    if spec.always_load {
        entry.load = "always".to_owned();
    }
    let (normalized, _) = normalize_plugin_command_line(&entry);
    normalized
}

/// One server map to tagged entries, sorted by name (mcpjson.go
/// specsToEntries): a map read from another tool's file has no order of its own.
pub(crate) fn specs_to_entries(
    specs: &BTreeMap<String, McpServerSpec>,
    source: PluginSource,
) -> Vec<PluginEntry> {
    specs
        .iter()
        .map(|(name, spec)| {
            let mut entry = spec_to_entry(name, spec.clone());
            entry.source = source;
            entry
        })
        .collect()
}

/// Validates an entry by transport (edit.go validatePlugin). Empty type means
/// stdio.
pub fn validate_plugin(entry: &PluginEntry) -> Result<(), McpJsonError> {
    let name = entry.name.trim().to_owned();
    if name.is_empty() {
        return Err(McpJsonError::Plugin {
            name: String::new(),
            message: "name is required".to_owned(),
        });
    }
    if entry.startup_timeout_seconds < 0 {
        return Err(McpJsonError::Plugin {
            name: name.clone(),
            message: format!(
                "startup_timeout_seconds must be >= 0, got {}",
                entry.startup_timeout_seconds
            ),
        });
    }
    if entry.call_timeout_seconds < 0 {
        return Err(McpJsonError::Plugin {
            name: name.clone(),
            message: format!(
                "call_timeout_seconds must be >= 0, got {}",
                entry.call_timeout_seconds
            ),
        });
    }
    for (tool, seconds) in &entry.tool_timeout_seconds {
        if tool.trim().is_empty() {
            return Err(McpJsonError::Plugin {
                name: name.clone(),
                message: "tool_timeout_seconds contains an empty tool name".to_owned(),
            });
        }
        if *seconds < 0 {
            return Err(McpJsonError::Plugin {
                name: name.clone(),
                message: format!("tool_timeout_seconds[{tool:?}] must be >= 0, got {seconds}"),
            });
        }
    }
    match entry.kind.trim().to_lowercase().as_str() {
        "" | "stdio" => {
            if entry.command.trim().is_empty() {
                return Err(McpJsonError::Plugin {
                    name,
                    message: "command is required for a stdio server".to_owned(),
                });
            }
        }
        "http" | "sse" | "streamable-http" => {
            if entry.url.trim().is_empty() {
                return Err(McpJsonError::Plugin {
                    name,
                    message: format!("url is required for a {} server", entry.kind.trim()),
                });
            }
        }
        other => {
            return Err(McpJsonError::Plugin {
                name,
                message: format!("unknown type {other:?} (want stdio|http|sse)"),
            });
        }
    }
    if let Some(message) = validate_disabled_tools(entry) {
        return Err(McpJsonError::Plugin { name, message });
    }
    Ok(())
}

fn specs_map(value: &Value) -> Option<&Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

/// Parses a Claude-compatible `mcpServers` document (mcpjson.go
/// ParseMCPServersJSON). A bare server map (what a user copies out of a larger
/// document) is accepted too. Specs with neither command nor URL are dropped;
/// an empty result is an error. Entries are sorted by name for a stable
/// connection order; `source` is left unset because the caller owns it.
pub fn parse_mcp_servers_json(body: &str) -> Result<Vec<PluginEntry>, McpJsonError> {
    let wrapper: Value = serde_json::from_str(body).map_err(|error| McpJsonError::Parse {
        message: error.to_string(),
    })?;

    let mut specs: Vec<(String, McpServerSpec)> = Vec::new();
    let mut wrapped = false;
    if let Some(servers) = wrapper.get("mcpServers").and_then(specs_map) {
        wrapped = true;
        for (name, raw) in servers {
            if raw.is_null() {
                continue;
            }
            let spec: McpServerSpec =
                serde_json::from_value(raw.clone()).map_err(|error| McpJsonError::Parse {
                    message: error.to_string(),
                })?;
            specs.push((name.clone(), spec));
        }
    }
    if !wrapped {
        let bare: Map<String, Value> =
            serde_json::from_str(body).map_err(|error| McpJsonError::Parse {
                message: error.to_string(),
            })?;
        for (name, raw) in bare {
            if raw.is_null() {
                continue;
            }
            let spec: McpServerSpec =
                serde_json::from_value(raw).map_err(|error| McpJsonError::Parse {
                    message: error.to_string(),
                })?;
            specs.push((name, spec));
        }
    }

    // Either shape needs a command or URL to describe an installable server.
    specs.retain(|(_, spec)| !spec.command.is_empty() || !spec.url.is_empty());
    if specs.is_empty() {
        return Err(McpJsonError::Parse {
            message: "no MCP server found in this JSON".to_owned(),
        });
    }

    specs.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(specs
        .into_iter()
        .map(|(name, spec)| spec_to_entry(&name, spec))
        .collect())
}

/// Reads the raw document and its `mcpServers` map, preserving every unknown
/// top-level field (mcpjson.go readMCPJSONRaw). A missing or null `mcpServers`
/// yields an empty map; an object is expected.
pub fn read_mcp_json_raw(body: &str) -> Result<(Value, Map<String, Value>), McpJsonError> {
    let root: Value = serde_json::from_str(body).map_err(|error| McpJsonError::Parse {
        message: error.to_string(),
    })?;
    let root = match root {
        Value::Null => Value::Object(Map::new()),
        Value::Object(_) => root,
        other => {
            return Err(McpJsonError::Parse {
                message: format!("document must be an object, got {other}"),
            });
        }
    };
    let mut servers = Map::new();
    if let Some(raw) = root.get("mcpServers") {
        match raw {
            Value::Null => {}
            Value::Object(map) => servers = map.clone(),
            _ => return Err(McpJsonError::ServersNotObject),
        }
    }
    Ok((root, servers))
}

fn set_string(server: &mut Map<String, Value>, key: &str, value: &str) {
    if value.is_empty() {
        server.remove(key);
        return;
    }
    server.insert(key.to_owned(), Value::String(value.to_owned()));
}

fn set_string_array(server: &mut Map<String, Value>, key: &str, values: &[String]) {
    if values.is_empty() {
        server.remove(key);
        return;
    }
    server.insert(
        key.to_owned(),
        Value::Array(values.iter().map(|v| Value::String(v.clone())).collect()),
    );
}

fn set_string_map(server: &mut Map<String, Value>, key: &str, values: &BTreeMap<String, String>) {
    if values.is_empty() {
        server.remove(key);
        return;
    }
    let map: Map<String, Value> = values
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    server.insert(key.to_owned(), Value::Object(map));
}

fn set_int(server: &mut Map<String, Value>, key: &str, value: i64) {
    if value <= 0 {
        server.remove(key);
        return;
    }
    server.insert(key.to_owned(), Value::from(value));
}

fn set_int_map(server: &mut Map<String, Value>, key: &str, values: &BTreeMap<String, i64>) {
    let clean: Map<String, Value> = values
        .iter()
        .filter(|(k, v)| !k.trim().is_empty() && **v > 0)
        .map(|(k, v)| (k.clone(), Value::from(*v)))
        .collect();
    if clean.is_empty() {
        server.remove(key);
        return;
    }
    server.insert(key.to_owned(), Value::Object(clean));
}

fn set_bool(server: &mut Map<String, Value>, key: &str, value: Option<bool>) {
    match value {
        Some(flag) => {
            server.insert(key.to_owned(), Value::Bool(flag));
        }
        None => {
            server.remove(key);
        }
    }
}

/// Removes Reasonix's retired per-tool `approval_mode` while keeping fields
/// owned by other MCP clients (mcpjson.go removeMCPJSONApprovalModes). A tool
/// whose only field was the approval mode drops out entirely.
fn remove_approval_modes(server: &mut Map<String, Value>) -> Result<(), McpJsonError> {
    let Some(raw_tools) = server.get("tools") else {
        return Ok(());
    };
    let Value::Object(tools) = raw_tools else {
        return Err(McpJsonError::Parse {
            message: "tools must be an object".to_owned(),
        });
    };
    let mut next_tools = Map::new();
    for (name, raw) in tools {
        let Some(fields) = specs_map(raw).cloned() else {
            next_tools.insert(name.clone(), raw.clone());
            continue;
        };
        let mut fields = fields;
        fields.remove("approval_mode");
        if fields.is_empty() {
            continue;
        }
        next_tools.insert(name.clone(), Value::Object(fields));
    }
    if next_tools.is_empty() {
        server.remove("tools");
    } else {
        server.insert("tools".to_owned(), Value::Object(next_tools));
    }
    Ok(())
}

/// Writes one entry into a server object, dropping transport-specific fields
/// and retired approval settings (mcpjson.go applyPluginEntryToMCPJSONServer).
pub fn apply_entry_to_server(
    server: &mut Map<String, Value>,
    entry: &PluginEntry,
) -> Result<(), McpJsonError> {
    let transport = entry.kind.trim().to_lowercase();
    let transport = if transport.is_empty() {
        "stdio"
    } else {
        transport.as_str()
    };

    if transport == "stdio" {
        server.remove("type");
        set_string(server, "command", entry.command.trim());
        set_string_array(server, "args", &entry.args);
        set_string_map(server, "env", &entry.env);
        server.remove("url");
        server.remove("headers");
    } else {
        set_string(server, "type", transport);
        set_string(server, "url", entry.url.trim());
        set_string_map(server, "headers", &entry.headers);
        set_string_map(server, "env", &entry.env);
        server.remove("command");
        server.remove("args");
    }

    set_int(
        server,
        "startup_timeout_seconds",
        entry.startup_timeout_seconds,
    );
    set_int(server, "call_timeout_seconds", entry.call_timeout_seconds);
    set_int_map(server, "tool_timeout_seconds", &entry.tool_timeout_seconds);
    set_string_array(server, "disabled_tools", &entry.disabled_tools);

    // The removed per-tool reader list is accepted on load for compatibility
    // but never persisted; the other retired approval fields disappear here too.
    server.remove("trusted_read_only_tools");
    server.remove("default_tools_approval_mode");
    server.remove("approvals_reviewer");
    set_bool(server, "auto_start", entry.auto_start);
    remove_approval_modes(server)
}

fn write_root(root: &Value) -> Result<String, McpJsonError> {
    let mut out = serde_json::to_string_pretty(root).map_err(|error| McpJsonError::Parse {
        message: error.to_string(),
    })?;
    out.push('\n');
    Ok(out)
}

/// Writes one server into a `.mcp.json` body, preserving unrelated top-level
/// and unknown per-server fields (mcpjson.go UpsertMCPJSONPlugin, in-memory
/// half). Returns the rewritten body and whether the server was new.
pub fn upsert_mcp_json_server(
    body: &str,
    entry: &PluginEntry,
) -> Result<(String, bool), McpJsonError> {
    let (entry, _) = normalize_plugin_command_line(entry);
    validate_plugin(&entry)?;

    let (mut root, mut servers) = read_mcp_json_raw(body)?;
    let existed = servers.contains_key(&entry.name);

    let mut server = match servers.get(&entry.name) {
        Some(raw) => specs_map(raw)
            .cloned()
            .ok_or_else(|| McpJsonError::ServerNotObject {
                name: entry.name.clone(),
            })?,
        None => Map::new(),
    };
    apply_entry_to_server(&mut server, &entry)?;
    servers.insert(entry.name.clone(), Value::Object(server));
    root["mcpServers"] = Value::Object(servers);

    let out = write_root(&root)?;
    Ok((out, !existed))
}

/// Removes one server from a `.mcp.json` body (mcpjson.go RemoveMCPJSONPlugin,
/// in-memory half). A missing entry leaves the body unchanged and reports
/// `false`; only the target server is dropped.
pub fn remove_mcp_json_server(body: &str, name: &str) -> Result<(String, bool), McpJsonError> {
    let (mut root, mut servers) = read_mcp_json_raw(body)?;
    if !servers.contains_key(name) {
        return Ok((body.to_owned(), false));
    }
    servers.remove(name);
    root["mcpServers"] = Value::Object(servers);
    let out = write_root(&root)?;
    Ok((out, true))
}

/// Appends `.mcp.json` servers the TOML config did not declare
/// (mcpjson.go mergeMCPJSON). On a name collision the declared plugin usually
/// wins, but a project-scoped `.mcp.json` entry replaces a non-project declared
/// entry wholesale; a project-scoped declared entry stays authoritative over
/// a global incoming entry. The `disabled_tools` lists are unioned first in
/// every branch so a later source cannot re-enable a restriction.
pub fn merge_mcp_json(declared: &[PluginEntry], incoming: Vec<PluginEntry>) -> Vec<PluginEntry> {
    let mut out = declared.to_vec();
    let mut index: BTreeMap<String, usize> = BTreeMap::new();
    for (i, plugin) in out.iter().enumerate() {
        index.insert(plugin.name.clone(), i);
    }
    for mut entry in incoming {
        match index.get(&entry.name) {
            Some(&i) => {
                entry.disabled_tools =
                    merge_disabled_tool_policies(&out[i].disabled_tools, &entry.disabled_tools);
                if entry.source == PluginSource::ProjectMcpJson
                    && !out[i].source.is_project_scoped()
                {
                    out[i] = entry;
                } else {
                    out[i].disabled_tools = entry.disabled_tools;
                }
            }
            None => {
                index.insert(entry.name.clone(), out.len());
                out.push(entry);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Source routing and install/remove orchestration (edit.go).
// ---------------------------------------------------------------------------

const PROJECT_CONFIG_FILE: &str = "reasonix.toml";

/// Go `resolveRoot`: an empty or `.` root stays at the current directory;
/// anything else is cleaned.
fn clean_root(root: &Path) -> PathBuf {
    let text = root.to_string_lossy();
    if text.trim().is_empty() || text.trim() == "." {
        PathBuf::from(".")
    } else {
        crate::paths::clean_path(root)
    }
}

/// Go `ProjectConfigPaths`: the root-level `reasonix.toml`, then the nested
/// `.reasonix-rs/reasonix.toml`, in precedence order.
pub fn project_config_paths(root: &Path) -> Vec<PathBuf> {
    let root = clean_root(root);
    vec![
        root.join(PROJECT_CONFIG_FILE),
        root.join(".reasonix-rs").join(PROJECT_CONFIG_FILE),
    ]
}

/// Go `ProjectConfigPath`: an existing higher-priority candidate wins; only
/// absence falls through to the nested copy; the root-level path stays as the
/// creation target when neither exists. A non-NotFound stat error keeps the
/// higher-priority path, matching the Lstat probe.
pub fn project_config_path(root: &Path) -> PathBuf {
    let candidates = project_config_paths(root);
    for candidate in &candidates {
        let present = !matches!(
            std::fs::symlink_metadata(candidate),
            Err(err) if err.kind() == io::ErrorKind::NotFound
        );
        if present {
            return candidate.clone();
        }
    }
    candidates[0].clone()
}

/// The project `.mcp.json` path: `<root>/.mcp.json` (mcpjson.go `mcpJSONFile`).
pub fn project_mcp_json_path(root: &Path) -> PathBuf {
    clean_root(root).join(MCP_JSON_FILE)
}

/// Every competing source path an install or effective-source removal must
/// hold at once, deduplicated (edit.go `mcpConfigSourcePathsForRoot`).
pub fn mcp_source_paths_for_root(binding: &RootEnv, root: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut add = |path: PathBuf| {
        if path.as_os_str().is_empty() {
            return;
        }
        let path = crate::paths::clean_path(&path);
        if !paths
            .iter()
            .any(|seen| crate::roots::same_path(seen, &path))
        {
            paths.push(path);
        }
    };
    for candidate in binding.user_config_candidate_paths() {
        add(candidate);
    }
    for candidate in project_config_paths(root) {
        add(candidate);
    }
    add(project_mcp_json_path(root));
    add(binding.legacy_config_path());
    paths
}

/// Where an entry's writable source lives (edit.go `MCPConfigPathForEntry`).
/// Package entries have no writable path and answer the empty path.
pub fn mcp_config_path_for_entry(binding: &RootEnv, root: &Path, entry: &PluginEntry) -> PathBuf {
    match entry.source {
        PluginSource::ProjectConfig => project_config_path(root),
        PluginSource::ProjectMcpJson => project_mcp_json_path(root),
        PluginSource::UserConfig => {
            for candidate in binding.user_config_candidate_paths() {
                if plugin_in_toml_file(&candidate, &entry.name) {
                    return candidate;
                }
            }
            binding.user_config_path()
        }
        PluginSource::LegacyUserConfig => binding.legacy_config_path(),
        PluginSource::PluginPackage => PathBuf::new(),
        PluginSource::Unknown | PluginSource::ClaudeLocal | PluginSource::ClaudeUser => {
            if let Some(path) = plugin_toml_source_path(binding, root, &entry.name) {
                return path;
            }
            let json = project_mcp_json_path(root);
            if plugin_in_mcp_json_file(&json, &entry.name) {
                return json;
            }
            binding.user_config_path()
        }
    }
}

fn plugin_toml_source_path(binding: &RootEnv, root: &Path, name: &str) -> Option<PathBuf> {
    let mut candidates = vec![project_config_path(root)];
    candidates.extend(binding.user_config_candidate_paths());
    candidates
        .into_iter()
        .find(|path| plugin_in_toml_file(path, name))
}

fn plugin_in_toml_file(path: &Path, name: &str) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let Ok(config) = Config::load(&[path.to_path_buf()]) else {
        return false;
    };
    config.plugins.iter().any(|plugin| plugin.name == name)
}

fn plugin_in_mcp_json_file(path: &Path, name: &str) -> bool {
    let Ok(bytes) = read_file_utf8(path) else {
        return false;
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return false;
    };
    let Ok(entries) = parse_mcp_servers_json(&text) else {
        return false;
    };
    entries.iter().any(|plugin| plugin.name == name)
}

/// Why a source-routed MCP upsert, install or removal could not be applied.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum McpSourceError {
    #[error("MCP server {name:?} is managed by an installed plugin package")]
    ManagedByPackage { name: String },

    #[error(
        "MCP server {name:?} is already configured by {configured_source}; edit or remove that declaration before installing a global server with the same name"
    )]
    AlreadyConfigured {
        name: String,
        configured_source: String,
    },

    #[error("cannot resolve user config path")]
    EmptyUserConfigPath,

    #[error("install MCP server: {0}")]
    InstallLock(#[source] crate::edit_lock::EditLockError),

    #[error("remove effective MCP server: {0}")]
    RemoveLock(#[source] crate::edit_lock::EditLockError),

    #[error("lock MCP source: {0}")]
    SourceLock(#[source] crate::edit_lock::EditLockError),

    #[error(transparent)]
    Write(#[from] WriteError),

    #[error(transparent)]
    Json(#[from] McpJsonError),

    #[error(transparent)]
    Mutator(#[from] crate::mutator::MutatorError),

    #[error(transparent)]
    Legacy(#[from] LegacySourceError),

    #[error("read config {path:?}: {source}")]
    Read { path: PathBuf, source: io::Error },

    #[error("decode config {path:?}: {message}")]
    Decode { path: PathBuf, message: String },
}

/// Outcome of an install whose activation step lives outside this crate.
#[derive(Debug)]
#[non_exhaustive]
pub enum InstallPluginError<E: std::fmt::Display + std::fmt::Debug> {
    /// A source-level failure: conflict, lock, load, write or validation.
    Source(McpSourceError),
    /// Activation refused, and the optional config restore after it.
    Activation {
        activation: E,
        restore: Option<McpSourceError>,
    },
}

impl<E: std::fmt::Display + std::fmt::Debug> From<McpSourceError> for InstallPluginError<E> {
    fn from(error: McpSourceError) -> Self {
        Self::Source(error)
    }
}

impl<E: std::fmt::Display + std::fmt::Debug> std::fmt::Display for InstallPluginError<E> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Source(error) => write!(formatter, "{error}"),
            Self::Activation {
                activation,
                restore,
            } => {
                write!(formatter, "activation failed: {activation}")?;
                if let Some(restore) = restore {
                    write!(formatter, "; restore MCP server config: {restore}")?;
                }
                Ok(())
            }
        }
    }
}

impl<E: std::fmt::Display + std::fmt::Debug> std::error::Error for InstallPluginError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Source(error) => Some(error),
            Self::Activation { .. } => None,
        }
    }
}

/// Upserts one entry into the source its provenance names (edit.go
/// `UpsertPluginInSourceForRoot`). Package entries refuse; an unrouted entry
/// falls back to the user config path and is tagged `UserConfig`.
pub fn upsert_plugin_in_source_for_root(
    binding: &RootEnv,
    root: &Path,
    mut entry: PluginEntry,
) -> Result<PathBuf, McpSourceError> {
    let path = mcp_config_path_for_entry(binding, root, &entry);
    match entry.source {
        PluginSource::ProjectMcpJson => {
            let _locks = lock_sources(
                binding,
                std::slice::from_ref(&path),
                McpSourceError::SourceLock,
            )?;
            upsert_mcp_json_file(&path, &entry)?;
            Ok(path)
        }
        PluginSource::PluginPackage => Err(McpSourceError::ManagedByPackage {
            name: entry.name.clone(),
        }),
        PluginSource::ProjectConfig => {
            let _locks = lock_sources(
                binding,
                std::slice::from_ref(&path),
                McpSourceError::SourceLock,
            )?;
            upsert_toml_plugin(binding, &path, &entry)?;
            Ok(path)
        }
        _ => {
            let fallback = binding.user_config_path();
            if fallback.as_os_str().is_empty() {
                return Err(McpSourceError::EmptyUserConfigPath);
            }
            entry.source = PluginSource::UserConfig;
            let _locks = lock_sources(
                binding,
                std::slice::from_ref(&fallback),
                McpSourceError::SourceLock,
            )?;
            upsert_toml_plugin(binding, &fallback, &entry)?;
            Ok(fallback)
        }
    }
}

/// Removes the effective entry of `name` from the source that declares it
/// (edit.go `RemovePluginFromEffectiveSourceForRoot`). Returns the entry,
/// whether a source changed, and the path that held it.
pub fn remove_plugin_from_effective_source_for_root(
    binding: &RootEnv,
    root: &Path,
    effective: &[PluginEntry],
    name: &str,
) -> Result<(PluginEntry, bool, PathBuf), McpSourceError> {
    let paths = mcp_source_paths_for_root(binding, root);
    let _locks = lock_sources(binding, &paths, McpSourceError::RemoveLock)?;
    let name = name.trim();
    let Some(entry) = plugin_entry_by_name(effective, name) else {
        return Ok((PluginEntry::default(), false, PathBuf::new()));
    };
    let path = mcp_config_path_for_entry(binding, root, entry);
    let (removed, path) = remove_plugin_from_source_for_root_locked(binding, entry, &path)?;
    Ok((entry.clone(), removed, path))
}

fn remove_plugin_from_source_for_root_locked(
    binding: &RootEnv,
    entry: &PluginEntry,
    path: &Path,
) -> Result<(bool, PathBuf), McpSourceError> {
    match entry.source {
        PluginSource::ProjectMcpJson => {
            let removed = remove_mcp_json_file(path, &entry.name)?;
            Ok((removed, path.to_path_buf()))
        }
        PluginSource::PluginPackage => Err(McpSourceError::ManagedByPackage {
            name: entry.name.clone(),
        }),
        PluginSource::LegacyUserConfig => {
            let Some(edit) = plan_legacy_mcp_disable(path, &entry.name)? else {
                return Ok((false, path.to_path_buf()));
            };
            apply_config_source_edits(&[edit])?;
            Ok((true, path.to_path_buf()))
        }
        _ => {
            let mut cfg = load_strict(path)?;
            if !cfg.remove_plugin(&entry.name) {
                return Ok((false, path.to_path_buf()));
            }
            save_toml_plugins(binding, path, &cfg)?;
            Ok((true, path.to_path_buf()))
        }
    }
}

/// Installs a global server: every competing source is locked, a same-named
/// non-user/non-legacy declaration refuses with the reference's exact text, the
/// user config is saved, then the `activate` closure registers the server in
/// the runtime store. A failing activation restores the previous entry, or
/// removes the newly installed one, instead of leaving the file half-installed
/// (edit.go `InstallUserPluginForRoot`). The activation store itself lives
/// outside this crate: it is reached only through the closure.
pub fn install_user_plugin_for_root<E, F>(
    binding: &RootEnv,
    root: &Path,
    effective: &[PluginEntry],
    mut entry: PluginEntry,
    force_enable: bool,
    activate: F,
) -> Result<PathBuf, InstallPluginError<E>>
where
    F: FnOnce(&PluginEntry, bool) -> Result<(), E>,
    E: std::fmt::Display + std::fmt::Debug,
{
    entry.source = PluginSource::UserConfig;
    let paths = mcp_source_paths_for_root(binding, root);
    let _locks = lock_sources(binding, &paths, McpSourceError::InstallLock)
        .map_err(InstallPluginError::Source)?;

    for configured in effective {
        if configured.name != entry.name {
            continue;
        }
        if configured.source != PluginSource::UserConfig
            && configured.source != PluginSource::LegacyUserConfig
        {
            return Err(InstallPluginError::Source(
                McpSourceError::AlreadyConfigured {
                    name: entry.name.clone(),
                    configured_source: configured.source.as_str().to_owned(),
                },
            ));
        }
        break;
    }

    let path = binding.user_config_path();
    if path.as_os_str().is_empty() {
        return Err(InstallPluginError::Source(
            McpSourceError::EmptyUserConfigPath,
        ));
    }
    let mut cfg = load_strict(&path)?;
    let previous = cfg
        .plugins
        .iter()
        .find(|plugin| plugin.name == entry.name)
        .cloned();
    cfg.upsert_plugin(entry.clone())
        .map_err(McpSourceError::Mutator)?;
    save_toml_plugins(binding, &path, &cfg)?;

    if let Err(activation) = activate(&entry, force_enable) {
        let restore = (|| -> Result<(), McpSourceError> {
            match previous {
                Some(previous) => {
                    cfg.upsert_plugin(previous)?;
                }
                None => {
                    cfg.remove_plugin(&entry.name);
                }
            }
            save_toml_plugins(binding, &path, &cfg)
        })()
        .err();
        return Err(InstallPluginError::Activation {
            activation,
            restore,
        });
    }
    Ok(path)
}

fn lock_sources(
    binding: &RootEnv,
    paths: &[PathBuf],
    wrap: fn(crate::edit_lock::EditLockError) -> McpSourceError,
) -> Result<crate::edit_lock::ConfigEditLocks, McpSourceError> {
    use crate::edit_lock::{
        CONFIG_EDIT_LOCK_TIMEOUT, config_edit_lock_identity, config_edit_lock_registry_dir,
        current_uid, lock_config_files_edits,
    };
    use crate::roots::RootId;
    let uid = current_uid().map(|value| value.to_string());
    let home = binding.dir(RootId::Home);
    let isolated = binding.pinned_home_dir();
    let identity =
        config_edit_lock_identity(uid.as_deref(), None, Some(home.to_string_lossy().as_ref()))
            .map_err(wrap)?;
    let resolved = paths.first().cloned().unwrap_or_else(|| home.clone());
    let registry = config_edit_lock_registry_dir(
        &identity,
        Some(&home),
        (!isolated.as_os_str().is_empty()).then_some(isolated.as_path()),
        &resolved,
    )
    .map_err(wrap)?;
    lock_config_files_edits(paths, &registry, CONFIG_EDIT_LOCK_TIMEOUT, current_uid()).map_err(wrap)
}

fn load_strict(path: &Path) -> Result<Config, McpSourceError> {
    let bytes = match read_file_utf8(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Config::builtin_defaults());
        }
        Err(source) => {
            return Err(McpSourceError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let text = String::from_utf8(bytes).map_err(|source| McpSourceError::Decode {
        path: path.to_path_buf(),
        message: source.to_string(),
    })?;
    toml::from_str::<Config>(&text).map_err(|source| McpSourceError::Decode {
        path: path.to_path_buf(),
        message: source.to_string(),
    })
}

fn upsert_toml_plugin(
    binding: &RootEnv,
    path: &Path,
    entry: &PluginEntry,
) -> Result<(), McpSourceError> {
    let (normalized, _) = normalize_plugin_command_line(entry);
    let mut cfg = load_strict(path)?;
    cfg.upsert_plugin(normalized)?;
    save_toml_plugins(binding, path, &cfg)
}

fn save_toml_plugins(binding: &RootEnv, path: &Path, cfg: &Config) -> Result<(), McpSourceError> {
    let body = match read_file_utf8(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(McpSourceError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let next = if cfg.plugins.is_empty() {
        remove_toml_section(&body, "plugins")
    } else {
        let block = render_plugin_block(&cfg.plugins);
        replace_toml_section(&body, "plugins", &block)
    };
    let user_config = binding.is_user_config_path(path);
    write_config_file(path, next.as_bytes(), user_config).map_err(McpSourceError::Write)
}

fn render_inline_string_map(map: &BTreeMap<String, String>) -> String {
    let entries: Vec<String> = map
        .iter()
        .map(|(key, value)| format!("{} = {}", quote_toml_string(key), quote_toml_string(value)))
        .collect();
    format!("{{ {} }}", entries.join(", "))
}

fn render_inline_int_map(map: &BTreeMap<String, i64>) -> String {
    let entries: Vec<String> = map
        .iter()
        .map(|(key, value)| format!("{} = {value}", quote_toml_string(key)))
        .collect();
    format!("{{ {} }}", entries.join(", "))
}

fn render_plugin_block(plugins: &[PluginEntry]) -> String {
    let mut buf = String::new();
    for plugin in plugins {
        buf.push_str("[[plugins]]\n");
        if !plugin.name.is_empty() {
            buf.push_str(&format!("name = {}\n", quote_toml_string(&plugin.name)));
        }
        if !plugin.kind.is_empty() {
            buf.push_str(&format!("type = {}\n", quote_toml_string(&plugin.kind)));
        }
        if !plugin.command.is_empty() {
            buf.push_str(&format!(
                "command = {}\n",
                quote_toml_string(&plugin.command)
            ));
        }
        if !plugin.args.is_empty() {
            buf.push_str(&format!("args = {}\n", render_string_array(&plugin.args)));
        }
        if !plugin.url.is_empty() {
            buf.push_str(&format!("url = {}\n", quote_toml_string(&plugin.url)));
        }
        // The environment and headers carry the server's credentials and
        // routing: a rewrite that drops them would leave a working declaration
        // pointing at nothing. Inline tables keep one `[[plugins]]` block
        // linear, so the block can be replaced as a section.
        if !plugin.env.is_empty() {
            buf.push_str(&format!(
                "env = {}\n",
                render_inline_string_map(&plugin.env)
            ));
        }
        if !plugin.headers.is_empty() {
            buf.push_str(&format!(
                "headers = {}\n",
                render_inline_string_map(&plugin.headers)
            ));
        }
        if plugin.startup_timeout_seconds != 0 {
            buf.push_str(&format!(
                "startup_timeout_seconds = {}\n",
                plugin.startup_timeout_seconds
            ));
        }
        if plugin.call_timeout_seconds != 0 {
            buf.push_str(&format!(
                "call_timeout_seconds = {}\n",
                plugin.call_timeout_seconds
            ));
        }
        if !plugin.tool_timeout_seconds.is_empty() {
            buf.push_str(&format!(
                "tool_timeout_seconds = {}\n",
                render_inline_int_map(&plugin.tool_timeout_seconds)
            ));
        }
        if plugin.oauth_allow_missing_pkce_metadata {
            buf.push_str("oauth_allow_missing_pkce_metadata = true\n");
        }
        if !plugin.disabled_tools.is_empty() {
            buf.push_str(&format!(
                "disabled_tools = {}\n",
                render_string_array(&plugin.disabled_tools)
            ));
        }
        if !plugin.concurrency.is_empty() {
            buf.push_str(&format!(
                "concurrency = {}\n",
                quote_toml_string(&plugin.concurrency)
            ));
        }
        if let Some(auto_start) = plugin.auto_start {
            buf.push_str(&format!("auto_start = {auto_start}\n"));
        }
        if !plugin.load.is_empty() {
            buf.push_str(&format!("load = {}\n", quote_toml_string(&plugin.load)));
        }
        buf.push('\n');
    }
    buf
}

fn upsert_mcp_json_file(path: &Path, entry: &PluginEntry) -> Result<(), McpSourceError> {
    let body = read_config_body(path)?;
    let (next, _) = upsert_mcp_json_server(&body, entry)?;
    write_config_file(path, next.as_bytes(), false).map_err(McpSourceError::Write)
}

fn remove_mcp_json_file(path: &Path, name: &str) -> Result<bool, McpSourceError> {
    let body = match read_file_utf8(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(McpSourceError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let (next, removed) = remove_mcp_json_server(&body, name)?;
    if !removed {
        return Ok(false);
    }
    write_config_file(path, next.as_bytes(), false).map_err(McpSourceError::Write)?;
    Ok(true)
}

fn read_config_body(path: &Path) -> Result<String, McpSourceError> {
    match read_file_utf8(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("{}".to_owned()),
        Err(source) => Err(McpSourceError::Read {
            path: path.to_path_buf(),
            source,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio_entry(name: &str, command: &str) -> PluginEntry {
        PluginEntry {
            name: name.to_owned(),
            command: command.to_owned(),
            ..PluginEntry::default()
        }
    }

    #[test]
    fn parses_wrapped_and_bare_maps_and_sorts_by_name() {
        let wrapped = r#"{"mcpServers":{"filesystem":{"command":"npx","args":["/tmp"]},"stripe":{"type":"http","url":"https://mcp.stripe.com"}}}"#;
        let entries = parse_mcp_servers_json(wrapped).expect("wrapped");
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["filesystem", "stripe"]
        );
        assert_eq!(entries[1].kind, "http");
        assert_eq!(entries[1].url, "https://mcp.stripe.com");

        let bare = r#"{"docs":{"command":"docs-mcp"}}"#;
        let entries = parse_mcp_servers_json(bare).expect("bare");
        assert_eq!(entries[0].name, "docs");
    }

    #[test]
    fn drops_specs_with_neither_command_nor_url_and_reports_empty() {
        let body =
            r#"{"empty":{},"null":null,"remote":{"type":"http"},"local":{"command":"ok-mcp"}}"#;
        let entries = parse_mcp_servers_json(body).expect("parses");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "local");

        let empty = r#"{"empty":{},"remote":{"type":"http"}}"#;
        let err = parse_mcp_servers_json(empty).expect_err("no installable server");
        assert!(err.to_string().contains("no MCP server found in this JSON"));
    }

    #[test]
    fn parses_timeout_and_load_fields() {
        let body = r#"{"docs":{"command":"docs-mcp","startup_timeout_seconds":7,"call_timeout_seconds":9,"tool_timeout_seconds":{"list":3},"disabled_tools":["write"],"auto_start":false,"alwaysLoad":true}}"#;
        let entries = parse_mcp_servers_json(body).expect("parses");
        let docs = &entries[0];
        assert_eq!(docs.startup_timeout_seconds, 7);
        assert_eq!(docs.call_timeout_seconds, 9);
        assert_eq!(docs.tool_timeout_seconds.get("list"), Some(&3));
        assert_eq!(docs.disabled_tools, vec!["write".to_owned()]);
        assert_eq!(docs.auto_start, Some(false));
        assert_eq!(docs.load, "always");
    }

    #[test]
    fn upsert_preserves_unknown_top_level_and_per_server_fields() {
        let body = r#"{
  "future_root_field": {"version": 2},
  "mcpServers": {
    "admin": {"command": "old-admin-mcp", "future_server_field": {"nested": true}}
  }
}"#;
        let (out, new) =
            upsert_mcp_json_server(body, &stdio_entry("admin", "admin-mcp")).expect("upsert");
        assert!(!new);

        let (root, servers) = read_mcp_json_raw(&out).expect("re-read");
        assert_eq!(
            root.get("future_root_field"),
            Some(&Value::Object(Map::from_iter([(
                "version".to_owned(),
                Value::Number(2.into())
            )])))
        );
        let admin = servers["admin"].as_object().expect("admin object");
        assert_eq!(
            admin.get("future_server_field"),
            Some(&Value::Object(Map::from_iter([(
                "nested".to_owned(),
                Value::Bool(true)
            )])))
        );
        assert_eq!(
            admin.get("command"),
            Some(&Value::String("admin-mcp".to_owned()))
        );
    }

    #[test]
    fn upsert_strips_retired_approval_fields_and_nested_modes() {
        let body = r#"{
  "mcpServers": {
    "admin": {
      "command": "old-admin-mcp",
      "trusted_read_only_tools": ["issue_read"],
      "default_tools_approval_mode": "prompt",
      "approvals_reviewer": "alice",
      "tools": {
        "wipe": {"approval_mode": "prompt", "enabled": false, "future": {"audit": true}},
        "external_only": {"enabled": false},
        "remove_keep": {"approval_mode": "writes", "enabled": true},
        "remove_entirely": {"approval_mode": "approve"}
      }
    }
  }
}"#;
        let (out, _) =
            upsert_mcp_json_server(body, &stdio_entry("admin", "admin-mcp")).expect("upsert");
        assert!(!out.contains("trusted_read_only_tools"));
        assert!(!out.contains("default_tools_approval_mode"));
        assert!(!out.contains("approvals_reviewer"));

        let (_, servers) = read_mcp_json_raw(&out).expect("re-read");
        let tools = servers["admin"]["tools"].as_object().expect("tools object");
        assert_eq!(tools.len(), 3);
        assert!(tools["wipe"].get("enabled").is_some());
        assert!(tools["wipe"].get("future").is_some());
        assert!(tools["external_only"].get("enabled").is_some());
        assert!(tools["remove_keep"].get("enabled").is_some());
        assert!(tools["remove_keep"].get("approval_mode").is_none());
        assert!(tools.get("remove_entirely").is_none());
    }

    #[test]
    fn stdio_write_drops_remote_fields_and_remote_write_drops_stdio_fields() {
        let body = r#"{"mcpServers":{"legacy":{"command":"old","url":"https://example.com","headers":{"X":"y"}}}}"#;
        let (out, _) =
            upsert_mcp_json_server(body, &stdio_entry("legacy", "new-mcp")).expect("stdio upsert");
        let (_, servers) = read_mcp_json_raw(&out).expect("re-read");
        let server = servers["legacy"].as_object().unwrap();
        assert!(server.get("url").is_none());
        assert!(server.get("headers").is_none());
        assert!(server.get("type").is_none());
        assert_eq!(
            server.get("command"),
            Some(&Value::String("new-mcp".to_owned()))
        );

        let remote = PluginEntry {
            name: "legacy".to_owned(),
            kind: "http".to_owned(),
            url: "https://mcp.example.com".to_owned(),
            ..PluginEntry::default()
        };
        let (out, _) = upsert_mcp_json_server(&out, &remote).expect("remote upsert");
        let (_, servers) = read_mcp_json_raw(&out).expect("re-read");
        let server = servers["legacy"].as_object().unwrap();
        assert!(server.get("command").is_none());
        assert!(server.get("args").is_none());
        assert_eq!(
            server.get("url"),
            Some(&Value::String("https://mcp.example.com".to_owned()))
        );
        assert_eq!(server.get("type"), Some(&Value::String("http".to_owned())));
    }

    #[test]
    fn empty_scalar_maps_and_zero_timeouts_are_not_written() {
        let body = r#"{"mcpServers":{"srv":{"command":"old"}}}"#;
        let entry = PluginEntry {
            name: "srv".to_owned(),
            command: "srv-mcp".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            headers: BTreeMap::new(),
            startup_timeout_seconds: 0,
            call_timeout_seconds: 0,
            tool_timeout_seconds: BTreeMap::new(),
            disabled_tools: Vec::new(),
            auto_start: None,
            ..PluginEntry::default()
        };
        let (out, _) = upsert_mcp_json_server(body, &entry).expect("upsert");
        assert!(!out.contains("\"args\""));
        assert!(!out.contains("\"env\""));
        assert!(!out.contains("\"headers\""));
        assert!(!out.contains("timeout_seconds"));
        assert!(!out.contains("auto_start"));
        assert!(!out.contains("disabled_tools"));
    }

    #[test]
    fn remove_drops_only_the_target_server_and_keeps_the_rest() {
        let body = r#"{
  "future_root": true,
  "mcpServers": {
    "keep": {"command": "keep-mcp", "unknown": 1},
    "drop": {"command": "drop-mcp"}
  }
}"#;
        let (out, removed) = remove_mcp_json_server(body, "drop").expect("remove");
        assert!(removed);
        let (root, servers) = read_mcp_json_raw(&out).expect("re-read");
        assert!(servers.get("drop").is_none());
        assert!(servers.get("keep").is_some());
        assert_eq!(root.get("future_root"), Some(&Value::Bool(true)));

        // A missing entry leaves the body byte-for-byte unchanged.
        let (unchanged, removed) = remove_mcp_json_server(&out, "absent").expect("missing");
        assert!(!removed);
        assert_eq!(unchanged, out);
    }

    #[test]
    fn merge_keeps_toml_wins_and_unions_disabled_tools() {
        let declared = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "toml-mcp".to_owned(),
            disabled_tools: vec!["a".to_owned()],
            ..PluginEntry::default()
        }];
        let incoming = vec![
            PluginEntry {
                name: "shared".to_owned(),
                command: "json-mcp".to_owned(),
                disabled_tools: vec!["b".to_owned()],
                ..PluginEntry::default()
            },
            PluginEntry {
                name: "json-only".to_owned(),
                command: "json-only-mcp".to_owned(),
                ..PluginEntry::default()
            },
        ];
        let merged = merge_mcp_json(&declared, incoming);
        assert_eq!(merged.len(), 2);
        let shared = &merged[0];
        assert_eq!(shared.command, "toml-mcp");
        assert_eq!(shared.disabled_tools, vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(merged[1].name, "json-only");
    }

    #[test]
    fn project_mcp_json_replaces_a_non_project_declared_entry() {
        // mcpjson.go TestMergeMCPJSONPreservesUserDisabledTools: the incoming
        // project-scoped .mcp.json entry wins wholesale; the disabled_tools
        // union still survives the swap.
        let declared = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "user-bin".to_owned(),
            source: PluginSource::UserConfig,
            disabled_tools: vec!["write".to_owned(), "delete".to_owned()],
            ..PluginEntry::default()
        }];
        let incoming = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "project-bin".to_owned(),
            source: PluginSource::ProjectMcpJson,
            disabled_tools: vec!["delete".to_owned(), "publish".to_owned()],
            ..PluginEntry::default()
        }];
        let merged = merge_mcp_json(&declared, incoming);
        assert_eq!(merged.len(), 1);
        let got = &merged[0];
        assert_eq!(got.command, "project-bin");
        assert_eq!(got.source, PluginSource::ProjectMcpJson);
        assert_eq!(
            got.disabled_tools,
            vec![
                "write".to_owned(),
                "delete".to_owned(),
                "publish".to_owned()
            ]
        );
    }

    #[test]
    fn a_project_declared_entry_stays_authoritative_over_a_global_incoming() {
        // TestMergeMCPJSONUserCollisionKeepsProjectDisabledTools: reverse
        // direction, no wholesale replacement; only the disabled_tools union
        // lands on the kept entry.
        let declared = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "project-bin".to_owned(),
            source: PluginSource::ProjectConfig,
            disabled_tools: vec!["publish".to_owned(), "delete".to_owned()],
            ..PluginEntry::default()
        }];
        let incoming = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "user-bin".to_owned(),
            source: PluginSource::ClaudeUser,
            disabled_tools: vec!["write".to_owned()],
            ..PluginEntry::default()
        }];
        let merged = merge_mcp_json(&declared, incoming);
        let got = &merged[0];
        assert_eq!(got.command, "project-bin");
        assert_eq!(got.source, PluginSource::ProjectConfig);
        assert_eq!(
            got.disabled_tools,
            vec![
                "publish".to_owned(),
                "delete".to_owned(),
                "write".to_owned()
            ]
        );
    }

    #[test]
    fn an_untagged_incoming_entry_does_not_replace_the_declared_one() {
        // Zero-value source matches TestMergeMCPJSONPrecedence: the declared
        // reasonix.toml entry wins the collision.
        let declared = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "local-bin".to_owned(),
            ..PluginEntry::default()
        }];
        let incoming = vec![PluginEntry {
            name: "shared".to_owned(),
            kind: "http".to_owned(),
            url: "https://override.example".to_owned(),
            ..PluginEntry::default()
        }];
        let merged = merge_mcp_json(&declared, incoming);
        assert_eq!(merged[0].command, "local-bin");
        assert!(merged[0].url.is_empty());
    }

    #[test]
    fn wholesale_replace_swaps_every_decoded_field_with_no_unknown_bag() {
        // The merge layer operates on decoded PluginEntry values and keeps no
        // per-server unknown-field bag: a wholesale replacement swaps every
        // decoded field, so a field only the declared entry set does not
        // survive. Unknown raw JSON fields live only in the upsert/remove
        // rewrite path, which this merge never touches.
        let declared = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "user-bin".to_owned(),
            args: vec!["--user-arg".to_owned()],
            headers: BTreeMap::from_iter([("X-User".to_owned(), "1".to_owned())]),
            source: PluginSource::UserConfig,
            ..PluginEntry::default()
        }];
        let incoming = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "project-bin".to_owned(),
            source: PluginSource::ProjectMcpJson,
            ..PluginEntry::default()
        }];
        let merged = merge_mcp_json(&declared, incoming);
        let got = &merged[0];
        assert!(got.args.is_empty());
        assert!(got.headers.is_empty());
    }

    #[test]
    fn validation_refuses_bad_transport_and_timeouts() {
        let missing_command = stdio_entry("srv", "  ");
        assert!(validate_plugin(&missing_command).is_err());

        let remote = PluginEntry {
            name: "srv".to_owned(),
            kind: "http".to_owned(),
            url: String::new(),
            ..PluginEntry::default()
        };
        assert!(validate_plugin(&remote).is_err());

        let bad_timeout = PluginEntry {
            name: "srv".to_owned(),
            command: "mcp".to_owned(),
            call_timeout_seconds: -1,
            ..PluginEntry::default()
        };
        assert!(validate_plugin(&bad_timeout).is_err());

        let ok = stdio_entry("srv", "mcp");
        assert!(validate_plugin(&ok).is_ok());
    }

    fn binding_for(home: &Path) -> RootEnv {
        RootEnv::for_home(&home.to_string_lossy())
    }

    fn write_toml_plugin(path: &Path, name: &str, command: &str) {
        std::fs::write(
            path,
            format!("[[plugins]]\nname = {name:?}\ncommand = {command:?}\n"),
        )
        .unwrap();
    }

    #[test]
    fn project_config_path_prefers_root_then_nested_then_root_target() {
        let root = tempfile::tempdir().unwrap();
        let root_level = root.path().join("reasonix.toml");
        let nested = root.path().join(".reasonix-rs").join("reasonix.toml");

        assert_eq!(project_config_path(root.path()), root_level);

        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::write(&nested, "").unwrap();
        assert_eq!(project_config_path(root.path()), nested);

        std::fs::write(&root_level, "").unwrap();
        assert_eq!(project_config_path(root.path()), root_level);
    }

    #[test]
    fn routes_entry_source_to_its_writable_path() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());

        let entry = |source: PluginSource, name: &str| PluginEntry {
            name: name.to_owned(),
            source,
            ..PluginEntry::default()
        };

        assert_eq!(
            mcp_config_path_for_entry(
                &binding,
                root.path(),
                &entry(PluginSource::ProjectConfig, "p")
            ),
            root.path().join("reasonix.toml")
        );
        assert_eq!(
            mcp_config_path_for_entry(
                &binding,
                root.path(),
                &entry(PluginSource::ProjectMcpJson, "j")
            ),
            root.path().join(".mcp.json")
        );
        assert_eq!(
            mcp_config_path_for_entry(
                &binding,
                root.path(),
                &entry(PluginSource::PluginPackage, "pkg")
            ),
            PathBuf::new()
        );

        // UserConfig: no candidate holds the name yet, so the primary user path wins.
        assert_eq!(
            mcp_config_path_for_entry(
                &binding,
                root.path(),
                &entry(PluginSource::UserConfig, "ghost")
            ),
            binding.user_config_path()
        );

        // The first candidate that already holds the name wins the route.
        let user_path = binding.user_config_path();
        write_toml_plugin(&user_path, "held", "user-mcp");
        assert_eq!(
            mcp_config_path_for_entry(
                &binding,
                root.path(),
                &entry(PluginSource::UserConfig, "held")
            ),
            user_path
        );
    }

    #[test]
    fn unknown_source_hops_toml_then_mcp_json_then_user_config() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let entry = PluginEntry {
            name: "fresh".to_owned(),
            source: PluginSource::Unknown,
            ..PluginEntry::default()
        };

        // No declaration anywhere: the hop lands on the user config path.
        assert_eq!(
            mcp_config_path_for_entry(&binding, root.path(), &entry),
            binding.user_config_path()
        );

        // The project .mcp.json holds it.
        std::fs::write(
            root.path().join(".mcp.json"),
            r#"{"mcpServers":{"fresh":{"command":"json-mcp"}}}"#,
        )
        .unwrap();
        assert_eq!(
            mcp_config_path_for_entry(&binding, root.path(), &entry),
            root.path().join(".mcp.json")
        );

        // The project TOML outranks the .mcp.json on the hop.
        std::fs::write(
            root.path().join("reasonix.toml"),
            "[[plugins]]\nname = \"fresh\"\ncommand = \"toml-mcp\"\n",
        )
        .unwrap();
        assert_eq!(
            mcp_config_path_for_entry(&binding, root.path(), &entry),
            root.path().join("reasonix.toml")
        );
    }

    #[test]
    fn upsert_project_mcp_json_writes_server_and_keeps_the_others() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        std::fs::write(
            root.path().join(".mcp.json"),
            r#"{"mcpServers":{"old":{"command":"old-mcp"}}}"#,
        )
        .unwrap();

        let path = upsert_plugin_in_source_for_root(
            &binding,
            root.path(),
            PluginEntry {
                name: "fresh".to_owned(),
                command: "fresh-mcp".to_owned(),
                source: PluginSource::ProjectMcpJson,
                ..PluginEntry::default()
            },
        )
        .unwrap();
        assert_eq!(path, root.path().join(".mcp.json"));

        let body = std::fs::read_to_string(&path).unwrap();
        let entries = parse_mcp_servers_json(&body).unwrap();
        let fresh = entries.iter().find(|p| p.name == "fresh").unwrap();
        assert_eq!(fresh.command, "fresh-mcp");
        assert!(entries.iter().any(|p| p.name == "old"));
    }

    #[test]
    fn upsert_project_toml_preserves_a_neighbour_servers_environment() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let project = root.path().join("reasonix.toml");
        std::fs::write(
            &project,
            "[[plugins]]\nname = \"old\"\ncommand = \"old-mcp\"\nenv = { TOKEN = \"secret\" }\nheaders = { X-Api = \"k\" }\nstartup_timeout_seconds = 12\n",
        )
        .unwrap();

        upsert_plugin_in_source_for_root(
            &binding,
            root.path(),
            PluginEntry {
                name: "fresh".to_owned(),
                command: "fresh-mcp".to_owned(),
                source: PluginSource::ProjectConfig,
                ..PluginEntry::default()
            },
        )
        .unwrap();

        let cfg = Config::load(&[project]).unwrap();
        let old = cfg.plugins.iter().find(|p| p.name == "old").unwrap();
        assert_eq!(old.env.get("TOKEN").map(String::as_str), Some("secret"));
        assert_eq!(old.headers.get("X-Api").map(String::as_str), Some("k"));
        assert_eq!(old.startup_timeout_seconds, 12);
    }

    #[test]
    fn upsert_project_toml_writes_plugin_block_and_keeps_other_sections() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let project = root.path().join("reasonix.toml");
        std::fs::write(
            &project,
            "[ui]\ntheme = \"dark\"\n\n[[plugins]]\nname = \"old\"\ncommand = \"old-mcp\"\n",
        )
        .unwrap();

        upsert_plugin_in_source_for_root(
            &binding,
            root.path(),
            PluginEntry {
                name: "fresh".to_owned(),
                command: "fresh-mcp".to_owned(),
                source: PluginSource::ProjectConfig,
                ..PluginEntry::default()
            },
        )
        .unwrap();

        let body = std::fs::read_to_string(&project).unwrap();
        assert!(body.contains("theme = \"dark\""));
        let cfg = Config::load(&[project]).unwrap();
        let fresh = cfg.plugins.iter().find(|p| p.name == "fresh").unwrap();
        assert_eq!(fresh.command, "fresh-mcp");
        // An upsert adds its entry; the unrelated old entry stays in the file.
        assert!(cfg.plugins.iter().any(|p| p.name == "old"));
    }

    #[test]
    fn upsert_project_toml_writes_the_transport_key_the_loader_reads() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let project = root.path().join("reasonix.toml");

        upsert_plugin_in_source_for_root(
            &binding,
            root.path(),
            PluginEntry {
                name: "remote".to_owned(),
                kind: "http".to_owned(),
                url: "https://remote.example/mcp".to_owned(),
                source: PluginSource::ProjectConfig,
                ..PluginEntry::default()
            },
        )
        .unwrap();

        let body = std::fs::read_to_string(&project).unwrap();
        assert!(body.contains("type = \"http\""), "{body}");
        assert!(!body.contains("kind ="), "{body}");
        let cfg = Config::load(&[project]).unwrap();
        let remote = cfg.plugins.iter().find(|p| p.name == "remote").unwrap();
        assert_eq!(remote.transport(), "http");
        assert_eq!(remote.url, "https://remote.example/mcp");
    }

    #[test]
    fn upsert_package_entry_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let err = upsert_plugin_in_source_for_root(
            &binding,
            root.path(),
            PluginEntry {
                name: "pkg".to_owned(),
                source: PluginSource::PluginPackage,
                ..PluginEntry::default()
            },
        )
        .unwrap_err();
        assert!(matches!(err, McpSourceError::ManagedByPackage { .. }));
    }

    #[test]
    fn remove_effective_mcp_json_entry_reveals_the_user_declaration() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let user = binding.user_config_path();
        std::fs::write(
            &user,
            "[[plugins]]\nname = \"shared\"\ncommand = \"user-mcp\"\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join(".mcp.json"),
            r#"{"mcpServers":{"shared":{"command":"json-mcp"}}}"#,
        )
        .unwrap();

        let effective = vec![PluginEntry {
            name: "shared".to_owned(),
            command: "json-mcp".to_owned(),
            source: PluginSource::ProjectMcpJson,
            ..PluginEntry::default()
        }];
        let (entry, removed, path) = remove_plugin_from_effective_source_for_root(
            &binding,
            root.path(),
            &effective,
            "shared",
        )
        .unwrap();
        assert!(removed);
        assert_eq!(entry.source, PluginSource::ProjectMcpJson);
        assert_eq!(path, root.path().join(".mcp.json"));

        let body = std::fs::read_to_string(path).unwrap();
        assert!(
            !body.contains("shared"),
            "the removed server left its body behind: {body}"
        );

        let cfg = Config::load(&[user]).unwrap();
        assert!(
            cfg.plugins
                .iter()
                .any(|p| p.name == "shared" && p.command == "user-mcp")
        );
    }

    #[test]
    fn remove_of_a_package_owned_server_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let effective = vec![PluginEntry {
            name: "pkg_server".to_owned(),
            command: "package-mcp".to_owned(),
            source: PluginSource::PluginPackage,
            ..PluginEntry::default()
        }];

        let err = remove_plugin_from_effective_source_for_root(
            &binding,
            root.path(),
            &effective,
            "pkg_server",
        )
        .unwrap_err();
        assert!(
            matches!(err, McpSourceError::ManagedByPackage { ref name } if name == "pkg_server"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn install_refuses_a_name_a_package_owns() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let effective = vec![PluginEntry {
            name: "docs".to_owned(),
            command: "package-mcp".to_owned(),
            source: PluginSource::PluginPackage,
            ..PluginEntry::default()
        }];

        let err = install_user_plugin_for_root(
            &binding,
            root.path(),
            &effective,
            PluginEntry {
                name: "docs".to_owned(),
                command: "global-mcp".to_owned(),
                ..PluginEntry::default()
            },
            true,
            |_, _| Ok::<(), String>(()),
        )
        .unwrap_err();
        match err {
            InstallPluginError::Source(McpSourceError::AlreadyConfigured {
                name,
                configured_source,
            }) => {
                assert_eq!(name, "docs");
                assert_eq!(configured_source, "plugin_package");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn install_refuses_a_same_name_declared_in_another_source() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let effective = vec![PluginEntry {
            name: "docs".to_owned(),
            command: "project-mcp".to_owned(),
            source: PluginSource::ProjectConfig,
            ..PluginEntry::default()
        }];

        let err = install_user_plugin_for_root(
            &binding,
            root.path(),
            &effective,
            PluginEntry {
                name: "docs".to_owned(),
                command: "global-mcp".to_owned(),
                ..PluginEntry::default()
            },
            true,
            |_, _| Ok::<(), String>(()),
        )
        .unwrap_err();

        match err {
            InstallPluginError::Source(McpSourceError::AlreadyConfigured {
                name,
                configured_source,
            }) => {
                assert_eq!(name, "docs");
                assert_eq!(configured_source, "project_config");
            }
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn install_saves_then_calls_the_activation_closure_with_entry_and_flag() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let calls = std::sync::Mutex::new(Vec::new());

        let path = install_user_plugin_for_root(
            &binding,
            root.path(),
            &[],
            PluginEntry {
                name: "docs".to_owned(),
                command: "global-mcp".to_owned(),
                ..PluginEntry::default()
            },
            true,
            |entry, force| {
                calls.lock().unwrap().push((entry.name.clone(), force));
                Ok::<(), String>(())
            },
        )
        .unwrap();
        assert_eq!(path, binding.user_config_path());

        let calls = calls.lock().unwrap();
        assert_eq!(*calls, vec![("docs".to_owned(), true)]);
        let cfg = Config::load(&[binding.user_config_path()]).unwrap();
        assert!(
            cfg.plugins
                .iter()
                .any(|p| p.name == "docs" && p.command == "global-mcp")
        );
    }

    #[test]
    fn failed_activation_restores_the_previous_entry() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let user = binding.user_config_path();
        std::fs::write(
            &user,
            "[[plugins]]\nname = \"docs\"\ncommand = \"existing-docs\"\n",
        )
        .unwrap();

        let err = install_user_plugin_for_root(
            &binding,
            root.path(),
            &[],
            PluginEntry {
                name: "docs".to_owned(),
                command: "replacement-docs".to_owned(),
                ..PluginEntry::default()
            },
            true,
            |_, _| Err::<(), String>("activation store down".to_owned()),
        )
        .unwrap_err();

        match err {
            InstallPluginError::Activation {
                activation,
                restore,
            } => {
                assert_eq!(activation, "activation store down");
                assert!(restore.is_none());
            }
            other => panic!("unexpected: {other}"),
        }
        let cfg = Config::load(&[user]).unwrap();
        let entry = cfg.plugins.iter().find(|p| p.name == "docs").unwrap();
        assert_eq!(entry.command, "existing-docs");
    }

    #[test]
    fn failed_activation_removes_the_newly_installed_entry() {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let binding = binding_for(home.path());
        let user = binding.user_config_path();
        // At activation time the entry must already be saved; the recording
        // closure proves the save→activate→rollback ordering.
        let observed = std::sync::Mutex::new(false);

        let err = install_user_plugin_for_root(
            &binding,
            root.path(),
            &[],
            PluginEntry {
                name: "docs".to_owned(),
                command: "global-mcp".to_owned(),
                ..PluginEntry::default()
            },
            false,
            |entry, _force| {
                let cfg = Config::load(std::slice::from_ref(&user)).unwrap();
                *observed.lock().unwrap() = cfg.plugins.iter().any(|p| p.name == entry.name);
                Err::<(), String>("boom".to_owned())
            },
        )
        .unwrap_err();

        assert!(*observed.lock().unwrap(), "activation ran before the save");
        match err {
            InstallPluginError::Activation {
                activation,
                restore,
            } => {
                assert_eq!(activation, "boom");
                assert!(restore.is_none());
            }
            other => panic!("unexpected: {other}"),
        }
        let cfg = Config::load(&[user]).unwrap();
        assert!(cfg.plugins.iter().all(|p| p.name != "docs"));
    }
}
