//! Rust-source discipline the compiler does not hold: commented-out code,
//! function length, and branch complexity.
//!
//! These are light line-and-brace scanners with no parser dependency (the
//! runner stays supply-chain free, ADR-0001). They aim for low false
//! positives: test modules are skipped, literals are blanked before keywords
//! and braces are counted, and existing hits are recorded in the baseline so
//! the rules hold new code only.

use std::fs;
use std::path::Path;

use super::Finding;

/// Body lines a function may span before the rule fires. Picked from the
/// current tree's high percentile; existing long functions are baselined.
const MAX_FN_LINES: usize = 180;
/// Branch points a function may carry before the rule fires (if/else-if,
/// loops, match arms, short-circuit operators).
const MAX_COMPLEXITY: usize = 24;
/// A commented-out code block this many consecutive `//` lines long counts.
const COMMENTED_CODE_BLOCK: usize = 2;

const RUST_PREFIXES: [&str; 4] = [
    "Core/crates/",
    "Core/apps/",
    "GUI/apps/",
    "GUI/desktop-tauri/src-tauri/",
];

fn is_rust(rel: &str) -> bool {
    rel.ends_with(".rs")
        && RUST_PREFIXES.iter().any(|prefix| rel.starts_with(prefix))
        && !rel.contains("/tests/")
}

/// Masked copy of every line: literals become spaces, so a brace, an operator or
/// a keyword inside one is never read as code. The whole file is masked at once
/// because a raw string can end on a later line than it opened.
///
/// An unterminated ordinary string is blanked to the line end; a raw string
/// stays open until its `"###`. Block comments are not masked.
fn mask_lines(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let mut raw: Option<usize> = None;
    for line in lines {
        out.push(mask_line(line, &mut raw));
    }
    out
}

fn mask_line(line: &str, raw: &mut Option<usize>) -> String {
    let src: Vec<char> = line.chars().collect();
    let mut out = src.clone();
    let mut i = 0;
    if let Some(hashes) = *raw {
        let Some(end) = raw_close(&src, 0, hashes) else {
            return " ".repeat(src.len());
        };
        *raw = None;
        blank(&mut out, 0, end);
        i = end;
    }
    while i < src.len() {
        if src[i] == '/' && src.get(i + 1) == Some(&'/') {
            out.truncate(i);
            break;
        }
        let Some((end, open)) = literal_span(&src, i) else {
            i += 1;
            continue;
        };
        blank(&mut out, i, end);
        if let Some(hashes) = open {
            *raw = Some(hashes);
            break;
        }
        i = end;
    }
    out.into_iter().collect()
}

/// Span of the literal opened at `at`, plus the hash count when a raw string
/// continues past the line. `None` when `at` is not a literal start.
fn literal_span(src: &[char], at: usize) -> Option<(usize, Option<usize>)> {
    match src[at] {
        '"' => Some((string_end(src, at), None)),
        '\'' => char_end(src, at).map(|end| (end, None)),
        'b' | 'r' => raw_span(src, at).or_else(|| byte_span(src, at)),
        _ => None,
    }
}

/// Raw string at `at` (`r"`, `br"`, `rb"`, with hashes), open past the line if
/// its terminator is absent.
fn raw_span(src: &[char], at: usize) -> Option<(usize, Option<usize>)> {
    let (hashes, quote) = raw_open(src, at)?;
    match raw_close(src, quote + 1, hashes) {
        Some(end) => Some((end, None)),
        None => Some((src.len(), Some(hashes))),
    }
}

fn raw_open(src: &[char], at: usize) -> Option<(usize, usize)> {
    let mut i = at;
    if src.get(i) == Some(&'b') {
        i += 1;
    }
    if src.get(i) != Some(&'r') {
        return None;
    }
    i += 1;
    if src.get(i) == Some(&'b') {
        i += 1;
    }
    let mut hashes = 0;
    while src.get(i) == Some(&'#') {
        hashes += 1;
        i += 1;
    }
    (src.get(i) == Some(&'"')).then_some((hashes, i))
}

