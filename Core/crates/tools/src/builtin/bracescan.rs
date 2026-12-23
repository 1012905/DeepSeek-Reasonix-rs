//! Line-anchor and brace-completeness helpers ported from delete_range.go
//! (`findUniqueLine`, `deletionLineInterval`, `lineMatchSummary`,
//! `bracePairsByLine`, `validateBraceCompleteDeletion`,
//! `shouldValidateBraceCompleteDeletion`, `lineInRange`). The scanner walks
//! each line's bytes, tracking block comments (`/* */`), line comments
//! (`//`) and single/double/backtick quotes so braces inside strings or
//! comments are not counted as code-block braces.

#![forbid(unsafe_code)]

use std::path::Path;

/// `findUniqueLine`: index of the line equal to `target`. Returns -1 when
/// absent, -2 when found on more than one line.
pub fn find_unique_line(lines: &[String], target: &str) -> i32 {
    let mut idx = -1;
    for (i, line) in lines.iter().enumerate() {
        if line == target {
            if idx >= 0 {
                return -2;
            }
            idx = i as i32;
        }
    }
    idx
}

/// `lineMatchSummary(limit)`: a parenthesized list of the 1-based matching
/// line numbers, truncated to `limit`; empty when nothing matches.
pub fn line_match_summary(lines: &[String], target: &str, limit: usize) -> String {
    let matches: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.as_str() == target)
        .map(|(i, _)| i + 1)
        .collect();
    if matches.is_empty() {
        return String::new();
    }
    let mut b = String::from(" (matching lines include ");
    for (i, line) in matches.iter().enumerate() {
        if i >= limit {
            b.push_str(", ...");
            break;
        }
        if i > 0 {
            b.push_str(", ");
        }
        b.push_str(&line.to_string());
    }
    b.push(')');
    b
}

/// `deletionLineInterval`: the 0-based inclusive line range to delete, and
/// whether any line is actually deleted. Exclusive ranges drop the anchor
/// lines; an exclusive deletion anchored on one line is contradictory.
pub fn deletion_line_interval(
    start: i32,
    end: i32,
    inclusive: bool,
    path: &str,
) -> Result<(i32, i32, bool), String> {
    if inclusive {
        return Ok((start, end, true));
    }
    if start == end {
        return Err(format!(
            "start_anchor and end_anchor match the same line in {path}; \
             with inclusive=false there is nothing between them to delete"
        ));
    }
    let inner_start = start + 1;
    let inner_end = end - 1;
    let deletes_lines = inner_start <= inner_end;
    Ok((inner_start, inner_end, deletes_lines))
}

/// `lineInRange`.
pub fn line_in_range(line: i32, start: i32, end: i32) -> bool {
    line >= start && line <= end
}

/// `shouldValidateBraceCompleteDeletion`: extension whitelist for the
/// brace-pair completeness check. Plain prose (.txt, .md, ...) is skipped:
/// a brace there is a typographic character, not a code block.
pub fn should_validate_brace_complete_deletion(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(
        ext.as_str(),
        "c" | "cc"
            | "cjs"
            | "cpp"
            | "cs"
            | "css"
            | "cxx"
            | "go"
            | "h"
            | "hh"
            | "hpp"
            | "htm"
            | "html"
            | "java"
            | "js"
            | "json"
            | "jsonc"
            | "jsx"
            | "kt"
            | "kts"
            | "less"
            | "mjs"
            | "php"
            | "rs"
            | "sass"
            | "scss"
            | "svelte"
            | "swift"
            | "ts"
            | "tsx"
            | "vue"
    )
}

/// One matched brace pair: `open_line` / `close_line` are 0-based, or -1
/// when the brace was unmatched (an orphan close or an unclosed open).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BracePair {
    pub open_line: i32,
    pub close_line: i32,
}

/// The `*/` that closes a block comment, read at the byte the scanner stopped on.
fn block_comment_terminator(bytes: &[u8], i: usize) -> bool {
    bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/'
}

