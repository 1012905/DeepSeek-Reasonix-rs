//! Line-level unified-diff builder (port of `internal/base/diff/diff.go`).
//!
//! The parser in [`super::diff`] recognizes an existing unified diff; this
//! module builds one from an `(old, new)` text pair. It is a pure leaf: the
//! file-writing tools use it to preview a pending change without touching
//! disk. No third-party diff crate is pulled in — the line sequence is an
//! LCS over the common-prefix/suffix-trimmed window, rendered with three
//! context lines, matching the conventional `diff -u` shape.
//!
//! Parity note: Go defers to `aymanbagabas/go-udiff` for its LCS/snaking
//! strategy. This builder keeps the same hunk coverage and added/removed
//! line sets; the exact hunk splitting and tie-breaking of unchanged lines
//! can differ from that library, and that wording must stay in the ledger
//! residual rather than be papered over.

/// Output of a built change: tallies, the unified diff (empty for a binary
/// pair), and the binary flag. Mirrors Go `diff.Change` minus the path/kind
/// labels, which the tool layer fills in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BuiltChange {
    pub added: i64,
    pub removed: i64,
    /// Unified diff; empty when [`Self::binary`] or the pair is a no-op.
    pub diff: String,
    pub binary: bool,
}

/// Context lines around each change, matching the conventional `diff -u`
/// default (Go `defaultContext`).
const CONTEXT: usize = 3;

/// Changed-window size above which we skip the exact line diff and fall back
/// to order-insensitive tallies (Go `maxDiffEdits`).
const MAX_DIFF_EDITS: usize = 2000;

/// Whether either side looks non-textual: a NUL byte never appears in UTF-8
/// text, the same cheap reliable signal git uses (Go `isBinary`).
fn is_binary(text: &str) -> bool {
    text.as_bytes().contains(&0)
}

/// Split into lines without their terminators, reporting whether the text
/// ended with a newline. An empty string yields no lines (Go `splitLines`).
fn split_lines(text: &str) -> (Vec<String>, bool) {
    if text.is_empty() {
        return (Vec::new(), true);
    }
    let ends_newline = text.ends_with('\n');
    let body = if ends_newline {
        &text[..text.len() - 1]
    } else {
        text
    };
    (body.split('\n').map(str::to_owned).collect(), ends_newline)
}

/// Order-insensitive multiset difference (Go `approxTally`), used when the
/// exact diff is skipped for being too large.
fn approx_tally(old: &[String], new: &[String]) -> (i64, i64) {
    let mut counts: std::collections::HashMap<&String, i32> = std::collections::HashMap::new();
    for line in old {
        *counts.entry(line).or_default() += 1;
    }
    let mut added: i64 = 0;
    for line in new {
        let n = counts.get_mut(line).copied().unwrap_or(0);
        if n > 0 {
            *counts.get_mut(line).unwrap() = n - 1;
        } else {
            added += 1;
        }
    }
    let removed: i64 = counts.values().map(|c| *c as i64).sum();
    (added, removed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    /// An unchanged line present on both sides.
    Match(String),
    /// A line present only in the old side.
    Delete(String),
    /// A line present only in the new side.
    Insert(String),
}

/// Common prefix and suffix lengths, and the trimmed window on each side.
fn trim_window(old: &[String], new: &[String]) -> (usize, usize, usize, usize) {
    let mut start = 0;
    while start < old.len() && start < new.len() && old[start] == new[start] {
        start += 1;
    }
    let mut old_end = old.len();
    let mut new_end = new.len();
    while old_end > start && new_end > start && old[old_end - 1] == new[new_end - 1] {
        old_end -= 1;
        new_end -= 1;
    }
    (start, old_end, new_end, start)
}

/// LCS edit script over the trimmed window. DP backtrack keeps the sequence
/// deterministic; unchanged lines the LCS matches are emitted as `Match`.
fn window_ops(old_win: &[String], new_win: &[String]) -> Vec<Op> {
    let n = old_win.len();
    let m = new_win.len();
    let mut dp = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if old_win[i] == new_win[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && old_win[i] == new_win[j] {
            ops.push(Op::Match(old_win[i].clone()));
            i += 1;
            j += 1;
        } else if i < n && (j == m || dp[i + 1][j] >= dp[i][j + 1]) {
            ops.push(Op::Delete(old_win[i].clone()));
            i += 1;
        } else {
            ops.push(Op::Insert(new_win[j].clone()));
            j += 1;
        }
    }
    ops
}

/// Change regions (index spans over the op list) expanded by `CONTEXT`
/// matches, merged when they overlap or touch.
fn hunk_regions(ops: &[Op]) -> Vec<(usize, usize)> {
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Match(_)))
        .map(|(idx, _)| idx)
        .collect();
    if changed.is_empty() {
        return Vec::new();
    }
    let mut regions: Vec<(usize, usize)> = Vec::new();
    for idx in changed {
        let lo = idx.saturating_sub(CONTEXT);
        let hi = (idx + CONTEXT + 1).min(ops.len());
        match regions.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => regions.push((lo, hi)),
        }
    }
    regions
}

