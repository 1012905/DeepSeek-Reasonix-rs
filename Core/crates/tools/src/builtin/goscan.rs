//! Hand-written Go top-level declaration scanner (delete_symbol.go
//! `collectSymbols`). The Go oracle parses with `go/ast`; this crate stays
//! pure Rust, so the scanner recognizes the declaration shapes delete_symbol
//! removes — functions, methods, types, interfaces, const and var specs —
//! and reports byte offsets into the exact source bytes the caller edits.
//! Strings, runes, raw strings and comments are skipped so punctuation inside
//! them never counts as a code bracket.

#![forbid(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Ident,
    Punct,
    Str,
    Comment,
    Newline,
    Space,
    Number,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    text: String,
    start: usize,
    end: usize,
}

/// One matched top-level symbol, mirroring `symbolMatch` in delete_symbol.go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub parent: String,
    pub start: usize,
    pub doc_start: Option<usize>,
    pub end: usize,
    pub siblings: Vec<String>,
    pub line: usize,
}

fn tokenize(src: &str) -> Vec<Token> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        let kind = match c {
            b' ' | b'\t' => {
                i = scan_run(bytes, i, is_space_byte);
                TokKind::Space
            }
            b'\n' => {
                i += 1;
                TokKind::Newline
            }
            b'/' if matches!(bytes.get(i + 1), Some(b'/')) => {
                i = scan_run(bytes, i, |b| b != b'\n');
                TokKind::Comment
            }
            b'/' if matches!(bytes.get(i + 1), Some(b'*')) => {
                i = scan_block_comment(bytes, i);
                TokKind::Comment
            }
            b'"' | b'\'' => {
                i = scan_quoted(bytes, i, c);
                TokKind::Str
            }
            b'`' => {
                i = (scan_run(bytes, i + 1, |b| b != b'`') + 1).min(bytes.len());
                TokKind::Str
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => {
                i = scan_run(bytes, i, is_ident_byte);
                TokKind::Ident
            }
            b'0'..=b'9' => {
                i = scan_run(bytes, i, is_number_byte);
                TokKind::Number
            }
            _ => {
                i += 1;
                TokKind::Punct
            }
        };
        tokens.push(Token {
            kind,
            text: src[start..i].to_owned(),
            start,
            end: i,
        });
    }
    tokens
}

/// Past the run of bytes `keep` accepts, starting at `from`.
fn scan_run(bytes: &[u8], mut from: usize, keep: impl Fn(u8) -> bool) -> usize {
    while from < bytes.len() && keep(bytes[from]) {
        from += 1;
    }
    from
}

/// Past a quoted run: the closing quote is consumed, an escaped one is not, and
/// an unterminated run stops at the end of the source.
fn scan_quoted(bytes: &[u8], start: usize, quote: u8) -> usize {
    let mut i = start + 1;
    let mut escaped = false;
    while i < bytes.len() {
        if escaped {
            escaped = false;
        } else if bytes[i] == b'\\' {
            escaped = true;
        } else if bytes[i] == quote {
            i += 1;
            break;
        }
        i += 1;
    }
    i
}

/// Past a `/* … */` run, including the terminator when there is one.
fn scan_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
        i += 1;
    }
    (i + 2).min(bytes.len())
}

fn is_space_byte(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_number_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'_'
}

fn is_open(c: &str) -> bool {
    matches!(c, "(" | "{" | "[")
}

fn close_for(c: &str) -> &'static str {
    match c {
        "(" => ")",
        "{" => "}",
        "[" => "]",
        _ => "",
    }
}

