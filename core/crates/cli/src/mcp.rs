//! Config-backed `mcp` verbs: list, add, remove and import.
//!
//! Parsing lives here so the route layer stays free of file access; execution
//! takes an explicit root binding so tests can point at a temp home.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use reasonix_config::mcp::{
    McpSourceError, project_config_path, remove_plugin_from_effective_source_for_root,
    upsert_plugin_in_source_for_root,
};
use reasonix_config::root_load::{LoadForRootOptions, load_for_root};
use reasonix_config::{
    Config, ConfigError, MCP_JSON_FILE, McpJsonError, PluginEntry, PluginSource, RootEnv, RootId,
    load_claude_mcp, load_installed_packages, merge_mcp_json, parse_mcp_servers_json,
    validate_plugin,
};

use crate::text::*;

/// One `mcp add` invocation, before the owning source is resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpAddSpec {
    pub name: String,
    pub kind: String,
    pub command: String,
    pub args: Vec<String>,
    pub url: String,
    pub env: BTreeMap<String, String>,
    pub headers: BTreeMap<String, String>,
}

impl McpAddSpec {
    /// Parses the documented add forms; every diagnostic is a usage error.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut positionals: Vec<String> = Vec::new();
        let mut tail: Option<Vec<String>> = None;
        let mut kind = String::new();
        let mut transport_flag = "--http";
        let mut url = String::new();
        let mut env = BTreeMap::new();
        let mut headers = BTreeMap::new();
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            // The legacy `add <name> <command> [args...]` form stops option
            // parsing at the command, so `-y` and `--header` there are argv.
            if kind.is_empty() && positionals.len() >= 2 {
                positionals.push(arg.to_owned());
                i += 1;
                continue;
            }
            if arg == "--" {
                tail = Some(args[i + 1..].to_vec());
                break;
            }
            if let Some((flag_kind, flag_name, value)) = transport_flag_value(args, &mut i) {
                if !kind.is_empty() && kind != flag_kind {
                    return Err(MCP_ADD_ONE_TRANSPORT.to_owned());
                }
                if value.is_empty() {
                    return Err(MCP_ADD_URL_REQUIRED.replace("%s", flag_name));
                }
                kind = flag_kind.to_owned();
                transport_flag = flag_name;
                url = value;
            } else if arg == "--env" || arg.starts_with("--env=") {
                let value = flag_value(args, &mut i, "--env", MCP_ADD_PAIR_REQUIRED)?;
                let (key, value) = key_value(&value, "--env")?;
                env.insert(key, value);
            } else if arg == "--header" || arg.starts_with("--header=") {
                let value = flag_value(args, &mut i, "--header", MCP_ADD_PAIR_REQUIRED)?;
                let (key, value) = key_value(&value, "--header")?;
                headers.insert(key, value);
            } else if arg.starts_with('-') {
                return Err(MCP_ADD_UNKNOWN_FLAG.replace("%q", &format!("{arg:?}")));
            } else {
                positionals.push(arg.to_owned());
            }
            i += 1;
        }

        if let Some(tail) = tail {
            if !kind.is_empty() {
                return Err(MCP_ADD_ONE_TRANSPORT.to_owned());
            }
            let Some((command, command_args)) = tail.split_first() else {
                return Err(MCP_ADD_COMMAND_REQUIRED.to_owned());
            };
            if positionals.len() > 1 {
                return Err(
                    MCP_ADD_UNEXPECTED.replace("%q", &format!("{:?}", positionals[1].as_str()))
                );
            }
            let name = positionals
                .first()
                .cloned()
                .unwrap_or_else(|| command_name(command));
            let spec = Self {
                name,
                command: command.clone(),
                args: command_args.to_vec(),
                env,
                headers,
                ..Self::default()
            };
            return spec.finish();
        }

        if !kind.is_empty() {
            if positionals.is_empty() {
                return Err(MCP_ADD_NAME_REQUIRED.to_owned());
            }
            if positionals.len() > 1 {
                return Err(
                    MCP_ADD_UNEXPECTED.replace("%q", &format!("{:?}", positionals[1].as_str()))
                );
            }
            if !is_http_url(&url) {
                return Err(MCP_ADD_BAD_URL.replace("%s", transport_flag));
            }
            let spec = Self {
                name: positionals.remove(0),
                kind,
                url,
                env,
                headers,
                ..Self::default()
            };
            return spec.finish();
        }

        if positionals.len() == 1 && is_http_url(&positionals[0]) {
            let url = positionals.remove(0);
            let spec = Self {
                name: url_name(&url),
                kind: "http".to_owned(),
                url,
                env,
                headers,
                ..Self::default()
            };
            return spec.finish();
        }

        if positionals.len() < 2 {
            return Err(MCP_ADD_COMMAND_REQUIRED.to_owned());
        }
        let name = positionals.remove(0);
        let command = positionals.remove(0);
        let spec = Self {
            name,
            command,
            args: positionals,
            env,
            headers,
            ..Self::default()
        };
        spec.finish()
    }

    fn finish(mut self) -> Result<Self, String> {
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            return Err(MCP_ADD_NAME_REQUIRED.to_owned());
        }
        if self.kind.is_empty() && self.command.trim().is_empty() {
            return Err(MCP_ADD_COMMAND_REQUIRED.to_owned());
        }
        Ok(self)
    }

    fn into_entry(self) -> PluginEntry {
        PluginEntry {
            name: self.name,
            kind: self.kind,
            command: self.command,
            args: self.args,
            url: self.url,
            env: self.env,
            headers: self.headers,
            ..PluginEntry::default()
        }
    }
}

