//! The installed plugin-package state and the disk-to-config mapping
//! (contract `config/plugin_packages.go`).
//!
//! The installer records every package it installed in
//! `<Reasonix home>/plugin-packages.json`; each entry names the package, its
//! root on disk, the version it was installed as, and whether it is enabled.
//! This slice reads that file, decodes the manifest a package root carries
//! (the native `reasonix-plugin.json`, the codex and Claude compatibility
//! manifests, and a plugin-root `.mcp.json`), and maps every enabled package
//! onto the [`InstalledPackage`] values [`merge_installed_packages`] overlays
//! onto the runtime config.
//!
//! Ordering rule: [`load_installed_packages`] returns packages sorted by name,
//! which is what the merge's warning and owner order depends on. A package the
//! installer registered but whose root or manifest will not read is skipped
//! with a warning naming it, never with a silently empty contribution.
//!
//! [`merge_installed_packages`]: crate::plugin_packages::merge_installed_packages

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::Config;
use crate::plugin_packages::{
    InstalledPackage, PackageMcpServer, PackageOverlay, merge_installed_packages,
};
use crate::roots::{RootEnv, RootId};

/// The file the installer records its packages in, under the Reasonix home.
pub const INSTALLED_STATE_FILE: &str = "plugin-packages.json";

/// The native manifest at a package root.
pub const NATIVE_MANIFEST_FILE: &str = "reasonix-plugin.json";

/// The codex compatibility manifest at a package root.
pub const CODEX_MANIFEST_FILE: &str = ".codex-plugin/plugin.json";

/// The Claude compatibility manifest at a package root.
pub const CLAUDE_MANIFEST_FILE: &str = ".claude-plugin/plugin.json";

/// The Claude-compatible MCP declaration at a package root.
pub const PACKAGE_MCP_FILE: &str = ".mcp.json";

/// The only native manifest version this tree reads.
pub const MANIFEST_API_VERSION_V2: &str = "reasonix.io/plugin/v2";

/// The install-state read failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InstallStateError {
    /// The state file exists but cannot be read or decoded.
    #[error("install state {path}: {message}")]
    Unreadable {
        /// The state file's path.
        path: String,
        /// What a person can act on.
        message: String,
    },
}

/// One package the installer recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct InstalledPluginEntry {
    /// The registered package name, unique across the state file.
    pub name: String,
    /// The root the package's files live at; absolute, or relative to home.
    pub root: String,
    /// The version the package was installed as.
    pub version: String,
    /// The description the installer recorded.
    pub description: String,
    /// Whether the package's capabilities are active.
    pub enabled: bool,
    /// The manifest kind the installer classified the root as.
    #[serde(rename = "manifestKind")]
    pub manifest_kind: String,
    /// The install lifecycle status the installer recorded.
    pub status: String,
    /// The generation the installer recorded for the root.
    pub generation: u64,
}

/// The install state document: one version, one entry per installed package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct InstalledState {
    /// The document version; `1` is the only one this tree reads.
    pub version: u32,
    /// The installed packages, in the installer's own order.
    pub plugins: Vec<InstalledPluginEntry>,
}

/// The path the install state lives at beneath a home.
pub fn installed_state_path(home: &Path) -> PathBuf {
    home.join(INSTALLED_STATE_FILE)
}

/// Reads the install state beneath `home`.
///
/// A missing file is an empty state: a machine that never installed a package
/// is not an error. An unreadable or undecodable file is a typed error, so the
/// caller can log it and keep booting without packages.
pub fn load_installed_state(home: &Path) -> Result<InstalledState, InstallStateError> {
    let path = installed_state_path(home);
    let raw = match reasonix_core::fileencoding::read_file_utf8(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(InstalledState::default());
        }
        Err(err) => {
            return Err(InstallStateError::Unreadable {
                path: path.display().to_string(),
                message: err.to_string(),
            });
        }
    };
    let text = String::from_utf8(raw).map_err(|err| InstallStateError::Unreadable {
        path: path.display().to_string(),
        message: err.to_string(),
    })?;
    if text.trim().is_empty() {
        return Ok(InstalledState::default());
    }
    serde_json::from_str(&text).map_err(|err| InstallStateError::Unreadable {
        path: path.display().to_string(),
        message: err.to_string(),
    })
}

/// The packages the disk state contributes, and what could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledPackageSet {
    /// Enabled packages, sorted by name.
    pub packages: Vec<InstalledPackage>,
    /// One line per package that was skipped or read partially.
    pub warnings: Vec<String>,
}

/// Maps the install state beneath `home` onto config-side packages.
///
/// Disabled packages contribute nothing and warn about nothing. A package
/// whose root, manifest or service declarations will not read is skipped with
/// a warning that names it and what to repair; a package whose optional skill,
/// agent or command root is unusable keeps its other contributions and warns.
pub fn load_installed_packages(home: &Path) -> Result<InstalledPackageSet, InstallStateError> {
    let state = load_installed_state(home)?;
    let mut set = InstalledPackageSet::default();
    if state.version > 1 {
        set.warnings.push(format!(
            "{}: install state version {} is newer than this build reads; no packages were loaded",
            INSTALLED_STATE_FILE, state.version
        ));
        return Ok(set);
    }
    for entry in &state.plugins {
        if !entry.enabled {
            continue;
        }
        match package_from_entry(entry, home) {
            Ok(package) => set.packages.push(package),
            Err(reason) => {
                let name = entry.name.trim();
                let name = if name.is_empty() { "?" } else { name };
                set.warnings.push(format!("{name}: {reason}"));
            }
        }
    }
    set.packages
        .sort_by(|left, right| left.name.cmp(&right.name));
    Ok(set)
}

