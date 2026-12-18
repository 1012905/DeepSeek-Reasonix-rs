//! Repository checks that cannot be expressed as a Cargo dependency rule,
//! plus the dev launcher for `agent-tui`.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use toml_edit::{DocumentMut, Item, TableLike};

const AGENT_NAMES: &[&str] = &["dsh", "claude", "codex", "deepseek"];
const RENDERER_NAMES: &[&str] = &["ratatui", "crossterm"];
const RENDERER_ALLOWED: &[&str] = &["crates/render", "crates/terminal"];
const EXEMPT_CRATES: &[&str] = &["xtask"];
/// `model` 的供应商规则表按模型名前缀推断展示名，名字是数据不是分支，豁免 agent 名扫描
const AGENT_NAMES_EXEMPT: &[&str] = &["model"];

/// `docs/architecture.md` 的依赖表；键是 crate 目录名
///
/// 分组对应三层：L1 基座、L2 组件、L3 拼装。
/// 迁移期间本表仍是执行依据，`check_layer_dependencies` 只校验 `ENFORCED_LAYERS`
/// 里已启用的层，避免把目标状态写成今天就会失败的规则
const ALLOWED_DEPENDENCIES: &[(&str, &[&str])] = &[
    // L1 基座。P1 后三个 crate 都不认识产品类型，P2 后共用 core 的绘制词汇
    ("core", &[]),
    ("token", &[]),
    ("render", &["core"]),
    ("input", &["core"]),
    ("terminal", &["core", "input", "work"]),
    ("work", &[]),
    // L2 组件：只依赖基座的绘制与输入词汇
    ("rikka-tui", &["core", "input", "render"]),
    // 缓存契约：带会话语义，因此不下沉到 L1
    ("cache", &[]),
    // L3 拼装
    (
        "ui",
        &[
            "rikka-tui",
            "shell",
            "render",
            "input",
            "model",
            "media",
            "fs",
            "cache",
        ],
    ),
    // 产品侧
    ("model", &[]),
    ("protocol", &["model"]),
    ("adapter", &["model", "protocol"]),
    ("adapter-sdk", &["model", "protocol"]),
    ("fs", &[]),
    ("rcip", &[]),
    ("shell", &["input", "model", "rcip"]),
    ("orch", &["model"]),
    ("media", &["cache", "core", "model"]),
    ("mock-adapter", &["model", "protocol", "rcip"]),
    (
        "app",
        &[
            "adapter",
            "adapter-sdk",
            "cache",
            "fs",
            "input",
            "media",
            "mock-adapter",
            "model",
            "orch",
            "protocol",
            "rcip",
            "render",
            "rikka-tui",
            "shell",
            "terminal",
            "ui",
            "work",
        ],
    ),
];

/// 三层成员，索引即层号：L1 只许依赖 L1，L2 只许依赖 L1 + L2，L3 不限
const LAYER_MEMBERS: &[&[&str]] = &[
    &["core", "token", "render", "input", "terminal", "work"],
    &["rikka-tui", "cache"],
    &["ui"],
];

/// 已启用的分层护栏：L1、L2、L3 都已落地
const ENFORCED_LAYERS: &[&str] = &["L1", "L2", "L3"];

/// L3 的屏、卡片与浮层不许自己绘制，也不许直接操作终端
///
/// 媒体协议判定（`ImageProtocol` / `EncodeState`）留在 `ui/src/media`，不在此列
const L3_BANNED: &[&str] = &["CustomPaint", "crossterm", "tui_terminal"];

/// 正文是虚拟行流：`VirtualSource::paint` 的签名就是 `Painter`，这一处是 L1 的
/// 协议，不是屏在自绘。除这几个文件外 L3 仍然不许出现 `Painter`
const L3_PAINT_ALLOWED: &[&str] = &[
    "crates/ui/src/screens/chat/transcript/mod.rs",
    "crates/ui/src/screens/chat/transcript/row.rs",
];

const L3_PAINT: &[&str] = &["Painter"];

const L3_ROOTS: &[&str] = &[
    "crates/ui/src/screens",
    "crates/ui/src/cards",
    "crates/ui/src/popups",
];

