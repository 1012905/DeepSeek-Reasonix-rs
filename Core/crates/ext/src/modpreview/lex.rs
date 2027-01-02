//! JavaScript tokenizer, the reader `modpreview` parses with.
//!
//! The kernel adds no dependency edge for this (ADR-0001 is frozen) and Go's
//! oracle uses an external JS parser, so the module owns its own tokenizer, in
//! the house style of `reasonix_core::shellparse`. It covers the syntax a hooks
//! module can hold; anything it cannot place is a read failure, which the caller
//! reports as `unparseable` and never as `clean`.

use std::str;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tok {
    /// Identifiers and keywords alike: the parser compares spellings.
    Ident(String),
    Punct(&'static str),
    /// A string literal with its escapes already decoded.
    Str(String),
    Num,
    Eof,
}

#[derive(Debug, Clone)]
pub(crate) struct Token {
    pub(crate) tok: Tok,
    /// A line terminator or comment separates this token from the previous one,
    /// which is what automatic semicolon insertion turns on.
    pub(crate) nl: bool,
}

/// Where a template chunk ended: on `${`, or on the closing backtick.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Chunk {
    Subst,
    Close,
}

/// Longest-match punctuator table: the scanner takes the first entry that fits.
const PUNCTS: &[&str] = &[
    ">>>=", "...", "===", "!==", ">>>", "**=", "<<=", ">>=", "&&=", "||=", "??=", "=>", "==", "!=",
    "<=", ">=", "&&", "||", "??", "?.", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "**", "<<", ">>", "{", "}", "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%",
    "&", "|", "^", "!", "~", "?", ":", "=", ".", "@", "`", "#",
];

fn is_ident_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'$' || c == b'_' || c >= 0x80
}

fn is_ident_part(c: u8) -> bool {
    is_ident_start(c) || c.is_ascii_digit()
}

fn is_line_term(c: u8) -> bool {
    c == b'\n' || c == b'\r'
}

fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == 0x0b || c == 0x0c || is_line_term(c)
}

/// A rewind point: the cursor and the token held from it, which together are the
/// whole scanner state. Arrow parameters and parenthesised expressions share a
/// prefix, so the parser reads one and gives it back.
#[derive(Debug, Clone)]
pub(crate) struct Mark {
    pos: usize,
    peeked: Option<Token>,
}

pub(crate) struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    peeked: Option<Token>,
}

impl<'a> Lexer<'a> {
    pub(crate) fn new(src: &'a [u8]) -> Self {
        Lexer {
            src,
            pos: 0,
            peeked: None,
        }
    }

    pub(crate) fn mark(&self) -> Mark {
        Mark {
            pos: self.pos,
            peeked: self.peeked.clone(),
        }
    }

    pub(crate) fn reset(&mut self, m: Mark) {
        self.pos = m.pos;
        self.peeked = m.peeked;
    }

    fn at(&self, i: usize) -> Option<u8> {
        self.src.get(i).copied()
    }

    /// Skips whitespace and comments; reports whether a line terminator was
    /// crossed, which is the only thing the parser needs trivia for.
    fn trivia(&mut self) -> Result<bool, Fail> {
        let mut nl = false;
        loop {
            match self.at(self.pos) {
                Some(0xe2)
                    if matches!(self.at(self.pos + 1), Some(0x80))
                        && matches!(self.at(self.pos + 2), Some(0xa8) | Some(0xa9)) =>
                {
                    self.pos += 3;
                    nl = true;
                }
                Some(c) if is_ws(c) => {
                    nl |= is_line_term(c);
                    self.pos += 1;
                }
                Some(b'/') if self.at(self.pos + 1) == Some(b'/') => {
                    self.pos += 2;
                    while let Some(c) = self.at(self.pos) {
                        if is_line_term(c) {
                            nl = true;
                            break;
                        }
                        self.pos += 1;
                    }
                }
                Some(b'/') if self.at(self.pos + 1) == Some(b'*') => {
                    self.pos += 2;
                    loop {
                        match self.at(self.pos) {
                            None => return Err(Fail::Syntax),
                            Some(b'*') if self.at(self.pos + 1) == Some(b'/') => {
                                self.pos += 2;
                                break;
                            }
                            Some(c) => {
                                nl |= is_line_term(c);
                                self.pos += 1;
                            }
                        }
                    }
                }
                _ => return Ok(nl),
            }
        }
    }