/// `--http`/`--sse` and their `=value` spellings; returns the kind, the flag
/// spelling for diagnostics, and the URL.
fn transport_flag_value(
    args: &[String],
    i: &mut usize,
) -> Option<(&'static str, &'static str, String)> {
    let arg = args[*i].as_str();
    let (kind, flag, prefixed) = if arg == "--http" || arg == "--streamable-http" {
        ("http", "--http", None)
    } else if let Some(value) = arg.strip_prefix("--http=") {
        ("http", "--http", Some(value.to_owned()))
    } else if let Some(value) = arg.strip_prefix("--streamable-http=") {
        ("http", "--http", Some(value.to_owned()))
    } else if arg == "--sse" {
        ("sse", "--sse", None)
    } else {
        let value = arg.strip_prefix("--sse=")?;
        ("sse", "--sse", Some(value.to_owned()))
    };
    let value = match prefixed {
        Some(value) => value,
        None => {
            *i += 1;
            args.get(*i).cloned().unwrap_or_default()
        }
    };
    Some((kind, flag, value))
}

fn flag_value(args: &[String], i: &mut usize, flag: &str, missing: &str) -> Result<String, String> {
    let arg = args[*i].as_str();
    if let Some(value) = arg.strip_prefix(&format!("{flag}=")) {
        return Ok(value.to_owned());
    }
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| missing.replace("%s", flag))
}

fn key_value(value: &str, flag: &str) -> Result<(String, String), String> {
    let Some((key, value)) = value.split_once('=') else {
        return Err(MCP_ADD_PAIR_REQUIRED.replace("%s", flag));
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(MCP_ADD_PAIR_REQUIRED.replace("%s", flag));
    }
    Ok((key.to_owned(), value.to_owned()))
}

fn is_http_url(value: &str) -> bool {
    let rest = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"));
    rest.is_some_and(|rest| !rest.trim().is_empty() && !rest.contains(char::is_whitespace))
}

fn command_name(command: &str) -> String {
    let mut base = command.rsplit(['/', '\\']).next().unwrap_or(command).trim();
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if base.to_ascii_lowercase().ends_with(suffix) {
            base = &base[..base.len() - suffix.len()];
            break;
        }
    }
    if base.is_empty() {
        "mcp".to_owned()
    } else {
        base.to_owned()
    }
}

fn url_name(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let label = host.split('.').next().unwrap_or(host);
    if label.is_empty() {
        "mcp".to_owned()
    } else {
        label.to_owned()
    }
}

/// Parses `mcp remove`/`rm`: exactly one server name.
pub fn parse_remove(args: &[String]) -> Result<String, String> {
    let mut names = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            return Err(MCP_REMOVE_UNEXPECTED.replace("%q", &format!("{arg:?}")));
        }
        names.push(arg.trim().to_owned());
    }
    match names.len() {
        0 => Err(MCP_REMOVE_NAME_REQUIRED.to_owned()),
        1 if names[0].is_empty() => Err(MCP_REMOVE_NAME_REQUIRED.to_owned()),
        1 => Ok(names.remove(0)),
        _ => Err(MCP_REMOVE_UNEXPECTED.replace("%q", &format!("{:?}", names[1]))),
    }
}

