//! Installed plugin package overlay onto the runtime config (contract
//! `config/plugin_packages.go`).
//!
//! A package contributes MCP servers, skill/agent roots and command directories
//! that are merged onto the in-memory config at boot. This slice owns the pure
//! merge: how a package's entries place themselves against what the person
//! wrote, which entries win, and the provenance the preview/host reads. The
//! disk side — reading `<home>/plugin-packages.json` and decoding each package
//! root's manifest into [`InstalledPackage`] values — is
//! [`crate::plugin_install`]; the composition root calls
//! [`crate::plugin_install::overlay_installed_packages_for_root`], which is the
//! merge wired to the home. Nothing here touches a config file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::model::Config;
use crate::plugin::{PluginEntry, PluginSource};

/// An MCP server as a package manifest declares it, before its placeholders
/// are expanded against the package root and the workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageMcpServer {
    /// `stdio` (default) | `http` | `sse`.
    pub kind: String,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub auto_start: Option<bool>,
    /// Retired startup tier; a load strips it.
    pub load: String,
}

/// One enabled plugin package's contribution to the runtime config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledPackage {
    pub name: String,
    pub version: String,
    /// Absolute package root.
    pub root: String,
    pub warnings: Vec<String>,
    pub skill_roots: Vec<String>,
    pub agent_roots: Vec<String>,
    pub command_dirs: Vec<String>,
    pub mcp_servers: BTreeMap<String, PackageMcpServer>,
}

/// The provenance a package overlay leaves on the merged config.
///
/// Read back by the host, preview and uninstall paths; none of it is decoded
/// from or written back to a config file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageOverlay {
    /// Human-readable merge warnings, one per conflict or package warning.
    pub warnings: Vec<String>,
    /// MCP server name → owning package name.
    pub mcp_owners: BTreeMap<String, String>,
    /// Skill root path → owning package names, in package order.
    pub skill_owners: BTreeMap<String, Vec<String>>,
    /// Agent root path → owning package names, in package order.
    pub agent_owners: BTreeMap<String, Vec<String>>,
}

/// Environment identity variables stripped before comparing two package MCP
/// entries (they derive from the package, not the manifest declaration).
const IDENTITY_ENV: [&str; 4] = [
    "REASONIX_PLUGIN_ROOT",
    "REASONIX_PLUGIN_NAME",
    "REASONIX_PLUGIN_VERSION",
    "CLAUDE_PLUGIN_ROOT",
];

/// Overlays enabled plugin package capabilities onto `config`.
///
/// A config-authored entry of the same name wins; a package-owned re-declaration
/// that matches what the package already registered is skipped silently; any
/// other same-name package entry is skipped with a conflict warning.
///
/// `packages` must already be sorted by package name so warning and owner order
/// are stable. `workspace_root` expands the project-dir placeholders.
pub fn merge_installed_packages(
    config: &mut Config,
    packages: &[InstalledPackage],
    workspace_root: &str,
) -> PackageOverlay {
    let mut overlay = PackageOverlay::default();
    for package in packages {
        for warning in &package.warnings {
            overlay
                .warnings
                .push(format!("{}: {warning}", package.name));
        }

        for root in &package.skill_roots {
            add_skill_root(config, &mut overlay.skill_owners, root, &package.name);
        }
        for root in &package.agent_roots {
            add_skill_root(config, &mut overlay.skill_owners, root, &package.name);
            add_owner(&mut overlay.agent_owners, root, &package.name);
        }

        for (name, server) in &package.mcp_servers {
            let entry = build_entry(package, name, server, workspace_root);
            match config
                .plugins
                .iter()
                .find(|existing| existing.name == *name)
            {
                Some(existing) => {
                    let package_owned = overlay.mcp_owners.contains_key(name);
                    if package_owned && entries_equal(existing, &entry) {
                        continue;
                    } else if package_owned {
                        let owner = &overlay.mcp_owners[name];
                        overlay.warnings.push(format!(
                            "{}: plugin MCP server {name:?} conflicts with package {owner} and was skipped",
                            package.name
                        ));
                    } else {
                        overlay.warnings.push(format!(
                            "{}: plugin MCP server {name:?} skipped because config already defines that name",
                            package.name
                        ));
                    }
                }
                None => {
                    config.plugins.push(entry);
                    overlay
                        .mcp_owners
                        .insert(name.clone(), package.name.clone());
                }
            }
        }
    }
    overlay
}

