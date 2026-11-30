//! A config file the parser rejected, told as something a reader can act on
//! rather than as a sentence about column numbers (unparsed.go, §10.25).
//!
//! The identity is the point: "fix what you typed" and "nothing can be saved
//! until the file is fixed" are different things to do next, and a message is
//! where that difference goes to die.

use std::path::Path;

use crate::toml_lex::{toml_edit_section_header, toml_key_value};

/// What a surface is showing while the file on disk cannot be read.
pub const RECOVERED_SNAPSHOT: &str = "last-known-good";
/// The other answer: nothing usable was found, so built-in defaults are.
pub const RECOVERED_DEFAULTS: &str = "defaults";

/// Each repair round fixes one escape the parser named, so a file needing more
/// than this is not the mistake this repairs.
const MAX_ESCAPE_REPAIRS: usize = 256;

/// The identity of "this config file does not parse".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnparsedFile {
    /// The file the reader has to open.
    pub path: String,
    /// 1-based; 0 when no position can be located.
    pub line: usize,
    /// The rune column within `line`.
    pub column: usize,
    /// The assignment the stopped read belongs to.
    pub key: String,
    /// The offending line as written.
    pub excerpt: String,
    /// That line said the other way; empty when there is no certain repair.
    pub repair: String,
    /// What is on screen instead: `RECOVERED_SNAPSHOT` or `RECOVERED_DEFAULTS`.
    pub recovered: String,
    /// The parser's own report, carried for the reader and never matched on.
    pub message: String,
}

impl UnparsedFile {
    /// Whether this file has a repair to offer.
    pub fn repairable(&self) -> bool {
        !self.repair.is_empty()
    }
}

impl std::fmt::Display for UnparsedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
            write!(
                f,
                "config {}: line {} does not parse: {}",
                self.path, self.line, self.message
            )
        } else {
            write!(f, "config {} does not parse: {}", self.path, self.message)
        }
    }
}

impl std::error::Error for UnparsedFile {}

/// The 1-based line holding a byte offset: one plus the newlines before it.
pub fn line_of_offset(data: &[u8], offset: usize) -> usize {
    let end = offset.min(data.len());
    1 + data[..end].iter().filter(|byte| **byte == b'\n').count()
}

/// The line and rune column of a byte offset. A column counts characters, so
/// `é = "x"` puts a fault after the é at column 6, not 7.
pub fn position_at(text: &str, offset: usize) -> (usize, usize) {
    let end = offset.min(text.len());
    let line_start = text[..end].rfind('\n').map_or(0, |at| at + 1);
    (
        line_of_offset(text.as_bytes(), end),
        text[line_start..end].chars().count() + 1,
    )
}

/// The line a reader opens, without the carriage return the file may carry.
pub fn line_at(text: &str, line: usize) -> String {
    if line < 1 {
        return String::new();
    }
    text.split('\n')
        .nth(line - 1)
        .map(|found| found.trim_end_matches('\r').to_owned())
        .unwrap_or_default()
}

/// Names a load failure the parser caused: the position, the offending line, and
/// the one certain repair, all read off the file's own bytes. An unreadable file
/// carries the path and the parser's report alone.
pub fn as_unparsed_file(path: &Path, error: &toml::de::Error, recovered: &str) -> UnparsedFile {
    let mut out = UnparsedFile {
        path: path.to_string_lossy().into_owned(),
        line: 0,
        column: 0,
        key: String::new(),
        excerpt: String::new(),
        repair: String::new(),
        recovered: recovered.to_owned(),
        message: error.message().to_owned(),
    };
    let Ok(text) = read_config_text(path) else {
        return out;
    };
    if let Some(span) = error.span() {
        let (line, column) = position_at(&text, span.start);
        out.line = line;
        out.column = column;
        out.key = last_key_at(&text, line);
    }
    out.excerpt = line_at(&text, out.line);
    if let Some(repaired) = repair_escapes(&text) {
        out.repair = line_at(&repaired, out.line);
    }
    out
}

