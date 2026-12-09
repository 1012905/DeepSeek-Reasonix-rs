//! Reading cc-switch's own database for the MCP servers it enabled for
//! Reasonix (docs/contracts/state.md §4).
//!
//! The database belongs to a third-party tool: it is opened read-only and
//! never written. Newer cc-switch stores servers in SQLite, older installs
//! kept them in JSON files, so both shapes are read.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

use crate::mcp::validate_plugin;
use crate::plugin::{PluginEntry, PluginSource};

/// The directory cc-switch keeps its state in, under the user's home.
pub const CC_SWITCH_DIR: &str = ".cc-switch";

/// The legacy files an older cc-switch kept its servers in.
const LEGACY_FILES: [&str; 3] = ["config.json", "config.json.migrated", "config.json.bak"];

/// Why a cc-switch import failed. Every failure names the stage it happened
/// in, so the reader and the caller can tell them apart.
#[derive(Debug, thiserror::Error)]
pub enum CcSwitchError {
    #[error("cc-switch import: open {path}: {source}")]
    Open {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("cc-switch import: inspect {path}: {source}")]
    Inspect {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("cc-switch import: read {path}: {source}")]
    Read {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("cc-switch import: server {name:?} config: {source}")]
    ServerConfig {
        name: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("cc-switch import: parse {path}: {source}")]
    Parse {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("cc-switch import: inspect {path}: unexpected enabled_reasonix column count {count}")]
    ColumnCount { path: String, count: i64 },
    #[error("cc-switch import: {message}")]
    Plugin { message: String },
    #[error("cc-switch import: no Reasonix-enabled MCP servers found in {root}")]
    Empty { root: String },
    #[error("cc-switch import: read {path}: {source}")]
    ReadFile {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// One imported server and whether the host recommends it.
#[derive(Debug, Clone, PartialEq)]
pub struct McpImportCandidate {
    pub entry: PluginEntry,
    pub recommended: bool,
    pub reasons: Vec<String>,
}

/// The cc-switch state directory under a user's home.
pub fn cc_switch_root(home: &Path) -> PathBuf {
    home.join(CC_SWITCH_DIR)
}

/// Reads the MCP servers cc-switch enabled for Reasonix.
pub fn load_ccswitch_mcp(home: &Path) -> Result<Vec<PluginEntry>, CcSwitchError> {
    load_ccswitch_mcp_from_root(&cc_switch_root(home))
}

/// Reads the MCP servers cc-switch enabled for Reasonix from one state
/// directory, taking the database when it exists and the legacy files
/// otherwise.
pub fn load_ccswitch_mcp_from_root(root: &Path) -> Result<Vec<PluginEntry>, CcSwitchError> {
    let database = root.join("cc-switch.db");
    match fs::metadata(&database) {
        Ok(_) => return load_ccswitch_mcp_db(&database),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(CcSwitchError::ReadFile {
                path: database.to_string_lossy().to_string(),
                source: err,
            });
        }
    }
    for name in LEGACY_FILES {
        let path = root.join(name);
        match load_ccswitch_legacy_config(&path) {
            Ok(entries) if !entries.is_empty() => return Ok(entries),
            Ok(_) => {}
            Err(err) => {
                let missing = matches!(&err, CcSwitchError::ReadFile { source, .. }
                    if source.kind() == std::io::ErrorKind::NotFound);
                if !missing {
                    return Err(err);
                }
            }
        }
    }
    Err(CcSwitchError::Empty {
        root: root.to_string_lossy().to_string(),
    })
}

/// Reads the enabled servers from a cc-switch database, read-only.
pub fn load_ccswitch_mcp_db(path: &Path) -> Result<Vec<PluginEntry>, CcSwitchError> {
    let path_text = path.to_string_lossy().to_string();
    let connection = Connection::open_with_flags(
        read_only_dsn(path),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .map_err(|source| CcSwitchError::Open {
        path: path_text.clone(),
        source,
    })?;
    let _ = connection.execute_batch("PRAGMA busy_timeout=150");
    let reasonix_columns: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('mcp_servers') WHERE name='enabled_reasonix'",
            [],
            |row| row.get(0),
        )
        .map_err(|source| CcSwitchError::Inspect {
            path: path_text.clone(),
            source,
        })?;
    let query = match enabled_query(reasonix_columns) {
        Ok(query) => query,
        Err(count) => {
            return Err(CcSwitchError::ColumnCount {
                path: path_text.clone(),
                count,
            });
        }
    };
    let selected = {
        let mut statement = connection
            .prepare(query)
            .map_err(|source| CcSwitchError::Read {
                path: path_text.clone(),
                source,
            })?;
        let mut rows = statement.query([]).map_err(|source| CcSwitchError::Read {
            path: path_text.clone(),
            source,
        })?;
        let mut selected = Vec::new();
        while let Some(row) = rows.next().map_err(|source| CcSwitchError::Read {
            path: path_text.clone(),
            source,
        })? {
            selected.push(CcSwitchRow {
                id: row.get(0).map_err(|source| CcSwitchError::Read {
                    path: path_text.clone(),
                    source,
                })?,
                name: row.get(1).map_err(|source| CcSwitchError::Read {
                    path: path_text.clone(),
                    source,
                })?,
                server_config: row.get(2).map_err(|source| CcSwitchError::Read {
                    path: path_text.clone(),
                    source,
                })?,
            });
        }
        selected
    };
    rows_to_plugins(&selected)
}

/// The query that reads the servers a cc-switch shape enables. A pre-v16
/// table has no Reasonix flag and falls back to Codex; any other number of
/// Reasonix flags is a shape this reader does not know.
fn enabled_query(reasonix_columns: i64) -> Result<&'static str, i64> {
    match reasonix_columns {
        0 => Ok(
            "SELECT id, name, server_config FROM mcp_servers WHERE enabled_codex = 1 ORDER BY name, id",
        ),
        1 => Ok(
            "SELECT id, name, server_config FROM mcp_servers WHERE enabled_reasonix = 1 ORDER BY name, id",
        ),
        other => Err(other),
    }
}

