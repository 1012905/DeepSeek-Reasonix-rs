//! The top-level declaration scanner: it places each Go declaration the shape
//! of its token stream, and reports offsets into the caller's exact bytes.

use super::Symbol;
use super::lex::{
    TokKind, Token, is_block, is_close, is_open, match_bracket, next_is_brace, tokenize,
};

fn line_of(src: &str, offset: usize) -> usize {
    src[..offset.min(src.len())].matches('\n').count() + 1
}

pub(super) struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    i: usize,
}

impl<'a> Parser<'a> {
    pub(super) fn new(src: &'a str) -> Self {
        Self {
            src,
            tokens: tokenize(src),
            i: 0,
        }
    }

    fn skip_trivia(&mut self) -> Option<(Option<usize>, bool)> {
        // The pending doc comment is the comment group directly above the
        // declaration; blank lines above it do not break the attachment.
        let mut doc: Option<usize> = None;
        while self.i < self.tokens.len() {
            match self.tokens[self.i].kind {
                TokKind::Space | TokKind::Newline => self.i += 1,
                TokKind::Comment => {
                    doc = Some(self.tokens[self.i].start);
                    self.i += 1;
                }
                _ => break,
            }
        }
        Some((doc, false))
    }

    fn next_punct_or_ident(&self, from: usize) -> Option<usize> {
        let mut i = from;
        while i < self.tokens.len() {
            match self.tokens[i].kind {
                TokKind::Space | TokKind::Newline | TokKind::Comment => i += 1,
                _ => return Some(i),
            }
        }
        None
    }

    fn parse_func(&mut self, doc: Option<usize>) -> Result<Symbol, String> {
        self.i += 1; // `func`
        let Some(mut j) = self.next_punct_or_ident(self.i) else {
            return Err("parse: truncated func declaration".to_owned());
        };
        let mut parent = String::new();
        if self.tokens[j].text == "(" {
            let Some(close) = match_bracket(&self.tokens, j) else {
                return Err("parse: unbalanced receiver parameter list".to_owned());
            };
            let mut receiver_idents: Vec<String> = Vec::new();
            for t in &self.tokens[j + 1..close] {
                if t.kind == TokKind::Ident {
                    receiver_idents.push(t.text.clone());
                }
            }
            // `(s *Server)` → idents [s, Server]; the type base is the last.
            if let Some(base) = receiver_idents.last() {
                parent = base.clone();
            }
            j = close;
            self.i = close + 1;
            j = self.next_punct_or_ident(self.i).unwrap_or(j);
        }
        let name_tok = &self.tokens[j];
        if name_tok.kind != TokKind::Ident {
            return Err("parse: func name is not an identifier".to_owned());
        }
        let name = name_tok.text.clone();
        let start = name_tok.start;
        self.i = j + 1;

        // Parameter list.
        if let Some(p) = self.next_punct_or_ident(self.i)
            && self.tokens[p].text == "("
        {
            let Some(close) = match_bracket(&self.tokens, p) else {
                return Err("parse: unbalanced parameter list".to_owned());
            };
            self.i = close + 1;
        }

        // Result type then optional body `{ ... }`.
        let mut end = name_tok.end;
        let mut k = self.i;
        let mut brace: Option<usize> = None;
        let mut depth = 0i32;
        while k < self.tokens.len() {
            let t = &self.tokens[k];
            if t.kind == TokKind::Punct {
                if is_open(&t.text) {
                    depth += 1;
                    if depth == 1 && is_block(&t.text) {
                        brace = Some(k);
                    }
                } else if is_close(&t.text) {
                    depth -= 1;
                }
            }
            if t.kind == TokKind::Newline && depth == 0 && !next_is_brace(&self.tokens, k + 1) {
                break;
            }
            end = t.end;
            k += 1;
        }
        if let Some(open) = brace
            && let Some(close) = match_bracket(&self.tokens, open)
        {
            end = self.tokens[close].end;
        }
        self.i = k;

        let kind = if parent.is_empty() { "func" } else { "method" };
        Ok(Symbol {
            name,
            kind: kind.to_owned(),
            parent,
            start,
            doc_start: doc,
            end,
            siblings: Vec::new(),
            line: line_of(self.src, start),
        })
    }