/// Render one hunk. Returns (header, body lines) and advances the old/new
/// line cursors only for the lines emitted here; cursors are tracked outside.
#[allow(clippy::too_many_arguments)]
fn render_hunk(
    ops: &[Op],
    region: (usize, usize),
    old_start: usize,
    new_start: usize,
    old_ends_newline: bool,
    new_ends_newline: bool,
    old_total: usize,
    new_total: usize,
) -> String {
    let (lo, hi) = region;
    let mut body: Vec<String> = Vec::new();
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    let mut last_old_idx: Option<usize> = None;
    let mut last_new_idx: Option<usize> = None;

    for op in &ops[lo..hi] {
        match op {
            Op::Match(line) => {
                body.push(format!(" {line}"));
                old_count += 1;
                new_count += 1;
                last_old_idx = Some(body.len() - 1);
                last_new_idx = Some(body.len() - 1);
            }
            Op::Delete(line) => {
                body.push(format!("-{line}"));
                old_count += 1;
                last_old_idx = Some(body.len() - 1);
            }
            Op::Insert(line) => {
                body.push(format!("+{line}"));
                new_count += 1;
                last_new_idx = Some(body.len() - 1);
            }
        }
    }

    // The "\ No newline" marker follows the last body line of whichever side
    // lacks a trailing newline, in op order like git writes it. A hunk touches
    // the old end when its old-side lines reach the file's last old line.
    let touches_old_end = (old_start - 1) + old_count == old_total;
    let touches_new_end = (new_start - 1) + new_count == new_total;
    let mut markers: Vec<usize> = Vec::new();
    if !old_ends_newline
        && touches_old_end
        && let Some(idx) = last_old_idx
    {
        markers.push(idx + 1);
    }
    if !new_ends_newline
        && touches_new_end
        && let Some(idx) = last_new_idx
    {
        markers.push(idx + 1);
    }
    markers.sort_by(|a, b| b.cmp(a));
    for insert_at in markers {
        body.insert(insert_at, "\\ No newline at end of file".to_owned());
    }

    let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    for line in body {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

/// Build the change between `old_text` and `new_text`. `path` only labels the
/// `a/` / `b/` headers; the tallies and diff do not depend on it.
pub fn build_change(path: &str, old_text: &str, new_text: &str) -> BuiltChange {
    if is_binary(old_text) || is_binary(new_text) {
        return BuiltChange {
            binary: true,
            ..BuiltChange::default()
        };
    }
    if old_text == new_text {
        return BuiltChange::default();
    }

    let (old_lines, old_nl) = split_lines(old_text);
    let (new_lines, new_nl) = split_lines(new_text);

    let (start, old_end, new_end, _) = trim_window(&old_lines, &new_lines);
    let old_win: Vec<String> = old_lines[start..old_end].to_vec();
    let new_win: Vec<String> = new_lines[start..new_end].to_vec();

    if old_win.len() + new_win.len() > MAX_DIFF_EDITS {
        let (added, removed) = approx_tally(&old_lines, &new_lines);
        return BuiltChange {
            added,
            removed,
            diff: format!(
                "(diff omitted: change too large to render — +{added} / -{removed} lines)"
            ),
            binary: false,
        };
    }

    let mut ops: Vec<Op> = Vec::new();
    for line in &old_lines[..start] {
        ops.push(Op::Match(line.clone()));
    }
    ops.extend(window_ops(&old_win, &new_win));
    for line in &old_lines[old_end..] {
        ops.push(Op::Match(line.clone()));
    }

    let mut added = 0i64;
    let mut removed = 0i64;
    for op in &ops {
        match op {
            Op::Insert(_) => added += 1,
            Op::Delete(_) => removed += 1,
            Op::Match(_) => {}
        }
    }

    let regions = hunk_regions(&ops);
    if regions.is_empty() {
        return BuiltChange {
            added,
            removed,
            ..BuiltChange::default()
        };
    }

    let mut diff = String::new();
    diff.push_str(&format!("--- a/{path}\n"));
    diff.push_str(&format!("+++ b/{path}\n"));

    let mut old_no = 1usize;
    let mut new_no = 1usize;
    for &(lo, hi) in &regions {
        // Advance cursors to the region start.
        for op in &ops[..lo] {
            match op {
                Op::Match(_) => {
                    old_no += 1;
                    new_no += 1;
                }
                Op::Delete(_) => old_no += 1,
                Op::Insert(_) => new_no += 1,
            }
        }
        diff.push_str(&render_hunk(
            &ops,
            (lo, hi),
            old_no,
            new_no,
            old_nl,
            new_nl,
            old_lines.len(),
            new_lines.len(),
        ));
        // Advance cursors past this region.
        for op in &ops[lo..hi] {
            match op {
                Op::Match(_) => {
                    old_no += 1;
                    new_no += 1;
                }
                Op::Delete(_) => old_no += 1,
                Op::Insert(_) => new_no += 1,
            }
        }
    }

    BuiltChange {
        added,
        removed,
        diff,
        binary: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::is_unified_diff;

    fn tally_body(diff: &str) -> (i64, i64) {
        let mut added = 0i64;
        let mut removed = 0i64;
        for line in diff.lines() {
            match line.chars().next() {
                Some('+') if !line.starts_with("+++") => added += 1,
                Some('-') if !line.starts_with("---") => removed += 1,
                _ => {}
            }
        }
        (added, removed)
    }

    #[test]
    fn pure_addition_renders_one_hunk() {
        let change = build_change("f.rs", "", "alpha\nbeta\n");
        assert!(!change.binary);
        assert_eq!(change.added, 2);
        assert_eq!(change.removed, 0);
        assert!(is_unified_diff(&change.diff));
        let (a, r) = tally_body(&change.diff);
        assert_eq!((a, r), (2, 0));
    }

    #[test]
    fn pure_deletion_renders_one_hunk() {
        let change = build_change("f.rs", "alpha\nbeta\n", "");
        assert!(!change.binary);
        assert_eq!(change.added, 0);
        assert_eq!(change.removed, 2);
        assert!(is_unified_diff(&change.diff));
        let (a, r) = tally_body(&change.diff);
        assert_eq!((a, r), (0, 2));
    }

    #[test]
    fn boundary_lines_are_context_or_change() {
        let old = "one\ntwo\nthree\nfour\nfive\n";
        let new = "one\ntwo\nCHANGED\nfour\nfive\n";
        let change = build_change("f.rs", old, new);
        assert_eq!(change.added, 1);
        assert_eq!(change.removed, 1);
        assert!(is_unified_diff(&change.diff));
        // The hunk must cover the replacement line with its surrounding context.
        assert!(change.diff.contains("-three"));
        assert!(change.diff.contains("+CHANGED"));
    }

    #[test]
    fn empty_old_and_new_are_a_noop() {
        let change = build_change("f.rs", "", "");
        assert_eq!(change, BuiltChange::default());
    }

    #[test]
    fn missing_trailing_newline_is_marked() {
        let change = build_change("f.rs", "old", "new");
        assert!(change.diff.contains("\\ No newline at end of file"));
        assert!(is_unified_diff(&change.diff));
    }

    #[test]
    fn nul_byte_marks_binary_and_skips_the_diff() {
        let change = build_change("f.bin", "a\nb\0", "a\nc");
        assert!(change.binary);
        assert!(change.diff.is_empty());
        assert_eq!((change.added, change.removed), (0, 0));
    }

    #[test]
    fn large_change_falls_back_to_order_insensitive_tally() {
        let old: String = (0..MAX_DIFF_EDITS)
            .map(|i| format!("old line {i}\n"))
            .collect();
        let new: String = (0..MAX_DIFF_EDITS)
            .map(|i| format!("new line {i}\n"))
            .collect();
        let change = build_change("big.rs", &old, &new);
        assert!(!change.binary);
        assert!(change.diff.contains("diff omitted: change too large"));
        // Multiset difference: every old line is removed, every new line added.
        assert_eq!(change.removed as usize, MAX_DIFF_EDITS);
        assert_eq!(change.added as usize, MAX_DIFF_EDITS);
    }

    #[test]
    fn builder_output_round_trips_through_the_parser() {
        let pairs = [
            ("unchanged prefix", "a\nb\nc\nd\ne\n", "a\nB\nc\nd\ne\n"),
            (
                "two regions",
                "1\n2\n3\n4\n5\n6\n7\n8\n",
                "1\nX\n3\n4\n5\nY\n7\n8\n",
            ),
            ("no trailing nl", "x\ny", "x\nz"),
        ];
        for (name, old, new) in pairs {
            let change = build_change("p.rs", old, new);
            assert!(is_unified_diff(&change.diff), "case {name}");
            let (a, r) = tally_body(&change.diff);
            assert_eq!(a, change.added, "added tally {name}");
            assert_eq!(r, change.removed, "removed tally {name}");
        }
    }
}
