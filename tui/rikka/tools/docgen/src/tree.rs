//! 从源码文件展开模块树，收集条目、重导出与 impl

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::item;
use crate::model::{ModuleDoc, Reexport, UnitDoc, UnitKind};
use crate::surface;
use crate::workspace::Unit;

struct Ctx<'a> {
    unit: &'a Unit,
    modules: Vec<ModuleDoc>,
    warnings: Vec<String>,
}

pub fn parse_unit(unit: &Unit) -> UnitDoc {
    let mut ctx = Ctx {
        unit,
        modules: Vec::new(),
        warnings: Vec::new(),
    };

    let root_source = relative_source(unit, &unit.root_file);
    let base = unit
        .root_file
        .parent()
        .map_or_else(|| unit.dir.clone(), Path::to_path_buf);
    let (doc, items) = match fs::read_to_string(&unit.root_file) {
        Ok(text) => match syn::parse_file(&text) {
            Ok(file) => (item::docs(&file.attrs, true), file.items),
            Err(error) => {
                ctx.warnings.push(format!("{root_source}: {error}"));
                (String::new(), Vec::new())
            }
        },
        Err(error) => {
            ctx.warnings.push(format!("{root_source}: {error}"));
            (String::new(), Vec::new())
        }
    };

    ctx.modules.push(ModuleDoc {
        path: Vec::new(),
        name: unit.name.clone(),
        doc,
        source: root_source,
        public: true,
        parent: None,
        children: Vec::new(),
        items: Vec::new(),
        reexports: Vec::new(),
        impls: Vec::new(),
    });

    ctx.walk(0, &items, &base);
    ctx.attach_impls();
    ctx.sort_children();

    let mut doc = UnitDoc {
        name: unit.name.clone(),
        doc: ctx.modules[0].doc.clone(),
        modules: ctx.modules,
        warnings: ctx.warnings,
    };
    surface::project(&mut doc, unit.kind == UnitKind::Bin);
    doc
}

