//! Reads a hooks module and lists what it registers and calls, ported from
//! `internal/ext/modpreview/analyze.go`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::ast::{Arena, Kind, NodeId, walk};
use super::lex::Fail;
use super::parse;
use super::rootscan::RootScan;
use super::scan::ModuleScan;
use super::types::{Call, Event, Finding, Import, Preview, findings, reasons};

/// Bounds what the preview will parse. A larger module is reported as not
/// previewed, never as clean.
pub const MAX_SOURCE_BYTES: usize = 1 << 20;

/// Go holds a wall-clock parse budget with a thread it abandons; the reader here
/// carries the same budget as a token-counted deadline, so it is one clock and a
/// test can set it.
pub const PARSE_BUDGET: Duration = Duration::from_secs(3);

/// Marks a hook that is not a function the preview can follow (a call result, a
/// property): what it does is unlisted.
pub const FINDING_HOOK_UNRESOLVED: &str = "hook_unresolved";

/// Reads one module of one plugin. `served` names the events this host raises; any
/// other literal event is reported in [`Preview::unserved`]. The module is parsed,
/// never run, and the result is an aid: it carries `listed: false` plus a reason
/// for a module it could not read.
pub fn analyze(
    plugin: &str,
    module: &str,
    src: &[u8],
    served: Option<&BTreeSet<String>>,
) -> Preview {
    analyze_with(plugin, module, src, served, PARSE_BUDGET)
}

pub fn analyze_with(
    plugin: &str,
    module: &str,
    src: &[u8],
    served: Option<&BTreeSet<String>>,
    budget: Duration,
) -> Preview {
    let sum = Sha256::digest(src);
    let mut a = Analysis {
        out: Preview {
            plugin: plugin.to_owned(),
            module: module.to_owned(),
            sha256: hex_encode(sum),
            ..Preview::default()
        },
        decls: HashMap::new(),
        hooks: HashSet::new(),
    };
    match extension(module).as_str() {
        ".js" | ".mjs" | ".cjs" => {}
        ".ts" | ".mts" | ".cts" => return refuse(a.out, reasons::TYPESCRIPT),
        _ => return refuse(a.out, reasons::UNSUPPORTED_MODULE),
    }
    if src.len() > MAX_SOURCE_BYTES {
        return refuse(a.out, reasons::TOO_LARGE);
    }
    let tree = match parse::read(src, budget) {
        Ok(tree) => tree,
        Err(Fail::Deadline) => return refuse(a.out, reasons::TIMEOUT),
        Err(_) => return refuse(a.out, reasons::UNPARSEABLE),
    };
    a.run(&tree.arena, &tree.top);
    a.out.listed = true;
    a.finish(served);
    a.out
}

fn refuse(mut out: Preview, reason: &str) -> Preview {
    out.reason = reason.to_owned();
    out.listed = false;
    out
}

/// The suffix of the module's base name, lowercased, dot included.
fn extension(module: &str) -> String {
    let base = module.rsplit('/').next().unwrap_or(module);
    match base.rfind('.') {
        Some(i) => base[i..].to_lowercase(),
        None => String::new(),
    }
}

