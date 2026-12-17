//! Markdown 渲染

use std::path::PathBuf;

use crate::model::{ImplDoc, ItemDoc, Kind, UnitDoc};
use crate::nav;

pub fn render(units: &[UnitDoc], root_index_file: bool) -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    if root_index_file {
        files.push((PathBuf::from("index.md"), root_index(units)));
    }

    for (unit_index, unit) in units.iter().enumerate() {
        for module_index in 0..unit.modules.len() {
            let module = &unit.modules[module_index];
            let path = format!("{}/{}", unit.name, nav::module_file(module));
            files.push((
                PathBuf::from(path),
                render_module(unit_index, module_index, units),
            ));
        }
    }
    files
}

fn root_index(units: &[UnitDoc]) -> String {
    let mut out = String::from("# API 文档\n\n> 由 `cargo docgen` 生成，勿手改\n\n");
    let mut sorted: Vec<&UnitDoc> = units.iter().collect();
    sorted.sort_by(|left, right| left.name.cmp(&right.name));
    for unit in sorted {
        let summary = summary(&unit.doc);
        if summary.is_empty() {
            out.push_str(&format!("- [`{}`]({}/index.md)\n", unit.name, unit.name));
        } else {
            out.push_str(&format!(
                "- [`{}`]({}/index.md) — {summary}\n",
                unit.name, unit.name
            ));
        }
    }
    out
}

fn render_module(unit_index: usize, module_index: usize, units: &[UnitDoc]) -> String {
    let unit = &units[unit_index];
    let module = &unit.modules[module_index];
    let mut out = String::new();

    if module.path.is_empty() {
        out.push_str(&format!("# {}\n\n", unit.name));
    } else {
        out.push_str(&format!("# {}::{}\n\n", unit.name, module.path.join("::")));
    }

    push_doc(&mut out, &module.doc);

    if !module.children.is_empty() {
        out.push_str("## 模块\n\n");
        for &child in &module.children {
            let child_module = &unit.modules[child];
            let from = nav::module_file(module);
            let to = nav::module_file(child_module);
            let href = nav::relative(&from, &to);
            let summary = summary(&child_module.doc);
            if summary.is_empty() {
                out.push_str(&format!("- [`{}`]({href})\n", child_module.name));
            } else {
                out.push_str(&format!(
                    "- [`{}`]({href}) — {summary}\n",
                    child_module.name
                ));
            }
        }
        out.push('\n');
    }

    if !module.reexports.is_empty() {
        let mut reexports: Vec<_> = module.reexports.iter().collect();
        reexports.sort_by(|left, right| left.name.cmp(&right.name));
        out.push_str("## 重导出\n\n");
        for reexport in reexports {
            let target = reexport.target();
            let target = target.strip_prefix("crate::").unwrap_or(&target);
            if reexport.glob {
                out.push_str(&format!("- `{target}`\n"));
                continue;
            }
            out.push_str(&format!("- `{}` ← `{}`\n", reexport.name, target));
        }
        out.push('\n');
    }

    let mut items: Vec<&ItemDoc> = module.items.iter().collect();
    items.sort_by(|left, right| {
        (left.kind.rank(), left.name.as_str()).cmp(&(right.kind.rank(), right.name.as_str()))
    });

    let mut chunks = Vec::new();
    for item in items {
        chunks.push(item_chunk(item));
        for doc in &item.impls {
            chunks.push(impl_chunk(doc));
        }
    }
    for doc in &module.impls {
        chunks.push(impl_chunk(doc));
    }

    if !chunks.is_empty() {
        out.push_str("````rust\n");
        out.push_str(&chunks.join("\n\n"));
        out.push_str("\n````\n\n");
    }

    out
}

fn item_chunk(item: &ItemDoc) -> String {
    let mut out = String::new();
    source_line(&mut out, &item.source);
    push_doc_comment(&mut out, &item.doc, "");

    out.push_str(item.signature.trim_end());
    if item.kind == Kind::Trait {
        out.push_str(" {\n");
        let members: Vec<String> = item
            .methods
            .iter()
            .map(|method| member(&method.doc, &method.signature))
            .collect();
        if !members.is_empty() {
            out.push_str(&members.join("\n\n"));
            out.push('\n');
        }
        out.push('}');
    }
    out
}

fn impl_chunk(doc: &ImplDoc) -> String {
    let mut out = String::new();
    source_line(&mut out, &doc.source);
    push_doc_comment(&mut out, &doc.doc, "");
    out.push_str(&doc.header);
    out.push_str(" {\n");
    let mut members = Vec::new();
    for constant in &doc.consts {
        members.push(member(&constant.doc, &constant.signature));
    }
    for method in &doc.methods {
        members.push(member(&method.doc, &method.signature));
    }
    if !members.is_empty() {
        out.push_str(&members.join("\n\n"));
        out.push('\n');
    }
    out.push('}');
    out
}