/// Finds the index of the punct matching the opener at `open`, respecting
/// nested brackets. Strings and comments are already separate tokens.
fn match_bracket(tokens: &[Token], open: usize) -> Option<usize> {
    let want = close_for(tokens[open].text.as_str());
    let mut depth = 1;
    let mut i = open + 1;
    while i < tokens.len() {
        if tokens[i].kind == TokKind::Punct {
            if tokens[i].text == tokens[open].text {
                depth += 1;
            } else if tokens[i].text == want {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// Whether the next non-trivia token after `from` opens a brace block, so a
/// newline before a body/struct/interface brace does not end the spec early.
fn next_is_brace(tokens: &[Token], from: usize) -> bool {
    let mut i = from;
    while i < tokens.len() {
        match tokens[i].kind {
            TokKind::Space | TokKind::Newline | TokKind::Comment => i += 1,
            _ => return tokens[i].text == "{",
        }
    }
    false
}

fn line_of(src: &str, offset: usize) -> usize {
    src[..offset.min(src.len())].matches('\n').count() + 1
}

struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    i: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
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
                    if depth == 1 && t.text == "{" {
                        brace = Some(k);
                    }
                } else if matches!(t.text.as_str(), ")" | "}" | "]") {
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
                            } else if t.kind == TokKind::Punct
                                && matches!(t.text.as_str(), ")" | "}" | "]")
                            {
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
                } else if matches!(t.text.as_str(), ")" | "}" | "]") {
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

    fn run(&mut self) -> Result<Vec<Symbol>, String> {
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
                } else if matches!(t.text.as_str(), ")" | "}" | "]") {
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

/// Collects the top-level declarations of a Go source file. A malformed file
/// the scanner cannot place returns a parse error, mirroring go/parser.
pub fn collect_symbols(src: &str) -> Result<Vec<Symbol>, String> {
    Parser::new(src).run()
}

/// Deletes the line range covering `[start, end)` (Go `deleteLines`): the
/// range is expanded to whole lines, and an attached doc comment starts the
/// range so it is not left orphaned above the next symbol.
pub fn delete_lines(content: &str, start: usize, end: usize) -> String {
    let bytes = content.as_bytes();
    let mut line_start = start.min(bytes.len());
    while line_start > 0 && bytes[line_start - 1] != b'\n' {
        line_start -= 1;
    }
    let mut line_end = end.min(bytes.len());
    while line_end < bytes.len() && bytes[line_end] != b'\n' {
        line_end += 1;
    }
    if line_end < bytes.len() {
        line_end += 1;
    }
    let mut out = String::with_capacity(content.len().saturating_sub(line_end - line_start));
    out.push_str(&content[..line_start]);
    out.push_str(&content[line_end..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_interface_group_alias_and_doc() {
        let src = "\
package example

// Greeter greets.
type Greeter interface {
\tGreet() string
}

type (
\tA struct{}
\tB int
)

type Name = string

const (
\tX = 1
\tY = 2
)
";
        let syms = collect_symbols(src).expect("parse");
        let by: std::collections::BTreeMap<&str, &Symbol> =
            syms.iter().map(|s| (s.name.as_str(), s)).collect();

        assert_eq!(by["Greeter"].kind, "interface");
        assert!(
            by["Greeter"].doc_start.is_some(),
            "doc comment must attach to the interface"
        );
        assert_eq!(by["A"].kind, "type");
        assert_eq!(by["B"].kind, "type");
        assert_eq!(by["Name"].kind, "type");
        assert_eq!(by["X"].kind, "const");
        assert_eq!(by["Y"].kind, "const");
        assert_eq!(syms.len(), 6);
    }

    #[test]
    fn method_receiver_parent_is_the_type_base() {
        let src = "package example\n\ntype Server struct{}\n\nfunc (s *Server) Start() {}\n";
        let syms = collect_symbols(src).expect("parse");
        let start = syms.iter().find(|s| s.name == "Start").expect("Start");
        assert_eq!(start.kind, "method");
        assert_eq!(start.parent, "Server");
    }

    fn shapes(src: &str) -> Vec<(TokKind, String)> {
        tokenize(src)
            .into_iter()
            .map(|t| (t.kind, t.text))
            .collect()
    }

    #[test]
    fn a_token_spans_the_bytes_it_matched() {
        let src = "func add(a, b int) int";
        for t in tokenize(src) {
            assert_eq!(t.text, &src[t.start..t.end], "offsets track the text");
        }
        assert_eq!(
            shapes("func add"),
            vec![
                (TokKind::Ident, "func".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Ident, "add".to_owned()),
            ]
        );
        assert_eq!(
            shapes("123 0x1f 1.5 _a9"),
            vec![
                (TokKind::Number, "123".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Number, "0x1f".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Number, "1.5".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Ident, "_a9".to_owned()),
            ]
        );
    }

    #[test]
    fn a_string_or_comment_is_one_token_and_hides_its_brackets() {
        assert_eq!(
            shapes("\"a\\\"b\" `raw` '// c' /* x */ y"),
            vec![
                (TokKind::Str, "\"a\\\"b\"".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Str, "`raw`".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Str, "'// c'".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Comment, "/* x */".to_owned()),
                (TokKind::Space, " ".to_owned()),
                (TokKind::Ident, "y".to_owned()),
            ]
        );
        for unterminated in ["\"abc", "`raw", "/* rest", "// rest"] {
            let toks = tokenize(unterminated);
            assert_eq!(toks.len(), 1, "{unterminated} is one run");
            assert_eq!(toks[0].end, unterminated.len());
        }
    }

    #[test]
    fn token_spans_are_contiguous_and_byte_exact() {
        let src = "// lead\n/* block */ x_1 := \"a\\\"b\" + `raw\nnl` + '\\'' + 1_0.5 + 0xFF\n";
        let toks = tokenize(src);
        let mut cursor = 0usize;
        for t in &toks {
            assert_eq!(t.start, cursor, "gap before `{}`", t.text);
            assert_eq!(&src[t.start..t.end], t.text);
            cursor = t.end;
        }
        assert_eq!(cursor, src.len());

        let texts = |kind: TokKind| -> Vec<String> {
            toks.iter()
                .filter(|t| t.kind == kind)
                .map(|t| t.text.clone())
                .collect()
        };
        assert_eq!(texts(TokKind::Comment), ["// lead", "/* block */"]);
        assert_eq!(texts(TokKind::Str), ["\"a\\\"b\"", "`raw\nnl`", "'\\''"]);
        assert_eq!(texts(TokKind::Number), ["1_0.5", "0xFF"]);
        // The newline inside a raw string is literal text, not a token.
        assert_eq!(texts(TokKind::Newline).len(), 2);
    }

    #[test]
    fn an_unterminated_literal_takes_the_rest_of_the_source() {
        let open = tokenize("var s = \"a\\\"b\n");
        let last = open.last().expect("token");
        assert_eq!(last.kind, TokKind::Str);
        assert_eq!(last.end, "var s = \"a\\\"b\n".len());
        let raw = tokenize("var s = `a");
        assert_eq!(raw.last().expect("token").end, "var s = `a".len());
    }

    #[test]
    fn a_trailing_slash_and_a_lone_star_are_punctuation() {
        let slash = tokenize("x /\n");
        assert!(slash.iter().any(|t| t.text == "/" && t.kind == TokKind::Punct));
        let block = tokenize("/*");
        let last = block.last().expect("token");
        assert_eq!(last.kind, TokKind::Comment);
        assert_eq!(last.end, 2);
    }

    fn tok(kind: TokKind, text: &str) -> Token {
        Token {
            kind,
            text: text.to_owned(),
            start: 0,
            end: text.len(),
        }
    }

    #[test]
    fn the_run_predicates_own_their_byte_classes() {
        assert_eq!(scan_run(b"  \tx", 0, is_space_byte), 3);
        assert_eq!(scan_run(b"\n", 0, is_space_byte), 0);
        assert_eq!(scan_run(b"ab)c", 0, is_ident_byte), 2);
        assert_eq!(scan_run(b"1.5_x)", 0, is_number_byte), 5);
        assert_eq!(scan_run(b"", 0, is_ident_byte), 0);
    }

    #[test]
    fn a_brace_inside_a_string_does_not_close_the_body() {
        let src = "package example\n\nfunc f() {\n\ts := \"}\"\n\tc := /* { */ 1\n\treturn\n}\n";
        let syms = collect_symbols(src).expect("parse");
        assert_eq!(syms.len(), 1, "one function, trivia aside");
        assert_eq!(syms[0].name, "f");
    }

    #[test]
    fn the_bracket_helpers_answer_for_every_pair() {
        assert!(is_open("(") && is_open("{") && is_open("[") && !is_open("}"));
        assert_eq!(close_for("("), ")");
        assert_eq!(close_for("{"), "}");
        assert_eq!(close_for("["), "]");
        assert_eq!(close_for("x"), "");
        let sp = tok(TokKind::Space, " ");
        assert!(
            next_is_brace(&[sp.clone(), tok(TokKind::Punct, "{")], 0)
                && !next_is_brace(&[sp.clone(), tok(TokKind::Punct, "}")], 0)
        );
        assert!(
            !next_is_brace(&[tok(TokKind::Ident, "x")], 0) && !next_is_brace(&[], 0)
        );
        assert_eq!(line_of("a\nb\nc\n", 4), 3);
    }

    #[test]
    fn a_brace_on_the_next_line_still_opens_the_body() {
        let src = "package p\n\nfunc F()\n{\n\treturn 1\n}\n";
        let syms = collect_symbols(src).expect("parse");
        assert_eq!(syms.len(), 1);
        let f = &syms[0];
        assert_eq!(f.end, src.len() - 1);
        assert_eq!(f.line, 3);
    }

    #[test]
    fn a_bodyless_signature_ends_at_the_result_type() {
        let src = "package p\n\nfunc F() int\n\nfunc G() {}\n";
        let syms = collect_symbols(src).expect("parse");
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].end, "package p\n\nfunc F() int".len());
        assert_eq!(syms[1].name, "G");
    }

    #[test]
    fn imports_and_paren_groups_are_skipped_as_clauses() {
        let src = "package p\n\nimport \"fmt\"\n\nimport (\n\t\"os\"\n)\n\nfunc F() {}\n";
        let syms = collect_symbols(src).expect("parse");
        assert_eq!(syms.len(), 1);
        assert_eq!(syms[0].name, "F");
        // A top-level opener is skipped by its matching closer, not by a newline.
        let stray = collect_symbols("(\nvar A = 1\n)\n\nfunc F() {}\n").expect("parse");
        assert_eq!(stray.len(), 1);
        assert_eq!(stray[0].name, "F");
    }

    #[test]
    fn grouped_specs_record_their_sibling_names() {
        let src = "package p\n\nvar (\n\tA, B = 1, 2\n)\n\nconst C = 3\n";
        let syms = collect_symbols(src).expect("parse");
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].name, "A");
        assert_eq!(syms[0].kind, "var");
        assert_eq!(syms[0].siblings, ["A", "B"]);
        assert_eq!(syms[1].name, "C");
        assert_eq!(syms[1].kind, "const");
    }

    #[test]
    fn a_nameless_group_spec_errors_or_is_dropped_by_extent() {
        // A spec spanning more than one token reaches the name check; a lone
        // token never does, so it drops out of the group silently.
        assert_eq!(
            collect_symbols("package p\n\nconst (\n 1 = 2\n)\n"),
            Err("parse: const spec has no name".to_owned())
        );
        assert_eq!(
            collect_symbols("package p\n\nconst (\n 1\n)\n"),
            Ok(Vec::new())
        );
    }

    #[test]
    fn parse_failures_keep_their_identity() {
        let cases = [
            ("package p\nfunc", "parse: truncated func declaration"),
            ("func (", "parse: unbalanced receiver parameter list"),
            ("func f(", "parse: unbalanced parameter list"),
            ("func 1()", "parse: func name is not an identifier"),
            ("const", "parse: truncated const declaration"),
            ("const (", "parse: unbalanced const group"),
            ("const 1 = 2", "parse: const spec has no name"),
            ("package p\nfoo\n", "parse: unexpected top-level token `foo`"),
        ];
        for (src, want) in cases {
            assert_eq!(collect_symbols(src), Err(want.to_owned()), "src {src:?}");
        }
    }

    #[test]
    fn delete_lines_expands_to_whole_lines() {
        let src = "line1\nline2\nline3\n";
        assert_eq!(delete_lines(src, 7, 11), "line1\nline3\n");
        assert_eq!(delete_lines(src, 12, 17), "line1\nline2\n");
        assert_eq!(delete_lines("a\nb", 2, 3), "a\n");
        assert_eq!(delete_lines("abc", 0, 1), "");
    }
}