/// The same identity for a JSON store. Only a syntax failure is this condition:
/// an I/O or a typed-value error is a different thing to do next.
pub fn as_unparsed_json(
    path: &Path,
    data: &[u8],
    error: &serde_json::Error,
) -> Option<UnparsedFile> {
    if error.classify() != serde_json::error::Category::Syntax {
        return None;
    }
    let line = error.line();
    Some(UnparsedFile {
        path: path.to_string_lossy().into_owned(),
        line,
        column: error.column(),
        key: String::new(),
        excerpt: line_at(&String::from_utf8_lossy(data), line),
        repair: String::new(),
        recovered: RECOVERED_DEFAULTS.to_owned(),
        message: error.to_string(),
    })
}

/// The assignment the stopped read belongs to: the last key at or above `line`,
/// qualified by the section header above it (`ParseError.LastKey`). Read from the
/// document's structure, never from what the parser wrote about it.
pub fn last_key_at(text: &str, line: usize) -> String {
    let spans = crate::toml_lex::toml_line_spans(text);
    let structural = crate::toml_lex::toml_structural_line_mask(&spans);
    let mut table = String::new();
    let mut key = String::new();
    for (index, raw) in text.split('\n').enumerate() {
        if index + 1 > line || !structural.get(index).copied().unwrap_or(false) {
            continue;
        }
        let body = raw.trim_end_matches('\r');
        let (name, _, is_header) = toml_edit_section_header(body);
        if is_header {
            table = name;
            key = String::new();
            continue;
        }
        let (found, _, ok) = toml_key_value(body);
        if ok {
            key = found;
        }
    }
    if key.is_empty() {
        return String::new();
    }
    if table.is_empty() {
        key
    } else {
        format!("{table}.{key}")
    }
}

/// Says the same bytes in a way TOML accepts. A Windows path inside a basic
/// string is the one way a hand-written config stops parsing, and there is only
/// one reading of it: the backslash the parser refused is a backslash. The parser
/// confirms each round and the whole result — a file it cannot finish is left
/// alone rather than half-rewritten.
///
/// `None` when the file already parses, or when no round finished.
pub fn repair_escapes(text: &str) -> Option<String> {
    let mut repaired = text.to_owned();
    for _ in 0..MAX_ESCAPE_REPAIRS {
        if toml::from_str::<toml::Value>(&repaired).is_ok() {
            return if repaired == text {
                None
            } else {
                Some(repaired)
            };
        }
        let at = first_refused_escape(&repaired)?;
        repaired = format!("{}\\{}", &repaired[..at], &repaired[at..]);
    }
    None
}

/// The first backslash a basic string cannot mean. TOML admits only `\b \t \n
/// \f \r \" \\` and `\u` / `\U` followed by four or eight hex digits, so any
/// other one is a path separator the writer meant literally.
fn first_refused_escape(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'#' => {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
            }
            b'\'' => at = skip_literal(bytes, at),
            b'"' => match scan_basic(bytes, at) {
                Scan::Refused(found) => return Some(found),
                Scan::Through(next) => at = next,
            },
            _ => at += 1,
        }
    }
    None
}

enum Scan {
    Through(usize),
    Refused(usize),
}

/// Walks one basic string from its opening quote. A literal string and a
/// comment carry no escapes, so they are skipped whole.
fn scan_basic(bytes: &[u8], open: usize) -> Scan {
    let multiline = bytes[open..].starts_with(b"\"\"\"");
    let mut at = open + if multiline { 3 } else { 1 };
    loop {
        if at >= bytes.len() {
            return Scan::Through(at);
        }
        if bytes[at..].starts_with(if multiline { b"\"\"\"" } else { b"\"" }) {
            return Scan::Through(at + if multiline { 3 } else { 1 });
        }
        if !multiline && bytes[at] == b'\n' {
            return Scan::Through(at);
        }
        if bytes[at] == b'\\' {
            match escape_width(bytes, at) {
                Some(width) => at += width,
                None => return Scan::Refused(at),
            }
            continue;
        }
        at += 1;
    }
}

/// How many bytes one accepted escape takes, or `None` when the backslash means
/// itself nothing in TOML.
fn escape_width(bytes: &[u8], at: usize) -> Option<usize> {
    let next = *bytes.get(at + 1)?;
    if matches!(next, b'b' | b't' | b'n' | b'f' | b'r' | b'"' | b'\\') {
        return Some(2);
    }
    let digits = match next {
        b'u' => 4,
        b'U' => 8,
        _ => return None,
    };
    let end = at + 2 + digits;
    (bytes.get(at + 2..end)?.iter().all(u8::is_ascii_hexdigit)).then_some(2 + digits)
}