/// The read-only DSN the external database is opened with.
pub fn read_only_dsn(path: &Path) -> String {
    let mut slash = path.to_string_lossy().replace('\\', "/");
    if !slash.starts_with('/') {
        slash = format!("/{slash}");
    }
    format!("file://{slash}?mode=ro")
}

struct CcSwitchRow {
    id: String,
    name: String,
    server_config: String,
}

/// One cc-switch server's stored specification.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct McpServerSpec {
    #[serde(rename = "type")]
    kind: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    url: String,
    headers: BTreeMap<String, String>,
}

/// One legacy cc-switch server entry.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacyServer {
    id: String,
    name: String,
    server: McpServerSpec,
    apps: LegacyApps,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacyApps {
    codex: bool,
    reasonix: Option<bool>,
}

fn rows_to_plugins(rows: &[CcSwitchRow]) -> Result<Vec<PluginEntry>, CcSwitchError> {
    let mut entries = Vec::with_capacity(rows.len());
    for row in rows {
        let spec: McpServerSpec = serde_json::from_str(&row.server_config).map_err(|source| {
            CcSwitchError::ServerConfig {
                name: row.name.clone(),
                source,
            }
        })?;
        let name = {
            let trimmed = row.id.trim();
            if trimmed.is_empty() {
                row.name.clone()
            } else {
                trimmed.to_string()
            }
        };
        let entry = plugin_from_spec(&name, &spec);
        validate_plugin(&entry).map_err(|error| CcSwitchError::Plugin {
            message: error.to_string(),
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

/// Reads the servers an older cc-switch kept in a JSON file.
pub fn load_ccswitch_legacy_config(path: &Path) -> Result<Vec<PluginEntry>, CcSwitchError> {
    let path_text = path.to_string_lossy().to_string();
    let body = fs::read_to_string(path).map_err(|source| CcSwitchError::ReadFile {
        path: path_text.clone(),
        source,
    })?;
    let document: LegacyDocument =
        serde_json::from_str(&body).map_err(|source| CcSwitchError::Parse {
            path: path_text.clone(),
            source,
        })?;
    let mut entries = Vec::new();
    for (key, server) in document.mcp.servers {
        let enabled = server.apps.reasonix.unwrap_or(server.apps.codex);
        if !enabled {
            continue;
        }
        let name = if !server.name.trim().is_empty() {
            server.name.clone()
        } else if !server.id.trim().is_empty() {
            server.id.clone()
        } else {
            key.clone()
        };
        let entry = plugin_from_spec(&name, &server.server);
        validate_plugin(&entry).map_err(|error| CcSwitchError::Plugin {
            message: error.to_string(),
        })?;
        entries.push(entry);
    }
    Ok(entries)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacyDocument {
    mcp: LegacyMcp,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LegacyMcp {
    servers: BTreeMap<String, LegacyServer>,
}

fn plugin_from_spec(name: &str, spec: &McpServerSpec) -> PluginEntry {
    PluginEntry {
        name: name.to_owned(),
        kind: spec.kind.clone(),
        command: spec.command.clone(),
        args: spec.args.clone(),
        env: spec.env.clone(),
        url: spec.url.clone(),
        headers: spec.headers.clone(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    }
}

/// Classifies an imported server: what makes it heavy, personal or unsafe to
/// run, and whether the host recommends it.
pub fn classify_mcp_import_candidate(entry: &PluginEntry) -> McpImportCandidate {
    let mut candidate = McpImportCandidate {
        entry: entry.clone(),
        recommended: true,
        reasons: Vec::new(),
    };
    let kind = entry.kind.trim().to_lowercase();
    let name = entry.name.to_lowercase();
    let command = Path::new(&entry.command)
        .file_name()
        .map(|base| base.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| ".".to_string());
    if kind == "sse" {
        candidate.reasons.push("unsupported sse".to_string());
        candidate.recommended = false;
    }
    if name.contains("chrome-devtools") {
        candidate.reasons.push("browser/heavy".to_string());
        candidate.recommended = false;
    }
    if command == "npx" || command == "uvx" {
        for argument in &entry.args {
            if argument.to_lowercase().contains("@latest") {
                candidate.reasons.push("@latest".to_string());
                candidate.recommended = false;
                break;
            }
        }
    }
    if !entry.headers.is_empty() || !entry.env.is_empty() {
        candidate.reasons.push("auth/env".to_string());
        if !is_common_doc_mcp(&name) {
            candidate.recommended = false;
        }
    }
    if name.contains("flomo")
        || name.contains("dida")
        || name.contains("ynote")
        || name.contains("youdao")
    {
        candidate.reasons.push("personal".to_string());
        candidate.recommended = false;
    }
    if candidate.recommended {
        candidate.reasons.insert(0, "recommended".to_string());
    }
    if candidate.reasons.is_empty() {
        candidate.reasons.push("candidate".to_string());
    }
    candidate
}

fn is_common_doc_mcp(name: &str) -> bool {
    name.contains("context7") || name.contains("exa") || name.contains("fetch")
}

#[cfg(test)]
mod tests {
    use super::*;

    use rusqlite::Connection;

    fn temps() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn seed(path: &Path, reasonix_column: bool) {
        let connection = Connection::open(path).expect("seed");
        if reasonix_column {
            connection
                .execute_batch(
                    "CREATE TABLE mcp_servers(id TEXT, name TEXT, server_config TEXT,
                     enabled_codex INTEGER, enabled_reasonix INTEGER);",
                )
                .expect("schema");
            connection
                .execute(
                    "INSERT INTO mcp_servers VALUES('alpha','Alpha','{\"type\":\"stdio\",\"command\":\"npx\",\"args\":[\"-y\",\"pkg\"]}',1,1)",
                    [],
                )
                .expect("row");
            connection
                .execute(
                    "INSERT INTO mcp_servers VALUES('beta','Beta','{\"type\":\"stdio\",\"command\":\"node\",\"args\":[\"b.js\"]}',1,0)",
                    [],
                )
                .expect("row");
        } else {
            connection
                .execute_batch(
                    "CREATE TABLE mcp_servers(id TEXT, name TEXT, server_config TEXT, enabled_codex INTEGER);",
                )
                .expect("schema");
            connection
                .execute(
                    "INSERT INTO mcp_servers VALUES('alpha','Alpha','{\"type\":\"stdio\",\"command\":\"npx\",\"args\":[\"-y\",\"pkg\"]}',1)",
                    [],
                )
                .expect("row");
            connection
                .execute(
                    "INSERT INTO mcp_servers VALUES('beta','Beta','{\"type\":\"stdio\",\"command\":\"node\",\"args\":[\"b.js\"]}',0)",
                    [],
                )
                .expect("row");
        }
    }

    #[test]
    fn a_pre_v16_database_reads_the_codex_enabled_servers() {
        let dir = temps();
        let database = dir.path().join("cc-switch.db");
        seed(&database, false);
        let entries = load_ccswitch_mcp_db(&database).expect("read");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "alpha");
        assert_eq!(entries[0].command, "npx");
        assert_eq!(entries[0].args, vec!["-y".to_string(), "pkg".to_string()]);
    }

    #[test]
    fn a_v16_database_reads_the_reasonix_enabled_servers() {
        let dir = temps();
        let database = dir.path().join("cc-switch.db");
        seed(&database, true);
        let entries = load_ccswitch_mcp_db(&database).expect("read");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "alpha");
    }

    #[test]
    fn the_external_database_is_never_written() {
        let dir = temps();
        let database = dir.path().join("cc-switch.db");
        seed(&database, true);
        let before = fs::read(&database).expect("read");
        load_ccswitch_mcp_db(&database).expect("read");
        let after = fs::read(&database).expect("read");
        assert_eq!(before, after, "the external database was written");
    }

    #[test]
    fn the_read_only_dsn_refuses_a_write() {
        let dir = temps();
        let database = dir.path().join("cc-switch.db");
        seed(&database, true);
        let connection = Connection::open_with_flags(
            read_only_dsn(&database),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
        )
        .expect("open");
        assert!(
            connection.execute("DELETE FROM mcp_servers", []).is_err(),
            "the read-only DSN allowed a write"
        );
    }

    #[test]
    fn an_unexpected_column_count_is_refused() {
        assert!(
            enabled_query(0)
                .expect("pre-v16")
                .contains("enabled_codex = 1")
        );
        assert!(
            enabled_query(1)
                .expect("v16")
                .contains("enabled_reasonix = 1")
        );
        assert_eq!(enabled_query(2), Err(2));
    }

    #[test]
    fn a_legacy_config_file_is_read_when_no_database_exists() {
        let dir = temps();
        let root = dir.path().join(".cc-switch");
        fs::create_dir_all(&root).expect("root");
        fs::write(
            root.join("config.json"),
            r#"{"mcp":{"servers":{
                "b-key":{"id":"beta","name":"Beta","server":{"type":"stdio","command":"node","args":["b.js"]},"apps":{"codex":true}},
                "a-key":{"id":"alpha","name":"","server":{"type":"stdio","command":"npx","args":["-y","pkg"]},"apps":{"codex":true,"reasonix":false}}
            }}}"#,
        )
        .expect("write");
        let entries = load_ccswitch_mcp_from_root(&root).expect("read");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "Beta");
    }

    #[test]
    fn an_empty_installation_reports_that_it_found_nothing() {
        let dir = temps();
        let error = load_ccswitch_mcp_from_root(dir.path()).expect_err("empty");
        assert!(
            error
                .to_string()
                .contains("no Reasonix-enabled MCP servers found"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn the_candidates_name_what_makes_them_heavy_or_personal() {
        let heavy = classify_mcp_import_candidate(&PluginEntry {
            name: "chrome-devtools".to_string(),
            kind: "stdio".to_string(),
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "chrome-devtools-mcp@latest".to_string()],
            ..PluginEntry::default()
        });
        assert!(!heavy.recommended);
        assert!(heavy.reasons.contains(&"browser/heavy".to_string()));
        assert!(heavy.reasons.contains(&"@latest".to_string()));

        let personal = classify_mcp_import_candidate(&PluginEntry {
            name: "flomo".to_string(),
            kind: "stdio".to_string(),
            command: "node".to_string(),
            ..PluginEntry::default()
        });
        assert!(!personal.recommended);
        assert!(personal.reasons.contains(&"personal".to_string()));

        let authed = classify_mcp_import_candidate(&PluginEntry {
            name: "context7".to_string(),
            kind: "stdio".to_string(),
            command: "node".to_string(),
            headers: BTreeMap::from([("Authorization".to_string(), "x".to_string())]),
            ..PluginEntry::default()
        });
        assert!(authed.recommended);
        assert!(authed.reasons.contains(&"auth/env".to_string()));
        assert_eq!(authed.reasons[0], "recommended");

        let plain = classify_mcp_import_candidate(&PluginEntry {
            name: "docs".to_string(),
            kind: "stdio".to_string(),
            command: "node".to_string(),
            ..PluginEntry::default()
        });
        assert!(plain.recommended);
        assert_eq!(plain.reasons, vec!["recommended".to_string()]);
    }
}
