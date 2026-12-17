//! unified diff 解析与规范行格式：只认 hunk 与行号，不认具体工具
//!
//! 适配器给的 patch 只是一段文本：文件头、hunk 头、增删行和 `\ No newline`
//! 标记都可能缺失或与声明计数不一致。这里做宽容解析，拿不到的行号就不编号，
//! 展示层不反过来猜 patch 的语义。行号宽度、行首文本与行色也放在这里，正文与
//! 轨迹屏共用同一套格式化，不再各自数一遍 patch

use tui_model::DiffStatus;
use tui_render::Style;
use tui_shell::DiffFile;

use rikka_tui::theme::Theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffLineKind {
    Context,
    Add,
    Del,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiffLine {
    pub kind: DiffLineKind,
    pub text: String,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hunk {
    /// 原始 `@@ ... @@` 头；无 hunk 的补丁留空
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedPatch {
    pub hunks: Vec<Hunk>,
    pub additions: u32,
    pub deletions: u32,
}

pub(crate) const HUNK_JOINER: &str = "⋯";

/// 旧/新行号列宽；两个半边都按各自最大行号对齐
#[derive(Clone, Copy)]
pub(crate) struct LineWidths {
    pub(crate) old: usize,
    pub(crate) new: usize,
}

impl LineWidths {
    pub(crate) fn of(parsed: &ParsedPatch) -> Self {
        let old = parsed
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter_map(|line| line.old_no)
            .max();
        let new = parsed
            .hunks
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .filter_map(|line| line.new_no)
            .max();
        Self {
            old: old.map(digits).unwrap_or(0),
            new: new.map(digits).unwrap_or(0),
        }
    }
}

fn digits(number: u32) -> usize {
    number.to_string().len()
}

/// 统一视图一行的行首：旧行号、新行号与 `+`/`-`/空格标记，颜色取行色
///
/// 正文不在这里拼：卡片与轨迹屏都要先按语言分词再着色，顺序反过来偏移就错位
pub(crate) fn line_prefix(line: &DiffLine, widths: LineWidths) -> String {
    let mut text = String::new();
    if widths.old > 0 {
        push_number(&mut text, line.old_no, widths.old);
        text.push(' ');
    }
    if widths.new > 0 {
        push_number(&mut text, line.new_no, widths.new);
        text.push(' ');
    }
    text.push(match line.kind {
        DiffLineKind::Add => '+',
        DiffLineKind::Del => '-',
        DiffLineKind::Context => ' ',
    });
    text
}

pub(crate) fn push_number(text: &mut String, number: Option<u32>, width: usize) {
    match number {
        Some(number) => text.push_str(&format!("{number:>width$}")),
        None => text.push_str(&" ".repeat(width)),
    }
}

pub(crate) fn line_style(theme: &Theme, kind: DiffLineKind) -> Style {
    match kind {
        DiffLineKind::Add => theme.accent(),
        DiffLineKind::Del => theme.error(),
        DiffLineKind::Context => theme.dim(),
    }
}

/// 统计优先用适配器给的完整值，缺哪边才解析一次 patch
pub(crate) fn counts(file: &DiffFile) -> (u32, u32) {
    if let (Some(adds), Some(dels)) = (file.additions, file.deletions) {
        return (adds, dels);
    }
    let parsed = parse(&file.patch, file.status);
    (
        file.additions.unwrap_or(parsed.additions),
        file.deletions.unwrap_or(parsed.deletions),
    )
}

pub(crate) fn parse(patch: &str, status: DiffStatus) -> ParsedPatch {
    let mut parsed = ParsedPatch::default();
    let mut current: Option<Hunk> = None;
    let mut old_next = 0u32;
    let mut new_next = 0u32;

    for raw in patch.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.starts_with("@@") {
            if let Some(hunk) = current.take() {
                parsed.hunks.push(hunk);
            }
            let (old, new) = hunk_starts(line);
            old_next = old;
            new_next = new;
            current = Some(Hunk {
                header: line.to_owned(),
                lines: Vec::new(),
            });
            continue;
        }
        let Some(hunk) = current.as_mut() else {
            continue;
        };
        if line.starts_with('\\') {
            continue;
        }
        let (kind, text) = classify(line);
        push_line(&mut parsed, hunk, &mut old_next, &mut new_next, kind, text);
    }
    if let Some(hunk) = current.take() {
        parsed.hunks.push(hunk);
    }
    if parsed.hunks.is_empty() {
        return plain(patch, status);
    }
    parsed
}

fn push_line(
    parsed: &mut ParsedPatch,
    hunk: &mut Hunk,
    old_next: &mut u32,
    new_next: &mut u32,
    kind: DiffLineKind,
    text: &str,
) {
    let old_no = (kind != DiffLineKind::Add).then_some(*old_next);
    let new_no = (kind != DiffLineKind::Del).then_some(*new_next);
    match kind {
        DiffLineKind::Add => {
            parsed.additions = parsed.additions.saturating_add(1);
            *new_next = (*new_next).saturating_add(1);
        }
        DiffLineKind::Del => {
            parsed.deletions = parsed.deletions.saturating_add(1);
            *old_next = (*old_next).saturating_add(1);
        }
        DiffLineKind::Context => {
            *old_next = (*old_next).saturating_add(1);
            *new_next = (*new_next).saturating_add(1);
        }
    }
    hunk.lines.push(DiffLine {
        kind,
        text: text.to_owned(),
        old_no,
        new_no,
    });
}

/// `@@ -a,b +c,d @@` 的两个起点；格式不对时退回 1，行内容仍然能画
fn hunk_starts(header: &str) -> (u32, u32) {
    let rest = header.strip_prefix("@@").unwrap_or(header);
    let mut tokens = rest.split_whitespace();
    let old = tokens
        .next()
        .and_then(|token| token.strip_prefix('-'))
        .and_then(range_start)
        .unwrap_or(1);
    let new = tokens
        .next()
        .and_then(|token| token.strip_prefix('+'))
        .and_then(range_start)
        .unwrap_or(1);
    (old, new)
}

fn range_start(range: &str) -> Option<u32> {
    range.split(',').next()?.parse().ok()
}

fn classify(line: &str) -> (DiffLineKind, &str) {
    if let Some(text) = line.strip_prefix('+') {
        (DiffLineKind::Add, text)
    } else if let Some(text) = line.strip_prefix('-') {
        (DiffLineKind::Del, text)
    } else if let Some(text) = line.strip_prefix(' ') {
        (DiffLineKind::Context, text)
    } else {
        (DiffLineKind::Context, line)
    }
}

/// 没有 hunk 头时旧文件行号无从定位：整段按 `status` 当作文件原文逐行铺开，
/// 只跳过开头的文件头块；行号只给存在的半边，统计按状态数行
fn plain(patch: &str, status: DiffStatus) -> ParsedPatch {
    let kind = match status {
        DiffStatus::Added => DiffLineKind::Add,
        DiffStatus::Deleted => DiffLineKind::Del,
        DiffStatus::Modified => DiffLineKind::Context,
    };
    let mut parsed = ParsedPatch::default();
    let mut hunk = Hunk {
        header: String::new(),
        lines: Vec::new(),
    };
    let mut old_next = 1u32;
    let mut new_next = 1u32;
    let mut headers = true;
    for raw in patch.lines() {
        let text = raw.strip_suffix('\r').unwrap_or(raw);
        if headers && metadata(text) {
            continue;
        }
        headers = false;
        push_line(
            &mut parsed,
            &mut hunk,
            &mut old_next,
            &mut new_next,
            kind,
            text,
        );
    }
    if hunk.lines.is_empty() {
        return ParsedPatch::default();
    }
    parsed.hunks.push(hunk);
    parsed
}

fn metadata(line: &str) -> bool {
    [
        "diff --git ",
        "index ",
        "--- ",
        "+++ ",
        "new file mode ",
        "deleted file mode ",
        "old mode ",
        "new mode ",
        "similarity index ",
        "rename from ",
        "rename to ",
        "Binary files ",
    ]
    .iter()
    .any(|prefix| line.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modified_hunk_numbers_both_sides() {
        let patch = "@@ -1,3 +1,3 @@ fn\n let a = 1;\n-old();\n+new();\n let b = 2;";
        let parsed = parse(patch, DiffStatus::Modified);
        assert_eq!(parsed.hunks.len(), 1);
        assert_eq!(parsed.additions, 1);
        assert_eq!(parsed.deletions, 1);
        let lines = &parsed.hunks[0].lines;
        assert_eq!(lines[0].old_no, Some(1));
        assert_eq!(lines[0].new_no, Some(1));
        assert_eq!(lines[1].old_no, Some(2));
        assert_eq!(lines[1].new_no, None);
        assert_eq!(lines[2].old_no, None);
        assert_eq!(lines[2].new_no, Some(2));
        assert_eq!(lines[3].old_no, Some(3));
        assert_eq!(lines[3].new_no, Some(3));
    }

    #[test]
    fn a_second_hunk_continues_from_its_own_header() {
        let patch =
            "@@ -1,2 +1,2 @@\n a\n b\n\\ No newline at end of file\n@@ -10,2 +10,2 @@\n-c\n+d";
        let parsed = parse(patch, DiffStatus::Modified);
        assert_eq!(parsed.hunks.len(), 2);
        assert_eq!(parsed.hunks[0].lines.len(), 2, "the marker is skipped");
        assert_eq!(parsed.hunks[1].lines[0].old_no, Some(10));
        assert_eq!(parsed.hunks[1].lines[0].new_no, None);
        assert_eq!(parsed.hunks[1].lines[1].new_no, Some(10));
    }

    #[test]
    fn declared_counts_do_not_override_the_lines() {
        let patch = "@@ -1,1 +1,1 @@\n a\n-b\n+c\n d";
        let parsed = parse(patch, DiffStatus::Modified);
        assert_eq!(parsed.hunks[0].lines.len(), 4);
        assert_eq!(parsed.additions, 1);
        assert_eq!(parsed.deletions, 1);
    }

    #[test]
    fn an_added_file_only_has_new_numbers() {
        let patch = "@@ -0,0 +1,2 @@\n+alpha\n+beta";
        let parsed = parse(patch, DiffStatus::Added);
        assert_eq!(parsed.additions, 2);
        assert_eq!(parsed.deletions, 0);
        assert_eq!(parsed.hunks[0].lines[0].old_no, None);
        assert_eq!(parsed.hunks[0].lines[0].new_no, Some(1));
        assert_eq!(parsed.hunks[0].lines[1].new_no, Some(2));
    }

    #[test]
    fn a_patch_without_hunks_falls_back_to_its_status() {
        let patch = "--- a/file\n+++ b/file\nalpha\n    beta\n--- tail";
        let parsed = parse(patch, DiffStatus::Added);
        assert_eq!(parsed.additions, 3);
        assert_eq!(parsed.hunks[0].header, "");
        assert_eq!(parsed.hunks[0].lines[0].old_no, None);
        assert_eq!(parsed.hunks[0].lines[0].text, "alpha");
        assert_eq!(parsed.hunks[0].lines[1].new_no, Some(2));
        assert_eq!(parsed.hunks[0].lines[1].text, "    beta");
        assert_eq!(parsed.hunks[0].lines[2].text, "--- tail");
    }

    #[test]
    fn crlf_and_file_headers_are_tolerated() {
        let patch = "--- a/main.rs\r\n+++ b/main.rs\r\n@@ -1 +1 @@\r\n-old\r\n+new\r\n";
        let parsed = parse(patch, DiffStatus::Modified);
        assert_eq!(parsed.additions, 1);
        assert_eq!(parsed.deletions, 1);
        assert_eq!(parsed.hunks[0].lines[0].text, "old");
        assert_eq!(parsed.hunks[0].lines[1].text, "new");
    }

    #[test]
    fn a_malformed_header_still_parses_the_body() {
        let patch = "@@ nonsense\n-old\n+new";
        let parsed = parse(patch, DiffStatus::Modified);
        assert_eq!(parsed.additions, 1);
        assert_eq!(parsed.deletions, 1);
        assert_eq!(parsed.hunks[0].lines[0].old_no, Some(1));
        assert_eq!(parsed.hunks[0].lines[1].new_no, Some(1));
    }
}