/// One parsed verb ready for execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAction {
    List,
    Add(McpAddSpec),
    Remove { name: String },
    Import,
}

/// Why a config-backed verb did not complete.
#[derive(Debug)]
enum McpError {
    Config(ConfigError),
    Source(McpSourceError),
    Json(McpJsonError),
    NotFound { name: String },
    Read { path: PathBuf, message: String },
}

/// Runs one verb against the process roots.
pub fn execute(action: &McpAction) -> (String, String, i32) {
    let binding = RootEnv::process();
    let root = match std::env::current_dir() {
        Ok(root) => root,
        Err(error) => {
            return (
                String::new(),
                format!(
                    "{} cannot resolve the current directory: {error}\n",
                    ERROR_PREFIX
                ),
                1,
            );
        }
    };
    execute_with(&binding, &root, action)
}

/// Runs one verb against explicit roots; tests pass a temp home and workspace.
pub fn execute_with(binding: &RootEnv, root: &Path, action: &McpAction) -> (String, String, i32) {
    let result = match action {
        McpAction::List => list(binding, root),
        McpAction::Add(spec) => add(binding, root, spec).map(|line| format!("{line}\n")),
        McpAction::Remove { name } => remove(binding, root, name).map(|line| format!("{line}\n")),
        McpAction::Import => import(binding, root),
    };
    match result {
        Ok(stdout) => (stdout, String::new(), 0),
        Err(error) => (String::new(), format!("{}\n", render_error(&error)), 1),
    }
}

fn render_error(error: &McpError) -> String {
    match error {
        McpError::Config(error) => format!("{ERROR_PREFIX} {error}"),
        McpError::Source(error) => format!("{ERROR_PREFIX} {error}"),
        McpError::Json(error) => format!("{ERROR_PREFIX} {error}"),
        McpError::NotFound { name } => format!(
            "{ERROR_PREFIX} {}",
            MCP_NOT_CONFIGURED.replace("%q", &format!("{name:?}"))
        ),
        McpError::Read { path, message } => {
            format!("{ERROR_PREFIX} read {}: {message}", path.display())
        }
    }
}

fn list(binding: &RootEnv, root: &Path) -> Result<String, McpError> {
    let config = load_for_root(binding, root, LoadForRootOptions::default());
    let mut plugins = config.plugins;
    plugins.sort_by(|left, right| left.name.cmp(&right.name));
    if plugins.is_empty() {
        return Ok(format!("{MCP_LIST_EMPTY}\n"));
    }
    let mut out = format!("{MCP_LIST_HEADER}\n");
    for plugin in plugins {
        let source = plugin.source.as_str();
        let source = if source.is_empty() { "unknown" } else { source };
        let target = if plugin.transport() == "stdio" {
            if plugin.args.is_empty() {
                plugin.command.clone()
            } else {
                format!("{} {}", plugin.command, plugin.args.join(" "))
            }
        } else {
            plugin.url.clone()
        };
        out.push_str(&format!(
            "{}  {}  {}  {target}\n",
            plugin.name,
            source,
            plugin.transport()
        ));
    }
    Ok(out)
}

fn add(binding: &RootEnv, root: &Path, spec: &McpAddSpec) -> Result<String, McpError> {
    let mut entry = spec.clone().into_entry();
    validate_plugin(&entry).map_err(McpError::Json)?;
    let config = load_for_root(binding, root, LoadForRootOptions::default());
    entry.source = config
        .plugins
        .iter()
        .find(|plugin| plugin.name == entry.name)
        .map(|plugin| plugin.source)
        .unwrap_or(PluginSource::ProjectConfig);
    if config
        .plugins
        .iter()
        .all(|plugin| plugin.name != entry.name)
        && package_owns_server(binding, &entry.name)
    {
        entry.source = PluginSource::PluginPackage;
    }
    let name = entry.name.clone();
    let path = upsert_plugin_in_source_for_root(binding, root, entry).map_err(McpError::Source)?;
    Ok(MCP_ADDED
        .replace("%q", &format!("{name:?}"))
        .replace("%s", &path.display().to_string()))
}