    fn parse_gen(&mut self, keyword: &str, doc: Option<usize>) -> Result<Vec<Symbol>, String> {
        self.i += 1; // `type` | `const` | `var`
        let Some(j) = self.next_punct_or_ident(self.i) else {
            return Err(format!("parse: truncated {keyword} declaration"));
        };
        if self.tokens[j].text == "(" {
            let Some(close) = match_bracket(&self.tokens, j) else {
                return Err(format!("parse: unbalanced {keyword} group"));
            };
            let mut symbols = Vec::new();
            let mut k = j + 1;
            while k < close {
                while k < close && matches!(self.tokens[k].kind, TokKind::Space | TokKind::Newline)
                {
                    k += 1;
                }
                if k >= close {
                    break;
                }
                // Split specs at a newline or semicolon at group depth 1.
                let mut depth = 0i32;
                let spec_start = k;
                let mut spec_end = k;
                let mut spec_doc: Option<usize> = None;
                let mut newlines = 0;
                let mut saw_code = false;
                while k < close {
                    let t = &self.tokens[k];
                    match t.kind {
                        TokKind::Space => {}
                        TokKind::Comment => {
                            if spec_doc.is_none() && newlines == 0 {
                                spec_doc = Some(t.start);
                            }
                        }
                        TokKind::Newline => {
                            newlines += 1;
                            if depth == 0 && saw_code {
                                break;
                            }
                        }
                        _ => {
                            saw_code = true;
                            newlines = 0;
                            if t.kind == TokKind::Punct && is_open(&t.text) {
                                depth += 1;
                            } else if t.kind == TokKind::Punct && is_close(&t.text) {
                                depth -= 1;
                            }
                        }
                    }
                    spec_end = k;
                    k += 1;
                }
                if spec_start < spec_end {
                    let (spec, _) =
                        self.parse_spec(&self.tokens[spec_start..=spec_end], keyword, spec_doc)?;
                    symbols.push(spec);
                }
            }
            self.i = close + 1;
            Ok(symbols)
        } else {
            let (spec, last) = self.parse_spec(&self.tokens[j..], keyword, doc)?;
            self.i = j + last + 1;
            Ok(vec![spec])
        }
    }

    fn parse_spec(
        &self,
        toks: &[Token],
        keyword: &str,
        doc: Option<usize>,
    ) -> Result<(Symbol, usize), String> {
        let mut names: Vec<String> = Vec::new();
        let mut k = 0;
        loop {
            while k < toks.len()
                && matches!(
                    toks[k].kind,
                    TokKind::Space | TokKind::Newline | TokKind::Comment
                )
            {
                k += 1;
            }
            if k >= toks.len() || toks[k].kind != TokKind::Ident {
                break;
            }
            names.push(toks[k].text.clone());
            k += 1;
            while k < toks.len()
                && matches!(
                    toks[k].kind,
                    TokKind::Space | TokKind::Newline | TokKind::Comment
                )
            {
                k += 1;
            }
            if k < toks.len() && toks[k].text == "," {
                k += 1;
                continue;
            }
            break;
        }
        let Some(first) = names.first() else {
            return Err(format!("parse: {keyword} spec has no name"));
        };
        let name = first.clone();
        let start = toks
            .iter()
            .find(|t| t.kind == TokKind::Ident)
            .expect("name ident")
            .start;

        let base_kind = if keyword == "type" {
            "type"
        } else if keyword == "const" {
            "const"
        } else {
            "var"
        };
        let mut kind = base_kind.to_owned();
        let mut end = start;

        // Type or value expression: track brackets until a depth-0 newline.
        let mut depth = 0i32;
        let mut saw_interface = false;
        let mut saw_struct = false;
        while k < toks.len() {
            let t = &toks[k];
            if t.kind == TokKind::Punct {
                if is_open(&t.text) {
                    depth += 1;
                } else if is_close(&t.text) {
                    depth -= 1;
                }
            }
            if t.kind == TokKind::Ident && t.text == "interface" && depth == 0 {
                saw_interface = true;
            }
            if t.kind == TokKind::Ident && t.text == "struct" && depth == 0 {
                saw_struct = true;
            }
            if t.kind == TokKind::Newline && depth == 0 && !next_is_brace(toks, k + 1) {
                break;
            }
            end = t.end;
            k += 1;
        }
        if keyword == "type" && saw_interface {
            kind = "interface".to_owned();
        } else if keyword == "type" && saw_struct {
            kind = "type".to_owned();
        }

        let last = k.saturating_sub(1);
        Ok((
            Symbol {
                name,
                kind,
                parent: String::new(),
                start,
                doc_start: doc,
                end,
                siblings: names,
                line: line_of(self.src, start),
            },
            last,
        ))
    }

    pub(super) fn run(&mut self) -> Result<Vec<Symbol>, String> {
        let mut out = Vec::new();
        while self.i < self.tokens.len() {
            let (doc, _) = self.skip_trivia().unwrap_or((None, false));
            if self.i >= self.tokens.len() {
                break;
            }
            let (kind, text) = {
                let t = &self.tokens[self.i];
                (t.kind, t.text.clone())
            };
            match kind {
                TokKind::Ident => match text.as_str() {
                    "package" | "import" => self.skip_clause(),
                    "func" => out.push(self.parse_func(doc)?),
                    "type" | "const" | "var" => out.extend(self.parse_gen(&text, doc)?),
                    other => return Err(format!("parse: unexpected top-level token `{other}`")),
                },
                TokKind::Punct => self.skip_clause(),
                _ => self.i += 1,
            }
        }
        Ok(out)
    }

    fn skip_clause(&mut self) {
        if let Some(p) = self.next_punct_or_ident(self.i)
            && self.tokens[p].text == "("
            && let Some(close) = match_bracket(&self.tokens, p)
        {
            self.i = close + 1;
            return;
        }
        let mut depth = 0i32;
        while self.i < self.tokens.len() {
            let t = &self.tokens[self.i];
            if t.kind == TokKind::Punct {
                if is_open(&t.text) {
                    depth += 1;
                } else if is_close(&t.text) {
                    depth -= 1;
                }
            }
            if t.kind == TokKind::Newline && depth == 0 {
                break;
            }
            self.i += 1;
        }
    }
}