fn hex_encode(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// The read of one module: the listing so far, the top-level functions a name can
/// resolve to, and the hooks already followed.
pub(crate) struct Analysis {
    pub(crate) out: Preview,
    decls: HashMap<String, NodeId>,
    hooks: HashSet<NodeId>,
}

impl Analysis {
    fn run(&mut self, arena: &Arena, top: &[NodeId]) {
        for stmt in top {
            self.collect_decl(arena, *stmt);
        }
        let mut scan = ModuleScan { a: self };
        for stmt in top {
            walk(arena, *stmt, &mut scan);
        }
        let Some(register) = self.find_register(arena, top) else {
            self.finding(findings::NO_REGISTER);
            return;
        };
        self.analyze_register(arena, register);
    }

    /// Records top-level functions and function-valued variables by name,
    /// including those inside an export, so `export { r as register }` and a named
    /// handler passed to `on()` can be resolved.
    fn collect_decl(&mut self, arena: &Arena, stmt: NodeId) {
        let here = match &arena.nodes[stmt].kind {
            Kind::Export { decl, .. } => match decl {
                Some(d) => *d,
                None => return,
            },
            _ => stmt,
        };
        match &arena.nodes[here].kind {
            Kind::Function {
                name: Some(name), ..
            } => {
                self.decls.insert(name.clone(), here);
            }
            Kind::VarDecl { items } => {
                for item in items {
                    if let (Some(binding), Some(init)) = (item.binding, item.init)
                        && let Some(name) = ident_name(arena, binding)
                    {
                        self.decls.insert(name, init);
                    }
                }
            }
            _ => {}
        }
    }

    fn find_register(&self, arena: &Arena, top: &[NodeId]) -> Option<NodeId> {
        for stmt in top {
            let Kind::Export {
                default_item,
                list,
                decl,
                ..
            } = &arena.nodes[*stmt].kind
            else {
                continue;
            };
            if let Some(d) = decl {
                match &arena.nodes[*d].kind {
                    Kind::Function { name, .. } => {
                        let named = name.as_deref() == Some("register");
                        if *default_item || named {
                            return Some(*d);
                        }
                    }
                    Kind::VarDecl { items } => {
                        for item in items {
                            let (Some(binding), Some(init)) = (item.binding, item.init) else {
                                continue;
                            };
                            if ident_name(arena, binding).as_deref() == Some("register")
                                && is_func(arena, init)
                            {
                                return Some(init);
                            }
                        }
                    }
                    _ => {}
                }
            }
            for (exported, local) in list {
                if exported != "register" && local != "register" {
                    continue;
                }
                for name in [exported, local] {
                    if name.is_empty() {
                        continue;
                    }
                    if let Some(id) = self.decls.get(name.as_str()).copied()
                        && is_func(arena, id)
                    {
                        return Some(id);
                    }
                }
            }
        }
        None
    }

    /// Follows `on` through the body of register: each call of it is an event
    /// registration, and any other use of it is a way the listing is lost.
    fn analyze_register(&mut self, arena: &Arena, register: NodeId) {
        let Some((params, body)) = signature(arena, register) else {
            return;
        };
        let Some(first) = params.first() else {
            return;
        };
        let Some(root) = binding_sym(arena, *first) else {
            self.finding(findings::ON_ESCAPES);
            return;
        };
        let escaped = {
            let mut scan = RootScan::on(self, root);
            walk(arena, body, &mut scan);
            scan.escapes()
        };
        if escaped {
            self.finding(findings::ON_ESCAPES);
        }
    }

    pub(crate) fn on_call(&mut self, arena: &Arena, call: NodeId) {
        let Kind::Call { args, .. } = &arena.nodes[call].kind else {
            return;
        };
        let Some(first) = args.first() else {
            return;
        };
        let event = match string_value(arena, *first) {
            Some(name) => Event {
                name,
                dynamic: false,
            },
            None => Event {
                name: String::new(),
                dynamic: true,
            },
        };
        self.out.events.push(event);
        if args.len() < 2 {
            return;
        }
        let last = args[args.len() - 1];
        match &arena.nodes[last].kind {
            Kind::Function { .. } => self.analyze_hook(arena, last),
            Kind::Ident { name, .. } => {
                let name = name.clone();
                match self.decls.get(&name).copied() {
                    Some(id) if is_func(arena, id) => self.analyze_hook(arena, id),
                    _ => self.finding(FINDING_HOOK_UNRESOLVED),
                }
            }
            _ => self.finding(FINDING_HOOK_UNRESOLVED),
        }
    }

    /// Lists the mods API calls of one hook, following its first parameter.
    pub(crate) fn analyze_hook(&mut self, arena: &Arena, func: NodeId) {
        if !self.hooks.insert(func) {
            return;
        }
        let Some((params, body)) = signature(arena, func) else {
            return;
        };
        let Some(first) = params.first() else {
            return;
        };
        match &arena.nodes[*first].kind {
            Kind::Ident { sym: Some(sym), .. } => {
                let sym = *sym;
                let escaped = {
                    let mut scan = RootScan::api(self, sym);
                    walk(arena, body, &mut scan);
                    scan.escapes()
                };
                if escaped {
                    self.finding(findings::API_ESCAPES);
                }
            }
            Kind::ObjectBinding { .. } => {
                let binding = *first;
                self.finding(findings::DESTRUCTURED_API);
                self.destructured(arena, binding);
            }
            _ => self.finding(findings::API_ESCAPES),
        }
    }

    /// The API members a hook took by name, which are the calls it can make without
    /// the API itself ever appearing.
    pub(crate) fn destructured(&mut self, arena: &Arena, binding: NodeId) {
        let Kind::ObjectBinding { names } = &arena.nodes[binding].kind else {
            return;
        };
        for name in names.iter().flatten() {
            if !name.is_empty() {
                self.add_call(Call {
                    namespace: name.clone(),
                    ..Call::default()
                });
            }
        }
    }

    pub(crate) fn add_call(&mut self, call: Call) {
        if !self.out.api.contains(&call) {
            self.out.api.push(call);
        }
    }

    pub(crate) fn finding(&mut self, kind: &str) {
        if !self.out.findings.iter().any(|f| f.kind == kind) {
            self.out.findings.push(Finding {
                kind: kind.to_owned(),
            });
        }
    }

    pub(crate) fn push_import(&mut self, spec: String, kind: &str) {
        self.out.imports.push(Import {
            spec,
            kind: kind.to_owned(),
        });
    }

    fn finish(&mut self, served: Option<&BTreeSet<String>>) {
        self.out
            .events
            .sort_by(|x, y| x.dynamic.cmp(&y.dynamic).then_with(|| x.name.cmp(&y.name)));
        self.out.events.dedup_by(|a, b| a == b && !a.dynamic);
        self.out
            .api
            .sort_by_key(|c| format!("{}.{}", c.namespace, c.method));
        self.out.imports.sort_by_key(|i| i.kind.clone() + &i.spec);
        self.out.imports.dedup();
        self.out.findings.sort_by(|x, y| x.kind.cmp(&y.kind));
        let session = session_use(&self.out.api);
        self.out.session = session;
        let Some(served) = served else {
            return;
        };
        let mut missing: Vec<String> = Vec::new();
        for event in &self.out.events {
            if !event.dynamic && !served.contains(&event.name) && !missing.contains(&event.name) {
                missing.push(event.name.clone());
            }
        }
        self.out.unserved = missing;
    }
}

/// The session members among the module's literal calls.
fn session_use(api: &[Call]) -> Vec<String> {
    let mut out: Vec<String> = api
        .iter()
        .filter(|c| {
            (c.namespace == "session" && (c.method == "messages" || c.method == "usage"))
                || (c.namespace == "prompt" && c.method == "submit")
        })
        .map(|c| {
            if c.namespace == "prompt" {
                "submit".to_owned()
            } else {
                c.method.clone()
            }
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// A node used as a function value: a declaration or an arrow, never a call.
fn is_func(arena: &Arena, id: NodeId) -> bool {
    matches!(arena.nodes[id].kind, Kind::Function { .. })
}

/// The parameters and body of a function node, in the order the analysis reads
/// them. A concise arrow has its expression as the body.
fn signature(arena: &Arena, id: NodeId) -> Option<(Vec<NodeId>, NodeId)> {
    let Kind::Function { params, body, .. } = &arena.nodes[id].kind else {
        return None;
    };
    Some((params.clone(), *body))
}

/// The binding an identifier occurrence resolves to, which is the only identity a
/// root can have.
pub(crate) fn binding_sym(arena: &Arena, id: NodeId) -> Option<u32> {
    match &arena.nodes[id].kind {
        Kind::Ident { sym, .. } => *sym,
        _ => None,
    }
}

fn ident_name(arena: &Arena, id: NodeId) -> Option<String> {
    match &arena.nodes[id].kind {
        Kind::Ident { name, .. } => Some(name.clone()),
        _ => None,
    }
}

/// Reads a literal string: a quoted string, or a template with neither a
/// substitution nor a tag. Anything else is built at run time.
pub(crate) fn string_value(arena: &Arena, id: NodeId) -> Option<String> {
    match &arena.nodes[id].kind {
        Kind::Str { value } => Some(value.clone()),
        Kind::Template { cooked } => cooked.clone(),
        Kind::Paren { inner } => string_value(arena, *inner),
        _ => None,
    }
}