/// Overlays the installed packages beneath the bound home onto `config`.
///
/// This is the config-side production entry: the composition root calls it
/// once after the layered load, and the returned overlay names what each
/// package contributed. An unresolved home contributes nothing and says so.
pub fn overlay_installed_packages_for_root(
    config: &mut Config,
    binding: &RootEnv,
    workspace_root: &str,
) -> PackageOverlay {
    let home = binding.dir(RootId::Home);
    if home.as_os_str().is_empty() {
        return PackageOverlay {
            warnings: vec![
                "the Reasonix home is unresolved; installed plugin packages were not loaded"
                    .to_owned(),
            ],
            ..PackageOverlay::default()
        };
    }
    match load_installed_packages(&home) {
        Ok(set) => {
            let mut overlay = merge_installed_packages(config, &set.packages, workspace_root);
            let mut warnings = set.warnings;
            warnings.append(&mut overlay.warnings);
            overlay.warnings = warnings;
            overlay
        }
        Err(err) => PackageOverlay {
            warnings: vec![err.to_string()],
            ..PackageOverlay::default()
        },
    }
}

/// One package root's manifest as the install, list and export routes read it.
///
/// The declared resource roots stay raw: a caller that admits a package
/// validates each one against the root it is about to use, instead of trusting
/// the lexical filter the config merge applies. [`Self::required_env`] is the
/// set of environment and header keys an exported archive would stop carrying.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageManifestView {
    /// The manifest's own package name.
    pub name: String,
    /// The manifest's version.
    pub version: String,
    /// The manifest's one-line description.
    pub description: String,
    /// `native` (`reasonix-plugin.json`), `codex`, or `claude`.
    pub manifest_kind: String,
    /// The manifest file, relative to the root.
    pub manifest_file: String,
    /// Declared skill roots, raw.
    pub skills: Vec<String>,
    /// Declared agent roots, raw.
    pub agents: Vec<String>,
    /// Declared command roots, raw.
    pub commands: Vec<String>,
    /// The manifest's servers plus a root `.mcp.json`'s, the manifest winning.
    pub mcp_servers: BTreeMap<String, PackageMcpServer>,
    /// Environment and header keys an export would strip the values of.
    pub required_env: Vec<String>,
    /// Whether the manifest declares a runtime process.
    pub has_runtime: bool,
    /// Merge conflicts resolved while reading (a duplicate server name).
    pub warnings: Vec<String>,
}

/// Why a package root's manifest would not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackageManifestError {
    /// The root carries none of the three manifest files.
    #[error(
        "package root {root} carries none of {NATIVE_MANIFEST_FILE}, {CODEX_MANIFEST_FILE} or \
         {CLAUDE_MANIFEST_FILE}; reinstall the package"
    )]
    Missing {
        /// The root that was read.
        root: String,
    },
    /// A manifest exists but does not decode.
    #[error("{message}")]
    Invalid {
        /// The root whose manifest failed.
        root: String,
        /// The kernel's own account, already naming the file.
        message: String,
    },
}

/// Reads the manifest a package root carries, native first, then the
/// compatibility ones.
pub fn read_package_manifest(root: &Path) -> Result<PackageManifestView, PackageManifestError> {
    if !manifest_present(root) {
        return Err(PackageManifestError::Missing {
            root: root.display().to_string(),
        });
    }
    let (manifest, manifest_file, manifest_kind) =
        read_manifest(root).map_err(|message| PackageManifestError::Invalid {
            root: root.display().to_string(),
            message,
        })?;
    let mut warnings = Vec::new();
    let mcp_servers =
        merged_manifest_servers(root, &manifest.mcp_servers, &manifest_file, &mut warnings);
    let mut required: BTreeSet<String> = BTreeSet::new();
    for server in mcp_servers.values() {
        required.extend(server.env.keys().cloned());
        required.extend(server.headers.keys().cloned());
    }
    required.extend(manifest.runtime_env.iter().cloned());
    Ok(PackageManifestView {
        name: manifest.name,
        version: manifest.version,
        description: manifest.description,
        manifest_kind: manifest_kind.to_owned(),
        manifest_file,
        skills: manifest.skills,
        agents: manifest.agents,
        commands: manifest.commands,
        mcp_servers,
        required_env: required.into_iter().collect(),
        has_runtime: manifest.has_runtime,
        warnings,
    })
}

