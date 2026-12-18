//! 构建期调用仓库内的 xtask 资产生成器，把产物写进 OUT_DIR 的暂存根

use std::fs;
use std::path::{Path, PathBuf};

// 与 xtask 共用同一份生成器；构建期只走 generate，check 归 `cargo run -p xtask -- assets --check`
#[path = "../xtask/src/assets.rs"]
#[allow(dead_code)]
mod assets;

fn main() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("out dir"));
    let stage = out_dir.join("stage");

    let assets = root.join("assets");
    println!("cargo:rerun-if-changed={}", assets.display());
    copy_tree(&assets, &stage.join("assets"), true);
    // 路径相对包根（crates/media）解析，absolute 写法一旦算错就是“文件不存在”，会让本包永不 Fresh
    println!("cargo:rerun-if-changed=../xtask/src/assets.rs");

    if let Err(errors) = assets::generate(&stage) {
        for error in errors {
            eprintln!("asset-gen: {error}");
        }
        panic!("asset generation failed");
    }
}

fn copy_tree(source: &Path, target: &Path, skip_generated: bool) {
    let Ok(entries) = fs::read_dir(source) else {
        return;
    };
    let _ = fs::create_dir_all(target);
    for entry in entries.flatten() {
        let name = entry.file_name();
        if skip_generated && name == "generated" {
            continue;
        }
        let path = entry.path();
        let destination = target.join(&name);
        if path.is_dir() {
            copy_tree(&path, &destination, false);
        } else {
            let _ = fs::copy(&path, &destination);
        }
    }
}
