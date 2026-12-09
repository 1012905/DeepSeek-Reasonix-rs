//! Claude Code's own `~/.claude.json` import (claudejson.go, §10.20).
//!
//! Claude writes MCP servers to three places and `.mcp.json` — the only one a
//! project scan reads — is the one `claude mcp add` does not use by default. Its
//! default is the per-project map inside the user's own `~/.claude.json`, so a
//! machine can hold every server it has there and none where a project scan
//! looks.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use reasonix_core::fileencoding::read_file_utf8;
use serde::Deserialize;

use crate::mcp::{McpServerSpec, specs_to_entries};
use crate::plugin::{PluginEntry, PluginSource};
use crate::roots::same_path;
use crate::write::resolve_config_write_path;

/// The file Claude Code keeps its server maps in.
pub const CLAUDE_JSON_FILE: &str = ".claude.json";

/// Why a `~/.claude.json` read could not answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ClaudeMcpError {
    /// The access check refused the path.
    #[error("{0}")]
    Access(crate::write::WriteError),
    /// The file exists but could not be read.
    #[error("read Claude config {path:?}: {message}")]
    Read { path: String, message: String },
    /// The body is not the JSON document Claude Code writes.
    #[error("parse Claude config {path:?}: {message}")]
    Parse { path: String, message: String },
}

/// One entry of Claude Code's per-project map; only its servers matter here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ClaudeProject {
    #[serde(rename = "mcpServers", default)]
    mcp_servers: BTreeMap<String, McpServerSpec>,
}

#[derive(Debug, Default, Deserialize)]
struct ClaudeDocument {
    #[serde(rename = "mcpServers", default)]
    mcp_servers: BTreeMap<String, McpServerSpec>,
    #[serde(default)]
    projects: BTreeMap<String, ClaudeProject>,
}

/// The servers Claude Code holds for this workspace: the per-project map, then
/// the user-wide one — Claude's own order, where a project's servers outrank a
/// same-named user-wide one.
///
/// An unreadable or malformed file yields nothing rather than failing the load:
/// it belongs to another tool, and refusing to start over a typo in it is the
/// worse answer.
pub fn load_claude_mcp(path: &Path, root: &Path) -> Vec<PluginEntry> {
    load_claude_mcp_strict(path, root).unwrap_or_default()
}

/// The strict form: the two-source read plus the failure it could not swallow.
pub fn load_claude_mcp_strict(
    path: &Path,
    root: &Path,
) -> Result<Vec<PluginEntry>, ClaudeMcpError> {
    if path.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let display = path.to_string_lossy().into_owned();
    let resolved = resolve_config_write_path(path, false).map_err(ClaudeMcpError::Access)?;
    let body = match read_file_utf8(&resolved) {
        Ok(body) => body,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ClaudeMcpError::Read {
                path: display,
                message: error.to_string(),
            });
        }
    };
    let doc: ClaudeDocument =
        serde_json::from_slice(&body).map_err(|error| ClaudeMcpError::Parse {
            path: display,
            message: error.to_string(),
        })?;
    let local = claude_project_servers(&doc.projects, root);
    let mut out = specs_to_entries(&local, PluginSource::ClaudeLocal);
    out.extend(specs_to_entries(&doc.mcp_servers, PluginSource::ClaudeUser));
    Ok(out)
}

