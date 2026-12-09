//! Rust-source discipline the compiler does not hold: commented-out code,
//! function length, and branch complexity.
//!
//! These are light line-and-brace scanners with no parser dependency (the
//! runner stays supply-chain free, ADR-0001). They aim for low false
//! positives: test modules are skipped, strings and char literals are masked
//! before keywords and braces are counted, and existing hits are recorded in
//! the baseline so the rules hold new code only.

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
    "core/crates/",
    "core/apps/",
    "gui/apps/",
    "gui/desktop-tauri/src-tauri/",
];

fn is_rust(rel: &str) -> bool {
    rel.ends_with(".rs")
        && RUST_PREFIXES.iter().any(|prefix| rel.starts_with(prefix))
        && !rel.contains("/tests/")
}

/// Mask strings, chars and line comments so keywords and braces in literals
/// do not count.
fn mask(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_string = false;
    let mut in_char = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string || in_char => {
                out.push(' ');
                if let Some(next) = bytes.get(i + 1) {
                    out.push(if *next == b'\'' { '\'' } else { ' ' });
                }
                i += 2;
                continue;
            }
            b'"' if !in_char => {
                in_string = !in_string;
                out.push('"');
            }
            b'\'' if !in_string => {
                in_char = !in_char;
                out.push('\'');
            }
            b'/' if !in_string && !in_char && bytes.get(i + 1) == Some(&b'/') => break,
            other => out.push(other as char),
        }
        i += 1;
    }
    out
}

fn braces(line: &str) -> (usize, usize) {
    let masked = mask(line);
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
    let mut out = Vec::new();
    let mut index = 0;
    let mut skip_until: Option<usize> = None;
    while index < raw.len() {
        if let Some(end) = skip_until {
            if index < end {
                index += 1;
                continue;
            }
            skip_until = None;
        }
        // Skip an inline `#[cfg(test)] mod tests { ... }` region: test bodies
        // exist to cover cases, not to share a size budget with production.
        if raw[index].trim_start() == "#[cfg(test)]"
            && let Some(end) = brace_region_end(raw, index + 1)
        {
            skip_until = Some(end);
            index = end;
            continue;
        }
        if let Some(span) = fn_span(raw, index) {
            let body_lines = span.end.saturating_sub(span.start);
            let complexity = complexity_of(raw, span.start, span.end);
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

fn fn_declaration(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix("fn ") else {
        return false;
    };
    let ident = rest
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '_')
        .collect::<String>();
    if ident.is_empty() {
        return false;
    }
    // A function pointer in a type position reads `fn (`; a declaration has
    // an identifier before the `(`.
    matches!(
        rest.chars().nth(ident.len()),
        Some('(') | Some('<') | Some(' ')
    )
}

fn fn_span(raw: &[&str], index: usize) -> Option<FnSpan> {
    let masked = mask(raw[index]);
    if !fn_declaration(&masked) {
        return None;
    }
    // Trait/extern signatures end at `;` with no body; nothing to measure.
    let mut brace_depth: isize = 0;
    let mut body_open: Option<usize> = None;
    for (line_offset, line) in raw.iter().enumerate().skip(index) {
        let masked = mask(line);
        let (open, close) = braces(&masked);
        if body_open.is_none() && masked.contains('{') {
            body_open = Some(line_offset);
        }
        brace_depth += open as isize - close as isize;
        if masked.trim_end().ends_with(';') && body_open.is_none() {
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
fn brace_region_end(raw: &[&str], start_hint: usize) -> Option<usize> {
    let mut depth = 0;
    let mut opened = false;
    for (index, line) in raw.iter().enumerate().skip(start_hint) {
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

fn complexity_of(raw: &[&str], start: usize, end: usize) -> usize {
    let mut count = 0;
    for line in &raw[start..end] {
        let masked = mask(line);
        let trimmed = masked.trim();
        let lower = trimmed.to_lowercase();
        if lower.starts_with("if ")
            || lower.starts_with("else if")
            || lower.starts_with("while ")
            || lower.starts_with("for ")
            || lower.starts_with("match ")
        {
            count += 1;
        }
        count += masked.matches("&&").count();
        count += masked.matches("||").count();
        count += masked.matches("=>").count();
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
}