/// The manifest's servers with a root `.mcp.json` imported beneath them.
fn merged_manifest_servers(
    root: &Path,
    manifest_servers: &BTreeMap<String, PackageMcpServer>,
    manifest_path: &str,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, PackageMcpServer> {
    let mut mcp_servers = manifest_servers.clone();
    match read_package_mcp_file(root) {
        Ok(Some(imported)) => {
            for (server_name, server) in imported {
                if mcp_servers.contains_key(&server_name) {
                    warnings.push(format!(
                        "MCP server {server_name:?} is declared in both {manifest_path} and {PACKAGE_MCP_FILE}; the manifest declaration wins"
                    ));
                    continue;
                }
                mcp_servers.insert(server_name, server);
            }
        }
        Ok(None) => {}
        Err(reason) => warnings.push(reason),
    }
    mcp_servers
}

/// Which manifest a package root carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManifestKind {
    Native,
    Compat,
}

impl ManifestKind {
    fn needs_v2(self) -> bool {
        matches!(self, Self::Native)
    }
}

/// One package's manifest, decoded onto the fields the config merge uses.
#[derive(Debug, Clone, Default)]
struct PackageManifest {
    name: String,
    version: String,
    description: String,
    skills: Vec<String>,
    agents: Vec<String>,
    commands: Vec<String>,
    mcp_servers: BTreeMap<String, PackageMcpServer>,
    runtime_env: BTreeSet<String>,
    has_runtime: bool,
}

/// Builds one config-side package from its state entry.
fn package_from_entry(
    entry: &InstalledPluginEntry,
    home: &Path,
) -> Result<InstalledPackage, String> {
    let name = entry.name.trim();
    if name.is_empty() {
        return Err("the install state entry records no package name".to_owned());
    }
    let root_field = entry.root.trim();
    if root_field.is_empty() {
        return Err("the install state entry records no package root".to_owned());
    }
    let root = Path::new(root_field);
    let root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        home.join(root)
    };
    if !root.is_dir() {
        return Err(format!(
            "package root {} is missing; reinstall or remove the package",
            root.display()
        ));
    }

    let (manifest, manifest_path, _) = read_manifest(&root)?;
    let mut warnings = Vec::new();
    let mcp_servers =
        merged_manifest_servers(&root, &manifest.mcp_servers, &manifest_path, &mut warnings);

    let skill_roots = host_paths(&root, &manifest.skills, "skills", &mut warnings);
    let agent_roots = host_paths(&root, &manifest.agents, "agents", &mut warnings);
    let command_dirs = host_paths(&root, &manifest.commands, "commands", &mut warnings);

    let version = if entry.version.trim().is_empty() {
        manifest.version.trim().to_owned()
    } else {
        entry.version.trim().to_owned()
    };
    let manifest_name = manifest.name.trim();
    if !manifest_name.is_empty() && manifest_name != name {
        warnings.push(format!(
            "manifest names the package {manifest_name:?} but the install state registered it as {name:?}"
        ));
    }

    Ok(InstalledPackage {
        name: name.to_owned(),
        version,
        root: root.to_string_lossy().into_owned(),
        warnings,
        skill_roots,
        agent_roots,
        command_dirs,
        mcp_servers,
    })
}

/// Reads a package root's manifest, native first, then the compatibility ones.
/// The second value is the manifest file and the third its wire kind.
fn read_manifest(root: &Path) -> Result<(PackageManifest, String, &'static str), String> {
    for (relative, kind, label) in MANIFEST_CANDIDATES {
        let path = root.join(relative);
        if !path.is_file() {
            continue;
        }
        let manifest = read_manifest_file(&path, kind)?;
        return Ok((manifest, relative.to_owned(), label));
    }
    Err(format!(
        "package root {} carries none of {NATIVE_MANIFEST_FILE}, {CODEX_MANIFEST_FILE} or {CLAUDE_MANIFEST_FILE}; reinstall the package",
        root.display()
    ))
}

/// The manifest files a root may carry, in read order, with the wire kind each
/// is reported as.
const MANIFEST_CANDIDATES: [(&str, ManifestKind, &str); 3] = [
    (NATIVE_MANIFEST_FILE, ManifestKind::Native, "native"),
    (CODEX_MANIFEST_FILE, ManifestKind::Compat, "codex"),
    (CLAUDE_MANIFEST_FILE, ManifestKind::Compat, "claude"),
];

/// Whether a root carries any manifest file at all.
fn manifest_present(root: &Path) -> bool {
    MANIFEST_CANDIDATES
        .iter()
        .any(|(relative, _, _)| root.join(relative).is_file())
}

/// Decodes one manifest file.
fn read_manifest_file(path: &Path, kind: ManifestKind) -> Result<PackageManifest, String> {
    let raw = read_utf8(path)?;
    let wire: ManifestWire =
        serde_json::from_str(&raw).map_err(|err| format!("manifest {}: {err}", path.display()))?;
    if kind.needs_v2() && wire.api_version.trim() != MANIFEST_API_VERSION_V2 {
        return Err(format!(
            "manifest {}: apiVersion {:?} is not {MANIFEST_API_VERSION_V2}; this build reads the v2 manifest only",
            path.display(),
            wire.api_version.trim()
        ));
    }
    let skills = merged_paths(&wire.skills, &wire.contributes.skills, "skills", path)?;
    let agents = merged_paths(&wire.agents, &wire.contributes.agents, "agents", path)?;
    let commands = merged_paths(&wire.commands, &wire.contributes.commands, "commands", path)?;
    let mcp_servers = merged_servers(
        &wire.mcp_servers,
        &wire.contributes.mcp_servers,
        "mcpServers",
        path,
    )?;
    let runtime_env: BTreeSet<String> = wire
        .runtime
        .as_ref()
        .and_then(|runtime| runtime.env.as_object())
        .map(|env| env.keys().cloned().collect())
        .unwrap_or_default();
    Ok(PackageManifest {
        name: wire.name.trim().to_owned(),
        version: wire.version.trim().to_owned(),
        description: wire.description.trim().to_owned(),
        skills,
        agents,
        commands,
        mcp_servers,
        runtime_env,
        has_runtime: wire
            .runtime
            .as_ref()
            .is_some_and(|runtime| !runtime.command.trim().is_empty()),
    })
}

