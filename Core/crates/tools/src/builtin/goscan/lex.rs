//! The Go token stream: one byte-exact scan per token, so the offsets a caller
//! edits into the original bytes never shift.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TokKind {
    Ident,
    Punct,
    Str,
    Comment,
    Newline,
    Space,
    Number,
}

#[derive(Debug, Clone)]
pub(super) struct Token {
    pub(super) kind: TokKind,
    pub(super) text: String,
    pub(super) start: usize,
    pub(super) end: usize,
}

/// Go's bracket pairs, opener first. Every opener/closer question the scanner
/// asks is answered from this table, so a closer set cannot drift from its
/// opener set.
pub(super) const BRACKETS: [(&str, &str); 3] = [("(", ")"), ("{", "}"), ("[", "]")];

/// The `{` / `}` row, which is the pair that opens a body or a type block
/// rather than a parameter or an index list.
const BLOCK: usize = 1;

pub(super) fn is_open(c: &str) -> bool {
    BRACKETS.iter().any(|(o, _)| *o == c)
}

pub(super) fn is_close(c: &str) -> bool {
    BRACKETS.iter().any(|(_, cl)| *cl == c)
}

pub(super) fn is_block(c: &str) -> bool {
    c == BRACKETS[BLOCK].0
}

/// The closer matching an opener, or `""` for anything that is not one.
pub(super) fn close_for(c: &str) -> &'static str {
    BRACKETS
        .iter()
        .find(|(o, _)| *o == c)
        .map_or("", |(_, cl)| *cl)
}

pub(super) fn tokenize(src: &str) -> Vec<Token> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let (kind, end) = token_at(bytes, i);
        tokens.push(Token {
            kind,
            text: src[i..end].to_owned(),
            start: i,
            end,
        });
        i = end;
    }
    tokens
}

/// The token beginning at `i` and the offset just past it. A `/` only starts a
/// comment when the next byte says which kind; at end of source it is plain
/// punctuation.
fn token_at(bytes: &[u8], i: usize) -> (TokKind, usize) {
    match bytes[i] {
        b' ' | b'\t' => (TokKind::Space, blank_end(bytes, i)),
        b'\n' => (TokKind::Newline, i + 1),
        b'/' if bytes.get(i + 1) == Some(&b'/') => (TokKind::Comment, line_comment_end(bytes, i)),
        b'/' if bytes.get(i + 1) == Some(&b'*') => (TokKind::Comment, block_comment_end(bytes, i)),
        b'"' | b'\'' => (TokKind::Str, quoted_end(bytes, i, bytes[i])),
        b'`' => (TokKind::Str, raw_end(bytes, i)),
        b'A'..=b'Z' | b'a'..=b'z' | b'_' => (TokKind::Ident, word_end(bytes, i)),
        b'0'..=b'9' => (TokKind::Number, number_end(bytes, i)),
        _ => (TokKind::Punct, i + 1),
    }
}

fn blank_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    i
}

/// A `//` comment stops before the newline so the newline stays a token.
fn line_comment_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

fn block_comment_end(bytes: &[u8], mut i: usize) -> usize {
    i += 2;
    while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
        i += 1;
    }
    (i + 2).min(bytes.len())
}

/// A `"..."` or `'...'` run honouring backslash escapes. Unterminated, it
/// takes the rest of the source rather than failing the scan.
fn quoted_end(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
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

/// A backtick raw string, where no escape is honoured and a newline is just
/// another byte of the literal.
fn raw_end(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    while i < bytes.len() && bytes[i] != b'`' {
        i += 1;
    }
    (i + 1).min(bytes.len())
}

fn word_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    i
}

fn number_end(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len()
        && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
    {
        i += 1;
    }
    i
}

/// Finds the index of the punct matching the opener at `open`, respecting
/// nested brackets. Strings and comments are already separate tokens.
pub(super) fn match_bracket(tokens: &[Token], open: usize) -> Option<usize> {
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
pub(super) fn next_is_brace(tokens: &[Token], from: usize) -> bool {
    let mut i = from;
    while i < tokens.len() {
        match tokens[i].kind {
            TokKind::Space | TokKind::Newline | TokKind::Comment => i += 1,
            _ => return is_block(&tokens[i].text),
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(kind: TokKind, text: &str) -> Token {
        Token {
            kind,
            text: text.to_owned(),
            start: 0,
            end: text.len(),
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
        assert!(
            slash
                .iter()
                .any(|t| t.text == "/" && t.kind == TokKind::Punct)
        );
        let block = tokenize("/*");
        let last = block.last().expect("token");
        assert_eq!(last.kind, TokKind::Comment);
        assert_eq!(last.end, 2);
    }

    #[test]
    fn the_bracket_helpers_answer_for_every_pair() {
        assert!(is_open("(") && is_open("{") && is_open("[") && !is_open("}"));
        assert!(is_close(")") && is_close("}") && is_close("]") && !is_close("{"));
        assert_eq!(close_for("("), ")");
        assert_eq!(close_for("{"), "}");
        assert_eq!(close_for("["), "]");
        assert_eq!(close_for("x"), "");
        assert!(is_block("{") && !is_block("}") && !is_block("x"));
        let sp = tok(TokKind::Space, " ");
        assert!(
            next_is_brace(&[sp.clone(), tok(TokKind::Punct, "{")], 0)
                && !next_is_brace(&[sp, tok(TokKind::Punct, "}")], 0)
        );
        assert!(!next_is_brace(&[tok(TokKind::Ident, "x")], 0) && !next_is_brace(&[], 0));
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
    fn the_run_scanners_own_their_byte_classes() {
        assert_eq!(blank_end(b"  \tx", 0), 3);
        assert_eq!(blank_end(b"\n", 0), 0);
        assert_eq!(word_end(b"ab)c", 0), 2);
        assert_eq!(word_end(b"", 0), 0);
        assert_eq!(number_end(b"1.5_x)", 0), 5);
    }
}
