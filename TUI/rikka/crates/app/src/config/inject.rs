//! 注入清单：`<数据目录>/inject/inject.toml` 与可挂载的技能根
//!
//! 清单是前端意图——要注入的 MCP 服务器与要挂给 agent 的技能根。技能正文按
//! Agent Skills 约定放在根下的 `<名字>/SKILL.md`，由 agent 自己扫；这里只认出
//! 哪些根可以被挂载，不读技能内容
//!
//! 坏字段逐项回退：一条读不出来只丢那一条并记一条警告，不影响启动

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::DocumentMut;
use tui_model::{McpServerSpec, McpTransport};

use crate::config;

/// 清单文件与它旁边的自管技能根
const FILE: &str = "inject.toml";
const SELF_SKILLS: &str = "skills";

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct InjectCatalog {
    pub mcp: Vec<McpServerSpec>,
    /// 可挂载的技能根：自管根在前，其余按路径排序
    pub roots: Vec<String>,
    pub warnings: Vec<String>,
}

/// 清单目录：数据目录下的 `inject`
pub(crate) fn dir() -> PathBuf {
    config::data_dir().join("inject")
}

pub(crate) fn load() -> InjectCatalog {
    load_from(&dir())
}

/// 从给定目录装载：`inject.toml` 与 `skills/`
pub(crate) fn load_from(base: &Path) -> InjectCatalog {
    let mut catalog = InjectCatalog::default();
    let file = base.join(FILE);
    match fs::read_to_string(&file) {
        Ok(text) => parse_into(&text, &mut catalog),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => catalog
            .warnings
            .push(format!("cannot read {}: {error}", file.display())),
    }
    catalog.roots = settle_roots(base, catalog.roots, &mut catalog.warnings);
    catalog
}

/// 根落定：补上自管根、丢掉不存在的、排序去重
fn settle_roots(base: &Path, listed: Vec<String>, warnings: &mut Vec<String>) -> Vec<String> {
    let mut roots = Vec::new();
    let own = base.join(SELF_SKILLS);
    if own.is_dir() {
        roots.push(own);
    }
    for root in listed {
        let path = base.join(&root);
        let path = normalize(path);
        if path.is_dir() {
            roots.push(path);
        } else {
            warnings.push(format!(
                "skills root {} is not a directory; ignored",
                path.display()
            ));
        }
    }
    roots.sort();
    roots.dedup();
    roots
        .into_iter()
        .map(|root| root.display().to_string())
        .collect()
}

/// 去掉 `.` 分量：`a/./b` 与 `a/b` 是同一个根，去重靠这个
fn normalize(path: PathBuf) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, std::path::Component::CurDir))
        .collect()
}

fn parse_into(text: &str, catalog: &mut InjectCatalog) {
    let warnings = &mut catalog.warnings;
    let doc: DocumentMut = match text.parse() {
        Ok(doc) => doc,
        Err(error) => {
            warnings.push(format!("cannot parse {FILE}: {error}; injecting nothing"));
            return;
        }
    };
    if let Some(servers) = doc.get("mcp") {
        match servers.as_array_of_tables() {
            Some(tables) => {
                for (index, entry) in tables.iter().enumerate() {
                    if let Some(server) = server_from(entry, index, warnings) {
                        catalog.mcp.push(server);
                    }
                }
            }
            None => warnings.push("mcp must be an array of tables; ignored".to_owned()),
        }
    }
    // 同名后者覆盖前者：清单是用户手写的，重复时按写在后面的算
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept: Vec<McpServerSpec> = Vec::with_capacity(catalog.mcp.len());
    for server in catalog.mcp.drain(..) {
        match seen.get(&server.id) {
            Some(index) => {
                warnings.push(format!(
                    "mcp `{}` is declared twice; the later one wins",
                    server.id
                ));
                kept[*index] = server;
            }
            None => {
                seen.insert(server.id.clone(), kept.len());
                kept.push(server);
            }
        }
    }
    catalog.mcp = kept;

    if let Some(skills) = config::table(&doc, "skills", warnings)
        && let Some(roots) = config::string_array(skills, "roots", "skills.roots", warnings)
    {
        catalog.roots = roots
            .into_iter()
            .map(|root| root.trim().to_owned())
            .filter(|root| !root.is_empty())
            .collect();
    }
}

fn server_from(
    entry: &dyn toml_edit::TableLike,
    index: usize,
    warnings: &mut Vec<String>,
) -> Option<McpServerSpec> {
    let at = format!("mcp[{index}]");
    let id = match config::string(entry, "id", &format!("{at}.id"), warnings) {
        Some(id) => id.trim().to_owned(),
        None => {
            warnings.push(format!("{at} has no id; ignored"));
            return None;
        }
    };
    if id.is_empty() {
        warnings.push(format!("{at}.id is empty; ignored"));
        return None;
    }
    let transport = match config::string(entry, "transport", &format!("{at}.transport"), warnings) {
        Some(transport) => transport,
        None => {
            warnings.push(format!("{at} has no transport; ignored"));
            return None;
        }
    };
    let transport = match transport.trim() {
        "stdio" => McpTransport::Stdio,
        "http" => McpTransport::Http,
        "sse" => McpTransport::Sse,
        other => {
            warnings.push(format!(
                "{at}.transport `{other}` is unknown; expected stdio, http or sse"
            ));
            return None;
        }
    };
    let command = config::string(entry, "command", &format!("{at}.command"), warnings);
    let url = config::string(entry, "url", &format!("{at}.url"), warnings);
    match transport {
        McpTransport::Stdio
            if command
                .as_deref()
                .is_none_or(|command| command.trim().is_empty()) =>
        {
            warnings.push(format!("{at} is stdio but has no command; ignored"));
            return None;
        }
        McpTransport::Http | McpTransport::Sse
            if url.as_deref().is_none_or(|url| url.trim().is_empty()) =>
        {
            warnings.push(format!("{at} is remote but has no url; ignored"));
            return None;
        }
        _ => {}
    }
    Some(McpServerSpec {
        id,
        transport,
        command: command.map(|command| command.trim().to_owned()),
        args: config::string_array(entry, "args", &format!("{at}.args"), warnings)
            .unwrap_or_default(),
        env: string_map(entry, "env", &format!("{at}.env"), warnings),
        url: url.map(|url| url.trim().to_owned()),
        headers: string_map(entry, "headers", &format!("{at}.headers"), warnings),
        enabled: config::boolean(entry, "enabled", &format!("{at}.enabled"), warnings)
            .unwrap_or(true),
    })
}

