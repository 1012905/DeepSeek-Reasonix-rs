//! 公开面投影：对齐 `cargo doc` 的可达集合
//!
//! 库只留公开模块链上的 `pub` 条目；私有模块里被 `pub use` 重导出的条目
//! 按 rustdoc 的做法就地内联到重导出方。二进制没有对外可见性，整棵模块树保留。

use std::collections::{HashMap, HashSet};

use crate::model::{ItemDoc, ModuleDoc, UnitDoc};

struct Located {
    module: usize,
    item: Option<usize>,
}

pub fn project(unit: &mut UnitDoc, binary: bool) {
    if binary {
        return;
    }
    let modules = std::mem::take(&mut unit.modules);
    let keep: Vec<bool> = modules.iter().map(|module| module.public).collect();

    let mut emitted: HashSet<(usize, usize)> = HashSet::new();
    for (module_index, module) in modules.iter().enumerate() {
        if !keep[module_index] {
            continue;
        }
        for (item_index, item) in module.items.iter().enumerate() {
            if item.public {
                emitted.insert((module_index, item_index));
            }
        }
    }

    let mut inlined: Vec<(usize, ItemDoc)> = Vec::new();
    for module_index in 0..modules.len() {
        if !keep[module_index] {
            continue;
        }
        for reexport in &modules[module_index].reexports {
            let Some(located) = locate(
                &modules,
                module_index,
                &reexport.segments,
                reexport.glob,
                MAX_DEPTH,
            ) else {
                continue;
            };
            if reexport.glob {
                inline_public_items(
                    &modules,
                    located.module,
                    module_index,
                    &mut emitted,
                    &mut inlined,
                );
                continue;
            }
            let Some(item_index) = located.item else {
                // `pub use m;`：模块本身不单独出页，按私有模块的规则把公开条目内联到这里
                inline_public_items(
                    &modules,
                    located.module,
                    module_index,
                    &mut emitted,
                    &mut inlined,
                );
                continue;
            };
            if !emitted.insert((located.module, item_index)) {
                continue;
            }
            let mut item = modules[located.module].items[item_index].clone();
            if reexport.name != item.name {
                item.name = reexport.name.clone();
            }
            inlined.push((module_index, item));
        }
    }

    let mut modules = modules;
    for (module_index, item) in inlined {
        modules[module_index].items.push(item);
    }

    for (module_index, module) in modules.iter_mut().enumerate() {
        if !keep[module_index] {
            continue;
        }
        module.items.retain(|item| item.public);
        module.impls.clear();
        for item in &mut module.items {
            if let Some(signature) = item.surface_signature.take() {
                item.signature = signature;
            }
            for impl_block in &mut item.impls {
                if impl_block.trait_name.is_none() {
                    impl_block.consts.retain(|constant| constant.public);
                    impl_block.methods.retain(|method| method.public);
                }
            }
        }
    }

    let mut remap: HashMap<usize, usize> = HashMap::new();
    for (old, keep_module) in keep.iter().enumerate() {
        if *keep_module {
            remap.insert(old, remap.len());
        }
    }
    let mut rebuilt: Vec<ModuleDoc> = Vec::new();
    for (old, mut module) in modules.into_iter().enumerate() {
        if !keep[old] {
            continue;
        }
        module.children.retain(|child| remap.contains_key(child));
        module.children = module.children.iter().map(|child| remap[child]).collect();
        module.parent = module.parent.and_then(|parent| remap.get(&parent).copied());
        rebuilt.push(module);
    }
    unit.modules = rebuilt;
}

/// 把一个模块的公开条目内联到目标模块；`emitted` 保证同一条目只出一次
fn inline_public_items(
    modules: &[ModuleDoc],
    source: usize,
    target: usize,
    emitted: &mut HashSet<(usize, usize)>,
    inlined: &mut Vec<(usize, ItemDoc)>,
) {
    for (item_index, item) in modules[source].items.iter().enumerate() {
        if item.public && emitted.insert((source, item_index)) {
            inlined.push((target, item.clone()));
        }
    }
}

/// 解析 `use` 路径：`crate` 从根、`self` 从当前模块、`super` 向上，
/// 裸路径按 Rust 2018 的 uniform path 从当前模块出发
fn locate(
    modules: &[ModuleDoc],
    current: usize,
    segments: &[String],
    glob: bool,
    depth: u8,
) -> Option<Located> {
    let mut index = current;
    let mut rest: &[String] = if glob {
        segments.get(..segments.len().saturating_sub(1))?
    } else {
        segments
    };

    if let Some(first) = rest.first() {
        match first.as_str() {
            "crate" => {
                index = 0;
                rest = &rest[1..];
            }
            "self" => {
                index = current;
                rest = &rest[1..];
            }
            "super" => {
                while rest.first().is_some_and(|segment| segment == "super") {
                    index = parent(modules, index)?;
                    rest = &rest[1..];
                }
            }
            _ => {}
        }
    }

    if rest.is_empty() {
        return glob.then_some(Located {
            module: index,
            item: None,
        });
    }

    if glob {
        for segment in rest {
            index = child(modules, index, segment)?;
        }
        return Some(Located {
            module: index,
            item: None,
        });
    }

    let (last, prefix) = rest.split_last()?;
    for segment in prefix {
        index = child(modules, index, segment)?;
    }
    if let Some((module, item)) = item_ref(modules, index, last, depth) {
        return Some(Located {
            module,
            item: Some(item),
        });
    }
    child(modules, index, last).map(|module| Located { module, item: None })
}

const MAX_DEPTH: u8 = 6;

/// 沿模块内的 `pub use` 链找条目：本模块直接定义优先，其次具名重导出，最后 glob
fn item_ref(modules: &[ModuleDoc], module: usize, name: &str, depth: u8) -> Option<(usize, usize)> {
    if depth == 0 {
        return None;
    }
    if let Some(item) = item_index(modules, module, name) {
        return Some((module, item));
    }
    if let Some(reexport) = modules[module]
        .reexports
        .iter()
        .find(|reexport| !reexport.glob && reexport.name == name)
        && let Some(located) = locate(modules, module, &reexport.segments, false, depth - 1)
        && let Some(item) = located.item
    {
        return Some((located.module, item));
    }
    for reexport in modules[module]
        .reexports
        .iter()
        .filter(|reexport| reexport.glob)
    {
        if let Some(located) = locate(modules, module, &reexport.segments, true, depth - 1)
            && let Some(found) = item_ref(modules, located.module, name, depth - 1)
        {
            return Some(found);
        }
    }
    None
}

fn parent(modules: &[ModuleDoc], module: usize) -> Option<usize> {
    modules[module].parent
}

fn child(modules: &[ModuleDoc], module: usize, name: &str) -> Option<usize> {
    modules[module]
        .children
        .iter()
        .copied()
        .find(|child| modules[*child].name == name)
}

fn item_index(modules: &[ModuleDoc], module: usize, name: &str) -> Option<usize> {
    modules[module]
        .items
        .iter()
        .position(|item| item.name == name)
}
