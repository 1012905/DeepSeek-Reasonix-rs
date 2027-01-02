//! Follows one value (`on` in register, or the API in a hook) through a function
//! body, ported from `internal/ext/modpreview/rootscan.go`.
//!
//! Roots are resolved bindings, not spellings: an alias is followed and a
//! shadowing parameter is not. Every use of a root has to be accounted for, and a
//! use the scan cannot place is an escape the listing reports rather than a
//! silence the reader fills in.

use std::collections::HashSet;

use super::analyze::Analysis;
use super::ast::{Arena, Kind, NodeId, Scan};
use super::types::{Call, findings};

/// One step of a member chain: a name, or a subscript whose value is not known.
pub(crate) struct Segment {
    pub(crate) name: String,
    pub(crate) dynamic: bool,
}

pub(crate) struct RootScan<'a> {
    a: &'a mut Analysis,
    /// The bindings to follow, by identity. An alias declaration adds to this set
    /// while the walk is running, so a later use of the new name is understood.
    roots: HashSet<u32>,
    /// Set when the root is `on`: each call of it is an event registration.
    on_call: bool,
    /// Set when the root is the API: member chains are listed, and an unplaced use
    /// is an escape.
    api_root: bool,
    total: usize,
    handled: usize,
    /// Chain nodes already read from their outermost node, so a chain of three
    /// counts as one use and not as three.
    consumed: HashSet<NodeId>,
}

impl<'a> RootScan<'a> {
    pub(crate) fn on(a: &'a mut Analysis, root: u32) -> Self {
        RootScan {
            a,
            roots: [root].into_iter().collect(),
            on_call: true,
            api_root: false,
            total: 0,
            handled: 0,
            consumed: HashSet::new(),
        }
    }

    pub(crate) fn api(a: &'a mut Analysis, root: u32) -> Self {
        RootScan {
            a,
            roots: [root].into_iter().collect(),
            on_call: false,
            api_root: true,
            total: 0,
            handled: 0,
            consumed: HashSet::new(),
        }
    }

    pub(crate) fn escapes(&self) -> bool {
        self.total > self.handled
    }

    /// Follows `const alias = <root>` and flags destructuring of the root.
    fn declaration(&mut self, arena: &Arena, decl: NodeId) {
        let Kind::VarDecl { items } = &arena.nodes[decl].kind else {
            return;
        };
        for item in items {
            let (Some(init), Some(binding)) = (item.init, item.binding) else {
                continue;
            };
            let Some(src) = super::analyze::binding_sym(arena, init) else {
                continue;
            };
            if !self.roots.contains(&src) {
                continue;
            }
            match &arena.nodes[binding].kind {
                Kind::Ident {
                    sym: Some(target), ..
                } => {
                    let target = *target;
                    self.roots.insert(target);
                    // The right-hand side and the new name: two uses, both placed.
                    self.handled += 2;
                }
                Kind::ObjectBinding { .. } => {
                    self.handled += 1;
                    if self.api_root {
                        self.a.finding(findings::DESTRUCTURED_API);
                        self.a.destructured(arena, binding);
                    } else {
                        self.a.finding(findings::ON_ESCAPES);
                    }
                }
                _ => {}
            }
        }
    }

    /// Reads a chain such as `$.process.run` or `$['fs'].read` from its outermost
    /// node, once.
    fn member(&mut self, arena: &Arena, top: NodeId) {
        if !self.api_root || self.consumed.contains(&top) {
            return;
        }
        let (root, segs, nodes) = chain_of(arena, top);
        let Some(root) = root else {
            return;
        };
        if !self.roots.contains(&root) {
            return;
        }
        self.consumed.extend(nodes);
        self.handled += 1;
        let mut call = Call::default();
        for (i, seg) in segs.iter().enumerate() {
            if seg.dynamic {
                self.a.finding(findings::COMPUTED_MEMBER);
                call.dynamic = true;
                break;
            }
            match i {
                0 => call.namespace.clone_from(&seg.name),
                1 => call.method.clone_from(&seg.name),
                _ => {}
            }
        }
        if !call.namespace.is_empty() || call.dynamic {
            self.a.add_call(call);
        }
    }
}

impl Scan for RootScan<'_> {
    fn enter(&mut self, arena: &Arena, id: NodeId) {
        match &arena.nodes[id].kind {
            Kind::Ident { sym: Some(sym), .. } => {
                if self.roots.contains(sym) {
                    self.total += 1;
                }
            }
            Kind::VarDecl { .. } => self.declaration(arena, id),
            Kind::Call { callee, .. } => {
                let callee = *callee;
                if !self.on_call {
                    return;
                }
                let Some(sym) = super::analyze::binding_sym(arena, callee) else {
                    return;
                };
                if !self.roots.contains(&sym) {
                    return;
                }
                self.handled += 1;
                self.a.on_call(arena, id);
            }
            Kind::Member { .. } => self.member(arena, id),
            _ => {}
        }
    }
}

/// Unwraps a member chain down to the binding it starts at, returning the chain's
/// segments outermost-first and every node it read through.
fn chain_of(arena: &Arena, start: NodeId) -> (Option<u32>, Vec<Segment>, Vec<NodeId>) {
    let mut segs = Vec::new();
    let mut nodes = Vec::new();
    let mut here = start;
    loop {
        match &arena.nodes[here].kind {
            Kind::Member {
                name,
                object,
                property,
            } => {
                nodes.push(here);
                let seg = match property {
                    None => Segment {
                        name: name.clone().unwrap_or_default(),
                        dynamic: false,
                    },
                    Some(sub) => match super::analyze::string_value(arena, *sub) {
                        Some(name) => Segment {
                            name,
                            dynamic: false,
                        },
                        None => Segment {
                            name: String::new(),
                            dynamic: true,
                        },
                    },
                };
                segs.push(seg);
                here = *object;
            }
            Kind::Paren { inner } => here = *inner,
            Kind::Ident { sym, .. } => {
                segs.reverse();
                return (*sym, segs, nodes);
            }
            _ => return (None, Vec::new(), Vec::new()),
        }
    }
}
