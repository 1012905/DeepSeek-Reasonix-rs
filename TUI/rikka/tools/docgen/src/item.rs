//! 单个 item 的抽取：文档、签名、字段与 impl

use quote::ToTokens;
use syn::{Attribute, Expr, Fields, Lit, Meta, Visibility};

use crate::model::{ConstDoc, ImplDoc, ItemDoc, Kind, MethodDoc};

/// 取 `#[doc = "..."]` 文本；rustdoc 每行去掉一个前导空格
pub fn docs(attrs: &[Attribute], inner: bool) -> String {
    let mut lines: Vec<String> = Vec::new();
    for attr in attrs {
        if is_inner(attr) != inner {
            continue;
        }
        if !attr.path().is_ident("doc") {
            continue;
        }
        let Meta::NameValue(named) = &attr.meta else {
            continue;
        };
        let Expr::Lit(expr) = &named.value else {
            continue;
        };
        let Lit::Str(text) = &expr.lit else {
            continue;
        };
        for line in text.value().split('\n') {
            lines.push(line.strip_prefix(' ').unwrap_or(line).to_string());
        }
    }
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

fn is_inner(attr: &Attribute) -> bool {
    matches!(attr.style, syn::AttrStyle::Inner(_))
}

pub fn is_hidden(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("doc")
            && matches!(&attr.meta, Meta::List(list) if list.tokens.to_string().contains("hidden"))
    })
}

pub fn cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && matches!(&attr.meta, Meta::List(list) if list.tokens.to_string().contains("test"))
    })
}

pub fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}

