//! Recursive-descent reader for the JavaScript of a hooks module.
//!
//! Three things here carry the analysis rather than the syntax: an identifier
//! occurrence records the binding it resolves to, because a root is followed by
//! identity and not by spelling; a binding position is a node of its own, because
//! an alias declaration is one use of a root and its new name is another; and a
//! form the reader cannot place is a failure the caller reports, never a silent
//! absence.

use std::time::{Duration, Instant};

use super::ast::{Arena, Kind, NodeId, VarItem};
use super::lex::{Fail, Lexer, Mark, Tok, Token};

/// Expression nesting the reader will follow. Past it the descent costs more
/// stack than a caller is given, so a hostile module is refused rather than
/// aborting the process.
const MAX_NESTING: usize = 256;

/// Tokens between deadline checks: rare enough to cost nothing, frequent enough
/// to bound a pathological module.
const BUDGET_TOKENS: u32 = 512;

pub(crate) struct Tree {
    pub(crate) arena: Arena,
    /// The module's top-level statements, in source order.
    pub(crate) top: Vec<NodeId>,
}

/// Reads a module, refusing anything the reader cannot place.
pub(crate) fn read(src: &[u8], limit: Duration) -> Result<Tree, Fail> {
    let mut reader = Reader::new(src, limit);
    reader.run()?;
    Ok(Tree {
        arena: reader.arena,
        top: reader.top,
    })
}

pub(crate) struct Frame {
    pub(crate) names: Vec<(String, u32)>,
    /// A `var` inside this frame belongs to it, which is what makes a `for` head
    /// and a nested block share one binding.
    pub(crate) is_function: bool,
}

pub(crate) struct Reader<'a> {
    pub(crate) lex: Lexer<'a>,
    pub(crate) arena: Arena,
    pub(crate) top: Vec<NodeId>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) next_sym: u32,
    pub(crate) depth: usize,
    pub(crate) started: Instant,
    pub(crate) limit: Duration,
    pub(crate) ticks: u32,
}

impl<'a> Reader<'a> {
    fn new(src: &'a [u8], limit: Duration) -> Self {
        Reader {
            lex: Lexer::new(src),
            arena: Arena::default(),
            top: Vec::new(),
            frames: Vec::new(),
            next_sym: 0,
            depth: 0,
            started: Instant::now(),
            limit,
            ticks: 0,
        }
    }

    // ---- arena and token plumbing ------------------------------------------

    pub(crate) fn node(&mut self, kind: Kind, children: Vec<NodeId>) -> NodeId {
        self.arena.add(kind, children)
    }

    pub(crate) fn budget(&mut self) -> Result<(), Fail> {
        self.ticks += 1;
        if !self.ticks.is_multiple_of(BUDGET_TOKENS) {
            return Ok(());
        }
        if self.started.elapsed() > self.limit {
            return Err(Fail::Deadline);
        }
        Ok(())
    }

    /// Runs a step at a bounded nesting depth.
    pub(crate) fn nest<T>(
        &mut self,
        step: impl FnOnce(&mut Self) -> Result<T, Fail>,
    ) -> Result<T, Fail> {
        if self.depth >= MAX_NESTING {
            return Err(Fail::TooDeep);
        }
        self.depth += 1;
        let out = step(self);
        self.depth -= 1;
        out
    }

    pub(crate) fn peek(&mut self) -> Result<Token, Fail> {
        self.budget()?;
        self.lex.peek()
    }

    pub(crate) fn take(&mut self) -> Result<Token, Fail> {
        self.budget()?;
        self.lex.take()
    }

    pub(crate) fn eof(&mut self) -> Result<bool, Fail> {
        self.budget()?;
        self.lex.at_eof()
    }

    pub(crate) fn at(&mut self, p: &str) -> Result<bool, Fail> {
        self.budget()?;
        self.lex.at_punct(p)
    }

    pub(crate) fn eat(&mut self, p: &str) -> Result<bool, Fail> {
        self.budget()?;
        self.lex.eat_punct(p)
    }

    pub(crate) fn expect(&mut self, p: &str) -> Result<(), Fail> {
        self.budget()?;
        self.lex.expect_punct(p)
    }

    pub(crate) fn kw(&mut self, name: &str) -> Result<bool, Fail> {
        self.budget()?;
        self.lex.at_kw(name)
    }

    pub(crate) fn eat_kw(&mut self, name: &str) -> Result<bool, Fail> {
        self.budget()?;
        self.lex.eat_kw(name)
    }

