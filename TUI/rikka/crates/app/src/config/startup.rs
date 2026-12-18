//! 启动配置文件：`startup.toml`，供 `/kernel` 选择并重启整进程的启动参数组
//!
//! 优先级：`RIKKA_TUI_STARTUP_CONFIG` 指定的路径 > 进程当前目录的 `startup.toml` >
//! 用户配置目录的 `startup.toml` > 可执行文件同目录的 `startup.toml`。逐层回退取
//! 第一个解析成功且至少有一组有效条目的来源；都没有有效组时没有启动配置，
//! `/kernel` 不存在。普通启动不读取它；字符串字段支持 `${VAR}` 展开

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::DocumentMut;

use super::{data_dir, exe_dir, expand_env};

const FILE: &str = "startup.toml";
const ENV: &str = "RIKKA_TUI_STARTUP_CONFIG";

/// 一组启动参数：重启 rikka-tui 时的完整命令行、工作目录与环境变量覆盖
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KernelGroup {
    pub id: String,
    pub description: Option<String>,
    /// 原样作为新进程的全部命令行参数（不含程序名）
    pub args: Vec<String>,
    /// 相对路径已按配置文件所在目录解析；缺省沿用当前进程 cwd
    pub cwd: Option<PathBuf>,
    /// 叠加到当前进程环境之上，同名覆盖
    pub env: BTreeMap<String, String>,
}