pub fn attrs_of(item: &syn::Item) -> &[Attribute] {
    match item {
        syn::Item::Struct(item) => &item.attrs,
        syn::Item::Enum(item) => &item.attrs,
        syn::Item::Union(item) => &item.attrs,
        syn::Item::Trait(item) => &item.attrs,
        syn::Item::Type(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Macro(item) => &item.attrs,
        syn::Item::Impl(item) => &item.attrs,
        syn::Item::Mod(item) => &item.attrs,
        syn::Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

pub fn item_vis(item: &syn::Item) -> Option<&Visibility> {
    match item {
        syn::Item::Struct(item) => Some(&item.vis),
        syn::Item::Enum(item) => Some(&item.vis),
        syn::Item::Union(item) => Some(&item.vis),
        syn::Item::Trait(item) => Some(&item.vis),
        syn::Item::Type(item) => Some(&item.vis),
        syn::Item::Fn(item) => Some(&item.vis),
        syn::Item::Const(item) => Some(&item.vis),
        syn::Item::Static(item) => Some(&item.vis),
        _ => None,
    }
}

/// 只处理有文档价值的种类；其余返回 None
pub fn build(item: &syn::Item, source: &str) -> Option<ItemDoc> {
    let attrs = attrs_of(item);
    let (kind, name) = match item {
        syn::Item::Struct(item) => (Kind::Struct, item.ident.to_string()),
        syn::Item::Enum(item) => (Kind::Enum, item.ident.to_string()),
        syn::Item::Union(item) => (Kind::Union, item.ident.to_string()),
        syn::Item::Trait(item) => (Kind::Trait, item.ident.to_string()),
        syn::Item::Type(item) => (Kind::TypeAlias, item.ident.to_string()),
        syn::Item::Fn(item) => (Kind::Fn, item.sig.ident.to_string()),
        syn::Item::Const(item) => (Kind::Const, item.ident.to_string()),
        syn::Item::Static(item) => (Kind::Static, item.ident.to_string()),
        syn::Item::Macro(item) => (Kind::Macro, item.ident.as_ref()?.to_string()),
        _ => return None,
    };

    let public = match item {
        syn::Item::Macro(item) => item
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("macro_export")),
        other => item_vis(other).is_none_or(is_public),
    };

    let mut doc = base_doc(item, kind, name, attrs, source, public);

    match item {
        syn::Item::Struct(item) => {
            doc.surface_signature = struct_surface_signature(item);
        }
        syn::Item::Union(item) => {
            doc.surface_signature = union_surface_signature(item);
        }
        syn::Item::Trait(item) => {
            doc.signature = trait_header(item);
            doc.methods = item.items.iter().map(trait_item).collect();
        }
        syn::Item::Macro(_) => {
            doc.signature = format!("macro_rules! {}", doc.name);
        }
        _ => {}
    }

    Some(doc)
}

fn base_doc(
    item: &syn::Item,
    kind: Kind,
    name: String,
    attrs: &[Attribute],
    source: &str,
    public: bool,
) -> ItemDoc {
    ItemDoc {
        kind,
        name,
        signature: signature(item),
        surface_signature: None,
        doc: docs(attrs, false),
        public,
        source: source.to_string(),
        methods: Vec::new(),
        impls: Vec::new(),
    }
}

fn struct_surface_signature(item: &syn::ItemStruct) -> Option<String> {
    if !has_private_fields(&item.fields) {
        return None;
    }
    let named = matches!(&item.fields, Fields::Named(_));
    let mut item = item.clone();
    strip_docs(&mut item.attrs);
    strip_private_fields(&mut item.fields);
    Some(add_private_fields_comment(
        unparse(syn::Item::Struct(item)),
        named,
    ))
}

fn union_surface_signature(item: &syn::ItemUnion) -> Option<String> {
    if item.fields.named.iter().all(|field| is_public(&field.vis)) {
        return None;
    }
    let mut item = item.clone();
    strip_docs(&mut item.attrs);
    item.fields.named = item
        .fields
        .named
        .iter()
        .filter(|field| is_public(&field.vis))
        .cloned()
        .collect();
    Some(add_private_fields_comment(
        unparse(syn::Item::Union(item)),
        true,
    ))
}

fn has_private_fields(fields: &Fields) -> bool {
    match fields {
        Fields::Named(named) => named.named.iter().any(|field| !is_public(&field.vis)),
        Fields::Unnamed(unnamed) => unnamed.unnamed.iter().any(|field| !is_public(&field.vis)),
        Fields::Unit => false,
    }
}

fn strip_private_fields(fields: &mut Fields) {
    match fields {
        Fields::Named(named) => {
            named.named = named
                .named
                .iter()
                .filter(|field| is_public(&field.vis))
                .cloned()
                .collect();
        }
        Fields::Unnamed(unnamed) => {
            unnamed.unnamed = unnamed
                .unnamed
                .iter()
                .filter(|field| is_public(&field.vis))
                .cloned()
                .collect();
        }
        Fields::Unit => {}
    }
}

fn add_private_fields_comment(text: String, named: bool) -> String {
    if named {
        let Some(close) = text.rfind('}') else {
            return text;
        };
        let before = &text[..close];
        if before.trim_end().ends_with('{') {
            let prefix = before.trim_end();
            return format!("{prefix}\n    /* private fields */\n}}");
        }
        return format!("{}    /* private fields */\n{}", before, &text[close..]);
    }

    let Some(struct_pos) = text.find("struct ") else {
        return text;
    };
    let Some(open) = text[struct_pos..]
        .find('(')
        .map(|offset| struct_pos + offset)
    else {
        return text;
    };
    let mut depth = 0usize;
    let mut close = None;
    for (offset, ch) in text[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + offset);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(close) = close else {
        return text;
    };
    let inner = text[open + 1..close].trim();
    if inner.is_empty() {
        return format!(
            "{}(/* private fields */){}",
            &text[..open],
            &text[close + 1..]
        );
    }

    let before = &text[..close];
    if before
        .rfind('\n')
        .is_some_and(|index| before[index + 1..].trim().is_empty())
    {
        let line_start = before.rfind('\n').map_or(open + 1, |index| index + 1);
        let indent = &before[line_start..];
        return format!(
            "{}    /* private fields */\n{}{}",
            &before[..line_start],
            indent,
            &text[close..]
        );
    }
    let comment = if inner.ends_with(',') {
        " /* private fields */"
    } else {
        ", /* private fields */"
    };
    format!("{}{}{}", &text[..close], comment, &text[close..])
}

fn trait_item(item: &syn::TraitItem) -> MethodDoc {
    MethodDoc {
        signature: trait_item_signature(item),
        doc: trait_item_docs(item),
        public: true,
    }
}

fn trait_item_docs(item: &syn::TraitItem) -> String {
    match item {
        syn::TraitItem::Fn(item) => docs(&item.attrs, false),
        syn::TraitItem::Const(item) => docs(&item.attrs, false),
        syn::TraitItem::Type(item) => docs(&item.attrs, false),
        syn::TraitItem::Macro(item) => docs(&item.attrs, false),
        _ => String::new(),
    }
}

fn trait_item_signature(item: &syn::TraitItem) -> String {
    let mut item = item.clone();
    match &mut item {
        syn::TraitItem::Fn(item) => {
            strip_docs(&mut item.attrs);
            item.default = None;
            item.semi_token = Some(Default::default());
        }
        syn::TraitItem::Const(item) => {
            strip_docs(&mut item.attrs);
            item.default = None;
        }
        syn::TraitItem::Type(item) => {
            strip_docs(&mut item.attrs);
            item.default = None;
        }
        _ => {}
    }

    let synthetic: syn::ItemTrait = syn::parse_quote!(pub trait DocTrait { #item });
    inner_block(&unparse(syn::Item::Trait(synthetic)))
}

pub fn impl_doc(item: &syn::ItemImpl, source: &str) -> ImplDoc {
    // trait impl 的关联项经由 trait 可达，不看自身可见性
    let trait_impl = item.trait_.is_some();
    let mut consts = Vec::new();
    let mut methods = Vec::new();
    for inner in &item.items {
        match inner {
            syn::ImplItem::Const(constant) => consts.push(ConstDoc {
                signature: impl_const_signature(constant),
                doc: docs(&constant.attrs, false),
                public: trait_impl || is_public(&constant.vis),
            }),
            syn::ImplItem::Fn(function) => methods.push(MethodDoc {
                signature: impl_fn_signature(function),
                doc: docs(&function.attrs, false),
                public: trait_impl || is_public(&function.vis),
            }),
            _ => {}
        }
    }
    ImplDoc {
        target: type_name(&item.self_ty),
        trait_name: item.trait_.as_ref().and_then(|(_, path, _)| {
            path.segments
                .last()
                .map(|segment| segment.ident.to_string())
        }),
        header: impl_header(item),
        doc: docs(&item.attrs, false),
        source: source.to_string(),
        consts,
        methods,
    }
}

fn impl_const_signature(constant: &syn::ImplItemConst) -> String {
    let mut attrs = constant.attrs.clone();
    strip_docs(&mut attrs);
    let item = syn::ItemConst {
        attrs,
        vis: constant.vis.clone(),
        const_token: constant.const_token,
        ident: constant.ident.clone(),
        generics: constant.generics.clone(),
        colon_token: constant.colon_token,
        ty: Box::new(constant.ty.clone()),
        eq_token: constant.eq_token,
        expr: Box::new(constant.expr.clone()),
        semi_token: constant.semi_token,
    };
    unparse(syn::Item::Const(item))
}

fn impl_fn_signature(function: &syn::ImplItemFn) -> String {
    let mut attrs = function.attrs.clone();
    strip_docs(&mut attrs);
    let block: syn::Block = syn::parse_quote!({});
    let item = syn::ItemFn {
        attrs,
        vis: function.vis.clone(),
        sig: function.sig.clone(),
        block: Box::new(block),
    };
    cut_empty_body(unparse(syn::Item::Fn(item)))
}

fn impl_header(item: &syn::ItemImpl) -> String {
    let mut item = item.clone();
    strip_docs(&mut item.attrs);
    item.items.clear();
    let header = cut_empty_body(unparse(syn::Item::Impl(item)));
    header
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_end_matches(',')
        .trim()
        .to_string()
}

fn type_name(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(path) if path.qself.is_none() => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        _ => None,
    }
}

fn trait_header(item: &syn::ItemTrait) -> String {
    let mut item = item.clone();
    strip_docs(&mut item.attrs);
    item.items.clear();
    cut_empty_body(unparse(syn::Item::Trait(item)))
}

fn signature(item: &syn::Item) -> String {
    let mut item = item.clone();
    let cut_body = matches!(item, syn::Item::Fn(_));
    match &mut item {
        syn::Item::Struct(item) => strip_docs(&mut item.attrs),
        syn::Item::Union(item) => strip_docs(&mut item.attrs),
        syn::Item::Enum(item) => strip_docs(&mut item.attrs),
        syn::Item::Type(item) => strip_docs(&mut item.attrs),
        syn::Item::Fn(item) => {
            strip_docs(&mut item.attrs);
            *item.block = syn::parse_quote!({});
        }
        syn::Item::Const(item) => strip_docs(&mut item.attrs),
        syn::Item::Static(item) => strip_docs(&mut item.attrs),
        _ => strip_docs(attrs_mut(&mut item)),
    }

    let text = unparse(item);
    if cut_body { cut_empty_body(text) } else { text }
}

fn attrs_mut(item: &mut syn::Item) -> &mut Vec<Attribute> {
    match item {
        syn::Item::Struct(item) => &mut item.attrs,
        syn::Item::Enum(item) => &mut item.attrs,
        syn::Item::Union(item) => &mut item.attrs,
        syn::Item::Trait(item) => &mut item.attrs,
        syn::Item::Type(item) => &mut item.attrs,
        syn::Item::Fn(item) => &mut item.attrs,
        syn::Item::Const(item) => &mut item.attrs,
        syn::Item::Static(item) => &mut item.attrs,
        syn::Item::Macro(item) => &mut item.attrs,
        syn::Item::Impl(item) => &mut item.attrs,
        _ => unreachable!(),
    }
}

fn strip_docs(attrs: &mut Vec<Attribute>) {
    attrs.retain(|attr| !attr.path().is_ident("doc"));
}

fn unparse(item: syn::Item) -> String {
    let file = syn::File {
        shebang: None,
        attrs: Vec::new(),
        items: vec![item],
    };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        prettyplease::unparse(&file)
    })) {
        Ok(text) => text.trim().to_string(),
        Err(_) => file.items[0].to_token_stream().to_string(),
    }
}