    pub(crate) fn expect_kw(&mut self, name: &str) -> Result<(), Fail> {
        self.budget()?;
        self.lex.expect_kw(name)
    }

    pub(crate) fn ident(&mut self) -> Result<String, Fail> {
        self.budget()?;
        self.lex.read_ident()
    }

    pub(crate) fn peek_ident(&mut self) -> Result<Option<String>, Fail> {
        self.budget()?;
        self.lex.peek_ident()
    }

    pub(crate) fn semi(&mut self) -> Result<(), Fail> {
        self.budget()?;
        self.lex.semi()
    }

    pub(crate) fn line_end(&mut self) -> Result<bool, Fail> {
        self.budget()?;
        self.lex.line_end()
    }

    pub(crate) fn mark(&mut self) -> Mark {
        self.lex.mark()
    }

    /// Gives a speculative read back: the scanner to its saved token, the scopes
    /// to what they held, and the nodes it made to unreferenced garbage.
    pub(crate) fn rewind(&mut self, m: Mark, frames: usize) {
        self.lex.reset(m);
        self.frames.truncate(frames);
    }

    // ---- scopes ------------------------------------------------------------

    pub(crate) fn push_scope(&mut self, is_function: bool) {
        self.frames.push(Frame {
            names: Vec::new(),
            is_function,
        });
    }

    pub(crate) fn pop_scope(&mut self) {
        self.frames.pop();
    }

    pub(crate) fn fresh(&mut self) -> u32 {
        self.next_sym += 1;
        self.next_sym
    }

    /// Binds a name in the innermost scope, which is what makes a shadowing
    /// parameter a different value than the one outside it.
    pub(crate) fn declare(&mut self, name: &str) -> u32 {
        let sym = self.fresh();
        if let Some(frame) = self.frames.last_mut() {
            frame.names.push((name.to_owned(), sym));
        }
        sym
    }

    pub(crate) fn resolve(&self, name: &str) -> Option<u32> {
        self.frames.iter().rev().find_map(|f| {
            f.names
                .iter()
                .rev()
                .find(|(n, _)| n == name)
                .map(|(_, s)| *s)
        })
    }

    pub(crate) fn use_ident(&mut self) -> Result<NodeId, Fail> {
        let name = self.ident()?;
        let sym = self.resolve(&name);
        Ok(self.node(Kind::Ident { name, sym }, Vec::new()))
    }

    pub(crate) fn bind_ident(&mut self) -> Result<NodeId, Fail> {
        let name = self.ident()?;
        let sym = self.declare(&name);
        Ok(self.node(
            Kind::Ident {
                name,
                sym: Some(sym),
            },
            Vec::new(),
        ))
    }

    // ---- module ------------------------------------------------------------

    fn run(&mut self) -> Result<(), Fail> {
        self.push_scope(true);
        while !self.eof()? {
            if self.eat(";")? {
                continue;
            }
            let id = self.statement()?;
            self.top.push(id);
        }
        Ok(())
    }

    // ---- statements --------------------------------------------------------

    fn statement(&mut self) -> Result<NodeId, Fail> {
        self.nest(Self::statement_inner)
    }

    fn statement_inner(&mut self) -> Result<NodeId, Fail> {
        if self.at("{")? {
            return self.block();
        }
        let Some(name) = self.peek_ident()? else {
            return self.expr_stmt();
        };
        match name.as_str() {
            "import" if !self.import_is_use()? => self.import_stmt(),
            "export" => self.export_stmt(),
            "var" | "const" => self.var_stmt(),
            "let" if self.let_is_decl()? => self.var_stmt(),
            "function" => self.function_decl(),
            "class" => self.class_decl(),
            "async" if self.async_is_decl()? => {
                self.take()?;
                self.function_decl()
            }
            "if" => self.if_stmt(),
            "while" => self.while_stmt(),
            "do" => self.do_stmt(),
            "for" => self.for_stmt(),
            "switch" => self.switch_stmt(),
            "try" => self.try_stmt(),
            "throw" => self.throw_stmt(),
            "return" => self.return_stmt(),
            "break" | "continue" => self.branch_stmt(),
            _ => self.expr_or_label(),
        }
    }

    /// `import` heads a statement unless it is being called or member-accessed.
    fn import_is_use(&mut self) -> Result<bool, Fail> {
        let m = self.mark();
        self.take()?;
        let use_form = self.at("(")? || self.at(".")?;
        self.lex.reset(m);
        Ok(use_form)
    }