impl Ctx<'_> {
    fn walk(&mut self, module: usize, items: &[syn::Item], base: &Path) {
        for item in items {
            let attrs = item::attrs_of(item);
            if item::is_hidden(attrs) || item::cfg_test(attrs) {
                continue;
            }
            match item {
                syn::Item::Mod(item) => self.handle_mod(module, item, base),
                syn::Item::Use(item) => self.handle_use(module, item),
                syn::Item::Impl(item) => self.handle_impl(module, item),
                other => self.handle_item(module, other),
            }
        }
    }

    fn handle_item(&mut self, module: usize, item: &syn::Item) {
        let source = self.modules[module].source.clone();
        if let Some(doc) = item::build(item, &source) {
            self.modules[module].items.push(doc);
        }
    }

    fn handle_mod(&mut self, parent: usize, item: &syn::ItemMod, base: &Path) {
        let name = item.ident.to_string();
        let public = self.modules[parent].public && item::is_public(&item.vis);

        if let Some((_, items)) = &item.content {
            let inner = item::docs(&item.attrs, true);
            let doc = if inner.is_empty() {
                item::docs(&item.attrs, false)
            } else {
                inner
            };
            let dir = base.join(&name);
            let source = self.modules[parent].source.clone();
            let index = self.push_module(parent, &name, doc, source, public);
            self.walk(index, items, &dir);
            return;
        }

        let file_path = match resolve_mod_file(item, base) {
            Some(path) => path,
            None => {
                self.warnings.push(format!(
                    "{}: 找不到模块 `{name}` 的源文件（{}）",
                    self.modules[parent].source,
                    base.display()
                ));
                return;
            }
        };
        let text = match fs::read_to_string(&file_path) {
            Ok(text) => text,
            Err(error) => {
                self.warnings
                    .push(format!("{}: {error}", file_path.display()));
                return;
            }
        };
        let file = match syn::parse_file(&text) {
            Ok(file) => file,
            Err(error) => {
                self.warnings
                    .push(format!("{}: {error}", file_path.display()));
                return;
            }
        };

        let inner = item::docs(&file.attrs, true);
        let doc = if inner.is_empty() {
            item::docs(&item.attrs, false)
        } else {
            inner
        };
        let source = relative_source(self.unit, &file_path);
        let dir = mod_child_dir(item, base, &name, &file_path);
        let index = self.push_module(parent, &name, doc, source, public);
        self.walk(index, &file.items, &dir);
    }

    fn handle_use(&mut self, module: usize, item: &syn::ItemUse) {
        if !item::is_public(&item.vis) {
            return;
        }
        let mut collected = Vec::new();
        let mut prefix = Vec::new();
        collect_use(&item.tree, &mut prefix, &mut collected);
        for (segments, alias) in collected {
            let last = segments.last().cloned().unwrap_or_default();
            let glob = last == "*";
            let name = alias.unwrap_or(last);
            let duplicate = self.modules[module]
                .reexports
                .iter()
                .any(|existing| existing.segments == segments && existing.name == name);
            if duplicate {
                continue;
            }
            self.modules[module].reexports.push(Reexport {
                segments,
                name,
                glob,
            });
        }
    }

    fn handle_impl(&mut self, module: usize, item: &syn::ItemImpl) {
        let source = self.modules[module].source.clone();
        let doc = item::impl_doc(item, &source);
        self.modules[module].impls.push(doc);
    }

    fn push_module(
        &mut self,
        parent: usize,
        name: &str,
        doc: String,
        source: String,
        public: bool,
    ) -> usize {
        let mut path = self.modules[parent].path.clone();
        path.push(name.to_string());
        let index = self.modules.len();
        self.modules.push(ModuleDoc {
            path,
            name: name.to_string(),
            doc,
            source,
            public,
            parent: Some(parent),
            children: Vec::new(),
            items: Vec::new(),
            reexports: Vec::new(),
            impls: Vec::new(),
        });
        self.modules[parent].children.push(index);
        index
    }

    fn attach_impls(&mut self) {
        let mut index: HashMap<String, (usize, usize)> = HashMap::new();
        for (module_index, module) in self.modules.iter().enumerate() {
            for (item_index, item) in module.items.iter().enumerate() {
                index
                    .entry(item.name.clone())
                    .or_insert((module_index, item_index));
            }
        }

        enum Place {
            Local(usize),
            Other(usize, usize),
        }

        for module_index in 0..self.modules.len() {
            let impls = std::mem::take(&mut self.modules[module_index].impls);
            for doc in impls {
                let place = match &doc.target {
                    Some(target) => {
                        let local = self.modules[module_index]
                            .items
                            .iter()
                            .position(|item| &item.name == target);
                        match local {
                            Some(item_index) => Some(Place::Local(item_index)),
                            None => index
                                .get(target)
                                .map(|&(module, item)| Place::Other(module, item)),
                        }
                    }
                    None => None,
                };
                match place {
                    Some(Place::Local(item_index)) => {
                        self.modules[module_index].items[item_index].impls.push(doc);
                    }
                    Some(Place::Other(module, item)) => {
                        self.modules[module].items[item].impls.push(doc);
                    }
                    None => self.modules[module_index].impls.push(doc),
                }
            }
        }

        for module in &mut self.modules {
            for item in &mut module.items {
                item.impls.sort_by(|a, b| {
                    (a.trait_name.is_some(), &a.header).cmp(&(b.trait_name.is_some(), &b.header))
                });
            }
            module.impls.sort_by(|a, b| a.header.cmp(&b.header));
        }
    }

    fn sort_children(&mut self) {
        for module_index in 0..self.modules.len() {
            let mut children = self.modules[module_index].children.clone();
            children
                .sort_by(|left, right| self.modules[*left].name.cmp(&self.modules[*right].name));
            self.modules[module_index].children = children;
        }
    }
}

fn resolve_mod_file(item: &syn::ItemMod, base: &Path) -> Option<PathBuf> {
    if let Some(path) = path_attr(&item.attrs) {
        let path = base.join(path);
        return path.is_file().then_some(path);
    }
    let plain = base.join(format!("{}.rs", item.ident));
    if plain.is_file() {
        return Some(plain);
    }
    let nested = base.join(item.ident.to_string()).join("mod.rs");
    nested.is_file().then_some(nested)
}

fn mod_child_dir(item: &syn::ItemMod, base: &Path, name: &str, file_path: &Path) -> PathBuf {
    let Some(_) = path_attr(&item.attrs) else {
        return base.join(name);
    };
    let parent = file_path.parent().unwrap_or(base);
    let is_mod_rs = file_path.file_name().is_some_and(|file| file == "mod.rs");
    if is_mod_rs {
        return parent.to_path_buf();
    }
    file_path
        .file_stem()
        .map_or_else(|| parent.to_path_buf(), |stem| parent.join(stem))
}

fn path_attr(attrs: &[syn::Attribute]) -> Option<String> {
    attrs.iter().find_map(|attr| {
        if !attr.path().is_ident("path") {
            return None;
        }
        let syn::Meta::NameValue(named) = &attr.meta else {
            return None;
        };
        let syn::Expr::Lit(expr) = &named.value else {
            return None;
        };
        let syn::Lit::Str(text) = &expr.lit else {
            return None;
        };
        Some(text.value())
    })
}