mod assets;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(errors) => {
            for error in errors {
                eprintln!("xtask: {error}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Vec<String>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("check");
    let root = workspace_root();

    match command {
        "check" => check_workspace(&root),
        "schema" => export_schema(&root, args.get(1).map(String::as_str)),
        "assets" => match args.get(1).map(String::as_str) {
            None => assets::generate(&root),
            Some("--check") => assets::check(&root),
            Some(other) => Err(vec![format!("unknown assets flag `{other}`")]),
        },
        "run" => run_app(&root, &args[1..]),
        other => Err(vec![format!("unknown xtask command `{other}`")]),
    }
}

fn check_workspace(root: &Path) -> Result<(), Vec<String>> {
    let mut errors = check_boundaries(root);
    errors.extend(check_dependencies(root));
    errors.extend(check_no_media_dependency_graph(root));
    errors.extend(check_layer_dependencies(
        ALLOWED_DEPENDENCIES,
        ENFORCED_LAYERS,
    ));
    if ENFORCED_LAYERS.contains(&"L3") {
        errors.extend(check_l3_self_paint(root));
    }

    if errors.is_empty() {
        println!("repository checks ok");
        Ok(())
    } else {
        Err(errors)
    }
}

fn check_boundaries(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let mut files = Vec::new();
    walk(&root.join("crates"), &mut files);

    for path in files {
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if EXEMPT_CRATES
            .iter()
            .any(|name| relative.starts_with(&format!("crates/{name}")))
        {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let lower = contents.to_lowercase();
        let agent_names_exempt = AGENT_NAMES_EXEMPT
            .iter()
            .any(|name| relative.starts_with(&format!("crates/{name}")));

        if relative.ends_with(".rs") && !agent_names_exempt {
            for name in AGENT_NAMES {
                if contains_word(&lower, name) {
                    errors.push(format!(
                        "`{name}` appears in {relative}; the shell must stay agent-neutral"
                    ));
                }
            }
        }

        if relative.ends_with(".rs") || relative.ends_with("Cargo.toml") {
            let allowed = RENDERER_ALLOWED
                .iter()
                .any(|prefix| relative.starts_with(prefix));
            if !allowed {
                for name in RENDERER_NAMES {
                    if contains_word(&lower, name) {
                        errors.push(format!(
                            "`{name}` appears in {relative}; terminal dependencies belong to render/terminal"
                        ));
                    }
                }
            }
        }
    }

    errors
}

fn check_dependencies(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let mut crates = Vec::new();

    let Ok(entries) = fs::read_dir(root.join("crates")) else {
        return vec![format!("cannot read {}", root.join("crates").display())];
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.join("Cargo.toml").is_file())
        .collect();
    dirs.sort();

    for dir in dirs {
        let Some(name) = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let Ok(contents) = fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        let Ok(document) = contents.parse::<DocumentMut>() else {
            errors.push(format!("crates/{name}/Cargo.toml is not valid TOML"));
            continue;
        };
        let package = document["package"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        crates.push(Crate {
            dir: name,
            package,
            dependencies: dependency_names(&document),
        });
    }

    let packages: HashMap<&str, &str> = crates
        .iter()
        .map(|krate| (krate.package.as_str(), krate.dir.as_str()))
        .collect();

    for krate in &crates {
        if EXEMPT_CRATES.contains(&krate.dir.as_str()) {
            continue;
        }
        let Some((_, allowed)) = ALLOWED_DEPENDENCIES
            .iter()
            .find(|(name, _)| *name == krate.dir)
        else {
            errors.push(format!(
                "crate `{}` has no dependency rule; add it to xtask and docs/architecture.md",
                krate.package
            ));
            continue;
        };

        for dependency in &krate.dependencies {
            let Some(&dependency_dir) = packages.get(dependency.as_str()) else {
                continue;
            };
            if dependency_dir == krate.dir || allowed.contains(&dependency_dir) {
                continue;
            }
            let allowed = if allowed.is_empty() {
                "none".to_string()
            } else {
                allowed.join(", ")
            };
            errors.push(format!(
                "crate `{}` depends on `{dependency}`; allowed internal dependencies: {allowed}",
                krate.package
            ));
        }
    }

    errors
}

/// 无媒体构建的依赖图：`agent-tui` 关闭默认 feature 后不应再拉到媒体栈
fn check_no_media_dependency_graph(root: &Path) -> Vec<String> {
    const MEDIA_CRATES: &[&str] = &[
        "tui-media",
        "resvg",
        "ratex-font",
        "ratex-layout",
        "ratex-parser",
        "ratex-render",
        "ratex-types",
        "icy_sixel",
        "image",
    ];

    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .current_dir(root)
        .args([
            "tree",
            "-p",
            "agent-tui",
            "--no-default-features",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
        ])
        .output();

    let output = match output {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            return vec![format!(
                "cannot resolve the no-media dependency graph: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )];
        }
        Err(error) => return vec![format!("cannot run cargo tree: {error}")],
    };

    let graph = String::from_utf8_lossy(&output.stdout);
    let leaked: Vec<&str> = MEDIA_CRATES
        .iter()
        .copied()
        .filter(|name| {
            let prefix = format!("{name} v");
            graph.lines().any(|line| line.starts_with(prefix.as_str()))
        })
        .collect();

    if leaked.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "agent-tui --no-default-features still pulls media crates: {}",
            leaked.join(", ")
        )]
    }
}

/// 分层护栏：层内 crate 的允许依赖必须落在本层或更底层
fn check_layer_dependencies(table: &[(&str, &[&str])], enforced: &[&str]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, members) in LAYER_MEMBERS.iter().enumerate() {
        let name = ["L1", "L2", "L3"][index];
        if !enforced.contains(&name) {
            continue;
        }
        let reachable = LAYER_MEMBERS[..=index]
            .iter()
            .flat_map(|layer| *layer)
            .copied()
            .collect::<Vec<_>>()
            .join(", ");
        for member in *members {
            let Some((_, deps)) = table.iter().find(|(dir, _)| dir == member) else {
                // crate 尚未建立，跳过
                continue;
            };
            for dep in *deps {
                let allowed = match LAYER_MEMBERS.iter().position(|layer| layer.contains(dep)) {
                    Some(dep_index) => dep_index <= index,
                    // 产品侧只对最上一层的 L3 开放
                    None => index == LAYER_MEMBERS.len() - 1,
                };
                if !allowed {
                    errors.push(format!(
                        "`{member}` 属于 {name}，不允许依赖 `{dep}`；本层可用: {reachable}"
                    ));
                }
            }
        }
    }
    errors
}

/// 扫 L3 的屏、卡片与浮层，禁止自绘与终端调用
fn check_l3_self_paint(root: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    for relative_root in L3_ROOTS {
        let dir = root.join(relative_root);
        if !dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        walk(&dir, &mut files);
        for path in files {
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let Ok(contents) = fs::read_to_string(&path) else {
                continue;
            };
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            errors.extend(scan_banned(&relative, &contents, L3_BANNED));
            if !L3_PAINT_ALLOWED.contains(&relative.as_str()) {
                errors.extend(scan_banned(&relative, &contents, L3_PAINT));
            }
        }
    }
    errors
}

/// 逐行找禁用标识符；整行注释不算，文档里提到类型名是正常的
fn scan_banned(relative: &str, contents: &str, banned: &[&str]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, line) in contents.lines().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        let lower = line.to_lowercase();
        for name in banned {
            if contains_word(&lower, &name.to_lowercase()) {
                errors.push(format!(
                    "`{name}` appears in {relative}:{}; L3 的屏与浮层不许自绘或直接操作终端",
                    index + 1
                ));
            }
        }
    }
    errors
}