    /// `let` is also an ordinary name; a declaration needs a binding next to it.
    fn let_is_decl(&mut self) -> Result<bool, Fail> {
        let m = self.mark();
        self.take()?;
        let decl = self.at("[")? || self.at("{")? || self.peek_ident()?.is_some();
        self.lex.reset(m);
        Ok(decl)
    }

    fn async_is_decl(&mut self) -> Result<bool, Fail> {
        let m = self.mark();
        self.take()?;
        let next = self.peek()?;
        let is_decl = next.tok == Tok::Ident("function".to_owned()) && !next.nl;
        self.lex.reset(m);
        Ok(is_decl)
    }

    pub(crate) fn block(&mut self) -> Result<NodeId, Fail> {
        self.expect("{")?;
        self.push_scope(false);
        let mut stmts = Vec::new();
        while !self.eat("}")? {
            if self.eof()? {
                return Err(Fail::Syntax);
            }
            if self.eat(";")? {
                continue;
            }
            stmts.push(self.statement()?);
        }
        self.pop_scope();
        Ok(self.node(Kind::Plain, stmts))
    }

    fn expr_stmt(&mut self) -> Result<NodeId, Fail> {
        let id = self.expression()?;
        self.semi()?;
        Ok(self.node(Kind::Plain, vec![id]))
    }

    fn expr_or_label(&mut self) -> Result<NodeId, Fail> {
        let Tok::Ident(_) = self.peek()?.tok else {
            return self.expr_stmt();
        };
        let m = self.mark();
        let frames = self.frames.len();
        self.take()?;
        if !self.eat(":")? {
            self.rewind(m, frames);
            return self.expr_stmt();
        }
        let body = self.statement()?;
        Ok(self.node(Kind::Plain, vec![body]))
    }