    fn scan(&mut self) -> Result<Token, Fail> {
        let nl = self.trivia()?;
        let Some(c) = self.at(self.pos) else {
            return Ok(Token { tok: Tok::Eof, nl });
        };
        if self.pos == 0 && c == b'#' && self.at(self.pos + 1) == Some(b'!') {
            while let Some(x) = self.at(self.pos) {
                if is_line_term(x) {
                    break;
                }
                self.pos += 1;
            }
            return self.scan();
        }
        if is_ident_start(c) {
            let start = self.pos;
            while self.at(self.pos).is_some_and(is_ident_part) {
                self.pos += 1;
            }
            let name = str::from_utf8(&self.src[start..self.pos])
                .unwrap_or("")
                .to_owned();
            return Ok(Token {
                tok: Tok::Ident(name),
                nl,
            });
        }
        if c.is_ascii_digit()
            || (c == b'.' && self.at(self.pos + 1).is_some_and(|d| d.is_ascii_digit()))
        {
            self.number()?;
            return Ok(Token { tok: Tok::Num, nl });
        }
        if c == b'\'' || c == b'"' {
            let value = self.quoted(c)?;
            return Ok(Token {
                tok: Tok::Str(value),
                nl,
            });
        }
        for p in PUNCTS {
            if self.matches(p) {
                self.pos += p.len();
                return Ok(Token {
                    tok: Tok::Punct(p),
                    nl,
                });
            }
        }
        Err(Fail::Syntax)
    }

    fn matches(&self, p: &str) -> bool {
        self.src[self.pos.min(self.src.len())..].starts_with(p.as_bytes())
    }

    fn number(&mut self) -> Result<(), Fail> {
        while let Some(c) = self.at(self.pos) {
            let digit = c.is_ascii_alphanumeric() || c == b'.' || c == b'_';
            let exponent_sign = (c == b'+' || c == b'-')
                && self
                    .at(self.pos - 1)
                    .is_some_and(|p| p == b'e' || p == b'E');
            if !digit && !exponent_sign {
                break;
            }
            self.pos += 1;
        }
        Ok(())
    }