/// 去掉尾部空块，把 `fn f() {}` 收成 `fn f()`
fn cut_empty_body(mut text: String) -> String {
    if let Some(index) = text.rfind('{') {
        let tail = &text[index..];
        if tail
            .chars()
            .all(|ch| ch == '{' || ch == '}' || ch.is_whitespace())
        {
            text.truncate(index);
            let trimmed = text.trim_end().len();
            text.truncate(trimmed);
        }
    }
    text
}

/// 提取花括号内的内容并去掉公共缩进
fn inner_block(text: &str) -> String {
    let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) else {
        return text.trim().to_string();
    };
    let inner = &text[start + 1..end];
    let mut lines: Vec<&str> = inner.lines().collect();
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let indent = lines
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start().len())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|line| line.get(indent..).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_text_strips_one_space_per_line() {
        let item: syn::Item = syn::parse_quote! {
            #[doc = " one"]
            #[doc = ""]
            #[doc = "  two"]
            pub fn f() {}
        };
        assert_eq!(docs(attrs_of(&item), false), "one\n\n two");
    }

    #[test]
    fn function_signature_drops_body() {
        let item: syn::Item = syn::parse_quote! {
            pub fn add(a: u32, b: u32) -> u32 { a + b }
        };
        assert_eq!(signature(&item), "pub fn add(a: u32, b: u32) -> u32");
    }

    #[test]
    fn field_docs_stay_in_signature() {
        let item: syn::Item = syn::parse_quote! {
            pub struct S {
                /// 说明
                pub a: u8,
            }
        };
        let text = signature(&item);
        assert!(text.contains("/// 说明"));
        assert!(text.contains("pub a: u8"));
    }

    #[test]
    fn private_fields_collapse_in_surface_signature() {
        let named: syn::ItemStruct = syn::parse_quote! {
            pub struct Handle {
                pub info: u8,
                shared: bool,
            }
        };
        assert_eq!(
            struct_surface_signature(&named).as_deref(),
            Some("pub struct Handle {\n    pub info: u8,\n    /* private fields */\n}")
        );

        let tuple: syn::ItemStruct = syn::parse_quote! {
            #[derive(Debug)]
            pub struct AssetId(u8);
        };
        assert_eq!(
            struct_surface_signature(&tuple).as_deref(),
            Some("#[derive(Debug)]\npub struct AssetId(/* private fields */);")
        );

        let mixed: syn::ItemStruct = syn::parse_quote! {
            pub struct Pair(pub u8, u16);
        };
        assert_eq!(
            struct_surface_signature(&mixed).as_deref(),
            Some("pub struct Pair(pub u8, /* private fields */);")
        );

        let open: syn::ItemStruct = syn::parse_quote! {
            pub struct Open {
                pub value: u8,
            }
        };
        assert!(struct_surface_signature(&open).is_none());
    }

    #[test]
    fn trait_items_render_as_signatures() {
        let item: syn::ItemTrait = syn::parse_quote! {
            pub trait T {
                /// 取值
                fn f(&self) -> u8;
                const N: usize;
            }
        };
        let methods: Vec<MethodDoc> = item.items.iter().map(trait_item).collect();
        assert_eq!(methods[0].signature, "fn f(&self) -> u8;");
        assert_eq!(methods[0].doc, "取值");
        assert_eq!(methods[1].signature, "const N: usize;");
    }

    #[test]
    fn impl_constants_are_collected() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl Foo {
                /// 零
                pub const ZERO: Self = Self(0);
                const PRIVATE: u8 = 1;
            }
        };
        let doc = impl_doc(&item, "src/x.rs");
        assert_eq!(doc.consts.len(), 2);
        assert_eq!(doc.consts[0].signature, "pub const ZERO: Self = Self(0);");
        assert_eq!(doc.consts[0].doc, "零");
        assert!(doc.consts[0].public);
        assert!(!doc.consts[1].public);
    }

    #[test]
    fn impl_header_keeps_generics_and_where() {
        let item: syn::ItemImpl = syn::parse_quote! {
            impl<T: Clone> From<Vec<T>> for Foo<T> where T: Send {
                fn from(value: Vec<T>) -> Self { todo!() }
            }
        };
        let doc = impl_doc(&item, "src/x.rs");
        assert_eq!(doc.target.as_deref(), Some("Foo"));
        assert_eq!(doc.trait_name.as_deref(), Some("From"));
        assert_eq!(
            doc.header,
            "impl<T: Clone> From<Vec<T>> for Foo<T> where T: Send"
        );
        assert_eq!(doc.methods[0].signature, "fn from(value: Vec<T>) -> Self");
    }
}
