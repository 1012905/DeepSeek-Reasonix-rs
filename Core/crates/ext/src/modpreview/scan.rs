//! Finds the constructs that pull in code the preview cannot see, or build code
//! at run time, wherever they sit in the module. Port of
//! `internal/ext/modpreview/scan.go`.

use super::analyze::{Analysis, string_value};
use super::ast::{Arena, Kind, NodeId, Scan};
use super::types::findings;

const STATIC: &str = "static";
const REQUIRE: &str = "require";
const DYNAMIC: &str = "dynamic";
/// The call form of a dynamic import, whose callee is spelled unlike its kind.
const IMPORT_CALL: &str = "import";

pub(crate) struct ModuleScan<'a> {
    pub(crate) a: &'a mut Analysis,
}

impl Scan for ModuleScan<'_> {
    fn enter(&mut self, arena: &Arena, id: NodeId) {
        match &arena.nodes[id].kind {
            Kind::Import { spec } => {
                let spec = spec_of(spec.as_ref());
                self.a.push_import(spec, STATIC);
            }
            Kind::Export { spec, .. } => {
                if let Some(spec) = spec.as_ref() {
                    let spec = spec_of(Some(spec));
                    self.a.push_import(spec, STATIC);
                }
            }
            Kind::Call { callee, args } => self.call(arena, *callee, args),
            Kind::New { callee, .. } if is_named(arena, *callee, "Function") => {
                self.a.finding(findings::FUNCTION_CTOR);
            }
            _ => {}
        }
    }
}

impl ModuleScan<'_> {
    fn call(&mut self, arena: &Arena, callee: NodeId, args: &[NodeId]) {
        if is_named(arena, callee, "eval") {
            self.a.finding(findings::EVAL);
        } else if is_named(arena, callee, "Function") {
            self.a.finding(findings::FUNCTION_CTOR);
        } else if is_named(arena, callee, REQUIRE) {
            let spec = first_string(arena, args);
            self.a.push_import(spec, REQUIRE);
        } else if is_named(arena, callee, IMPORT_CALL) {
            let spec = first_string(arena, args);
            self.a.push_import(spec, DYNAMIC);
        }
    }
}

/// Reports a name used directly or as a property of anything (`globalThis.eval`,
/// `window.Function`), which is the same escape whatever spelled it.
fn is_named(arena: &Arena, id: NodeId, name: &str) -> bool {
    match &arena.nodes[id].kind {
        Kind::Ident { name: got, .. } => got == name,
        // A computed member's expression is the property, so `x[eval]()` reads as
        // a use of `eval` exactly as Go's DotExpr case reads its `Y`.
        Kind::Member {
            name: key,
            property,
            ..
        } => match property {
            Some(sub) => is_named(arena, *sub, name),
            None => key.as_deref() == Some(name),
        },
        Kind::Paren { inner } => is_named(arena, *inner, name),
        _ => false,
    }
}

fn first_string(arena: &Arena, args: &[NodeId]) -> String {
    args.first()
        .and_then(|a| string_value(arena, *a))
        .unwrap_or_else(|| "(computed)".to_owned())
}

/// A re-export or import clause whose specifier the reader could not place is
/// still code from elsewhere, named as unread rather than dropped.
fn spec_of(spec: Option<&String>) -> String {
    match spec {
        Some(spec) => spec.clone(),
        None => "(computed)".to_owned(),
    }
}
