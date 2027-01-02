//! The syntax tree `modpreview` reads, and the walk both its scans share.
//!
//! Node kinds exist only for what an analysis inspects: everything else is
//! [`Kind::Plain`], which the walk still descends through, so a construct the
//! preview does not model is never mistaken for an absent one. Child order is
//! source order, which is what keeps a member chain's outer node ahead of the
//! inner ones the outer one has already accounted for.

pub(crate) type NodeId = usize;

/// One parameter of a function: its binding, plus a default value when it has one.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Param {
    pub(crate) target: NodeId,
    pub(crate) default: Option<NodeId>,
}

/// One `let`/`const`/`var` declarator.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VarItem {
    pub(crate) binding: Option<NodeId>,
    pub(crate) init: Option<NodeId>,
}

#[derive(Debug)]
pub(crate) enum Kind {
    /// A construct whose parts are only its children.
    Plain,
    Import {
        /// The module specifier literal; `None` when the parser could not place one.
        spec: Option<String>,
    },
    Export {
        /// The re-export source, which is code the preview cannot see.
        spec: Option<String>,
        default_item: bool,
        /// `(exported name, local name)`, in source order.
        list: Vec<(String, String)>,
        decl: Option<NodeId>,
    },
    VarDecl {
        items: Vec<VarItem>,
    },
    Function {
        arrow: bool,
        /// The declared name of a function declaration, which is how an exported
        /// handler is found by name.
        name: Option<String>,
        params: Vec<Param>,
        /// The `...rest` parameter, which is a binding like any other.
        rest: Option<NodeId>,
        /// The body node; for a concise arrow it is the expression itself.
        body: NodeId,
    },
    Class,
    Ident {
        name: String,
        /// The declared binding this occurrence resolves to, or `None` for a name
        /// the module never binds. Root tracking follows this, never the spelling.
        sym: Option<u32>,
    },
    Str {
        value: String,
    },
    Template {
        /// The text of a template with no tag and no substitution; `None` means
        /// the value is built at run time and cannot be listed.
        cooked: Option<String>,
    },
    Member {
        /// The property name of a `.`-member; `None` when it is computed.
        name: Option<String>,
        object: NodeId,
        property: Option<NodeId>,
    },
    Call {
        callee: NodeId,
        args: Vec<NodeId>,
    },
    New {
        callee: NodeId,
        args: Vec<NodeId>,
    },
    ObjectBinding {
        /// One entry per binding property: the literal key, or `None` when the key
        /// is computed.
        names: Vec<Option<String>>,
    },
    ArrayBinding,
    RestBinding,
    BindingDefault {
        target: NodeId,
        default: NodeId,
    },
    Paren {
        inner: NodeId,
    },
}

#[derive(Debug)]
pub(crate) struct Node {
    pub(crate) kind: Kind,
    pub(crate) children: Vec<NodeId>,
}

#[derive(Debug, Default)]
pub(crate) struct Arena {
    pub(crate) nodes: Vec<Node>,
}

impl Arena {
    pub(crate) fn add(&mut self, kind: Kind, children: Vec<NodeId>) -> NodeId {
        self.nodes.push(Node { kind, children });
        self.nodes.len() - 1
    }
}

/// Pre-order traversal: a node is entered before anything under it.
pub(crate) trait Scan {
    fn enter(&mut self, arena: &Arena, id: NodeId);
}

pub(crate) fn walk<S: Scan>(arena: &Arena, root: NodeId, scan: &mut S) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        scan.enter(arena, id);
        for child in arena.nodes[id].children.iter().rev() {
            stack.push(*child);
        }
    }
}