fn collect_use(
    tree: &syn::UseTree,
    prefix: &mut Vec<String>,
    out: &mut Vec<(Vec<String>, Option<String>)>,
) {
    match tree {
        syn::UseTree::Path(path) => {
            prefix.push(path.ident.to_string());
            collect_use(&path.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(name) => {
            let mut full = prefix.clone();
            full.push(name.ident.to_string());
            out.push((full, None));
        }
        syn::UseTree::Rename(rename) => {
            let mut full = prefix.clone();
            full.push(rename.ident.to_string());
            out.push((full, Some(rename.rename.to_string())));
        }
        syn::UseTree::Glob(_) => {
            let mut full = prefix.clone();
            full.push("*".to_string());
            out.push((full, None));
        }
        syn::UseTree::Group(group) => {
            for tree in &group.items {
                collect_use(tree, prefix, out);
            }
        }
    }
}

fn relative_source(unit: &Unit, path: &Path) -> String {
    path.strip_prefix(&unit.dir)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("有父目录")).expect("建目录");
        fs::write(path, text).expect("写文件");
    }

    fn unit(dir: &Path, kind: UnitKind) -> Unit {
        Unit {
            name: "demo".to_string(),
            package: "demo".to_string(),
            dir: dir.to_path_buf(),
            root_file: dir.join("src/lib.rs"),
            kind,
        }
    }

    fn fixture(dir: &Path) {
        write(
            &dir.join("src/lib.rs"),
            "//! demo\n\npub mod a;\nmod hidden;\nmod outer;\npub use hidden::Hidden as Renamed;\npub use outer::Thing;\n",
        );
        write(
            &dir.join("src/a.rs"),
            "//! a 模块\n\nmod b;\n\npub struct A;\n\nimpl A {\n    fn make() -> Self { A }\n    pub fn new() -> Self { A }\n}\n",
        );
        write(&dir.join("src/a/b.rs"), "pub struct B;\n");
        write(
            &dir.join("src/hidden.rs"),
            "pub struct Hidden { secret: u8 }\n\nimpl Hidden {\n    pub fn get(&self) -> u8 { 1 }\n}\n",
        );
        write(
            &dir.join("src/outer.rs"),
            "mod inner;\npub use inner::Thing;\n",
        );
        write(&dir.join("src/outer/inner.rs"), "pub struct Thing;\n");
    }

    #[test]
    fn library_projects_to_public_surface() {
        let temp = tempfile::tempdir().expect("临时目录");
        fixture(temp.path());
        let doc = parse_unit(&unit(temp.path(), UnitKind::Lib));

        let paths: Vec<String> = doc
            .modules
            .iter()
            .map(|module| module.path.join("::"))
            .collect();
        assert_eq!(paths, ["", "a"]);
        assert_eq!(doc.modules[1].doc.trim(), "a 模块");

        assert_eq!(doc.modules[0].items.len(), 2);
        let root: Vec<&str> = doc.modules[0]
            .items
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(root, ["Renamed", "Thing"]);
        assert!(
            doc.modules[0].items[0]
                .signature
                .contains("/* private fields */")
        );
        assert_eq!(
            doc.modules[0].items[0].impls[0].methods[0].signature,
            "pub fn get(&self) -> u8"
        );

        assert_eq!(doc.modules[1].items.len(), 1);
        assert_eq!(doc.modules[1].items[0].name, "A");
        let signatures: Vec<&str> = doc.modules[1].items[0].impls[0]
            .methods
            .iter()
            .map(|method| method.signature.as_str())
            .collect();
        assert_eq!(signatures, ["pub fn new() -> Self"]);
    }

    #[test]
    fn module_reexports_inline_public_items() {
        let temp = tempfile::tempdir().expect("临时目录");
        write(
            &temp.path().join("src/lib.rs"),
            "//! demo\n\nmod pack;\npub use crate::pack;\n",
        );
        write(
            &temp.path().join("src/pack.rs"),
            "//! pack\n\npub struct Pack;\npub const LIMIT: u8 = 1;\n",
        );
        let doc = parse_unit(&unit(temp.path(), UnitKind::Lib));

        let paths: Vec<String> = doc
            .modules
            .iter()
            .map(|module| module.path.join("::"))
            .collect();
        assert_eq!(paths, [""]);
        let names: Vec<&str> = doc.modules[0]
            .items
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(names, ["Pack", "LIMIT"]);
    }

    #[test]
    fn binary_keeps_private_tree() {
        let temp = tempfile::tempdir().expect("临时目录");
        fixture(temp.path());
        let doc = parse_unit(&unit(temp.path(), UnitKind::Bin));

        let paths: Vec<String> = doc
            .modules
            .iter()
            .map(|module| module.path.join("::"))
            .collect();
        assert_eq!(paths, ["", "a", "a::b", "hidden", "outer", "outer::inner"]);
        let names: Vec<&str> = doc
            .modules
            .iter()
            .flat_map(|module| module.items.iter().map(|item| item.name.as_str()))
            .collect();
        assert!(names.contains(&"Hidden"));
    }
}