/// The index just past a literal string, which holds no escapes to repair.
fn skip_literal(bytes: &[u8], open: usize) -> usize {
    let multiline = bytes[open..].starts_with(b"'''");
    let mut at = open + if multiline { 3 } else { 1 };
    while at < bytes.len() {
        if bytes[at..].starts_with(if multiline { b"'''" } else { b"'" }) {
            return at + if multiline { 3 } else { 1 };
        }
        if !multiline && bytes[at] == b'\n' {
            return at;
        }
        at += 1;
    }
    at
}

/// Reads a config file the way every repair does: through the access policy and
/// decoded to UTF-8.
pub fn read_config_text(path: &Path) -> Result<String, String> {
    let Ok(resolved) = crate::write::resolve_config_write_path(path, false) else {
        return Err("config path is empty".to_owned());
    };
    reasonix_core::fileencoding::read_file_utf8(&resolved)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let base = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/unparsed")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn a_windows_path_repairs_by_doubling_every_refused_backslash() {
        // Measured against the reference: \U, \m and \a each take their round and
        // the path survives whole.
        let src = r#"default_model = "C:\Users\me\app""#;
        assert_eq!(
            repair_escapes(src).as_deref(),
            Some(r#"default_model = "C:\\Users\\me\\app""#)
        );
    }

    #[test]
    fn a_real_escape_is_left_alone_because_doubling_it_would_change_the_value() {
        // `\b` is backspace, not a separator: the reference leaves it single and
        // doubles only the two it refused.
        let src = "[agent]\nsystem_prompt = \"c:\\a\\b\\d\"\n";
        assert_eq!(
            repair_escapes(src).as_deref(),
            Some("[agent]\nsystem_prompt = \"c:\\\\a\\b\\\\d\"\n")
        );
    }

    #[test]
    fn a_file_that_parses_offers_no_repair() {
        assert_eq!(repair_escapes("[agent]\nsystem_prompt = \"a\\tb\"\n"), None);
        assert_eq!(repair_escapes("k = 1\n"), None);
    }

    #[test]
    fn a_failure_that_is_not_an_escape_offers_no_repair() {
        assert_eq!(repair_escapes("[ui]\ntheme = broken\n"), None);
        assert_eq!(repair_escapes("a = 1\nb = "), None);
    }

    #[test]
    fn a_multiline_string_repair_keeps_its_delimiters() {
        let src = "[agent]\nlong = \"\"\"\nmulti\\line\n\"\"\"\n";
        assert_eq!(
            repair_escapes(src).as_deref(),
            Some("[agent]\nlong = \"\"\"\nmulti\\\\line\n\"\"\"\n")
        );
    }

    #[test]
    fn a_full_escape_sequence_that_a_string_needs_no_repair_for_stays_whole() {
        // \u with four hex digits is complete, so the scan steps over it rather
        // than doubling into it.
        let src = "k = \"\\u00e9\\U0001F600 end\"\n";
        assert_eq!(repair_escapes(src), None);
    }

    #[test]
    fn a_comment_or_literal_string_is_never_rewritten() {
        let src = "# a path in prose: C:\\Users\\me\nk = 'C:\\Users\\me'\n";
        assert_eq!(repair_escapes(src), None, "no basic string, no repair");
    }

    #[test]
    fn the_bound_is_two_hundred_fifty_six_rounds_counting_the_confirming_one() {
        // One refused escape per round and a final round that only confirms: 255
        // finish inside the bound, 256 do not, and a file past it is left alone.
        let body = |count: usize| format!("k = \"{}\"\n", r#"\q"#.repeat(count));
        assert!(repair_escapes(&body(255)).is_some());
        assert_eq!(repair_escapes(&body(256)), None);
    }

    #[test]
    fn the_excerpt_is_the_offending_line_and_the_repair_that_line_said_otherwise() {
        let dir = scratch("excerpt");
        let path = dir.join("reasonix.toml");
        std::fs::write(&path, "language = \"en\"\nmodel = \"C:\\Users\\me\"\n").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let error = toml::from_str::<toml::Value>(&text).expect_err("the file is broken");
        let out = as_unparsed_file(&path, &error, RECOVERED_DEFAULTS);
        assert_eq!(out.line, 2);
        assert!(
            out.column > 8 && out.column <= 26,
            "the column points into the value, not the key: {}",
            out.column
        );
        assert_eq!(out.excerpt, r#"model = "C:\Users\me""#);
        assert_eq!(out.repair, r#"model = "C:\\Users\\me""#);
        assert_eq!(out.key, "model");
        assert!(out.repairable());
        assert_eq!(out.recovered, "defaults");
    }

    #[test]
    fn the_key_names_the_assignment_under_its_section() {
        let text = "[agent]\nmax_turns = 4\nsystem_prompt = \"a\\qb\"\n";
        assert_eq!(last_key_at(text, 3), "agent.system_prompt");
        assert_eq!(last_key_at("model = \"a\\qb\"\n", 1), "model");
        assert_eq!(last_key_at("[ui]\ntheme = \"x\"\n", 1), "", "no key yet");
    }

    #[test]
    fn a_file_that_cannot_be_read_keeps_the_path_and_the_report() {
        let missing = Path::new(if cfg!(windows) {
            "Z:\\no-such-dir\\x.toml"
        } else {
            "/no-such-dir/x.toml"
        });
        let error = toml::from_str::<toml::Value>("k = \"a\\qb\"").expect_err("broken");
        let out = as_unparsed_file(missing, &error, RECOVERED_SNAPSHOT);
        assert_eq!(out.line, 0, "no text to locate a line in");
        assert!(out.excerpt.is_empty() && out.repair.is_empty() && out.key.is_empty());
        assert_eq!(out.recovered, "last-known-good");
        assert!(!out.repairable());
    }

    #[test]
    fn the_error_names_the_file_then_the_line_only_when_there_is_one() {
        let out = UnparsedFile {
            path: "/home/u/config.toml".to_owned(),
            line: 7,
            column: 3,
            key: "agent.system_prompt".to_owned(),
            excerpt: String::new(),
            repair: String::new(),
            recovered: RECOVERED_SNAPSHOT.to_owned(),
            message: "invalid escape in string".to_owned(),
        };
        assert_eq!(
            out.to_string(),
            "config /home/u/config.toml: line 7 does not parse: invalid escape in string"
        );
        assert_eq!(
            UnparsedFile { line: 0, ..out }.to_string(),
            "config /home/u/config.toml does not parse: invalid escape in string"
        );
    }

    #[test]
    fn a_line_is_counted_from_the_newlines_before_it() {
        assert_eq!(line_of_offset(b"a\nb\nc", 0), 1);
        assert_eq!(line_of_offset(b"a\nb\nc", 2), 2);
        assert_eq!(line_of_offset(b"a\nb\nc", 99), 3, "past the end clamps");
    }

    #[test]
    fn a_line_needs_no_carriage_return_to_show() {
        assert_eq!(line_at("one\r\ntwo\r\n", 1), "one");
        assert_eq!(line_at("one\ntwo", 2), "two");
        assert_eq!(line_at("one", 0), "");
        assert_eq!(line_at("one", 9), "");
    }

    #[test]
    fn a_broken_json_store_gets_the_same_identity() {
        let dir = scratch("json");
        let path = dir.join("stores.json");
        std::fs::write(&path, "{\n  \"a\": 1,\n  \"b\" 2\n}\n").unwrap();
        let body = std::fs::read(&path).unwrap();
        let error =
            serde_json::from_slice::<serde_json::Value>(&body).expect_err("the document is broken");
        let out = as_unparsed_json(&path, &body, &error).expect("a syntax failure");
        assert_eq!(out.line, 3);
        assert_eq!(
            out.excerpt, "  \"b\" 2",
            "the line as written, indentation kept"
        );
        assert_eq!(out.recovered, "defaults");
        assert!(!out.repairable(), "no escape rewrite exists for JSON");
    }

    #[test]
    fn a_json_failure_that_is_not_a_syntax_one_is_not_this_condition() {
        let error = serde_json::from_str::<i64>(r#""not a number""#).expect_err("wrong type");
        assert!(
            as_unparsed_json(Path::new("x.json"), br#""not a number""#, &error).is_none(),
            "a typed-value failure is not a broken file"
        );
    }

    #[test]
    fn a_rune_column_counts_characters_not_bytes() {
        let (line, column) = position_at("é = \"x\"\nnext = 1\n", 6);
        assert_eq!(
            (line, column),
            (1, 6),
            "the é is one column even though it is two bytes"
        );
    }
}
