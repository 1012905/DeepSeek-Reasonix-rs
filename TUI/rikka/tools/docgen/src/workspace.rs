//! 读 workspace 成员与各 package 的文档目标

use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item};

use crate::model::UnitKind;

pub struct Unit {
    /// 展示名与产物目录名：库用 package 名，二进制用 bin 名
    pub name: String,
    pub package: String,
    pub dir: PathBuf,
    pub root_file: PathBuf,
    pub kind: UnitKind,
}

pub fn load(root: &Path) -> Result<Vec<Unit>, String> {
    let manifest_path = root.join("Cargo.toml");
    let manifest = read_toml(&manifest_path)?;
    let members = manifest
        .get("workspace")
        .and_then(|item| item.get("members"))
        .and_then(Item::as_array)
        .ok_or_else(|| format!("{} 缺少 [workspace] members", manifest_path.display()))?;

    let mut units = Vec::new();
    for member in members.iter().filter_map(|value| value.as_str()) {
        let dir = root.join(member);
        let package_manifest = read_toml(&dir.join("Cargo.toml"))?;
        let package = package_manifest
            .get("package")
            .and_then(|item| item.get("name"))
            .and_then(Item::as_str)
            .ok_or_else(|| format!("{}/Cargo.toml 缺少 package.name", dir.display()))?
            .to_string();

        let lib_path = lib_root(&package_manifest, &dir);
        if let Some(path) = lib_path {
            units.push(Unit {
                name: package.clone(),
                package: package.clone(),
                dir: dir.clone(),
                root_file: dir.join(path),
                kind: UnitKind::Lib,
            });
        }

        for (bin_name, bin_path) in bins(&package_manifest, &dir, &package) {
            // src/bin/* 下的验收 lab 不进文档
            if bin_path.starts_with("src/bin/") {
                continue;
            }
            if units.iter().any(|unit| unit.name == bin_name) {
                continue;
            }
            units.push(Unit {
                name: bin_name,
                package: package.clone(),
                dir: dir.clone(),
                root_file: dir.join(bin_path),
                kind: UnitKind::Bin,
            });
        }
    }

    Ok(units)
}

fn read_toml(path: &Path) -> Result<DocumentMut, String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
    text.parse::<DocumentMut>()
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn lib_root(manifest: &DocumentMut, dir: &Path) -> Option<PathBuf> {
    if let Some(path) = manifest
        .get("lib")
        .and_then(|item| item.get("path"))
        .and_then(Item::as_str)
    {
        let path = PathBuf::from(path);
        return dir.join(&path).is_file().then_some(path);
    }
    let default = PathBuf::from("src/lib.rs");
    dir.join(&default).is_file().then_some(default)
}

fn bins(manifest: &DocumentMut, dir: &Path, package: &str) -> Vec<(String, PathBuf)> {
    let mut bins = Vec::new();
    if let Some(tables) = manifest.get("bin").and_then(Item::as_array_of_tables) {
        for table in tables.iter() {
            let Some(name) = table.get("name").and_then(Item::as_str) else {
                continue;
            };
            let path = table
                .get("path")
                .and_then(Item::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(format!("src/bin/{name}.rs")));
            if dir.join(&path).is_file() {
                bins.push((name.to_string(), path));
            }
        }
        return bins;
    }

    let main = PathBuf::from("src/main.rs");
    if dir.join(&main).is_file() {
        bins.push((package.to_string(), main));
    }
    bins
}
