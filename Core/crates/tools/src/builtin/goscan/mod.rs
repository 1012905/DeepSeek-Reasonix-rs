//! Hand-written Go top-level declaration scanner (delete_symbol.go
//! `collectSymbols`). The Go oracle parses with `go/ast`; this crate stays
//! pure Rust, so the scanner recognizes the declaration shapes delete_symbol
//! removes — functions, methods, types, interfaces, const and var specs —
//! and reports byte offsets into the exact source bytes the caller edits.
//! Strings, runes, raw strings and comments are skipped so punctuation inside
//! them never counts as a code bracket.

#![forbid(unsafe_code)]

mod lex;
mod parse;

use parse::Parser;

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
        assert_eq!(by["Greeter"].line, 4);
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
    fn a_brace_inside_a_string_does_not_close_the_body() {
        let src = "package example\n\nfunc f() {\n\ts := \"}\"\n\tc := /* { */ 1\n\treturn\n}\n";
        let syms = collect_symbols(src).expect("parse");
        assert_eq!(syms.len(), 1, "one function, trivia aside");
        assert_eq!(syms[0].name, "f");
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
            (
                "package p\nfoo\n",
                "parse: unexpected top-level token `foo`",
            ),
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
