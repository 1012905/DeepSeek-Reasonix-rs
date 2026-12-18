//! Warns when a workspace source file grows past the line budget.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const MAX_LINES: usize = 1500;

#[test]
fn source_files_stay_within_line_budget() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("xtask lives under crates/");
    let mut files = Vec::new();
    walk(&root.join("crates"), &mut files);

    for path in files {
        if path.extension().is_none_or(|ext| ext != "rs") {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let lines = contents.lines().count();
        if lines > MAX_LINES {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            // 测试通过时 println 会被测试框架截获，直接写 stderr 保证告警可见
            let _ = writeln!(
                io::stderr(),
                "warn: {relative} has {lines} lines, over the {MAX_LINES}-line budget"
            );
        }
    }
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