fn member(doc: &str, signature: &str) -> String {
    let mut out = String::new();
    push_doc_comment(&mut out, doc, "    ");
    out.push_str(&indent(signature, "    "));
    out
}

fn source_line(out: &mut String, source: &str) {
    if !source.is_empty() {
        out.push_str("// ");
        out.push_str(source);
        out.push('\n');
    }
}

fn indent(text: &str, prefix: &str) -> String {
    text.lines()
        .map(|line| format!("{prefix}{line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn push_doc(out: &mut String, doc: &str) {
    let doc = strip_intra_doc_links(doc.trim_end());
    if doc.is_empty() {
        return;
    }
    out.push_str(&doc);
    out.push_str("\n\n");
}

fn push_doc_comment(out: &mut String, doc: &str, indent: &str) {
    let doc = strip_intra_doc_links(doc.trim_end());
    if doc.is_empty() {
        return;
    }
    for line in doc.lines() {
        out.push_str(indent);
        out.push_str("///");
        if !line.trim().is_empty() {
            out.push(' ');
            out.push_str(line.trim_end());
        }
        out.push('\n');
    }
}

/// rustdoc 的源码内联链接在 Markdown 里没有对应页面，降级为链接文字
fn strip_intra_doc_links(doc: &str) -> String {
    let mut out = String::with_capacity(doc.len());
    let mut rest = doc;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let text = &after_open[..close];
        let consumed = open + 1 + close + 1;
        let after_text = &rest[consumed..];
        if let Some(target) = after_text.strip_prefix('(')
            && let Some(end) = target.find(')')
            && ["Self::", "self::", "crate::", "super::"]
                .iter()
                .any(|prefix| target[..end].starts_with(prefix))
        {
            out.push_str(text);
            rest = &rest[consumed + end + 2..];
            continue;
        }
        out.push_str(&rest[open..consumed]);
        rest = &rest[consumed..];
    }
    out.push_str(rest);
    out
}

fn summary(doc: &str) -> String {
    let doc = strip_intra_doc_links(doc);
    let line = doc
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    let line = line.trim_start_matches('#').trim();
    let mut text: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        text.push('…');
    }
    text.replace('[', "(").replace(']', ")")
}

#[cfg(test)]
mod tests {
    use super::{item_chunk, push_doc_comment, render_module, strip_intra_doc_links};
    use crate::model::{ItemDoc, Kind, ModuleDoc, Reexport, UnitDoc};

    #[test]
    fn rustdoc_intra_doc_links_become_text() {
        assert_eq!(
            strip_intra_doc_links("读 [`x`](Self::x)，见 [文档](https://example.com/a::b)"),
            "读 `x`，见 [文档](https://example.com/a::b)"
        );
    }

    #[test]
    fn doc_comment_keeps_paragraph_break() {
        let mut out = String::new();
        push_doc_comment(&mut out, "第一段\n\n第二段", "");
        assert_eq!(out, "/// 第一段\n///\n/// 第二段\n");
    }

    #[test]
    fn item_chunk_carries_source_and_doc() {
        let item = ItemDoc {
            kind: Kind::Fn,
            name: "read".to_string(),
            signature: "pub fn read() -> u8".to_string(),
            surface_signature: None,
            doc: "读一个值".to_string(),
            public: true,
            source: "src/read.rs".to_string(),
            methods: Vec::new(),
            impls: Vec::new(),
        };
        assert_eq!(
            item_chunk(&item),
            "// src/read.rs\n/// 读一个值\npub fn read() -> u8"
        );
    }

    #[test]
    fn glob_reexport_keeps_the_path() {
        let unit = UnitDoc {
            name: "tui-x".to_string(),
            doc: String::new(),
            modules: vec![ModuleDoc {
                path: Vec::new(),
                name: "tui-x".to_string(),
                doc: String::new(),
                source: "src/lib.rs".to_string(),
                public: true,
                parent: None,
                children: Vec::new(),
                items: Vec::new(),
                reexports: vec![Reexport {
                    segments: vec!["tui_model".to_string(), "*".to_string()],
                    name: "*".to_string(),
                    glob: true,
                }],
                impls: Vec::new(),
            }],
            warnings: Vec::new(),
        };
        let page = render_module(0, 0, &[unit]);
        assert!(page.contains("- `tui_model::*`\n"));
        assert!(!page.contains("`*` ←"));
    }
}