fn add_skill_root(
    config: &mut Config,
    owners: &mut BTreeMap<String, Vec<String>>,
    root: &str,
    package: &str,
) {
    let root = root.trim();
    if root.is_empty() {
        return;
    }
    if !config
        .skills
        .paths
        .iter()
        .any(|existing| existing.trim() == root)
    {
        config.skills.paths.push(root.to_owned());
    }
    add_owner(owners, root, package);
}

fn add_owner(owners: &mut BTreeMap<String, Vec<String>>, root: &str, package: &str) {
    let owners = owners.entry(root.to_owned()).or_default();
    if !owners.iter().any(|owner| owner == package) {
        owners.push(package.to_owned());
    }
}

/// Builds the runtime `PluginEntry` for one package MCP server, expanding the
/// package-root and workspace placeholders.
fn build_entry(
    package: &InstalledPackage,
    name: &str,
    server: &PackageMcpServer,
    workspace_root: &str,
) -> PluginEntry {
    let command = expand_command(&package.root, &server.command);
    let args = server
        .args
        .iter()
        .map(|arg| expand_workspace(&package.root, workspace_root, arg))
        .collect();
    let mut env: BTreeMap<String, String> = server
        .env
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                expand_workspace(&package.root, workspace_root, value),
            )
        })
        .collect();
    let url = expand_workspace(&package.root, workspace_root, server.url.trim());
    let headers = server
        .headers
        .iter()
        .map(|(key, value)| {
            (
                key.clone(),
                expand_workspace(&package.root, workspace_root, value),
            )
        })
        .collect();

    env.insert("REASONIX_PLUGIN_ROOT".to_owned(), package.root.clone());
    env.insert("REASONIX_PLUGIN_NAME".to_owned(), package.name.clone());
    env.insert("CLAUDE_PLUGIN_ROOT".to_owned(), package.root.clone());
    env.insert("CLAUDE_PROJECT_DIR".to_owned(), workspace_root.to_owned());
    env.insert(
        "REASONIX_WORKSPACE_ROOT".to_owned(),
        workspace_root.to_owned(),
    );
    if !package.version.trim().is_empty() {
        env.insert(
            "REASONIX_PLUGIN_VERSION".to_owned(),
            package.version.clone(),
        );
    }

    PluginEntry {
        name: name.to_owned(),
        kind: server.kind.clone(),
        command,
        args,
        env,
        url,
        headers,
        auto_start: server.auto_start,
        load: server.load.clone(),
        source: PluginSource::PluginPackage,
        ..PluginEntry::default()
    }
}

fn expand_command(root: &str, command: &str) -> String {
    let expanded = expand_root(root, command.trim());
    if expanded.is_empty() || PathBuf::from(&expanded).is_absolute() {
        return expanded;
    }
    // A `${REASONIX_PLUGIN_ROOT}` (or `${CLAUDE_PLUGIN_ROOT}`) reference already
    // expands to `<root>/rel`; prepending the root again would double-prefix it
    // on a non-Windows host. Only a bare relative command is joined to the
    // package root.
    if expanded.strip_prefix(root).is_some() {
        return expanded;
    }
    let rel = expanded.replace('/', std::path::MAIN_SEPARATOR_STR);
    PathBuf::from(root).join(rel).to_string_lossy().into_owned()
}

fn expand_workspace(root: &str, workspace_root: &str, value: &str) -> String {
    let value = expand_root(root, value);
    let value = expand_var(&value, "${CLAUDE_PROJECT_DIR}", workspace_root);
    expand_var(&value, "$CLAUDE_PROJECT_DIR", workspace_root)
}

fn expand_root(root: &str, value: &str) -> String {
    // The native manifest names the package root `REASONIX_PLUGIN_ROOT`; the
    // Claude compatibility formats name it `CLAUDE_PLUGIN_ROOT`. Both spellings
    // expand to the same package root.
    let value = expand_var(value, "${REASONIX_PLUGIN_ROOT}", root);
    let value = expand_var(&value, "$REASONIX_PLUGIN_ROOT", root);
    let value = expand_var(&value, "${CLAUDE_PLUGIN_ROOT}", root);
    expand_var(&value, "$CLAUDE_PLUGIN_ROOT", root)
}