    fn throw_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("throw")?;
        let value = self.expression()?;
        self.semi()?;
        Ok(self.node(Kind::Plain, vec![value]))
    }

    fn return_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("return")?;
        let mut children = Vec::new();
        if !self.line_end()? {
            children.push(self.expression()?);
        }
        self.semi()?;
        Ok(self.node(Kind::Plain, children))
    }

    fn branch_stmt(&mut self) -> Result<NodeId, Fail> {
        self.take()?;
        let mut children = Vec::new();
        let bare = self.line_end()? || self.at(";")? || self.at("}")?;
        if !bare {
            children.push(self.use_ident()?);
        }
        self.semi()?;
        Ok(self.node(Kind::Plain, children))
    }

    fn if_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("if")?;
        self.expect("(")?;
        let cond = self.expression()?;
        self.expect(")")?;
        let body = self.statement()?;
        let mut children = vec![cond, body];
        if self.eat_kw("else")? {
            children.push(self.statement()?);
        }
        Ok(self.node(Kind::Plain, children))
    }

    fn while_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("while")?;
        self.expect("(")?;
        let cond = self.expression()?;
        self.expect(")")?;
        let body = self.statement()?;
        Ok(self.node(Kind::Plain, vec![cond, body]))
    }

    fn do_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("do")?;
        let body = self.statement()?;
        self.expect_kw("while")?;
        self.expect("(")?;
        let cond = self.expression()?;
        self.expect(")")?;
        let _ = self.eat(";");
        Ok(self.node(Kind::Plain, vec![body, cond]))
    }

    fn for_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("for")?;
        let _ = self.eat_kw("await");
        self.expect("(")?;
        self.push_scope(false);
        let mut children = Vec::new();
        let mut iterated = false;
        if !self.at(";")? {
            if matches!(
                self.peek_ident()?.as_deref(),
                Some("var") | Some("let") | Some("const")
            ) {
                let decl = self.var_decl(false)?;
                children.push(decl);
                iterated = self.for_tail(&mut children, true)?;
            } else {
                let init = self.expression_head(false)?;
                children.push(init);
                iterated = self.for_tail(&mut children, false)?;
            }
        }
        if !iterated {
            self.expect(";")?;
            if !self.at(";")? {
                children.push(self.expression()?);
            }
            self.expect(";")?;
            if !self.at(")")? {
                children.push(self.expression()?);
            }
        }
        self.pop_scope();
        self.expect(")")?;
        children.push(self.statement()?);
        Ok(self.node(Kind::Plain, children))
    }

    /// Consumes `of`/`in` when the head is an iteration; reports whether it did.
    fn for_tail(&mut self, children: &mut Vec<NodeId>, after_decl: bool) -> Result<bool, Fail> {
        if self.eat_kw("of")? {
            children.push(self.assign_expr()?);
            return Ok(true);
        }
        if self.eat_kw("in")? {
            children.push(self.expression_head(false)?);
            let _ = after_decl;
            return Ok(true);
        }
        Ok(false)
    }

    fn switch_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("switch")?;
        self.expect("(")?;
        let mut children = vec![self.expression()?];
        self.expect(")")?;
        self.expect("{")?;
        self.push_scope(false);
        while !self.eat("}")? {
            if self.eof()? {
                return Err(Fail::Syntax);
            }
            if self.eat_kw("case")? {
                children.push(self.expression()?);
            } else {
                let _ = self.eat_kw("default");
            }
            self.expect(":")?;
            while !self.at("}")? && !self.kw("case")? && !self.kw("default")? {
                if self.eat(";")? {
                    continue;
                }
                children.push(self.statement()?);
            }
        }
        self.pop_scope();
        Ok(self.node(Kind::Plain, children))
    }

    fn try_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("try")?;
        let mut children = vec![self.block()?];
        if self.eat_kw("catch")? {
            if self.eat("(")? {
                children.push(self.binding()?);
                self.expect(")")?;
            }
            children.push(self.block()?);
        }
        if self.eat_kw("finally")? {
            children.push(self.block()?);
        }
        Ok(self.node(Kind::Plain, children))
    }

    // ---- declarations ------------------------------------------------------

    fn var_stmt(&mut self) -> Result<NodeId, Fail> {
        let id = self.var_decl(true)?;
        self.semi()?;
        Ok(id)
    }

    /// One `var`/`let`/`const` list. The terminator belongs to the caller, which
    /// is also true of a `for` head that has a semicolon instead.
    pub(crate) fn var_decl(&mut self, hoist: bool) -> Result<NodeId, Fail> {
        let is_var = self.kw("var")?;
        self.take()?;
        let mut items = Vec::new();
        let mut children = Vec::new();
        loop {
            let binding = self.binding()?;
            children.push(binding);
            let init = if self.eat("=")? {
                let id = self.assign_expr()?;
                children.push(id);
                Some(id)
            } else {
                None
            };
            items.push(VarItem {
                binding: Some(binding),
                init,
            });
            if is_var && hoist {
                self.hoist(binding);
            }
            if !self.eat(",")? {
                break;
            }
        }
        Ok(self.node(Kind::VarDecl { items }, children))
    }

    /// A `var` names its binding in the enclosing function frame as well as in the
    /// block it was written in.
    fn hoist(&mut self, binding: NodeId) {
        let (name, sym) = match &self.arena.nodes[binding].kind {
            Kind::Ident { name, sym } => (name.clone(), *sym),
            _ => return,
        };
        let Some(owner) = self.frames.iter().rposition(|f| f.is_function) else {
            return;
        };
        let held = self.frames[owner]
            .names
            .iter()
            .rev()
            .find(|(n, _)| *n == name)
            .map(|(_, s)| *s);
        let Some(held) = held else {
            self.frames[owner].names.push((name, sym.unwrap_or(0)));
            return;
        };
        // Reuse the function frame's symbol so every read and write of one `var`
        // stays one value, whichever block the declarator was written in.
        for frame in &mut self.frames[owner..] {
            if let Some(entry) = frame.names.iter_mut().rev().find(|(n, _)| *n == name) {
                entry.1 = held;
            }
        }
        if let Kind::Ident { sym: slot, .. } = &mut self.arena.nodes[binding].kind {
            *slot = Some(held);
        }
    }

    pub(crate) fn function_decl(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("function")?;
        self.function_decl_named()
    }

    /// The name, parameters and body of a function whose keyword is spent.
    pub(crate) fn function_decl_named(&mut self) -> Result<NodeId, Fail> {
        let _ = self.eat("*");
        let name = if self.at("(")? {
            None
        } else {
            Some(self.ident()?)
        };
        self.function_rest(name)
    }

    /// Everything after the `function` keyword: an optional name, the parameters,
    /// and the body. `async` is spelled in by the caller that saw it.
    pub(crate) fn function_rest(&mut self, name: Option<String>) -> Result<NodeId, Fail> {
        let mut children = Vec::new();
        let declared = if let Some(n) = &name {
            let sym = self.declare(n);
            let id = self.node(
                Kind::Ident {
                    name: n.clone(),
                    sym: Some(sym),
                },
                Vec::new(),
            );
            children.push(id);
            Some(id)
        } else {
            None
        };
        self.push_scope(true);
        let params = self.params(&mut children)?;
        let body = self.block()?;
        self.pop_scope();
        children.push(body);
        let id = self.node(Kind::Function { name, params, body }, children);
        let _ = declared;
        Ok(id)
    }

    /// The parenthesised parameters. Each binding is a node of the function, so
    /// the walk reaches a use of a parameter the same way it reaches any other.
    pub(crate) fn params(&mut self, children: &mut Vec<NodeId>) -> Result<Vec<NodeId>, Fail> {
        self.expect("(")?;
        let mut params = Vec::new();
        loop {
            if self.eat(")")? {
                break;
            }
            if self.eat(",")? {
                continue;
            }
            if self.eat("...")? {
                // A rest element is bound but never a positional parameter.
                let target = self.binding()?;
                children.push(target);
                continue;
            }
            let target = self.binding()?;
            children.push(target);
            if self.eat("=")? {
                let id = self.assign_expr()?;
                children.push(id);
            }
            params.push(target);
        }
        Ok(params)
    }

    fn class_decl(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("class")?;
        self.class_rest()
    }

    pub(crate) fn class_rest(&mut self) -> Result<NodeId, Fail> {
        let mut children = Vec::new();
        if !self.at("{")? && !self.kw("extends")? {
            children.push(self.bind_ident()?);
        }
        if self.eat_kw("extends")? {
            children.push(self.unary()?);
        }
        self.expect("{")?;
        while !self.eat("}")? {
            if self.eof()? {
                return Err(Fail::Syntax);
            }
            if self.eat(";")? || self.eat_kw("static")? || self.eat_kw("async")? || self.eat("*")? {
                continue;
            }
            children.push(self.class_member()?);
        }
        Ok(self.node(Kind::Class, children))
    }

    fn class_member(&mut self) -> Result<NodeId, Fail> {
        let _ = self.eat_kw("get").or_else(|_| self.eat_kw("set"));
        let mut children = Vec::new();
        if self.eat("[")? {
            children.push(self.assign_expr()?);
            self.expect("]")?;
        } else {
            match self.take()?.tok {
                Tok::Ident(name) | Tok::Str(name) => {
                    children.push(self.node(Kind::Plain, Vec::new()));
                    let _ = name;
                }
                _ => return Err(Fail::Syntax),
            }
        }
        if self.at("(")? {
            self.push_scope(true);
            let params = self.params(&mut children)?;
            let body = self.block()?;
            self.pop_scope();
            children.push(body);
            return Ok(self.node(
                Kind::Function {
                    name: None,
                    params,
                    body,
                },
                children,
            ));
        }
        if self.eat("=")? {
            children.push(self.assign_expr()?);
        }
        let _ = self.eat(";");
        Ok(self.node(Kind::Plain, children))
    }

    // ---- module clauses ----------------------------------------------------

    /// An `import` statement, whose only analysed part is the specifier. The
    /// clause is skipped rather than bound: an import name is never a root, which
    /// is exactly how the preview treats it.
    fn import_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("import")?;
        let mut spec = None;
        let mut depth = 0usize;
        while !self.eof()? {
            let token = self.peek()?;
            if depth == 0 {
                if let Tok::Str(value) = token.tok {
                    self.take()?;
                    spec = Some(value);
                    break;
                }
                if token.tok == Tok::Punct(";") {
                    self.take()?;
                    break;
                }
            }
            match token.tok {
                Tok::Punct("{") | Tok::Punct("[") | Tok::Punct("(") => depth += 1,
                Tok::Punct("}") | Tok::Punct("]") | Tok::Punct(")") => {
                    depth = depth.saturating_sub(1)
                }
                _ => {}
            }
            self.take()?;
        }
        let _ = self.eat(";");
        Ok(self.node(Kind::Import { spec }, Vec::new()))
    }

    /// An `export` of any shape. Go's `ExportStmt` carries a declaration, an alias
    /// list, and a re-export specifier, and the register search reads all three.
    fn export_stmt(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("export")?;
        let default_item = self.eat_kw("default")?;
        let mut list = Vec::new();
        let mut spec = None;
        let mut decl = None;
        if default_item {
            decl = Some(
                if self.kw("function")? || self.kw("class")? || self.async_is_decl()? {
                    self.statement()?
                } else {
                    self.assign_expr()?
                },
            );
        } else if self.eat("*")? {
            let _ = self.eat_kw("as");
            let _ = self.peek_ident()?;
            list.push((String::new(), "*".to_owned()));
        } else if self.at("{")? {
            list = self.export_list()?;
        } else {
            decl = Some(self.statement()?);
        }
        if self.eat_kw("from")? {
            spec = self.spec();
        }
        if decl.is_none() && spec.is_none() {
            let _ = self.semi();
        }
        let children = decl.into_iter().collect();
        Ok(self.node(
            Kind::Export {
                spec,
                default_item,
                list,
                decl,
            },
            children,
        ))
    }

    /// `{ a, b as c }`: the exported name and the local binding, in source order.
    fn export_list(&mut self) -> Result<Vec<(String, String)>, Fail> {
        self.expect("{")?;
        let mut out = Vec::new();
        while !self.eat("}")? {
            if self.eof()? {
                return Err(Fail::Syntax);
            }
            if self.eat(",")? {
                continue;
            }
            let name = self.property_name()?;
            let binding = if self.eat_kw("as")? {
                self.property_name()?
            } else {
                name.clone()
            };
            out.push((name, binding));
        }
        Ok(out)
    }

    /// The next token when it is a module specifier, which is the raw literal the
    /// preview lists, quotes included.
    fn spec(&mut self) -> Option<String> {
        match self.peek().ok()? {
            Token {
                tok: Tok::Str(value),
                ..
            } => {
                let _ = self.take();
                Some(value)
            }
            _ => None,
        }
    }

    // ---- bindings ----------------------------------------------------------

    /// A binding position: a name, a destructuring pattern, or a rest element.
    pub(crate) fn binding(&mut self) -> Result<NodeId, Fail> {
        self.nest(Self::binding_inner)
    }

    fn binding_inner(&mut self) -> Result<NodeId, Fail> {
        if self.at("[")? {
            return self.array_binding();
        }
        if self.at("{")? {
            return self.object_binding();
        }
        self.bind_ident()
    }

    fn array_binding(&mut self) -> Result<NodeId, Fail> {
        self.expect("[")?;
        let mut children = Vec::new();
        while !self.eat("]")? {
            if self.eat(",")? {
                continue;
            }
            let target = if self.eat("...")? {
                let inner = self.binding()?;
                self.node(Kind::RestBinding, vec![inner])
            } else {
                let inner = self.binding()?;
                if self.eat("=")? {
                    let default = self.assign_expr()?;
                    self.node(Kind::BindingDefault, vec![inner, default])
                } else {
                    inner
                }
            };
            children.push(target);
        }
        Ok(self.node(Kind::ArrayBinding, children))
    }

    /// An object pattern. The key names are what the preview lists as the API
    /// members the module takes, so a computed key is recorded as none rather than
    /// guessed from the value's name.
    fn object_binding(&mut self) -> Result<NodeId, Fail> {
        self.expect("{")?;
        let mut names = Vec::new();
        let mut children = Vec::new();
        while !self.eat("}")? {
            if self.eat(",")? {
                continue;
            }
            if self.eat("...")? {
                let inner = self.binding()?;
                children.push(self.node(Kind::RestBinding, vec![inner]));
                continue;
            }
            let mut shorthand = false;
            let name = if self.eat("[")? {
                children.push(self.assign_expr()?);
                self.expect("]")?;
                None
            } else {
                match self.take()?.tok {
                    Tok::Ident(n) => {
                        shorthand = true;
                        Some(n)
                    }
                    Tok::Str(n) => Some(n),
                    _ => return Err(Fail::Syntax),
                }
            };
            names.push(name.clone());
            let value = if self.eat(":")? {
                self.binding()?
            } else if shorthand {
                let n = name.ok_or(Fail::Syntax)?;
                let sym = self.declare(&n);
                self.node(
                    Kind::Ident {
                        name: n,
                        sym: Some(sym),
                    },
                    Vec::new(),
                )
            } else {
                return Err(Fail::Syntax);
            };
            let value = if self.eat("=")? {
                let default = self.assign_expr()?;
                self.node(Kind::BindingDefault, vec![value, default])
            } else {
                value
            };
            children.push(value);
        }
        Ok(self.node(Kind::ObjectBinding { names }, children))
    }
}