/// Reads a plugin-root `.mcp.json`, when the root carries one.
fn read_package_mcp_file(
    root: &Path,
) -> Result<Option<BTreeMap<String, PackageMcpServer>>, String> {
    let path = root.join(PACKAGE_MCP_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = read_utf8(&path)?;
    let wire: McpJsonWire =
        serde_json::from_str(&raw).map_err(|err| format!("{PACKAGE_MCP_FILE}: {err}"))?;
    let servers = servers_from_object(&wire.mcp_servers, "mcpServers", PACKAGE_MCP_FILE)?;
    // Imported servers land inactive: the person enables them before launch.
    let servers = servers
        .into_iter()
        .map(|(name, mut server)| {
            if server.auto_start.is_none() {
                server.auto_start = Some(false);
            }
            (name, server)
        })
        .collect();
    Ok(Some(servers))
}

fn read_utf8(path: &Path) -> Result<String, String> {
    let raw = reasonix_core::fileencoding::read_file_utf8(path)
        .map_err(|err| format!("{}: {err}", path.display()))?;
    String::from_utf8(raw).map_err(|err| format!("{}: {err}", path.display()))
}

/// Joins each declared relative root onto the package root, dropping a path
/// that is absolute or that leaves the package.
fn host_paths(
    root: &Path,
    declared: &[String],
    field: &str,
    warnings: &mut Vec<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    for raw in declared {
        let rel = raw
            .trim()
            .trim_start_matches("./")
            .trim_start_matches(".\\")
            .trim_end_matches(['/', '\\']);
        if rel.is_empty() {
            continue;
        }
        let candidate = Path::new(rel);
        if candidate.is_absolute() {
            warnings.push(format!(
                "{field} path {raw:?} is absolute; a package root must stay inside the package"
            ));
            continue;
        }
        let joined = root.join(candidate);
        if !reasonix_core::pathguard::lexical_within(root, &joined) {
            warnings.push(format!(
                "{field} path {raw:?} leaves the package root and was dropped"
            ));
            continue;
        }
        let joined = joined.to_string_lossy().into_owned();
        if !out.iter().any(|existing| existing == &joined) {
            out.push(joined);
        }
    }
    out
}

/// The wire shape of a manifest, native and compatibility alike.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ManifestWire {
    #[serde(rename = "apiVersion")]
    api_version: String,
    name: String,
    version: String,
    description: String,
    skills: Value,
    agents: Value,
    commands: Value,
    #[serde(rename = "mcpServers", alias = "mcp_servers")]
    mcp_servers: Value,
    contributes: ContributesWire,
    runtime: Option<RuntimeWire>,
}

/// The `runtime` block's fields this reader reports on.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct RuntimeWire {
    command: String,
    env: Value,
}

/// The `contributes` block of a manifest.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ContributesWire {
    skills: Value,
    agents: Value,
    commands: Value,
    #[serde(rename = "mcpServers", alias = "mcp_servers")]
    mcp_servers: Value,
}

/// A plugin-root `.mcp.json`: the Claude-compatible server map.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct McpJsonWire {
    #[serde(rename = "mcpServers", alias = "mcp_servers")]
    mcp_servers: Value,
}

/// The `contributes` block and the top-level field, deduplicated when equal.
fn merged_paths(
    top: &Value,
    contributed: &Value,
    field: &str,
    path: &Path,
) -> Result<Vec<String>, String> {
    let top = paths_from(top, field, path)?;
    let contributed = paths_from(contributed, field, path)?;
    if !(top.is_empty() || contributed.is_empty() || top == contributed) {
        return Err(format!(
            "manifest {} declares {field} at the top level and in contributes with different values",
            path.display()
        ));
    }
    let mut out = top;
    for path in contributed {
        if !out.iter().any(|existing| existing == &path) {
            out.push(path);
        }
    }
    Ok(out)
}

/// Decodes a paths field: absent, one string, or a list of strings.
fn paths_from(value: &Value, field: &str, path: &Path) -> Result<Vec<String>, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::String(single) => Ok(vec![single.clone()]),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(item) => Ok(item.clone()),
                other => Err(format!(
                    "manifest {}: {field} holds {}, expected a path string",
                    path.display(),
                    json_type(other)
                )),
            })
            .collect(),
        other => Err(format!(
            "manifest {}: {field} holds {}, expected a path or a list of paths",
            path.display(),
            json_type(other)
        )),
    }
}