struct Crate {
    dir: String,
    package: String,
    dependencies: Vec<String>,
}

/// 只读常规与构建依赖；dev-dependencies 用于测试装配，允许跨层组合
fn dependency_names(document: &DocumentMut) -> Vec<String> {
    let mut names = Vec::new();
    collect_dependency_names(document.as_table(), &mut names);
    names
}

fn collect_dependency_names(table: &dyn TableLike, names: &mut Vec<String>) {
    for section in ["dependencies", "build-dependencies"] {
        let Some(dependencies) = table.get(section).and_then(Item::as_table_like) else {
            continue;
        };
        names.extend(dependencies.iter().map(|(name, _)| name.to_string()));
    }

    let Some(targets) = table.get("target").and_then(Item::as_table_like) else {
        return;
    };
    for (_, target) in targets.iter() {
        if let Some(target) = target.as_table_like() {
            collect_dependency_names(target, names);
        }
    }
}

fn export_schema(root: &Path, flag: Option<&str>) -> Result<(), Vec<String>> {
    let check = match flag {
        None => false,
        Some("--check") => true,
        Some(other) => {
            return Err(vec![format!("unknown schema flag `{other}`")]);
        }
    };

    let generated = [
        ("schema/message.schema.json", tui_protocol::message_schema()),
        (
            "schema/protocol.schema.json",
            tui_protocol::catalog_schema(),
        ),
    ];

    let mut errors = Vec::new();
    for (relative, content) in generated {
        let content = match content {
            Ok(content) => content,
            Err(error) => {
                errors.push(format!("{relative}: {error}"));
                continue;
            }
        };
        let path = root.join(relative);
        if check {
            match fs::read_to_string(&path) {
                Ok(existing) if existing == content => {}
                Ok(_) => errors.push(format!(
                    "{relative} is stale; run `cargo run -p xtask -- schema`"
                )),
                Err(error) => errors.push(format!("cannot read {relative}: {error}")),
            }
        } else if let Some(parent) = path.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            errors.push(format!("cannot create {}: {error}", parent.display()));
        } else if let Err(error) = fs::write(&path, &content) {
            errors.push(format!("cannot write {relative}: {error}"));
        }
    }

    if errors.is_empty() {
        println!("schema {}", if check { "check ok" } else { "written" });
        Ok(())
    } else {
        Err(errors)
    }
}

