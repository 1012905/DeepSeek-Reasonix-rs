//! 从源码生成 Markdown API 文档

mod item;
mod model;
mod nav;
mod render;
mod surface;
mod tree;
mod workspace;

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use model::UnitDoc;

const HELP: &str = "\
docgen — 从源码生成 Markdown API 文档

用法: docgen [选项]

选项:
  --root <目录>     要读取的 workspace 根，默认当前目录
  --out <目录>      产物目录，默认 <root>/target/doc-md
  -p, --package <名> 只生成指定 package（可重复）
  --check           只比对产物是否最新，不写盘
  --clean           写盘后删除产物目录里多余的 .md
  -h, --help        打印本帮助

范围对齐 `cargo doc`：库只出公开面（含 `pub use` 重导出的条目），
二进制没有对外可见性，整棵模块树都出
";

#[derive(Default)]
struct Args {
    root: Option<PathBuf>,
    out: Option<PathBuf>,
    packages: Vec<String>,
    check: bool,
    clean: bool,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    match run(&args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("docgen: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(raw: &[String]) -> Result<ExitCode, String> {
    let args = parse_args(raw)?;
    let root = workspace_root(args.root.as_deref())?;
    let units = workspace::load(&root)?;
    let selected: Vec<&workspace::Unit> = units
        .iter()
        .filter(|unit| {
            args.packages.is_empty() || args.packages.iter().any(|name| matches_package(unit, name))
        })
        .collect();
    if selected.is_empty() {
        return Err(format!("没有匹配的 package：{}", args.packages.join(", ")));
    }

    let started = Instant::now();
    let docs: Vec<UnitDoc> = selected.iter().map(|unit| tree::parse_unit(unit)).collect();
    let full = selected.len() == units.len();
    let files = render::render(&docs, full);

    let out = args.out.clone().map_or_else(
        || root.join("target/doc-md"),
        |path| {
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        },
    );

    let mut warnings = 0;
    for doc in &docs {
        for warning in &doc.warnings {
            eprintln!("warning: {}: {warning}", doc.name);
            warnings += 1;
        }
    }

    if args.check {
        return check(&out, &files, &docs, full, started);
    }

    write(&out, &files)?;
    if args.clean {
        clean(&out, &files, &docs, full)?;
    }

    let modules: usize = docs.iter().map(|doc| doc.modules.len()).sum();
    let items: usize = docs
        .iter()
        .flat_map(|doc| &doc.modules)
        .map(|module| module.items.len())
        .sum();
    let bytes: usize = files.iter().map(|(_, content)| content.len()).sum();
    println!(
        "{} 个目标、{modules} 个模块、{items} 个条目、{} 个文件（{} KiB）→ {}（{} ms）",
        docs.len(),
        files.len(),
        bytes / 1024,
        out.display(),
        started.elapsed().as_millis()
    );
    if warnings > 0 {
        println!("{warnings} 条告警");
    }
    Ok(ExitCode::SUCCESS)
}

fn check(
    out: &Path,
    files: &[(PathBuf, String)],
    docs: &[UnitDoc],
    full: bool,
    started: Instant,
) -> Result<ExitCode, String> {
    let mut problems = Vec::new();
    for (path, content) in files {
        match fs::read_to_string(out.join(path)) {
            Ok(existing) if existing.as_str() == content.as_str() => {}
            Ok(_) => problems.push(format!("{} 已过期", show(path))),
            Err(_) => problems.push(format!("{} 缺失", show(path))),
        }
    }
    let expected: BTreeSet<String> = files.iter().map(|(path, _)| show(path)).collect();
    for (relative, normalized) in scan_units(out, docs, full) {
        if !expected.contains(&normalized) {
            problems.push(format!("{relative} 多余", relative = show(&relative)));
        }
    }

    if problems.is_empty() {
        println!(
            "{} 个文件均为最新（{} ms）",
            files.len(),
            started.elapsed().as_millis()
        );
        Ok(ExitCode::SUCCESS)
    } else {
        for problem in &problems {
            eprintln!("{problem}");
        }
        eprintln!(
            "{} 个目标共 {} 个问题；重跑 `cargo docgen` 或在产物目录里清理多余文件",
            docs.len(),
            problems.len()
        );
        Ok(ExitCode::FAILURE)
    }
}

fn write(out: &Path, files: &[(PathBuf, String)]) -> Result<(), String> {
    for (path, content) in files {
        let target = out.join(path);
        if let Some(parent) = target.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            return Err(format!("{}: {error}", parent.display()));
        }
        fs::write(&target, content).map_err(|error| format!("{}: {error}", target.display()))?;
    }
    Ok(())
}

fn clean(
    out: &Path,
    files: &[(PathBuf, String)],
    docs: &[UnitDoc],
    full: bool,
) -> Result<(), String> {
    let expected: BTreeSet<String> = files.iter().map(|(path, _)| show(path)).collect();
    for (relative, normalized) in scan_units(out, docs, full) {
        if expected.contains(&normalized) {
            continue;
        }
        let path = out.join(&relative);
        fs::remove_file(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    if full {
        prune_empty(out);
    } else {
        for doc in docs {
            prune_empty(&out.join(&doc.name));
        }
    }
    Ok(())
}

fn scan(dir: &Path) -> Vec<(PathBuf, String)> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, String)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if path.extension().is_some_and(|ext| ext == "md")
                && let Ok(relative) = path.strip_prefix(base)
            {
                let normalized = show(relative);
                out.push((relative.to_path_buf(), normalized));
            }
        }
    }
    let mut out = Vec::new();
    if dir.is_dir() {
        walk(dir, dir, &mut out);
    }
    out.sort();
    out
}

fn scan_units(out: &Path, docs: &[UnitDoc], full: bool) -> Vec<(PathBuf, String)> {
    let scanned = scan(out);
    if full {
        return scanned;
    }
    scanned
        .into_iter()
        .filter(|(relative, _)| {
            relative
                .components()
                .next()
                .and_then(|first| first.as_os_str().to_str())
                .is_some_and(|first| docs.iter().any(|doc| doc.name == first))
        })
        .collect()
}

fn prune_empty(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            prune_empty(&path);
        }
    }
    if fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none()) {
        let _ = fs::remove_dir(dir);
    }
}

fn show(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn matches_package(unit: &workspace::Unit, name: &str) -> bool {
    unit.name == name || unit.package == name || unit.dir.file_name().is_some_and(|dir| dir == name)
}

fn parse_args(raw: &[String]) -> Result<Args, String> {
    let mut args = Args::default();
    let mut iter = raw.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--root" => {
                let value = iter.next().ok_or("--root 缺少目录参数")?;
                args.root = Some(PathBuf::from(value));
            }
            "--out" => {
                let value = iter.next().ok_or("--out 缺少目录参数")?;
                args.out = Some(PathBuf::from(value));
            }
            "-p" | "--package" => {
                let value = iter.next().ok_or("--package 缺少名字")?;
                args.packages.push(value.clone());
            }
            "--check" => args.check = true,
            "--clean" => args.clean = true,
            other => return Err(format!("未知参数 `{other}`；`docgen --help` 查看用法")),
        }
    }
    Ok(args)
}

fn workspace_root(arg: Option<&Path>) -> Result<PathBuf, String> {
    let cwd = env::current_dir().map_err(|error| format!("无法获取当前目录：{error}"))?;
    let root = match arg {
        Some(path) if path.is_absolute() => path.to_path_buf(),
        Some(path) => cwd.join(path),
        None => cwd,
    };
    std::path::absolute(&root)
        .map_err(|error| format!("无法解析 workspace 根 {}：{error}", root.display()))
}