/// The `mcpServers` block and the top-level field, deduplicated when equal.
fn merged_servers(
    top: &Value,
    contributed: &Value,
    field: &str,
    path: &Path,
) -> Result<BTreeMap<String, PackageMcpServer>, String> {
    let top = servers_from(top, field, path)?;
    let contributed = servers_from(contributed, field, path)?;
    if !(top.is_empty() || contributed.is_empty() || top == contributed) {
        return Err(format!(
            "manifest {} declares {field} at the top level and in contributes with different servers",
            path.display()
        ));
    }
    let mut out = top;
    for (name, server) in contributed {
        out.entry(name).or_insert(server);
    }
    Ok(out)
}

fn servers_from(
    value: &Value,
    field: &str,
    path: &Path,
) -> Result<BTreeMap<String, PackageMcpServer>, String> {
    match value {
        Value::Null => Ok(BTreeMap::new()),
        _ => servers_from_object(value, field, &path.display().to_string()),
    }
}

/// Decodes a server map, naming the field and the server that breaks.
fn servers_from_object(
    value: &Value,
    field: &str,
    origin: &str,
) -> Result<BTreeMap<String, PackageMcpServer>, String> {
    let Value::Object(map) = value else {
        return Err(format!(
            "{origin}: {field} holds {}, expected an object of server declarations",
            json_type(value)
        ));
    };
    let mut out = BTreeMap::new();
    for (name, spec) in map {
        let server = server_from_value(spec, field, name, origin)?;
        out.insert(name.clone(), server);
    }
    Ok(out)
}

fn server_from_value(
    spec: &Value,
    field: &str,
    name: &str,
    origin: &str,
) -> Result<PackageMcpServer, String> {
    let Value::Object(spec) = spec else {
        return Err(format!(
            "{origin}: {field} server {name:?} holds {}, expected an object",
            json_type(spec)
        ));
    };
    let kind = match spec.get("type").or_else(|| spec.get("kind")) {
        None | Some(Value::Null) => "stdio".to_owned(),
        Some(Value::String(kind)) => normalize_transport(kind.trim()),
        Some(other) => {
            return Err(format!(
                "{origin}: {field} server {name:?} type holds {}, expected a string",
                json_type(other)
            ));
        }
    };
    let command = optional_string(spec, "command", field, name, origin)?;
    let url = optional_string(spec, "url", field, name, origin)?;
    let args = string_list(spec, "args", field, name, origin)?;
    let env = string_map(spec, "env", field, name, origin)?;
    let headers = string_map(spec, "headers", field, name, origin)?;
    let load = optional_string(spec, "load", field, name, origin)?;
    let auto_start = match spec.get("autoStart").or_else(|| spec.get("auto_start")) {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(other) => {
            return Err(format!(
                "{origin}: {field} server {name:?} autoStart holds {}, expected true or false",
                json_type(other)
            ));
        }
    };
    match kind.as_str() {
        "stdio" if command.trim().is_empty() => {
            return Err(format!(
                "{origin}: {field} stdio server {name:?} declares no command"
            ));
        }
        "http" | "sse" if url.trim().is_empty() => {
            return Err(format!(
                "{origin}: {field} {kind} server {name:?} declares no url"
            ));
        }
        "stdio" | "http" | "sse" => {}
        other => {
            return Err(format!(
                "{origin}: {field} server {name:?} type {other:?} is not stdio, http or sse"
            ));
        }
    }
    Ok(PackageMcpServer {
        kind,
        command,
        args,
        env,
        url,
        headers,
        auto_start,
        load,
    })
}

/// The three transports a package may declare; Claude's `local` is stdio.
fn normalize_transport(kind: &str) -> String {
    match kind {
        "local" | "stdio" => "stdio".to_owned(),
        "streamable-http" | "streamable_http" | "http" => "http".to_owned(),
        "sse" => "sse".to_owned(),
        other => other.to_owned(),
    }
}

fn optional_string(
    spec: &serde_json::Map<String, Value>,
    field_name: &str,
    field: &str,
    name: &str,
    origin: &str,
) -> Result<String, String> {
    match spec.get(field_name) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(value)) => Ok(value.clone()),
        Some(other) => Err(format!(
            "{origin}: {field} server {name:?} {field_name} holds {}, expected a string",
            json_type(other)
        )),
    }
}

fn string_list(
    spec: &serde_json::Map<String, Value>,
    field_name: &str,
    field: &str,
    name: &str,
    origin: &str,
) -> Result<Vec<String>, String> {
    match spec.get(field_name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::String(item) => Ok(item.clone()),
                other => Err(format!(
                    "{origin}: {field} server {name:?} {field_name} holds {}, expected strings",
                    json_type(other)
                )),
            })
            .collect(),
        Some(other) => Err(format!(
            "{origin}: {field} server {name:?} {field_name} holds {}, expected a list of strings",
            json_type(other)
        )),
    }
}