/// Replaces every occurrence of `placeholder` with `root`, normalizing the
/// path suffix after an occurrence to the host separator.
fn expand_var(value: &str, placeholder: &str, root: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(idx) = rest.find(placeholder) {
        out.push_str(&rest[..idx]);
        out.push_str(root);
        rest = &rest[idx + placeholder.len()..];
        let suffix_end = rest.find('$').unwrap_or(rest.len());
        let suffix = &rest[..suffix_end];
        out.push_str(&suffix.replace('/', std::path::MAIN_SEPARATOR_STR));
        rest = &rest[suffix_end..];
    }
    out.push_str(rest);
    out
}

/// Whether two package MCP entries declare the same server, ignoring the
/// identity environment variables that derive from the package itself.
fn entries_equal(a: &PluginEntry, b: &PluginEntry) -> bool {
    let mut a_env: BTreeMap<String, String> = a.env.clone();
    let mut b_env: BTreeMap<String, String> = b.env.clone();
    for identity in IDENTITY_ENV {
        a_env.remove(identity);
        b_env.remove(identity);
    }
    a.name == b.name
        && a.kind == b.kind
        && a.command == b.command
        && a.args == b.args
        && a_env == b_env
        && a.url == b.url
        && a.headers == b.headers
        && a.auto_start == b.auto_start
        && a.load == b.load
}