/// 启动 agent-tui；其余参数原样转给它
fn run_app(root: &Path, args: &[String]) -> Result<(), Vec<String>> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let release = args.iter().any(|arg| arg == "--release");
    let app_args = args.iter().filter(|arg| *arg != "--release");

    let mut run = Command::new(&cargo);
    run.current_dir(root).args(["run", "-p", "agent-tui"]);
    if release {
        run.arg("--release");
    }
    run.arg("--").args(app_args);
    let status = run
        .status()
        .map_err(|error| vec![format!("cannot run agent-tui: {error}")])?;
    if !status.success() {
        return Err(vec![format!("agent-tui exited with {status}")]);
    }
    Ok(())
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf()
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let mut offset = 0;
    while let Some(found) = haystack[offset..].find(needle) {
        let start = offset + found;
        let end = start + needle.len();
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !is_word_char(ch));
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|ch| !is_word_char(ch));
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 迁移完成后的目标依赖表
    const TARGET: &[(&str, &[&str])] = &[
        ("core", &[]),
        ("render", &["core"]),
        ("input", &["core"]),
        ("terminal", &["core", "input", "work"]),
        ("work", &[]),
        ("rikka-tui", &["core", "render", "input"]),
        (
            "ui",
            &[
                "rikka-tui",
                "core",
                "render",
                "input",
                "shell",
                "model",
                "media",
                "fs",
            ],
        ),
        ("shell", &["model", "rcip", "input"]),
        ("media", &["model", "core"]),
    ];

    #[test]
    fn target_table_satisfies_every_layer() {
        assert!(check_layer_dependencies(TARGET, &["L1", "L2", "L3"]).is_empty());
    }

    #[test]
    fn l1_rejects_product_dependency() {
        let table: &[(&str, &[&str])] = &[("render", &["core", "model"])];
        let errors = check_layer_dependencies(table, &["L1"]);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].contains("model"));
    }

    #[test]
    fn l2_rejects_l3_dependency() {
        let table: &[(&str, &[&str])] = &[("rikka-tui", &["core", "ui"])];
        assert_eq!(check_layer_dependencies(table, &["L2"]).len(), 1);
    }

    #[test]
    fn disabled_layers_are_not_checked() {
        let table: &[(&str, &[&str])] = &[("render", &["model"])];
        assert!(check_layer_dependencies(table, &[]).is_empty());
    }

    #[test]
    fn paint_scan_allows_only_the_transcript_row_stream() {
        let source = "fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {}
";
        assert!(L3_PAINT_ALLOWED.contains(&"crates/ui/src/screens/chat/transcript/mod.rs"));
        assert!(!L3_PAINT_ALLOWED.contains(&"crates/ui/src/screens/files/view.rs"));
        assert_eq!(
            scan_banned("crates/ui/src/screens/files/view.rs", source, L3_PAINT).len(),
            1
        );
    }

    #[test]
    fn self_paint_scan_skips_comments_and_respects_word_bounds() {
        let source = "// Painter 由调用方传入\nlet id = painter_id;\nlet node = CustomPaint;\n";
        let errors = scan_banned("ui/src/screens/x.rs", source, L3_BANNED);
        assert_eq!(errors.len(), 1, "{errors:?}");
    }
}