fn remove(binding: &RootEnv, root: &Path, name: &str) -> Result<String, McpError> {
    let name = name.trim();
    let config = load_for_root(binding, root, LoadForRootOptions::default());
    if config.plugins.iter().all(|plugin| plugin.name != name) && package_owns_server(binding, name)
    {
        return Err(McpError::Source(McpSourceError::ManagedByPackage {
            name: name.to_owned(),
        }));
    }
    let (entry, removed, path) =
        remove_plugin_from_effective_source_for_root(binding, root, &config.plugins, name)
            .map_err(McpError::Source)?;
    if !removed || entry.name.is_empty() {
        return Err(McpError::NotFound {
            name: name.to_owned(),
        });
    }
    Ok(MCP_REMOVED
        .replace("%q", &format!("{name:?}"))
        .replace("%s", &path.display().to_string()))
}

fn import(binding: &RootEnv, root: &Path) -> Result<String, McpError> {
    let json_path = root.join(MCP_JSON_FILE);
    let json_entries = read_mcp_json_entries(&json_path)?;
    let claude_entries = load_claude_mcp(&binding.claude_config_path(), root);
    if json_entries.is_empty() && claude_entries.is_empty() {
        return Ok(format!("{MCP_IMPORT_NONE}\n"));
    }

    let declared = declared_toml_plugins(binding, root)?;
    let json_names: BTreeSet<&str> = json_entries
        .iter()
        .map(|entry| entry.name.as_str())
        .collect();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut added = 0usize;
    let mut conflicts: Vec<(String, String)> = Vec::new();

    for entry in json_entries.iter().chain(claude_entries.iter()) {
        if !seen.insert(entry.name.as_str()) {
            continue;
        }
        if let Some(owner) = declared.iter().find(|owner| owner.name == entry.name) {
            conflicts.push((entry.name.clone(), owner.source.as_str().to_owned()));
            continue;
        }
        if json_names.contains(entry.name.as_str()) {
            continue;
        }
        let mut entry = entry.clone();
        entry.source = PluginSource::ProjectMcpJson;
        upsert_plugin_in_source_for_root(binding, root, entry).map_err(McpError::Source)?;
        added += 1;
    }

    if added == 0 && conflicts.is_empty() {
        return Ok(format!("{MCP_IMPORT_UP_TO_DATE}\n"));
    }
    let mut out = MCP_IMPORTED
        .replace("%d", &added.to_string())
        .replace("%s", &json_path.display().to_string());
    out.push_str(".\n");
    for (name, source) in &conflicts {
        out.push_str(
            &MCP_IMPORT_CONFLICT
                .replace("%q", &format!("{name:?}"))
                .replace("%s", source),
        );
        out.push('\n');
    }
    if !conflicts.is_empty() {
        out.push_str(&MCP_IMPORT_CONFLICTS.replace("%d", &conflicts.len().to_string()));
        out.push_str(".\n");
    }
    Ok(out)
}

fn read_mcp_json_entries(path: &Path) -> Result<Vec<PluginEntry>, McpError> {
    let body = match fs::read_to_string(path) {
        Ok(body) => body,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(McpError::Read {
                path: path.to_path_buf(),
                message: error.to_string(),
            });
        }
    };
    let mut entries = parse_mcp_servers_json(&body).map_err(McpError::Json)?;
    for entry in &mut entries {
        entry.source = PluginSource::ProjectMcpJson;
    }
    Ok(entries)
}

fn package_owns_server(binding: &RootEnv, name: &str) -> bool {
    let home = binding.dir(RootId::Home);
    if home.as_os_str().is_empty() {
        return false;
    }
    load_installed_packages(&home)
        .map(|set| {
            set.packages
                .iter()
                .any(|package| package.mcp_servers.contains_key(name))
        })
        .unwrap_or(false)
}

fn declared_toml_plugins(binding: &RootEnv, root: &Path) -> Result<Vec<PluginEntry>, McpError> {
    let mut user_plugins = Vec::new();
    let user_path = binding.user_config_load_path();
    if !user_path.as_os_str().is_empty() {
        let mut config = Config::load(&[user_path]).map_err(McpError::Config)?;
        for plugin in &mut config.plugins {
            plugin.source = PluginSource::UserConfig;
        }
        user_plugins = config.plugins;
    }
    let project_path = project_config_path(root);
    let mut project_plugins = Vec::new();
    if !project_path.as_os_str().is_empty() {
        let mut config = Config::load(&[project_path]).map_err(McpError::Config)?;
        for plugin in &mut config.plugins {
            plugin.source = PluginSource::ProjectConfig;
        }
        project_plugins = config.plugins;
    }
    Ok(merge_mcp_json(&user_plugins, project_plugins))
}