/// `{ 名字 = "值" }` 形态的内联表或子表；非字符串值逐项跳过
fn string_map(
    table: &dyn toml_edit::TableLike,
    key: &str,
    path: &str,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let Some(item) = table.get(key) else {
        return values;
    };
    let Some(entries) = item.as_table_like() else {
        warnings.push(format!("{path} must be a table; ignored"));
        return values;
    };
    for (name, value) in entries.iter() {
        match value.as_str() {
            Some(value) => {
                values.insert(name.to_owned(), value.to_owned());
            }
            None => warnings.push(format!("{path}.{name} must be a string; ignored")),
        }
    }
    values
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_text(text: &str) -> InjectCatalog {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), text).unwrap();
        load_from(dir.path())
    }

    #[test]
    fn missing_file_means_an_empty_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = load_from(dir.path());
        assert!(catalog.mcp.is_empty());
        assert!(catalog.roots.is_empty());
        assert!(catalog.warnings.is_empty());
    }

    #[test]
    fn broken_entries_fall_back_one_by_one() {
        let catalog = load_text(
            r#"
[[mcp]]
id = "good"
transport = "stdio"
command = "node"
args = ["echo.mjs"]
env = { TOKEN = "x" }

[[mcp]]
id = ""
transport = "stdio"
command = "node"

[[mcp]]
id = "no-transport"
command = "node"

[[mcp]]
id = "weird"
transport = "websocket"

[[mcp]]
id = "stdio-without-command"
transport = "stdio"

[[mcp]]
id = "remote"
transport = "http"
url = "https://example.com/mcp"
headers = { Authorization = "Bearer x" }
"#,
        );
        assert_eq!(
            catalog
                .mcp
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            ["good", "remote"],
            "坏条目只丢自己"
        );
        assert_eq!(
            catalog.mcp[0].env.get("TOKEN").map(String::as_str),
            Some("x")
        );
        assert_eq!(catalog.mcp[1].transport, McpTransport::Http);
        assert_eq!(
            catalog.mcp[1]
                .headers
                .get("Authorization")
                .map(String::as_str),
            Some("Bearer x")
        );
        assert_eq!(catalog.warnings.len(), 4, "{:?}", catalog.warnings);
    }

    #[test]
    fn a_repeated_id_keeps_the_later_declaration() {
        let catalog = load_text(
            r#"
[[mcp]]
id = "probe"
transport = "stdio"
command = "node"
args = ["first.mjs"]

[[mcp]]
id = "probe"
transport = "stdio"
command = "node"
args = ["second.mjs"]

[[mcp]]
id = "other"
transport = "stdio"
command = "node"
"#,
        );
        assert_eq!(catalog.mcp.len(), 2);
        assert_eq!(catalog.mcp[0].args, ["second.mjs"]);
        assert!(
            catalog
                .warnings
                .iter()
                .any(|w| w.contains("declared twice")),
            "{:?}",
            catalog.warnings
        );
    }

    #[test]
    fn disabled_servers_survive_the_load() {
        let catalog = load_text(
            r#"
[[mcp]]
id = "probe"
transport = "stdio"
command = "node"
enabled = false
"#,
        );
        assert!(!catalog.mcp[0].enabled, "登而不连是清单里的合法状态");
    }

    #[test]
    fn roots_are_resolved_filtered_and_ordered() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(SELF_SKILLS).join("probe")).unwrap();
        fs::create_dir_all(dir.path().join("extra")).unwrap();
        fs::write(
            dir.path().join(FILE),
            "[skills]\nroots = [\"extra\", \"missing\", \"./extra\"]\n",
        )
        .unwrap();

        let catalog = load_from(dir.path());
        let roots: Vec<String> = catalog
            .roots
            .iter()
            .map(|root| {
                Path::new(root)
                    .strip_prefix(dir.path())
                    .unwrap()
                    .display()
                    .to_string()
            })
            .collect();
        assert_eq!(
            roots,
            ["extra", "skills"],
            "相对路径按清单目录解析，排好去重"
        );
        assert!(
            catalog.warnings.iter().any(|w| w.contains("missing")),
            "{:?}",
            catalog.warnings
        );
    }

    #[test]
    fn the_own_skills_root_appears_only_when_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_from(dir.path()).roots.is_empty());

        fs::create_dir_all(dir.path().join(SELF_SKILLS)).unwrap();
        let catalog = load_from(dir.path());
        assert_eq!(catalog.roots.len(), 1);
        assert!(catalog.roots[0].ends_with(SELF_SKILLS));
    }

    #[test]
    fn a_broken_document_injects_nothing() {
        let catalog = load_text("[[mcp]\nid = ");
        assert!(catalog.mcp.is_empty());
        assert!(
            catalog.warnings.iter().any(|w| w.contains("cannot parse")),
            "{:?}",
            catalog.warnings
        );
    }
}
