//! The expression half of the reader: where every construct the scans look for
//! lives, and which of them can be named without running the module.

use super::ast::{Kind, NodeId};
use super::lex::{Chunk, Fail, Mark, Tok};
use super::parse::Reader;

/// Binary operators as (precedence, right-associative); a higher number binds
/// tighter, and no operator at all ends the chain.
fn operator(t: &Tok, no_in: bool) -> Option<(u8, bool)> {
    match t {
        Tok::Punct("??") | Tok::Punct("||") => Some((1, false)),
        Tok::Punct("&&") => Some((2, false)),
        Tok::Punct("|") => Some((3, false)),
        Tok::Punct("^") => Some((4, false)),
        Tok::Punct("&") => Some((5, false)),
        Tok::Punct("==") | Tok::Punct("!=") | Tok::Punct("===") | Tok::Punct("!==") => {
            Some((6, false))
        }
        Tok::Punct("<") | Tok::Punct(">") | Tok::Punct("<=") | Tok::Punct(">=") => Some((7, false)),
        Tok::Punct("<<") | Tok::Punct(">>") | Tok::Punct(">>>") => Some((8, false)),
        Tok::Punct("+") | Tok::Punct("-") => Some((9, false)),
        Tok::Punct("*") | Tok::Punct("/") | Tok::Punct("%") => Some((10, false)),
        Tok::Punct("**") => Some((11, true)),
        Tok::Ident(n) if n == "instanceof" => Some((7, false)),
        Tok::Ident(n) if n == "in" => (!no_in).then_some((7, false)),
        _ => None,
    }
}

fn assign_op(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Punct("=")
            | Tok::Punct("+=")
            | Tok::Punct("-=")
            | Tok::Punct("*=")
            | Tok::Punct("/=")
            | Tok::Punct("%=")
            | Tok::Punct("**=")
            | Tok::Punct("<<=")
            | Tok::Punct(">>=")
            | Tok::Punct(">>>=")
            | Tok::Punct("&=")
            | Tok::Punct("|=")
            | Tok::Punct("^=")
            | Tok::Punct("&&=")
            | Tok::Punct("||=")
            | Tok::Punct("??=")
    )
}

/// A word that names a value rather than a binding a module can alias.
fn keyword_value(name: &str) -> bool {
    matches!(
        name,
        "this" | "super" | "null" | "true" | "false" | "debugger"
    )
}