/// `bracePairsByLine`: matching `{`/`}` pairs with their line numbers.
/// Braces inside single/double/backtick strings, line comments, or block
/// comments are ignored. A backtick string can span lines (Rust/Go raw
/// strings); single and double quotes close at the end of the line.
pub fn brace_pairs_by_line(lines: &[String]) -> Vec<BracePair> {
    let mut pairs: Vec<BracePair> = Vec::new();
    let mut stack: Vec<i32> = Vec::new();
    let mut in_block_comment = false;
    let mut quote: Option<u8> = None;
    let mut escaped = false;

    for (line_no, line) in lines.iter().enumerate() {
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            if in_block_comment {
                if block_comment_terminator(bytes, i) {
                    in_block_comment = false;
                    i += 1;
                }
                i += 1;
                continue;
            }
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                    i += 1;
                    continue;
                }
                if c == b'\\' {
                    escaped = true;
                    i += 1;
                    continue;
                }
                if c == q {
                    quote = None;
                }
                i += 1;
                continue;
            }
            if c == b'/' && i + 1 < bytes.len() {
                match bytes[i + 1] {
                    b'/' => break,
                    b'*' => {
                        in_block_comment = true;
                        i += 2;
                        continue;
                    }
                    _ => {}
                }
            }
            match c {
                b'\'' | b'"' | b'`' => quote = Some(c),
                b'{' => stack.push(line_no as i32),
                b'}' => match stack.pop() {
                    Some(open_line) => pairs.push(BracePair {
                        open_line,
                        close_line: line_no as i32,
                    }),
                    None => pairs.push(BracePair {
                        open_line: -1,
                        close_line: line_no as i32,
                    }),
                },
                _ => {}
            }
            i += 1;
        }
        // Single and double quotes close at the line end; a backtick string
        // (raw/verbatim) can span lines and stays open.
        if matches!(quote, Some(b'\'') | Some(b'"')) {
            quote = None;
            escaped = false;
        }
    }
    for open_line in stack {
        pairs.push(BracePair {
            open_line,
            close_line: -1,
        });
    }
    pairs
}

/// `validateBraceCompleteDeletion`: refuse a range that deletes one half of
/// a matched code block (an opening brace without its closing brace, or the
/// reverse). Orphan pairs (`open_line` or `close_line` = -1) are skipped.
pub fn validate_brace_complete_deletion(
    lines: &[String],
    delete_start: i32,
    delete_end: i32,
    path: &str,
) -> Result<(), String> {
    for pair in brace_pairs_by_line(lines) {
        if pair.open_line < 0 || pair.close_line < 0 {
            continue;
        }
        let open_deleted = line_in_range(pair.open_line, delete_start, delete_end);
        let close_deleted = line_in_range(pair.close_line, delete_start, delete_end);
        match (open_deleted, close_deleted) {
            (true, false) => {
                if pair.open_line == delete_end {
                    return Err(format!(
                        "end_anchor in {path} appears to open a code block at line {}; \
                         delete_range would delete that header but leave its closing line {} \
                         outside the range. Use an end_anchor on the block's closing line, \
                         or use edit_file/multi_edit with the full exact block",
                        pair.open_line + 1,
                        pair.close_line + 1
                    ));
                }
                return Err(format!(
                    "delete_range in {path} would cut a code block: opening brace at line {} \
                     is deleted but its closing brace at line {} is kept. Choose anchors that \
                     include the whole block, or use edit_file/multi_edit with the full exact block",
                    pair.open_line + 1,
                    pair.close_line + 1
                ));
            }
            (false, true) => {
                return Err(format!(
                    "delete_range in {path} would cut a code block: closing brace at line {} \
                     is deleted but its opening brace at line {} is kept. Choose anchors that \
                     include the whole block, or use edit_file/multi_edit with the full exact block",
                    pair.close_line + 1,
                    pair.open_line + 1
                ));
            }
            _ => {}
        }
    }
    Ok(())
}