fn raw_close(src: &[char], from: usize, hashes: usize) -> Option<usize> {
    let mut i = from;
    while i < src.len() {
        if src[i] == '"' {
            let tail = &src[i + 1..];
            if tail.len() >= hashes && tail[..hashes].iter().all(|ch| *ch == '#') {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    None
}

/// Byte string or byte char at `at`; the `b` is part of the blanked span.
fn byte_span(src: &[char], at: usize) -> Option<(usize, Option<usize>)> {
    if src[at] != 'b' {
        return None;
    }
    match src.get(at + 1) {
        Some('"') => Some((string_end(src, at + 1), None)),
        Some('\'') => char_end(src, at + 1).map(|end| (end, None)),
        _ => None,
    }
}

fn string_end(src: &[char], at: usize) -> usize {
    let mut i = at + 1;
    while i < src.len() {
        match src[i] {
            '\\' => i += 2,
            '"' => return i + 1,
            _ => i += 1,
        }
    }
    src.len()
}

/// End past a char literal, or `None` when the quote opens a lifetime. The scan
/// window is one wider than the longest legal `'\u{10FFFF}'`; a longer run is a
/// lifetime, which stays as text because it can never hold a brace.
fn char_end(src: &[char], at: usize) -> Option<usize> {
    let mut i = at + 1;
    while i < src.len() && i < at + 12 {
        match src[i] {
            '\'' => return Some(i + 1),
            '\\' => i += 2,
            ch if ch.is_whitespace() => break,
            _ => i += 1,
        }
    }
    None
}

fn blank(out: &mut [char], from: usize, to: usize) {
    for slot in &mut out[from..to] {
        *slot = ' ';
    }
}

/// Brace counts over an already-masked line.
fn braces(masked: &str) -> (usize, usize) {
    let open = masked.bytes().filter(|b| *b == b'{').count();
    let close = masked.bytes().filter(|b| *b == b'}').count();
    (open, close)
}

pub fn check(files: &[String], root: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    for rel in files {
        if !is_rust(rel) {
            continue;
        }
        let Ok(text) = fs::read_to_string(root.join(rel)) else {
            continue;
        };
        let normalized = text.replace("\r\n", "\n");
        let raw: Vec<&str> = normalized.split('\n').collect();
        out.extend(check_commented_code(rel, &raw));
        out.extend(check_functions(rel, &raw));
    }
    out
}

// ---- commented-out code -----------------------------------------------------

fn check_commented_code(rel: &str, raw: &[&str]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut group: Vec<(usize, &str)> = Vec::new();
    let flush = |group: &mut Vec<(usize, &str)>, out: &mut Vec<Finding>| {
        if group.len() < COMMENTED_CODE_BLOCK {
            group.clear();
            return;
        }
        let code_like = group
            .iter()
            .filter(|(_, body)| looks_like_code(body))
            .count();
        if code_like >= COMMENTED_CODE_BLOCK {
            let (line, _) = group[0];
            out.push(Finding {
                file: rel.to_string(),
                line,
                rule: "commented-code",
                message: "a block of commented-out code; delete it or restore it".to_string(),
                weight: 1,
            });
        }
        group.clear();
    };

    for (index, line) in raw.iter().enumerate() {
        let Some(body) = plain_comment_body(line) else {
            flush(&mut group, &mut out);
            continue;
        };
        if body.is_empty() {
            flush(&mut group, &mut out);
            continue;
        }
        group.push((index + 1, body));
    }
    flush(&mut group, &mut out);
    out
}

/// `//` prose line, not a doc comment (`///`, `!`) and not a shebang.
fn plain_comment_body(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("///") || trimmed.starts_with("//!") {
        return None;
    }
    trimmed.strip_prefix("//").map(str::trim)
}

fn looks_like_code(body: &str) -> bool {
    const STATEMENT_STARTERS: [&str; 23] = [
        "fn ",
        "let ",
        "const ",
        "static ",
        "struct ",
        "enum ",
        "impl ",
        "trait ",
        "type ",
        "use ",
        "mod ",
        "pub ",
        "self",
        "some(",
        "none(",
        "ok(",
        "err(",
        "println!",
        "eprintln!",
        "dbg!",
        "vec!",
        "string::",
        "format!",
    ];
    let lower = body.to_lowercase();
    if STATEMENT_STARTERS
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || lower.starts_with("assert")
    {
        return true;
    }
    if body.contains("=>") {
        return true;
    }
    // A macro call `name!(...)`; the `!` must not be a `!=` comparison.
    if let Some(bang) = body.find('!') {
        let after = body[bang + 1..].trim_start();
        if after.starts_with('(')
            || after
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
        {
            return true;
        }
    }
    // An assignment with spaces around `=`: an identifier path on the left.
    if let Some(eq) = body.find(" = ") {
        let bare = body[..eq]
            .trim_end()
            .trim_start_matches('&')
            .trim_start_matches("mut")
            .trim_start_matches('(');
        if !bare.is_empty()
            && bare
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
        {
            return true;
        }
    }
    false
}

// ---- function size and complexity ------------------------------------------

fn check_functions(rel: &str, raw: &[&str]) -> Vec<Finding> {
    let masked = mask_lines(raw);
    let lines: Vec<&str> = masked.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let mut index = 0;
    let mut skip_until: Option<usize> = None;
    while index < lines.len() {
        if let Some(end) = skip_until {
            if index < end {
                index += 1;
                continue;
            }
            skip_until = None;
        }
        // Skip an inline `#[cfg(test)] mod tests { ... }` region: test bodies
        // exist to cover cases, not to share a size budget with production.
        if lines[index].trim() == "#[cfg(test)]"
            && let Some(end) = brace_region_end(&lines, index + 1)
        {
            skip_until = Some(end);
            index = end;
            continue;
        }
        if let Some(span) = fn_span(&lines, index) {
            let body_lines = span.end.saturating_sub(span.start);
            let complexity = complexity_of(&lines, span.start, span.end);
            if body_lines > MAX_FN_LINES {
                out.push(Finding {
                    file: rel.to_string(),
                    line: span.line,
                    rule: "function-size",
                    message: format!(
                        "function is {body_lines} body lines, over the {MAX_FN_LINES} ceiling"
                    ),
                    weight: (body_lines - MAX_FN_LINES) as u32,
                });
            }
            if complexity > MAX_COMPLEXITY {
                out.push(Finding {
                    file: rel.to_string(),
                    line: span.line,
                    rule: "complexity",
                    message: format!(
                        "function carries {complexity} branch points, over the {MAX_COMPLEXITY} ceiling"
                    ),
                    weight: (complexity - MAX_COMPLEXITY) as u32,
                });
            }
            index = span.end;
            continue;
        }
        index += 1;
    }
    out
}

struct FnSpan {
    line: usize,
    /// Body opening brace line (1-based for the message).
    start: usize,
    /// Body closing brace line index (exclusive).
    end: usize,
}

/// True when the masked line's leading token run terminates in `fn`. Literals
/// are blanked by then, so a visibility path, an ABI spelling and any qualifier
/// are plain words: the run is structural, not a keyword table. A word followed
/// by anything but a `(...)` group or a gap ends it.
fn fn_declaration(masked: &str) -> bool {
    let mut rest = masked.trim_start();
    loop {
        let len = ident_len(rest);
        if len == 0 {
            return false;
        }
        let word = &rest[..len];
        let mut tail = &rest[len..];
        if word == "fn" {
            return named_function(tail);
        }
        if tail.starts_with('(') {
            let Some(close) = group_end(tail) else {
                return false;
            };
            tail = &tail[close..];
        }
        if !(tail.is_empty() || tail.starts_with(char::is_whitespace)) {
            return false;
        }
        rest = tail.trim_start();
    }
}

/// A declaration names the function; a `fn(` type position never does.
fn named_function(tail: &str) -> bool {
    let named = tail.trim_start();
    let len = ident_len(named);
    if len == 0 {
        return false;
    }
    matches!(
        named[len..].chars().next(),
        Some('(') | Some('<') | Some(' ')
    )
}

fn ident_len(text: &str) -> usize {
    text.chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .map(char::len_utf8)
        .sum()
}

/// Byte index past the `)` closing the group that starts at `text[0]`.
fn group_end(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn fn_span(masked: &[&str], index: usize) -> Option<FnSpan> {
    if !fn_declaration(masked[index]) {
        return None;
    }
    // Trait/extern signatures end at `;` with no body; nothing to measure.
    let mut brace_depth: isize = 0;
    let mut body_open: Option<usize> = None;
    for (line_offset, line) in masked.iter().enumerate().skip(index) {
        let (open, close) = braces(line);
        if body_open.is_none() && line.contains('{') {
            body_open = Some(line_offset);
        }
        brace_depth += open as isize - close as isize;
        if body_open.is_none() && line.trim_end().ends_with(';') {
            return None;
        }
        if let Some(open) = body_open
            && brace_depth <= 0
        {
            return Some(FnSpan {
                line: index + 1,
                start: open,
                end: line_offset + 1,
            });
        }
    }
    None
}

/// Brace-matched end (exclusive index) of the block opened on `start_hint`,
/// used to skip a `#[cfg(test)]` module.
fn brace_region_end(masked: &[&str], start_hint: usize) -> Option<usize> {
    let mut depth = 0;
    let mut opened = false;
    for (index, line) in masked.iter().enumerate().skip(start_hint) {
        let (open, close) = braces(line);
        depth += open as isize - close as isize;
        if open > 0 {
            opened = true;
        }
        if opened && depth <= 0 {
            return Some(index + 1);
        }
    }
    None
}

fn complexity_of(masked: &[&str], start: usize, end: usize) -> usize {
    let mut count = 0;
    for line in &masked[start..end] {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if lower.starts_with("if ")
            || lower.starts_with("else if")
            || lower.starts_with("while ")
            || lower.starts_with("for ")
            || lower.starts_with("match ")
        {
            count += 1;
        }
        count += line.matches("&&").count();
        count += line.matches("||").count();
        count += line.matches("=>").count();
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commented_out_code_block_is_flagged_prose_is_not() {
        let prose = &[
            "// Keep the guard here so the view cannot outlive the session.",
            "// The caller releases it once the handoff completes.",
        ];
        assert!(check_commented_code("a.rs", prose).is_empty());

        let code = &[
            "// let guard = session_guard.clone();",
            "// Some(guard.lock().unwrap())",
        ];
        let findings = check_commented_code("a.rs", code);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].rule, "commented-code");
    }

    #[test]
    fn doc_comments_are_not_commented_code() {
        let doc = &[
            "/// `fn run` returns the lease it borrowed.",
            "/// `Ok(())` on success.",
        ];
        assert!(check_commented_code("a.rs", doc).is_empty());
    }

    #[test]
    fn a_long_function_and_complex_branching_are_measured() {
        let body = "    let x = 1;\n".repeat(MAX_FN_LINES + 2);
        let text = format!("fn big() {{\n{body}}}\n");
        let raw: Vec<&str> = text.split('\n').collect();
        let findings = check_functions("a.rs", &raw);
        assert!(findings.iter().any(|f| f.rule == "function-size"));

        let mut branches = String::new();
        for n in 0..(MAX_COMPLEXITY + 3) {
            branches.push_str(&format!("if x{n} {{}}\n"));
        }
        branches.push_str("g && h\n");
        branches.push_str("i || j\n");
        let complex = format!("fn complex() {{\n{branches}\n}}\n");
        let raw: Vec<&str> = complex.split('\n').collect();
        let findings = check_functions("a.rs", &raw);
        assert!(findings.iter().any(|f| f.rule == "complexity"));
    }

    #[test]
    fn cfg_test_modules_are_skipped() {
        let mut text: Vec<&str> = vec!["#[cfg(test)]", "mod tests {", "    fn big() {"];
        text.extend(std::iter::repeat_n("        let x = 1;", MAX_FN_LINES + 2));
        text.push("    }");
        text.push("}");
        let findings = check_functions("a.rs", &text);
        assert!(findings.is_empty());
    }

    #[test]
    fn trait_signatures_without_body_are_not_measured() {
        let text = [
            "fn describe(&self) -> String;",
            "fn describe_with_body() {",
            "    1",
            "}",
        ];
        let findings = check_functions("a.rs", &text);
        assert!(findings.is_empty());
    }

    #[test]
    fn a_brace_in_a_string_literal_does_not_end_the_function() {
        let mut src: Vec<String> = vec!["fn one() {".to_string()];
        for _ in 0..3 {
            src.push("    let close = \"}\";".to_string());
        }
        src.extend(std::iter::repeat_n(
            "    let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        src.push("}".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        let sizes = weighted(&findings, "function-size");
        assert_eq!(sizes, vec![(1, 7)], "literal braces cut the span short");
    }

    #[test]
    fn a_brace_in_every_literal_form_is_blanked() {
        for form in ["\"}\"", "r#\"}\"#", "br#\"}\"#", "rb\"}\"", "'}'"] {
            let mut src: Vec<String> = vec!["fn one() {".to_string()];
            for _ in 0..3 {
                src.push(format!("    let close = {form};"));
            }
            src.extend(std::iter::repeat_n(
                "    let x = 1;".to_string(),
                MAX_FN_LINES + 2,
            ));
            src.push("}".to_string());
            let findings = check_functions("a.rs", &refs(&src));
            assert_eq!(
                weighted(&findings, "function-size"),
                vec![(1, 7)],
                "literal {form} moved the function end"
            );
        }
    }

    #[test]
    fn a_leaked_open_brace_does_not_swallow_the_next_function() {
        let mut src: Vec<String> = vec![
            "impl Widget {".to_string(),
            "    fn one() {".to_string(),
            "        let open = \"{\";".to_string(),
            "        1".to_string(),
            "    }".to_string(),
            "    fn two() {".to_string(),
        ];
        src.extend(std::iter::repeat_n(
            "        let y = 2;".to_string(),
            MAX_FN_LINES + 2,
        ));
        src.push("    }".to_string());
        src.push("}".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        assert_eq!(
            weighted(&findings, "function-size"),
            vec![(6, 4)],
            "the brace in the literal charged `one` with `two`'s body"
        );
    }

    #[test]
    fn a_multi_line_raw_string_does_not_end_the_function() {
        let mut src: Vec<String> = vec![
            "fn render() {".to_string(),
            "    let script = r##\"".to_string(),
            "        exit".to_string(),
            "    }".to_string(),
        ];
        src.extend(std::iter::repeat_n(
            "        let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        src.push("    \"##;".to_string());
        src.push("}".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        assert_eq!(weighted(&findings, "function-size"), vec![(1, 8)]);
    }

    #[test]
    fn a_declaration_inside_a_raw_string_is_not_a_function() {
        let mut src: Vec<String> = vec![
            "pub const SCRIPT: &str = r##\"".to_string(),
            "fn planted() {".to_string(),
        ];
        src.extend(std::iter::repeat_n(
            "    let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        src.push("\"##;".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        assert!(findings.is_empty(), "a planted name was measured");
    }

    #[test]
    fn operators_inside_a_literal_are_not_branch_points() {
        let mut src: Vec<String> = vec!["fn one() {".to_string()];
        for _ in 0..(MAX_COMPLEXITY + 2) {
            src.push("    let s = \"a => b && c || d\";".to_string());
        }
        src.push("}".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        assert!(findings.is_empty(), "literal operators counted as branches");
    }

    #[test]
    fn a_lifetime_does_not_hide_the_string_behind_it() {
        let mut src: Vec<String> = vec!["fn one<'a>(x: &'a str) -> &'a str {".to_string()];
        for _ in 0..3 {
            src.push("    let close = \"}\";".to_string());
        }
        src.extend(std::iter::repeat_n(
            "    let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        src.push("}".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        assert_eq!(weighted(&findings, "function-size"), vec![(1, 7)]);
    }

    #[test]
    fn every_qualified_declaration_is_scored() {
        for header in [
            "pub fn big() {",
            "pub(crate) fn big() {",
            "pub(super) fn big() {",
            "async fn big() {",
            "pub async fn big() {",
            "const fn big() {",
            "unsafe fn big() {",
            "default fn big() {",
            "pub unsafe extern \"C\" fn big() {",
        ] {
            let mut src: Vec<String> = vec![header.to_string()];
            src.extend(std::iter::repeat_n(
                "    let x = 1;".to_string(),
                MAX_FN_LINES + 2,
            ));
            src.push("}".to_string());
            let findings = check_functions("a.rs", &refs(&src));
            assert_eq!(
                weighted(&findings, "function-size"),
                vec![(1, 4)],
                "{header} was not scored"
            );
        }
    }

    #[test]
    fn a_qualified_signature_without_body_is_not_measured() {
        let mut src: Vec<String> = vec![
            "extern \"C\" {".to_string(),
            "    unsafe fn declared();".to_string(),
            "}".to_string(),
            "fn real() {".to_string(),
        ];
        src.extend(std::iter::repeat_n(
            "    let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        src.push("}".to_string());
        let findings = check_functions("a.rs", &refs(&src));
        assert_eq!(
            weighted(&findings, "function-size"),
            vec![(4, 4)],
            "the `;` signature opened a span"
        );
    }

    #[test]
    fn fn_pointer_type_positions_are_not_declarations() {
        for line in [
            "    let cb: fn(u32) -> u32 = plain;",
            "    f: fn() -> Result<(), Error>,",
            "    map: HashMap<String, fn() -> u32>,",
            "    let make = make_fn;",
            "    call_fn(arg);",
            "    let v = vec![fn_ptr_table()];",
        ] {
            assert!(!fn_declaration(line), "{line} read as a declaration");
        }
    }

    #[test]
    fn carriage_returns_do_not_change_the_reading() {
        let mut lines: Vec<String> = vec!["pub fn one() {".to_string()];
        lines.extend(std::iter::repeat_n(
            "    let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        lines.push("}".to_string());
        lines.push("#[cfg(test)]".to_string());
        lines.push("mod tests {".to_string());
        lines.push("    fn two() {".to_string());
        lines.extend(std::iter::repeat_n(
            "        let x = 1;".to_string(),
            MAX_FN_LINES + 2,
        ));
        lines.push("    }".to_string());
        lines.push("}".to_string());
        let crlf_text = lines.join("\r\n");
        let crlf: Vec<&str> = crlf_text.split('\n').collect();
        let lf = check_functions("a.rs", &refs(&lines));
        let crlf = check_functions("a.rs", &crlf);
        assert_eq!(weighted(&lf, "function-size"), vec![(1, 4)]);
        assert_eq!(readings(&lf), readings(&crlf));
    }

    /// Findings as owned data so a test can compare readings cheaply.
    fn readings(findings: &[Finding]) -> Vec<(String, usize, String, u32)> {
        findings
            .iter()
            .map(|f| (f.rule.to_string(), f.line, f.message.clone(), f.weight))
            .collect()
    }

    fn weighted(findings: &[Finding], rule: &str) -> Vec<(usize, u32)> {
        findings
            .iter()
            .filter(|f| f.rule == rule)
            .map(|f| (f.line, f.weight))
            .collect()
    }

    fn refs(lines: &[String]) -> Vec<&str> {
        lines.iter().map(String::as_str).collect()
    }
}