/// 重启时要交给新进程的参数；与配置行解耦，成功后可直接执行
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KernelLaunch {
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct StartupCatalog {
    pub groups: Vec<KernelGroup>,
    pub source: Option<PathBuf>,
    pub warnings: Vec<String>,
}

impl StartupCatalog {
    pub fn launch(&self, id: &str) -> Option<KernelLaunch> {
        self.groups
            .iter()
            .find(|group| group.id == id)
            .map(|group| KernelLaunch {
                args: group.args.clone(),
                cwd: group.cwd.clone(),
                env: group.env.clone(),
            })
    }
}

pub(crate) fn load() -> StartupCatalog {
    resolve(&candidate_paths())
}

fn candidate_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = env::var_os(ENV) {
        paths.push(PathBuf::from(path));
    }
    if let Ok(cwd) = env::current_dir() {
        paths.push(cwd.join(FILE));
    }
    paths.push(data_dir().join(FILE));
    if let Some(dir) = exe_dir() {
        paths.push(dir.join(FILE));
    }
    let mut unique = Vec::with_capacity(paths.len());
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

fn resolve(paths: &[PathBuf]) -> StartupCatalog {
    let mut catalog = StartupCatalog::default();
    for path in paths {
        match fs::read_to_string(path) {
            Ok(text) => {
                let mut warnings = Vec::new();
                let groups = parse(&text, path, &mut warnings);
                catalog.warnings.extend(warnings);
                if groups.is_empty() {
                    catalog.warnings.push(format!(
                        "{} has no valid kernels; falling back",
                        path.display()
                    ));
                    continue;
                }
                catalog.groups = groups;
                catalog.source = Some(path.clone());
                return catalog;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => catalog.warnings.push(format!(
                "cannot read {}: {error}; falling back",
                path.display()
            )),
        }
    }
    catalog
}

fn parse(text: &str, source: &Path, warnings: &mut Vec<String>) -> Vec<KernelGroup> {
    let doc: DocumentMut = match text.parse() {
        Ok(doc) => doc,
        Err(error) => {
            warnings.push(format!("cannot parse {}: {error}", source.display()));
            return Vec::new();
        }
    };
    let Some(item) = doc.get("kernel") else {
        return Vec::new();
    };
    let Some(entries) = item.as_array_of_tables() else {
        warnings.push(format!(
            "{}: kernel must be an array of tables; ignored",
            source.display()
        ));
        return Vec::new();
    };
    let base = source.parent().unwrap_or_else(|| Path::new("."));
    let mut groups: Vec<KernelGroup> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Some(next) = group_from(entry, index, source, base, warnings) else {
            continue;
        };
        // 重复 id 后写者胜：先留一份警告，再把替换留在原位置，顺序仍按首次出现
        if let Some(position) = groups.iter().position(|group| group.id == next.id) {
            warnings.push(format!(
                "{}: kernel `{}` is declared twice; the later one wins",
                source.display(),
                next.id
            ));
            groups[position] = next;
        } else {
            groups.push(next);
        }
    }
    groups
}

fn group_from(
    entry: &dyn toml_edit::TableLike,
    index: usize,
    source: &Path,
    base: &Path,
    warnings: &mut Vec<String>,
) -> Option<KernelGroup> {
    let at = format!("{}: kernel[{index}]", source.display());
    let Some(item) = entry.get("id") else {
        warnings.push(format!("{at} has no id; ignored"));
        return None;
    };
    let Some(raw_id) = item.as_str() else {
        warnings.push(format!("{at}.id must be a string; ignored"));
        return None;
    };
    let id = raw_id.trim();
    if id.is_empty() || id.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        warnings.push(format!("{at}.id must be a non-empty single token; ignored"));
        return None;
    }

    let description = match entry.get("description") {
        None => None,
        Some(item) => match item.as_str() {
            Some(text) => {
                let text = expand_env(text, &format!("{at}.description"), warnings);
                Some(text).filter(|text| !text.trim().is_empty())
            }
            None => {
                warnings.push(format!("{at}.description must be a string; ignored"));
                None
            }
        },
    };

    let args = match entry.get("args") {
        None => Vec::new(),
        Some(item) => {
            let Some(array) = item.as_array() else {
                warnings.push(format!("{at}.args must be a string array; ignored entry"));
                return None;
            };
            let mut args = Vec::with_capacity(array.len());
            for (arg_index, value) in array.iter().enumerate() {
                match value.as_str() {
                    Some(value) => {
                        let field = format!("{at}.args[{arg_index}]");
                        args.push(expand_env(value, &field, warnings));
                    }
                    None => {
                        warnings.push(format!(
                            "{at}.args contains a non-string value; ignored entry"
                        ));
                        return None;
                    }
                }
            }
            args
        }
    };

    let cwd = match entry.get("cwd") {
        None => None,
        Some(item) => {
            let Some(text) = item.as_str() else {
                warnings.push(format!("{at}.cwd must be a string; ignored entry"));
                return None;
            };
            let text = expand_env(text, &format!("{at}.cwd"), warnings);
            let raw = PathBuf::from(text);
            let path = if raw.is_absolute() {
                raw
            } else {
                base.join(raw)
            };
            if !path.is_dir() {
                warnings.push(format!(
                    "{at}.cwd `{}` is not a directory; ignored entry",
                    path.display()
                ));
                return None;
            }
            Some(path)
        }
    };

    let env = match entry.get("env") {
        None => BTreeMap::new(),
        Some(item) => {
            let Some(table) = item.as_table_like() else {
                warnings.push(format!(
                    "{at}.env must be a table of strings; ignored entry"
                ));
                return None;
            };
            let mut env = BTreeMap::new();
            for (key, value) in table.iter() {
                match value.as_str() {
                    Some(value) => {
                        let field = format!("{at}.env.{key}");
                        env.insert(key.to_owned(), expand_env(value, &field, warnings));
                    }
                    None => {
                        warnings.push(format!("{at}.env.{key} must be a string; ignored entry"));
                        return None;
                    }
                }
            }
            env
        }
    };

    Some(KernelGroup {
        id: id.to_owned(),
        description,
        args,
        cwd,
        env,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join(FILE);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn groups_carry_args_relative_cwd_and_env() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("repo")).unwrap();
        let path = write(
            dir.path(),
            r#"
[[kernel]]
id = "work"
description = "工作环境"
args = ["--adapter", "opencode", "--", "--serve"]
cwd = "repo"
env = { FOO = "bar", EMPTY = "" }

[[kernel]]
id = "plain"
"#,
        );
        let catalog = resolve(std::slice::from_ref(&path));
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        assert_eq!(catalog.source.as_deref(), Some(path.as_path()));
        assert_eq!(catalog.groups.len(), 2);
        let work = &catalog.groups[0];
        assert_eq!(work.id, "work");
        assert_eq!(work.description.as_deref(), Some("工作环境"));
        assert_eq!(work.args, ["--adapter", "opencode", "--", "--serve"]);
        assert_eq!(work.cwd.as_deref(), Some(dir.path().join("repo").as_path()));
        assert_eq!(work.env.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(work.env.get("EMPTY").map(String::as_str), Some(""));
        let plain = &catalog.groups[1];
        assert!(plain.args.is_empty());
        assert!(plain.cwd.is_none());
        assert!(plain.env.is_empty());
    }

    #[test]
    fn env_references_expand_in_args_cwd_description_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let exe_dir = exe_dir().expect("test executable directory");
        let root = exe_dir.to_string_lossy().into_owned();
        let path = write(
            dir.path(),
            r#"
[[kernel]]
id = "work"
description = "bin ${RIKKA_TUI_EXE_DIR}"
args = ["${RIKKA_TUI_EXE_DIR}/adapters"]
cwd = "${RIKKA_TUI_EXE_DIR}"
env = { ROOT = "${RIKKA_TUI_EXE_DIR}", MISSING = "${RIKKA_TUI_TEST_UNDEFINED_9F3A}" }
"#,
        );
        let catalog = resolve(std::slice::from_ref(&path));
        assert_eq!(catalog.groups.len(), 1);
        let work = &catalog.groups[0];
        assert_eq!(
            work.description.as_deref(),
            Some(format!("bin {root}").as_str())
        );
        assert_eq!(work.args, [format!("{root}/adapters")]);
        assert_eq!(work.cwd.as_deref(), Some(exe_dir.as_path()));
        assert_eq!(
            work.env.get("ROOT").map(String::as_str),
            Some(root.as_str())
        );
        assert_eq!(
            work.env.get("MISSING").map(String::as_str),
            Some("${RIKKA_TUI_TEST_UNDEFINED_9F3A}")
        );
        assert!(
            catalog
                .warnings
                .iter()
                .any(|warning| warning.contains("RIKKA_TUI_TEST_UNDEFINED_9F3A")),
            "{:?}",
            catalog.warnings
        );
    }

    #[test]
    fn bad_entries_are_dropped_without_losing_good_ones() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            r#"
[[kernel]]
id = "bad-args"
args = ["--adapter", 3]

[[kernel]]
id = "bad-cwd"
cwd = "missing"

[[kernel]]
id = "bad-env"
env = { A = 1 }

[[kernel]]
id = "good"
args = ["--demo"]
"#,
        );
        let catalog = resolve(std::slice::from_ref(&path));
        assert_eq!(catalog.groups.len(), 1);
        assert_eq!(catalog.groups[0].id, "good");
        assert!(catalog.warnings.len() >= 3, "{:?}", catalog.warnings);
    }

    #[test]
    fn duplicate_id_keeps_the_later_definition() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(
            dir.path(),
            r#"
[[kernel]]
id = "same"
args = ["--demo"]

[[kernel]]
id = "same"
args = ["--smoke"]
"#,
        );
        let catalog = resolve(std::slice::from_ref(&path));
        assert_eq!(catalog.groups.len(), 1);
        assert_eq!(catalog.groups[0].args, ["--smoke"]);
        assert!(
            catalog
                .warnings
                .iter()
                .any(|warning| warning.contains("declared twice")),
            "{:?}",
            catalog.warnings
        );
    }

    #[test]
    fn broken_or_empty_sources_fall_through_in_order() {
        let root = tempfile::tempdir().unwrap();
        let broken_dir = root.path().join("broken");
        let empty_dir = root.path().join("empty");
        let good_dir = root.path().join("good");
        fs::create_dir_all(&broken_dir).unwrap();
        fs::create_dir_all(&empty_dir).unwrap();
        fs::create_dir_all(&good_dir).unwrap();
        let broken = write(&broken_dir, "not toml [");
        let empty = write(&empty_dir, "title = \"no kernels\"");
        let good = write(&good_dir, "[[kernel]]\nid = \"good\"\n");

        let catalog = resolve(&[
            root.path().join("missing.toml"),
            broken,
            empty,
            good.clone(),
        ]);
        assert_eq!(catalog.source, Some(good));
        assert_eq!(catalog.groups.len(), 1);
        assert_eq!(catalog.groups[0].id, "good");
        assert!(
            catalog
                .warnings
                .iter()
                .any(|warning| warning.contains("cannot parse")),
            "{:?}",
            catalog.warnings
        );
        assert!(
            catalog
                .warnings
                .iter()
                .any(|warning| warning.contains("no valid kernels")),
            "{:?}",
            catalog.warnings
        );
    }

    #[test]
    fn no_sources_means_no_catalog_and_no_warnings() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = resolve(&[dir.path().join("missing.toml")]);
        assert!(catalog.groups.is_empty());
        assert!(catalog.source.is_none());
        assert!(catalog.warnings.is_empty());
    }
}