fn string_map(
    spec: &serde_json::Map<String, Value>,
    field_name: &str,
    field: &str,
    name: &str,
    origin: &str,
) -> Result<BTreeMap<String, String>, String> {
    match spec.get(field_name) {
        None | Some(Value::Null) => Ok(BTreeMap::new()),
        Some(Value::Object(map)) => {
            let mut out = BTreeMap::new();
            for (key, value) in map {
                let Value::String(value) = value else {
                    return Err(format!(
                        "{origin}: {field} server {name:?} {field_name}.{key} holds {}, expected a string",
                        json_type(value)
                    ));
                };
                out.insert(key.clone(), value.clone());
            }
            Ok(out)
        }
        Some(other) => Err(format!(
            "{origin}: {field} server {name:?} {field_name} holds {}, expected an object of strings",
            json_type(other)
        )),
    }
}

/// The JSON type name a person can act on.
fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "a list",
        Value::Object(_) => "an object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn scratch_home() -> tempfile::TempDir {
        tempfile::tempdir().expect("create test home")
    }

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, body).expect("write file");
    }

    fn binding(home: &Path) -> RootEnv {
        RootEnv::for_home(&home.to_string_lossy())
    }

    fn state_file(home: &Path, entries: &str) {
        write(
            &installed_state_path(home),
            &format!("{{\"version\":1,\"plugins\":[{entries}]}}"),
        );
    }

    fn entry(name: &str, root: &Path, enabled: bool) -> String {
        entry_with_version(name, root, "0.2.0", enabled)
    }

    fn entry_with_version(name: &str, root: &Path, version: &str, enabled: bool) -> String {
        let name = serde_json::json!(name);
        let root = serde_json::json!(root.to_string_lossy());
        let version = serde_json::json!(version);
        format!("{{\"name\":{name},\"root\":{root},\"version\":{version},\"enabled\":{enabled}}}")
    }

    fn native_manifest(root: &Path, contributes: &str) {
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        write(
            &root.join(NATIVE_MANIFEST_FILE),
            &format!(
                "{{\"apiVersion\":\"{MANIFEST_API_VERSION_V2}\",\"name\":{name:?},\"version\":\"0.1.0\",\"contributes\":{contributes}}}"
            ),
        );
    }

    #[test]
    fn a_missing_state_file_is_an_empty_state() {
        let home = scratch_home();
        let state = load_installed_state(home.path()).unwrap();
        assert_eq!(state, InstalledState::default());
        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert!(set.warnings.is_empty());
    }

    #[test]
    fn the_state_document_is_read_in_the_installer_shape() {
        let home = scratch_home();
        state_file(
            home.path(),
            "{\"name\":\"alpha\",\"root\":\"plugins/alpha\",\"version\":\"1.2.3\",\"enabled\":true,\"manifestKind\":\"native\",\"status\":\"active\",\"generation\":7}",
        );
        let state = load_installed_state(home.path()).unwrap();
        assert_eq!(state.version, 1);
        assert_eq!(state.plugins.len(), 1);
        let entry = &state.plugins[0];
        assert_eq!(entry.name, "alpha");
        assert_eq!(entry.root, "plugins/alpha");
        assert_eq!(entry.version, "1.2.3");
        assert!(entry.enabled);
        assert_eq!(entry.manifest_kind, "native");
        assert_eq!(entry.status, "active");
        assert_eq!(entry.generation, 7);
    }

    #[test]
    fn a_native_manifest_contributes_servers_and_roots() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        native_manifest(
            &root,
            "{\"mcpServers\":{\"line_counter\":{\"type\":\"stdio\",\"command\":\"${REASONIX_PLUGIN_ROOT}/bin/line-counter.exe\"}},\"skills\":\"skills\",\"agents\":[\"agents\"],\"commands\":\"./commands/\"}",
        );
        state_file(home.path(), &entry("alpha", &root, true));

        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        assert_eq!(set.packages.len(), 1);
        let package = &set.packages[0];
        assert_eq!(package.name, "alpha");
        assert_eq!(package.version, "0.2.0");
        assert_eq!(package.root, root.to_string_lossy());
        assert_eq!(
            package.skill_roots,
            vec![root.join("skills").to_string_lossy().into_owned()]
        );
        assert_eq!(
            package.agent_roots,
            vec![root.join("agents").to_string_lossy().into_owned()]
        );
        assert_eq!(
            package.command_dirs,
            vec![root.join("commands").to_string_lossy().into_owned()]
        );
        let server = &package.mcp_servers["line_counter"];
        assert_eq!(server.kind, "stdio");
        assert_eq!(
            server.command,
            "${REASONIX_PLUGIN_ROOT}/bin/line-counter.exe"
        );
        assert_eq!(server.auto_start, None);
    }

    #[test]
    fn a_disabled_package_contributes_nothing() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        native_manifest(&root, "{\"mcpServers\":{\"x\":{\"command\":\"x-mcp\"}}}");
        state_file(home.path(), &entry("alpha", &root, false));

        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert!(set.warnings.is_empty());
    }

    #[test]
    fn a_claude_package_reads_its_manifest_and_root_mcp_json_inactive() {
        let home = scratch_home();
        let root = home.path().join("plugins/notes");
        fs::create_dir_all(&root).unwrap();
        write(
            &root.join(CLAUDE_MANIFEST_FILE),
            "{\"name\":\"notes\",\"version\":\"0.3.0\",\"commands\":\"./commands/\"}",
        );
        write(
            &root.join(PACKAGE_MCP_FILE),
            "{\"mcpServers\":{\"notes\":{\"type\":\"local\",\"command\":\"notes-mcp\"}}}",
        );
        state_file(home.path(), &entry_with_version("notes", &root, "", true));

        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.warnings.is_empty(), "warnings: {:?}", set.warnings);
        let package = &set.packages[0];
        assert_eq!(package.version, "0.3.0");
        assert_eq!(
            package.command_dirs,
            vec![root.join("commands").to_string_lossy().into_owned()]
        );
        let server = &package.mcp_servers["notes"];
        assert_eq!(server.kind, "stdio");
        assert_eq!(server.auto_start, Some(false));
    }

    #[test]
    fn a_manifest_with_another_version_is_skipped_with_a_warning() {
        let home = scratch_home();
        let root = home.path().join("plugins/old");
        fs::create_dir_all(&root).unwrap();
        write(
            &root.join(NATIVE_MANIFEST_FILE),
            "{\"apiVersion\":\"reasonix.io/plugin/v1\",\"name\":\"old\"}",
        );
        state_file(home.path(), &entry("old", &root, true));

        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert_eq!(set.warnings.len(), 1);
        assert!(
            set.warnings[0].starts_with("old: manifest "),
            "{:?}",
            set.warnings
        );
        assert!(set.warnings[0].contains("reasonix.io/plugin/v2"));
    }

    #[test]
    fn a_missing_package_root_is_skipped_with_a_warning() {
        let home = scratch_home();
        let root = home.path().join("plugins/vanished");
        state_file(home.path(), &entry("vanished", &root, true));
        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert_eq!(set.warnings.len(), 1);
        assert!(set.warnings[0].contains("is missing"));
    }

    #[test]
    fn a_resource_root_leaving_the_package_is_dropped() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        native_manifest(&root, "{\"skills\":[\"skills\",\"../shared\"]}");
        state_file(home.path(), &entry("alpha", &root, true));

        let set = load_installed_packages(home.path()).unwrap();
        let package = &set.packages[0];
        assert_eq!(
            package.skill_roots,
            vec![root.join("skills").to_string_lossy().into_owned()]
        );
        assert_eq!(package.warnings.len(), 1);
        assert!(package.warnings[0].contains("leaves the package root"));
    }

    #[test]
    fn two_top_level_and_contributed_definitions_must_agree() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        write(
            &root.join(NATIVE_MANIFEST_FILE),
            &format!(
                "{{\"apiVersion\":\"{MANIFEST_API_VERSION_V2}\",\"skills\":[\"skills\",\"other/skills\"],\"contributes\":{{\"skills\":[\"skills\"]}}}}"
            ),
        );
        state_file(home.path(), &entry("alpha", &root, true));

        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert!(
            set.warnings[0].contains("declares skills"),
            "{:?}",
            set.warnings
        );
    }

    #[test]
    fn an_identical_top_level_and_contributed_field_is_deduplicated() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        write(
            &root.join(NATIVE_MANIFEST_FILE),
            &format!(
                "{{\"apiVersion\":\"{MANIFEST_API_VERSION_V2}\",\"skills\":[\"skills\"],\"contributes\":{{\"skills\":[\"skills\"]}}}}"
            ),
        );
        state_file(home.path(), &entry("alpha", &root, true));
        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.warnings.is_empty(), "{:?}", set.warnings);
        assert_eq!(set.packages[0].skill_roots.len(), 1);
    }

    #[test]
    fn a_server_without_a_command_or_url_is_skipped() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        native_manifest(&root, "{\"mcpServers\":{\"broken\":{\"type\":\"stdio\"}}}");
        state_file(home.path(), &entry("alpha", &root, true));
        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert!(
            set.warnings[0].contains("stdio server \"broken\" declares no command"),
            "{:?}",
            set.warnings
        );
    }

    #[test]
    fn packages_load_in_name_order() {
        let home = scratch_home();
        for name in ["zeta", "alpha"] {
            let root = home.path().join(format!("plugins/{name}"));
            fs::create_dir_all(&root).unwrap();
            native_manifest(&root, "{}");
        }
        let alpha = home.path().join("plugins/alpha");
        let zeta = home.path().join("plugins/zeta");
        state_file(
            home.path(),
            &format!(
                "{},{}",
                entry("zeta", &zeta, true),
                entry("alpha", &alpha, true)
            ),
        );
        let set = load_installed_packages(home.path()).unwrap();
        let names: Vec<&str> = set.packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["alpha", "zeta"]);
    }

    #[test]
    fn the_state_version_is_the_only_gate() {
        let home = scratch_home();
        write(
            &installed_state_path(home.path()),
            "{\"version\":2,\"plugins\":[]}",
        );
        let set = load_installed_packages(home.path()).unwrap();
        assert!(set.packages.is_empty());
        assert!(set.warnings[0].contains("version 2"));
    }

    #[test]
    fn the_overlay_merges_package_servers_and_warns_about_conflicts() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        native_manifest(
            &root,
            "{\"mcpServers\":{\"pkg_server\":{\"command\":\"${REASONIX_PLUGIN_ROOT}/bin/mcp\"}}}",
        );
        state_file(home.path(), &entry("alpha", &root, true));

        let mut config = Config::default();
        config.plugins.push(crate::plugin::PluginEntry {
            name: "pkg_server".to_owned(),
            command: "mine".to_owned(),
            ..crate::plugin::PluginEntry::default()
        });
        let overlay =
            overlay_installed_packages_for_root(&mut config, &binding(home.path()), "C:/work");
        assert_eq!(config.plugins.len(), 1);
        assert_eq!(overlay.warnings.len(), 1);
        assert!(overlay.warnings[0].contains("already defines that name"));
    }

    #[test]
    fn the_overlay_places_a_package_entry_with_its_expanded_command() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        native_manifest(
            &root,
            "{\"mcpServers\":{\"pkg_server\":{\"command\":\"${REASONIX_PLUGIN_ROOT}/bin/mcp\"}}}",
        );
        state_file(home.path(), &entry("alpha", &root, true));

        let mut config = Config::default();
        let overlay =
            overlay_installed_packages_for_root(&mut config, &binding(home.path()), "C:/work");
        assert_eq!(overlay.warnings, Vec::<String>::new());
        assert_eq!(
            overlay.mcp_owners.get("pkg_server"),
            Some(&"alpha".to_owned())
        );
        let entry = config
            .plugins
            .iter()
            .find(|entry| entry.name == "pkg_server")
            .unwrap();
        assert_eq!(entry.source, crate::plugin::PluginSource::PluginPackage);
        assert_eq!(
            entry.command,
            root.join("bin").join("mcp").to_string_lossy().into_owned()
        );
        assert_eq!(
            entry.env.get("REASONIX_PLUGIN_ROOT"),
            Some(&root.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn the_manifest_view_reports_kind_description_and_required_env() {
        let home = scratch_home();
        let root = home.path().join("plugins/alpha");
        fs::create_dir_all(&root).unwrap();
        write(
            &root.join(NATIVE_MANIFEST_FILE),
            &format!(
                "{{\"apiVersion\":\"{MANIFEST_API_VERSION_V2}\",\"name\":\"alpha\",\"version\":\"2.0.0\",\"description\":\"Line tools\",\"contributes\":{{\"skills\":[\"skills\"],\"mcpServers\":{{\"lines\":{{\"command\":\"bin/lines\",\"env\":{{\"LINE_TOKEN\":\"x\"}},\"headers\":{{\"X-Tenant\":\"y\"}}}}}}}},\"runtime\":{{\"command\":\"bin/runtime\",\"env\":{{\"RUNTIME_TOKEN\":\"z\"}}}}}}"
            ),
        );
        let view = read_package_manifest(&root).unwrap();
        assert_eq!(view.name, "alpha");
        assert_eq!(view.version, "2.0.0");
        assert_eq!(view.description, "Line tools");
        assert_eq!(view.manifest_kind, "native");
        assert_eq!(view.manifest_file, NATIVE_MANIFEST_FILE);
        assert_eq!(view.skills, ["skills"]);
        assert!(view.has_runtime);
        assert_eq!(
            view.required_env,
            ["LINE_TOKEN", "RUNTIME_TOKEN", "X-Tenant"]
        );
    }

    #[test]
    fn a_claude_view_reports_the_compat_kind_and_mcp_file_keys() {
        let home = scratch_home();
        let root = home.path().join("plugins/notes");
        fs::create_dir_all(&root).unwrap();
        write(
            &root.join(CLAUDE_MANIFEST_FILE),
            "{\"name\":\"notes\",\"version\":\"0.3.0\",\"commands\":\"./commands/\"}",
        );
        write(
            &root.join(PACKAGE_MCP_FILE),
            "{\"mcpServers\":{\"notes\":{\"type\":\"local\",\"command\":\"notes-mcp\",\"env\":{\"CLAUDE_TOKEN\":\"1\"}}}}",
        );
        let view = read_package_manifest(&root).unwrap();
        assert_eq!(view.manifest_kind, "claude");
        assert_eq!(view.manifest_file, CLAUDE_MANIFEST_FILE);
        assert_eq!(view.commands, ["./commands/"]);
        assert!(!view.has_runtime);
        assert_eq!(view.required_env, ["CLAUDE_TOKEN"]);
        assert!(view.warnings.is_empty(), "{:?}", view.warnings);
    }

    #[test]
    fn a_root_with_no_manifest_is_a_missing_view_error() {
        let home = scratch_home();
        let root = home.path().join("plugins/empty");
        fs::create_dir_all(&root).unwrap();
        let err = read_package_manifest(&root).unwrap_err();
        assert!(
            matches!(err, PackageManifestError::Missing { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn an_unresolved_home_contributes_nothing_and_says_so() {
        let mut config = Config::default();
        let overlay =
            overlay_installed_packages_for_root(&mut config, &RootEnv::default(), "C:/work");
        assert!(config.plugins.is_empty());
        assert_eq!(overlay.warnings.len(), 1);
        assert!(overlay.warnings[0].contains("unresolved"));
    }
}