/// The server map Claude Code holds for `root`. Its keys are absolute paths in
/// Claude's own spelling — forward slashes on Windows, where the same directory
/// is also spelled with backslashes — so they are compared as paths.
pub(crate) fn claude_project_servers(
    projects: &BTreeMap<String, ClaudeProject>,
    root: &Path,
) -> BTreeMap<String, McpServerSpec> {
    for (key, project) in projects {
        if same_path(Path::new(key), root) {
            return project.mcp_servers.clone();
        }
    }
    BTreeMap::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::clean_path;
    use crate::roots::RootEnv;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/test-tmp/claudejson")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn pinned_home_binding(vars: &[(&str, &str)]) -> RootEnv {
        let mut binding = RootEnv::process();
        binding.env = crate::paths::DirEnv::with_vars(
            vars.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            PathBuf::from(if cfg!(windows) { "C:\\wd" } else { "/wd" }),
        );
        binding
    }

    #[test]
    fn a_pinned_home_never_reaches_the_real_claude_file() {
        let pinned = pinned_home_binding(&[(
            "REASONIX_RS_HOME",
            if cfg!(windows) {
                "C:\\pinned"
            } else {
                "/pinned"
            },
        )]);
        assert!(!pinned.pinned_home_dir().as_os_str().is_empty());
        assert!(pinned.claude_config_path().as_os_str().is_empty());
        assert!(pinned.legacy_config_path().as_os_str().is_empty());
    }

    #[test]
    fn claude_config_dir_moves_the_file_before_the_home() {
        let dir = scratch("config-dir");
        let binding = pinned_home_binding(&[("CLAUDE_CONFIG_DIR", &dir.to_string_lossy())]);
        assert_eq!(
            binding.claude_config_path(),
            clean_path(&dir.join(CLAUDE_JSON_FILE)),
            "the variable wins, and it is not a Reasonix pin"
        );
    }

    #[test]
    fn without_the_variable_the_file_sits_in_the_home() {
        let home = scratch("home");
        let name = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let binding = pinned_home_binding(&[(name, &home.to_string_lossy())]);
        assert_eq!(
            binding.claude_config_path(),
            clean_path(&home.join(CLAUDE_JSON_FILE))
        );
        assert_eq!(
            binding.legacy_config_path(),
            clean_path(&home.join(".reasonix").join("config.json"))
        );
    }

    #[test]
    fn an_unresolvable_home_answers_empty_never_a_relative_path() {
        let binding = pinned_home_binding(&[("HOME", ""), ("USERPROFILE", "")]);
        assert!(
            binding.claude_config_path().as_os_str().is_empty(),
            "joining an empty home would put the file in the working directory"
        );
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let dir = scratch("missing");
        let path = dir.join(CLAUDE_JSON_FILE);
        assert!(load_claude_mcp(&path, &dir).is_empty());
        assert!(load_claude_mcp_strict(&path, &dir).unwrap().is_empty());
    }

    #[test]
    fn a_blank_path_reads_as_no_servers() {
        assert!(
            load_claude_mcp_strict(Path::new(""), Path::new("."))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_malformed_document_yields_nothing_and_the_strict_form_says_so() {
        let dir = scratch("malformed");
        let path = dir.join(CLAUDE_JSON_FILE);
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(load_claude_mcp(&path, &dir).is_empty());
        let err = load_claude_mcp_strict(&path, &dir).expect_err("strict keeps it");
        assert!(matches!(err, ClaudeMcpError::Parse { .. }), "{err:?}");
    }

    #[test]
    fn project_servers_come_before_the_user_wide_ones_and_sort_by_name() {
        let dir = scratch("order");
        let project = dir.join("ws");
        std::fs::create_dir_all(&project).unwrap();
        let path = dir.join(CLAUDE_JSON_FILE);
        // Written in the reverse of the order the import must produce.
        std::fs::write(
            &path,
            format!(
                r#"{{"mcpServers":{{"zeta":{{"command":"z"}},"alpha":{{"command":"a"}}}},
                     "projects":{{"{}":{{"mcpServers":{{"proj":{{"command":"p"}}}}}}}}}}"#,
                project.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .unwrap();
        let entries = load_claude_mcp(&path, &project);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["proj", "alpha", "zeta"]);
        assert_eq!(entries[0].source, PluginSource::ClaudeLocal);
        assert_eq!(entries[1].source, PluginSource::ClaudeUser);
    }

    #[test]
    fn a_project_key_is_matched_as_a_path_not_as_a_string() {
        let dir = scratch("pathkey");
        let mut projects = BTreeMap::new();
        // Claude's own spelling: forward slashes, no trailing separator.
        let key = dir.to_string_lossy().replace('\\', "/");
        let project: ClaudeProject =
            serde_json::from_str(r#"{"mcpServers":{"one":{"command":"x"}}}"#).unwrap();
        assert_eq!(project.mcp_servers.len(), 1);
        projects.insert(key, project);
        assert_eq!(claude_project_servers(&projects, &dir).len(), 1);
        assert!(
            claude_project_servers(&projects, Path::new("/no-such-workspace-anywhere")).is_empty()
        );
    }

    #[test]
    fn a_spec_with_no_transport_still_imports() {
        // Unlike .mcp.json, this file is read as Claude wrote it: an entry with
        // neither command nor URL is that tool's problem, not a dropped server.
        let dir = scratch("keep");
        let path = dir.join(CLAUDE_JSON_FILE);
        std::fs::write(&path, br#"{"mcpServers":{"empty":{}}}"#).unwrap();
        let entries = load_claude_mcp(&path, &dir);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "empty");
    }

    #[test]
    fn a_url_spec_keeps_its_transport_and_headers() {
        let dir = scratch("url");
        let path = dir.join(CLAUDE_JSON_FILE);
        std::fs::write(
            &path,
            br#"{"mcpServers":{"remote":{"type":"http","url":"https://x/mcp","headers":{"A":"b"}}}}"#,
        )
        .unwrap();
        let entries = load_claude_mcp(&path, &dir);
        assert_eq!(entries[0].kind, "http");
        assert_eq!(entries[0].url, "https://x/mcp");
        assert_eq!(entries[0].headers.get("A").map(String::as_str), Some("b"));
    }

    #[test]
    fn an_unrelated_claude_field_does_not_disturb_the_import() {
        let dir = scratch("extra");
        let path = dir.join(CLAUDE_JSON_FILE);
        std::fs::write(
            &path,
            br#"{"firstStartTime":"x","installMethod":"native","mcpServers":{"s":{"command":"c"}}}"#,
        )
        .unwrap();
        let entries = load_claude_mcp(&path, &dir);
        assert_eq!(
            entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
            vec!["s"]
        );
    }
}