impl Reader<'_> {
    // ---- entry points the statement reader calls ---------------------------

    pub(crate) fn expression(&mut self) -> Result<NodeId, Fail> {
        self.sequence(false)
    }

    /// A comma sequence; `no_in` is the `for` head, where `in` ends the head
    /// rather than dividing it.
    pub(crate) fn expression_head(&mut self, no_in: bool) -> Result<NodeId, Fail> {
        self.sequence(no_in)
    }

    pub(crate) fn assign_expr(&mut self) -> Result<NodeId, Fail> {
        self.assign(false)
    }

    pub(crate) fn unary(&mut self) -> Result<NodeId, Fail> {
        self.nest(|r| r.unary_step())
    }

    pub(crate) fn property_name(&mut self) -> Result<String, Fail> {
        match self.take()?.tok {
            Tok::Ident(name) | Tok::Str(name) => Ok(name),
            _ => Err(Fail::Syntax),
        }
    }

    fn sequence(&mut self, no_in: bool) -> Result<NodeId, Fail> {
        let first = self.nest(|r| r.assign(no_in))?;
        if !self.at(",")? {
            return Ok(first);
        }
        let mut children = vec![first];
        while self.eat(",")? {
            children.push(self.nest(|r| r.assign(no_in))?);
        }
        Ok(self.node(Kind::Plain, children))
    }

    fn assign(&mut self, no_in: bool) -> Result<NodeId, Fail> {
        if let Some(id) = self.nest(Self::try_async)? {
            return Ok(id);
        }
        let left = self.nest(|r| r.conditional(no_in))?;
        if !assign_op(&self.peek()?.tok) {
            return Ok(left);
        }
        self.take()?;
        let right = self.nest(|r| r.assign(no_in))?;
        Ok(self.node(Kind::Plain, vec![left, right]))
    }

    /// `async` opens an async function expression or an async arrow; otherwise it
    /// is just a name the module used.
    fn try_async(&mut self) -> Result<Option<NodeId>, Fail> {
        if !self.kw("async")? {
            return Ok(None);
        }
        let m = self.mark();
        let frames = self.frames.len();
        self.take()?;
        if self.kw("function")? && !self.peek()?.nl {
            self.expect_kw("function")?;
            return Ok(Some(self.function_decl_named()?));
        }
        if self.at("(")? {
            return self.arrow(true, m, frames);
        }
        if let Some(name) = self.peek_ident()? {
            let inner = self.mark();
            let inner_frames = self.frames.len();
            self.take()?;
            if self.eat("=>")? {
                return Ok(Some(self.arrow_body_node(name, Vec::new())?));
            }
            self.rewind(inner, inner_frames);
        }
        self.rewind(m, frames);
        Ok(None)
    }

    fn conditional(&mut self, no_in: bool) -> Result<NodeId, Fail> {
        let test = self.binary(0, no_in)?;
        if !self.eat("?")? {
            return Ok(test);
        }
        let yes = self.assign(false)?;
        self.expect(":")?;
        let no = self.assign(no_in)?;
        Ok(self.node(Kind::Plain, vec![test, yes, no]))
    }

    fn binary(&mut self, min: u8, no_in: bool) -> Result<NodeId, Fail> {
        let mut left = self.nest(|r| r.unary())?;
        while let Some((prec, right)) = operator(&self.peek()?.tok, no_in) {
            if prec < min {
                break;
            }
            self.take()?;
            let next = if right { prec } else { prec + 1 };
            let operand = self.nest(|r| r.binary(next, no_in))?;
            left = self.node(Kind::Plain, vec![left, operand]);
        }
        Ok(left)
    }

    fn unary_step(&mut self) -> Result<NodeId, Fail> {
        for op in ["!", "~", "+", "-", "++", "--"] {
            if self.eat(op)? {
                let operand = self.unary()?;
                return Ok(self.node(Kind::Plain, vec![operand]));
            }
        }
        for word in ["typeof", "void", "delete", "await", "yield"] {
            if self.eat_kw(word)? {
                if self.line_end()? {
                    return Ok(self.node(Kind::Plain, Vec::new()));
                }
                let operand = self.unary()?;
                return Ok(self.node(Kind::Plain, vec![operand]));
            }
        }
        if self.kw("new")? {
            let made = self.new_expr()?;
            return self.suffix(made, true);
        }
        let head = self.primary()?;
        self.suffix(head, true)
    }

    fn new_expr(&mut self) -> Result<NodeId, Fail> {
        self.expect_kw("new")?;
        if self.eat(".")? {
            let _ = self.ident();
            return Ok(self.node(Kind::Plain, Vec::new()));
        }
        let target = self.primary()?;
        let callee = self.suffix(target, false)?;
        let mut children = vec![callee];
        if self.eat("(")? {
            self.arguments(&mut children)?;
        }
        Ok(self.node(Kind::New { callee }, children))
    }

    /// The member and call chain that follows a value. `calls` is false inside
    /// `new`, where a call belongs to what was constructed.
    fn suffix(&mut self, mut head: NodeId, calls: bool) -> Result<NodeId, Fail> {
        loop {
            if self.eat(".")? {
                let name = self.property_name()?;
                head = self.node(
                    Kind::Member {
                        name: Some(name),
                        object: head,
                        property: None,
                    },
                    vec![head],
                );
                continue;
            }
            if self.eat("?.")? {
                head = self.optional(head)?;
                continue;
            }
            if self.eat("[")? {
                let property = self.expression()?;
                self.expect("]")?;
                head = self.node(
                    Kind::Member {
                        name: None,
                        object: head,
                        property: Some(property),
                    },
                    vec![head, property],
                );
                continue;
            }
            if calls && self.eat("(")? {
                let callee = head;
                let mut children = vec![callee];
                let args = self.arguments(&mut children)?;
                head = self.node(Kind::Call { callee, args }, children);
                continue;
            }
            if self.at("`")? {
                self.take()?;
                head = self.template(Some(head))?;
                continue;
            }
            if !self.peek()?.nl && (self.eat("++")? || self.eat("--")?) {
                head = self.node(Kind::Plain, vec![head]);
                continue;
            }
            break;
        }
        Ok(head)
    }

    fn optional(&mut self, head: NodeId) -> Result<NodeId, Fail> {
        if self.eat("(")? {
            let callee = head;
            let mut children = vec![callee];
            let args = self.arguments(&mut children)?;
            return Ok(self.node(Kind::Call { callee, args }, children));
        }
        if self.eat("[")? {
            let property = self.expression()?;
            self.expect("]")?;
            return Ok(self.node(
                Kind::Member {
                    name: None,
                    object: head,
                    property: Some(property),
                },
                vec![head, property],
            ));
        }
        let name = self.property_name()?;
        Ok(self.node(
            Kind::Member {
                name: Some(name),
                object: head,
                property: None,
            },
            vec![head],
        ))
    }

    /// The arguments of a call, up to and including the closing paren. Each is a
    /// child of the call; `args` lists them in the order the analysis indexes.
    fn arguments(&mut self, children: &mut Vec<NodeId>) -> Result<Vec<NodeId>, Fail> {
        let mut out = Vec::new();
        loop {
            if self.eat(")")? {
                break;
            }
            if self.eat(",")? {
                continue;
            }
            let _ = self.eat("...");
            let arg = self.assign(false)?;
            children.push(arg);
            out.push(arg);
        }
        Ok(out)
    }

    fn primary(&mut self) -> Result<NodeId, Fail> {
        self.nest(|r| r.primary_step())
    }

    fn primary_step(&mut self) -> Result<NodeId, Fail> {
        let m = self.mark();
        let frames = self.frames.len();
        let head = self.take()?.tok;
        match head {
            Tok::Str(value) => Ok(self.node(Kind::Str { value }, Vec::new())),
            Tok::Num => Ok(self.node(Kind::Plain, Vec::new())),
            Tok::Eof => Err(Fail::Syntax),
            // A group and a parameter list share one prefix, so the open paren is
            // handed back and read once the choice is made.
            Tok::Punct("(") => {
                self.rewind(m, frames);
                self.paren_or_arrow()
            }
            Tok::Punct("[") => self.array_literal(),
            Tok::Punct("{") => self.object_literal(),
            Tok::Punct("`") => self.template(None),
            Tok::Punct("/") => {
                self.lex.regex()?;
                Ok(self.node(Kind::Plain, Vec::new()))
            }
            Tok::Ident(name) => self.ident_primary(name),
            Tok::Punct(_) => Err(Fail::Syntax),
        }
    }

    fn ident_primary(&mut self, name: String) -> Result<NodeId, Fail> {
        match name.as_str() {
            "function" => {
                let _ = self.eat("*");
                self.function_decl_named()
            }
            "class" => self.class_rest(),
            "import" => self.import_expr(),
            _ if keyword_value(&name) => Ok(self.node(Kind::Plain, Vec::new())),
            _ => {
                if self.at("=>")? {
                    self.take()?;
                    return self.arrow_body_node(name, Vec::new());
                }
                let sym = self.resolve(&name);
                Ok(self.node(Kind::Ident { name, sym }, Vec::new()))
            }
        }
    }

    /// `import` as a value: the call form, whose argument the preview lists as a
    /// dynamic import, and `import.meta`, which names nothing a module binds.
    fn import_expr(&mut self) -> Result<NodeId, Fail> {
        if self.eat(".")? {
            let _ = self.ident();
            return Ok(self.node(Kind::Plain, Vec::new()));
        }
        self.expect("(")?;
        let callee = self.node(
            Kind::Ident {
                name: "import".to_owned(),
                sym: None,
            },
            Vec::new(),
        );
        let mut children = vec![callee];
        let args = self.arguments(&mut children)?;
        Ok(self.node(Kind::Call { callee, args }, children))
    }

    fn paren_or_arrow(&mut self) -> Result<NodeId, Fail> {
        let m = self.mark();
        let frames = self.frames.len();
        if let Some(id) = self.arrow(false, m, frames)? {
            return Ok(id);
        }
        self.expect("(")?;
        let inner = self.expression()?;
        self.expect(")")?;
        if self.eat("=>")? {
            // The attempt above read these parameters as expressions, so the
            // arrow's bindings were never declared; reading it as an arrow needs
            // the parameters back, which the rewind below gives only to a group.
            return Err(Fail::Syntax);
        }
        Ok(self.node(Kind::Paren { inner }, vec![inner]))
    }

    /// Reads `(params) => body`. Parameters are only parameters once the arrow is
    /// there, so a failed attempt hands the whole read back to the caller.
    fn arrow(&mut self, is_async: bool, m: Mark, frames: usize) -> Result<Option<NodeId>, Fail> {
        if !self.at("(")? {
            return Ok(None);
        }
        let mut children = Vec::new();
        self.push_scope(true);
        let params = match self.params(&mut children) {
            Ok(read) => read,
            Err(Fail::Syntax) => {
                self.rewind(m, frames);
                return Ok(None);
            }
            Err(f) => return Err(f),
        };
        if !self.eat("=>")? {
            self.rewind(m, frames);
            return Ok(None);
        }
        let body = self.arrow_body(&mut children)?;
        self.pop_scope();
        let _ = is_async;
        Ok(Some(self.node(
            Kind::Function {
                name: None,
                params,
                body,
            },
            children,
        )))
    }

    /// An arrow that reached its body with a single bare parameter.
    fn arrow_body_node(&mut self, name: String, mut children: Vec<NodeId>) -> Result<NodeId, Fail> {
        self.push_scope(true);
        let sym = self.declare(&name);
        let target = self.node(
            Kind::Ident {
                name,
                sym: Some(sym),
            },
            Vec::new(),
        );
        children.push(target);
        let body = self.arrow_body(&mut children)?;
        self.pop_scope();
        Ok(self.node(
            Kind::Function {
                name: None,
                params: vec![target],
                body,
            },
            children,
        ))
    }

    fn arrow_body(&mut self, children: &mut Vec<NodeId>) -> Result<NodeId, Fail> {
        let body = if self.at("{")? {
            self.block()?
        } else {
            self.assign(false)?
        };
        children.push(body);
        Ok(body)
    }

    fn array_literal(&mut self) -> Result<NodeId, Fail> {
        let mut children = Vec::new();
        while !self.eat("]")? {
            if self.eof()? {
                return Err(Fail::Syntax);
            }
            if self.eat(",")? {
                continue;
            }
            let _ = self.eat("...");
            children.push(self.assign(false)?);
        }
        Ok(self.node(Kind::Plain, children))
    }

    fn object_literal(&mut self) -> Result<NodeId, Fail> {
        let mut children = Vec::new();
        while !self.eat("}")? {
            if self.eof()? {
                return Err(Fail::Syntax);
            }
            if self.eat(",")? {
                continue;
            }
            if self.eat("...")? {
                children.push(self.assign(false)?);
                continue;
            }
            self.object_key(&mut children)?;
            if self.at("(")? {
                self.push_scope(true);
                self.params(&mut children)?;
                let body = self.block()?;
                self.pop_scope();
                children.push(body);
                continue;
            }
            let value = if self.eat(":")? {
                self.assign(false)?
            } else {
                self.use_ident()?
            };
            children.push(value);
        }
        Ok(self.node(Kind::Plain, children))
    }

    /// A property head: an accessor keyword, a computed key, or a plain name. The
    /// name itself is a use of nothing, so it becomes no node.
    fn object_key(&mut self, children: &mut Vec<NodeId>) -> Result<(), Fail> {
        let mut prefix = false;
        for word in ["get", "set", "async"] {
            if !self.kw(word)? {
                continue;
            }
            let m = self.mark();
            let frames = self.frames.len();
            self.take()?;
            if matches!(
                self.peek()?.tok,
                Tok::Punct(":") | Tok::Punct("(") | Tok::Punct(",") | Tok::Punct("}")
            ) {
                self.rewind(m, frames);
                break;
            }
            prefix = true;
            break;
        }
        if !prefix {
            let _ = self.eat("*");
        }
        if self.eat("[")? {
            let key = self.assign(false)?;
            children.push(key);
            self.expect("]")?;
            return Ok(());
        }
        match self.take()?.tok {
            Tok::Ident(_) | Tok::Str(_) | Tok::Num => {}
            Tok::Punct("(") if prefix => return Err(Fail::Syntax),
            _ => return Err(Fail::Syntax),
        }
        Ok(())
    }

    /// A template literal. Only an untagged one with no substitution has a value
    /// the preview can name; the rest are run-time text.
    fn template(&mut self, tag: Option<NodeId>) -> Result<NodeId, Fail> {
        let mut cooked = if tag.is_some() {
            None
        } else {
            Some(String::new())
        };
        let mut children = tag.into_iter().collect::<Vec<_>>();
        loop {
            let (text, end) = self.lex.template_chunk()?;
            if let Some(buf) = cooked.as_mut() {
                buf.push_str(&text);
            }
            match end {
                Chunk::Close => break,
                Chunk::Subst => {
                    cooked = None;
                    let sub = self.expression()?;
                    children.push(sub);
                    self.expect("}")?;
                }
            }
        }
        Ok(self.node(Kind::Template { cooked }, children))
    }
}