    /// Reads one quoted literal, decoding the escapes the event names use.
    fn quoted(&mut self, quote: u8) -> Result<String, Fail> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.at(self.pos) else {
                return Err(Fail::Syntax);
            };
            match c {
                x if x == quote => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\n' | b'\r' => return Err(Fail::Syntax),
                b'\\' => {
                    self.pos += 1;
                    self.escape(&mut out)?;
                }
                _ => {
                    let start = self.pos;
                    while let Some(x) = self.at(self.pos) {
                        if x == quote || x == b'\\' || is_line_term(x) {
                            break;
                        }
                        self.pos += 1;
                    }
                    out.push_str(str::from_utf8(&self.src[start..self.pos]).unwrap_or(""));
                }
            }
        }
    }

    /// Reads the character after a backslash into `out`.
    fn escape(&mut self, out: &mut String) -> Result<(), Fail> {
        let Some(c) = self.at(self.pos) else {
            return Err(Fail::Syntax);
        };
        self.pos += 1;
        match c {
            b'n' => out.push('\n'),
            b't' => out.push('\t'),
            b'r' => out.push('\r'),
            b'b' => out.push('\u{8}'),
            b'f' => out.push('\u{c}'),
            b'v' => out.push('\u{b}'),
            b'0' => out.push('\0'),
            b'\n' => {}
            b'\r' if self.at(self.pos) == Some(b'\n') => self.pos += 1,
            b'x' => self.hex(2, out)?,
            b'u' => self.unicode_escape(out)?,
            b'\'' | b'"' | b'\\' => out.push(c as char),
            x => out.push(x as char),
        }
        Ok(())
    }

    fn hex(&mut self, count: usize, out: &mut String) -> Result<(), Fail> {
        let mut value: u32 = 0;
        for _ in 0..count {
            let c = self.at(self.pos).ok_or(Fail::Syntax)?;
            let d = (c as char).to_digit(16).ok_or(Fail::Syntax)?;
            value = value * 16 + d;
            self.pos += 1;
        }
        out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
        Ok(())
    }

    fn unicode_escape(&mut self, out: &mut String) -> Result<(), Fail> {
        if self.at(self.pos) == Some(b'{') {
            self.pos += 1;
            let start = self.pos;
            while self.at(self.pos).is_some_and(|c| c != b'}') {
                self.pos += 1;
            }
            let digits =
                str::from_utf8(&self.src[start..self.pos.min(self.src.len())]).unwrap_or("");
            self.pos += 1;
            let value = u32::from_str_radix(digits, 16).map_err(|_| Fail::Syntax)?;
            out.push(char::from_u32(value).unwrap_or('\u{fffd}'));
            return Ok(());
        }
        self.hex(4, out)
    }

    /// Reads template text up to the next `${` or the closing backtick.
    pub(crate) fn template_chunk(&mut self) -> Result<(String, Chunk), Fail> {
        let mut out = String::new();
        loop {
            let Some(c) = self.at(self.pos) else {
                return Err(Fail::Syntax);
            };
            match c {
                b'`' => {
                    self.pos += 1;
                    return Ok((out, Chunk::Close));
                }
                b'$' if self.at(self.pos + 1) == Some(b'{') => {
                    self.pos += 2;
                    return Ok((out, Chunk::Subst));
                }
                b'\\' => {
                    self.pos += 1;
                    self.escape(&mut out)?;
                }
                b'\r' => self.pos += 1,
                _ => {
                    let start = self.pos;
                    while let Some(x) = self.at(self.pos) {
                        if x == b'`'
                            || x == b'\\'
                            || (x == b'$' && self.at(self.pos + 1) == Some(b'{'))
                        {
                            break;
                        }
                        self.pos += 1;
                    }
                    out.push_str(str::from_utf8(&self.src[start..self.pos]).unwrap_or(""));
                }
            }
        }
    }

    /// Reads a regular-expression body, called only where a value may start, so
    /// a slash there is never a division.
    pub(crate) fn regex(&mut self) -> Result<(), Fail> {
        let mut in_class = false;
        loop {
            let Some(c) = self.at(self.pos) else {
                return Err(Fail::Syntax);
            };
            self.pos += 1;
            match c {
                b'\\' => {
                    self.pos += 1;
                }
                b'[' => in_class = true,
                b']' => in_class = false,
                b'\n' if !in_class => return Err(Fail::Syntax),
                b'/' if !in_class => break,
                _ => {}
            }
        }
        while self.at(self.pos).is_some_and(is_ident_part) {
            self.pos += 1;
        }
        Ok(())
    }

    pub(crate) fn peek(&mut self) -> Result<Token, Fail> {
        if self.peeked.is_none() {
            self.peeked = Some(self.scan()?);
        }
        Ok(self.peeked.clone().expect("peeked above"))
    }

    pub(crate) fn take(&mut self) -> Result<Token, Fail> {
        match self.peeked.take() {
            Some(t) => Ok(t),
            None => self.scan(),
        }
    }

    pub(crate) fn at_punct(&mut self, p: &str) -> Result<bool, Fail> {
        Ok(matches!(self.peek()?.tok, Tok::Punct(q) if q == p))
    }

    pub(crate) fn eat_punct(&mut self, p: &str) -> Result<bool, Fail> {
        if self.at_punct(p)? {
            self.take()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn expect_punct(&mut self, p: &str) -> Result<(), Fail> {
        if self.eat_punct(p)? {
            Ok(())
        } else {
            Err(Fail::Syntax)
        }
    }

    /// The peeked token's identifier spelling, without consuming it.
    pub(crate) fn peek_ident(&mut self) -> Result<Option<String>, Fail> {
        match self.peek()?.tok {
            Tok::Ident(ref name) => Ok(Some(name.clone())),
            _ => Ok(None),
        }
    }

    pub(crate) fn at_kw(&mut self, name: &str) -> Result<bool, Fail> {
        Ok(self.peek_ident()?.as_deref() == Some(name))
    }

    pub(crate) fn eat_kw(&mut self, name: &str) -> Result<bool, Fail> {
        if self.at_kw(name)? {
            self.take()?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(crate) fn expect_kw(&mut self, name: &str) -> Result<(), Fail> {
        if self.eat_kw(name)? {
            Ok(())
        } else {
            Err(Fail::Syntax)
        }
    }

    pub(crate) fn read_ident(&mut self) -> Result<String, Fail> {
        match self.take()?.tok {
            Tok::Ident(name) => Ok(name),
            _ => Err(Fail::Syntax),
        }
    }

    pub(crate) fn at_eof(&mut self) -> Result<bool, Fail> {
        Ok(self.peek()?.tok == Tok::Eof)
    }

    /// Consumes a statement terminator: a semicolon, or one insertion allows.
    pub(crate) fn semi(&mut self) -> Result<(), Fail> {
        if self.eat_punct(";")? {
            return Ok(());
        }
        let t = self.peek()?;
        if matches!(t.tok, Tok::Eof | Tok::Punct("}")) || t.nl {
            return Ok(());
        }
        Err(Fail::Syntax)
    }

    /// Semicolon insertion inside a header, where a real semicolon is required.
    pub(crate) fn line_end(&mut self) -> Result<bool, Fail> {
        let t = self.peek()?;
        Ok(matches!(t.tok, Tok::Eof | Tok::Punct("}") | Tok::Punct(";")) || t.nl)
    }
}

/// Why the reader stopped. Both arms mean "not previewed"; which one decides
/// between `unparseable` and `timeout`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fail {
    Syntax,
    /// The nesting limit: past it the walk would consume more stack than the
    /// caller has, so a hostile module cannot abort the process.
    TooDeep,
    Deadline,
}