/// The MCP servers a set of packages contributes, keyed by server name, for
/// the host/preview enumeration. Package order is preserved in the set.
pub fn package_server_names(packages: &[InstalledPackage]) -> BTreeSet<String> {
    packages
        .iter()
        .flat_map(|package| package.mcp_servers.keys().cloned())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(command: &str) -> PackageMcpServer {
        PackageMcpServer {
            command: command.to_owned(),
            ..PackageMcpServer::default()
        }
    }

    fn joined(root: &str, rel: &str) -> String {
        let rel = rel.replace('/', std::path::MAIN_SEPARATOR_STR);
        std::path::PathBuf::from(root)
            .join(rel)
            .to_string_lossy()
            .into_owned()
    }

    fn package(name: &str, servers: BTreeMap<String, PackageMcpServer>) -> InstalledPackage {
        InstalledPackage {
            name: name.to_owned(),
            version: "1.0.0".to_owned(),
            root: format!("/opt/plugins/{name}"),
            mcp_servers: servers,
            ..InstalledPackage::default()
        }
    }

    #[test]
    fn package_servers_overlay_onto_empty_config() {
        let mut servers = BTreeMap::new();
        servers.insert("memory".to_owned(), server("server-memory"));
        let pkg = package("notes", servers);

        let mut config = Config::default();
        let overlay = merge_installed_packages(&mut config, &[pkg], "/ws");

        assert_eq!(config.plugins.len(), 1);
        let entry = &config.plugins[0];
        assert_eq!(entry.name, "memory");
        assert_eq!(entry.source, PluginSource::PluginPackage);
        let expected_command = joined("/opt/plugins/notes", "server-memory");
        assert_eq!(entry.command, expected_command);
        assert_eq!(entry.env["REASONIX_PLUGIN_NAME"], "notes");
        assert_eq!(entry.env["CLAUDE_PLUGIN_ROOT"], "/opt/plugins/notes");
        assert_eq!(entry.env["CLAUDE_PROJECT_DIR"], "/ws");
        assert_eq!(overlay.mcp_owners["memory"], "notes");
        assert!(overlay.warnings.is_empty());
    }

    #[test]
    fn config_authored_entry_wins_over_a_package_entry() {
        let mut servers = BTreeMap::new();
        servers.insert("memory".to_owned(), server("pkg-server"));
        let pkg = package("notes", servers);

        let mut config = Config::default();
        config.plugins.push(PluginEntry {
            name: "memory".to_owned(),
            command: "config-server".to_owned(),
            source: PluginSource::UserConfig,
            ..PluginEntry::default()
        });

        let overlay = merge_installed_packages(&mut config, &[pkg], "/ws");

        assert_eq!(config.plugins.len(), 1);
        assert_eq!(config.plugins[0].command, "config-server");
        assert!(
            overlay
                .warnings
                .iter()
                .any(|warning| warning.contains("config already defines that name"))
        );
        assert!(!overlay.mcp_owners.contains_key("memory"));
    }

    #[test]
    fn a_redeclared_equal_package_entry_is_skipped_silently() {
        let mut first = BTreeMap::new();
        first.insert("memory".to_owned(), server("server-memory"));
        let mut second = BTreeMap::new();
        second.insert("memory".to_owned(), server("server-memory"));

        let mut config = Config::default();
        let overlay = merge_installed_packages(
            &mut config,
            &[package("notes", first), package("notes", second)],
            "/ws",
        );

        assert_eq!(config.plugins.len(), 1);
        assert!(overlay.warnings.is_empty());
    }

    #[test]
    fn package_warnings_and_roots_are_collected() {
        let pkg = InstalledPackage {
            name: "notes".to_owned(),
            version: "1.0.0".to_owned(),
            root: "/opt/plugins/notes".to_owned(),
            warnings: vec!["manifest is loose".to_owned()],
            skill_roots: vec!["skills".to_owned()],
            agent_roots: vec!["agents".to_owned()],
            ..InstalledPackage::default()
        };

        let mut config = Config::default();
        let overlay = merge_installed_packages(&mut config, &[pkg], "/ws");

        assert_eq!(overlay.warnings, vec!["notes: manifest is loose"]);
        assert!(config.skills.paths.contains(&"skills".to_owned()));
        assert!(config.skills.paths.contains(&"agents".to_owned()));
        assert_eq!(overlay.skill_owners["skills"], vec!["notes"]);
        assert_eq!(overlay.agent_owners["agents"], vec!["notes"]);
    }

    #[test]
    fn placeholders_expand_to_root_and_workspace() {
        let mut servers = BTreeMap::new();
        let mut env = BTreeMap::new();
        env.insert(
            "TRACE_FILE".to_owned(),
            "${CLAUDE_PLUGIN_ROOT}/trace.log".to_owned(),
        );
        env.insert(
            "PROMPT_FILE".to_owned(),
            "${CLAUDE_PROJECT_DIR}/prompt.md".to_owned(),
        );
        servers.insert(
            "docs".to_owned(),
            PackageMcpServer {
                command: "${CLAUDE_PLUGIN_ROOT}/bin/docs".to_owned(),
                env,
                ..PackageMcpServer::default()
            },
        );
        let pkg = InstalledPackage {
            name: "docs".to_owned(),
            version: "1.0.0".to_owned(),
            root: "C:/plugins/docs".to_owned(),
            mcp_servers: servers,
            ..InstalledPackage::default()
        };

        let mut config = Config::default();
        merge_installed_packages(&mut config, &[pkg], "/ws");

        let entry = &config.plugins[0];
        let sep = std::path::MAIN_SEPARATOR_STR;
        let expected_command = format!("C:/plugins/docs{sep}bin{sep}docs");
        assert_eq!(entry.command, expected_command);
        assert_eq!(
            entry.env["TRACE_FILE"],
            format!("C:/plugins/docs{}trace.log", std::path::MAIN_SEPARATOR_STR)
        );
        assert_eq!(entry.env["PROMPT_FILE"], format!("/ws{sep}prompt.md"));
    }

    #[test]
    fn the_native_plugin_root_placeholder_expands_like_the_compat_one() {
        let mut servers = BTreeMap::new();
        servers.insert(
            "counter".to_owned(),
            PackageMcpServer {
                command: "${REASONIX_PLUGIN_ROOT}/bin/line-counter.exe".to_owned(),
                args: vec!["$REASONIX_PLUGIN_ROOT/fixture.txt".to_owned()],
                ..PackageMcpServer::default()
            },
        );
        let pkg = InstalledPackage {
            name: "counter".to_owned(),
            version: "0.1.0".to_owned(),
            root: "C:/plugins/counter".to_owned(),
            mcp_servers: servers,
            ..InstalledPackage::default()
        };

        let mut config = Config::default();
        merge_installed_packages(&mut config, &[pkg], "/ws");

        let sep = std::path::MAIN_SEPARATOR_STR;
        let entry = &config.plugins[0];
        assert_eq!(
            entry.command,
            format!("C:/plugins/counter{sep}bin{sep}line-counter.exe")
        );
        assert_eq!(
            entry.args,
            vec![format!("C:/plugins/counter{sep}fixture.txt")]
        );
    }

    #[test]
    fn merged_package_entries_render_in_the_project_delta() {
        let mut servers = BTreeMap::new();
        servers.insert("memory".to_owned(), server("server-memory"));
        let pkg = package("notes", servers);

        let mut config = Config::default();
        merge_installed_packages(&mut config, &[pkg], "/ws");

        let delta = crate::render_scope::render_toml_project_delta(&config);
        let expected_command = joined("/opt/plugins/notes", "server-memory");
        assert!(delta.contains("[[plugins]]"));
        assert!(delta.contains("name = \"memory\""));
        assert!(delta.contains(&format!("command = {expected_command:?}")));
    }
}
