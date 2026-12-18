//! 宽列并排 diff：两栏等宽，按行配对，栏内预换行
//!
//! 只有正文预算够宽才走这里；窄列仍退回 `diff.rs` 的统一视图。每一对逻辑行
//! 先分别按栏宽换行，再取两边较高的行数补齐，保证左右同一屏幕行开始，且一栏换行
//! 不会把另一栏挤到下一行
//!
//! 正文按语言分词后只留行号与标记的行色：每行先 highight 一次，物理行按
//! `WrappedText::row_range` 用游标依次裁出自己那一段，补白列单独一段

use std::sync::Arc;

use tui_render::{Style, TextCache, TextNode, TextSpan, WrapMode, WrappedText, sanitize};

use rikka_tui::highlight::{self, Language, SpanCursor};
use rikka_tui::text::{head, truncate, width};
use rikka_tui::theme::Theme;

use crate::diff::{DiffLine, DiffLineKind, HUNK_JOINER, LineWidths, line_style, push_number};

use super::diff::{DiffRender, file_head, render_counts};

/// 正文预算低于这个值时回到统一视图：再窄分两栏，每栏只剩不到 48 列
pub(super) const MIN_WIDTH: u16 = 96;
const COLUMN_SEPARATOR: &str = "│";

/// 并排视图的一屏幕行；`bytes` 只算真实内容，不把补白的空格算进字节预算
pub(super) struct SplitRow {
    pub(super) node: TextNode,
    pub(super) bytes: usize,
}

struct SideText {
    /// 行号与 +/-/空格标记：首行固定，续行用同宽补白对齐
    fixed: String,
    /// 行内容，按剩余栏宽单独换行
    body: String,
    /// 行内容的分词结果，坐标与 `body` 的规范化文本一致
    spans: Vec<TextSpan>,
    style: Style,
}

/// 只保留上限内的屏幕行；`total` 是整份 patch 的屏幕行数，
/// 但统计到 `limit * 2` 就停，此时 `more` 为真、`total` 只是下界
pub(super) struct SplitRows {
    pub(super) rows: Vec<SplitRow>,
    pub(super) total: usize,
    pub(super) more: bool,
}

pub(super) fn rows(
    renders: &[DiffRender<'_>],
    width: u16,
    theme: &Theme,
    limit: usize,
    syntax: bool,
) -> SplitRows {
    let count_limit = limit.saturating_mul(2);
    let column = width.saturating_sub(1) / 2;
    let mut cache = TextCache::new();
    let mut out = SplitRows {
        rows: Vec::new(),
        total: 0,
        more: false,
    };
    'files: for (index, render) in renders.iter().enumerate() {
        if out.total >= count_limit {
            out.more = true;
            break;
        }
        if index > 0 {
            push_blank(&mut out, width, limit);
        }
        let (adds, dels) = render_counts(render);
        push_full(
            &mut out,
            &file_head(render.file, (adds, dels)),
            theme.accent(),
            width,
            limit,
        );
        let widths = LineWidths::of(&render.parsed);
        let language = if syntax {
            highlight::from_path(&render.file.path)
        } else {
            None
        };
        for (hunk_index, hunk) in render.parsed.hunks.iter().enumerate() {
            if out.total >= count_limit
                && (hunk_index > 0 || !hunk.header.is_empty() || !hunk.lines.is_empty())
            {
                out.more = true;
                break 'files;
            }
            if hunk_index > 0 {
                push_full(&mut out, HUNK_JOINER, theme.dim(), width, limit);
            }
            if !hunk.header.is_empty() {
                push_full(&mut out, &hunk.header, theme.dim(), width, limit);
            }
            let remaining = count_limit.saturating_sub(out.total);
            let (pairs, more) = pair_lines(&hunk.lines, remaining);
            out.more |= more;
            for (left, right) in pairs {
                if out.total >= count_limit {
                    out.more = true;
                    break 'files;
                }
                push_pair(
                    &mut out, &mut cache, left, right, widths, language, column, theme, limit,
                );
            }
        }
    }
    out
}

/// 一条左右配对；某侧可以为空，表示另一边没有对应行
type LinePair<'a> = (Option<&'a DiffLine>, Option<&'a DiffLine>);

/// 只配到 `max` 对；还有剩余行时第二个返回值为真
fn pair_lines(lines: &[DiffLine], max: usize) -> (Vec<LinePair<'_>>, bool) {
    let mut pairs = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if pairs.len() >= max {
            return (pairs, true);
        }
        match lines[index].kind {
            DiffLineKind::Context => {
                pairs.push((Some(&lines[index]), Some(&lines[index])));
                index += 1;
            }
            DiffLineKind::Add => {
                pairs.push((None, Some(&lines[index])));
                index += 1;
            }
            DiffLineKind::Del => {
                let left_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Del {
                    index += 1;
                }
                let left_end = index;
                let right_start = index;
                while index < lines.len() && lines[index].kind == DiffLineKind::Add {
                    index += 1;
                }
                let right_end = index;
                let lefts = &lines[left_start..left_end];
                let rights = &lines[right_start..right_end];
                for offset in 0..lefts.len().max(rights.len()) {
                    if pairs.len() >= max {
                        return (pairs, true);
                    }
                    pairs.push((lefts.get(offset), rights.get(offset)));
                }
            }
        }
    }
    (pairs, false)
}

#[allow(clippy::too_many_arguments)]
fn push_pair(
    out: &mut SplitRows,
    cache: &mut TextCache,
    left: Option<&DiffLine>,
    right: Option<&DiffLine>,
    widths: LineWidths,
    language: Option<Language>,
    column: u16,
    theme: &Theme,
    limit: usize,
) {
    let left_side = left.map(|line| side_parts(line, widths, true, language, theme));
    let right_side = right.map(|line| side_parts(line, widths, false, language, theme));
    let left_wrapped = left_side
        .as_ref()
        .map(|side| wrap_body(cache, side, column));
    let right_wrapped = right_side
        .as_ref()
        .map(|side| wrap_body(cache, side, column));
    let height = wrapped_height(&left_wrapped)
        .max(wrapped_height(&right_wrapped))
        .max(1);
    out.total = out.total.saturating_add(usize::from(height));
    let remaining = limit.saturating_sub(out.rows.len());
    if remaining == 0 {
        return;
    }
    // 游标只前进：物理行按字节顺序往下走，跨行的那一段尾巴留给下一行
    let mut left_cursor = left_side.as_ref().map(|side| SpanCursor::new(&side.spans));
    let mut right_cursor = right_side.as_ref().map(|side| SpanCursor::new(&side.spans));
    for index in 0..height.min(u16::try_from(remaining).unwrap_or(u16::MAX)) {
        let (left_cell, left_bytes) = cell_spans(
            left_side.as_ref(),
            left_cursor.as_mut(),
            &left_wrapped,
            index,
            column,
        );
        let (right_cell, right_bytes) = cell_spans(
            right_side.as_ref(),
            right_cursor.as_mut(),
            &right_wrapped,
            index,
            column,
        );
        let bytes = left_bytes.saturating_add(right_bytes).saturating_add(1);
        let mut spans = left_cell;
        spans.push(TextSpan::new(COLUMN_SEPARATOR, theme.dim()));
        spans.extend(right_cell);
        out.rows.push(SplitRow {
            node: TextNode::from_spans(spans),
            bytes,
        });
    }
}

/// 一栏的一屏幕行：固定前缀 + 本行的正文片段 + 补白，总宽正好是栏宽
fn cell_spans(
    side: Option<&SideText>,
    cursor: Option<&mut SpanCursor<'_>>,
    wrapped: &Option<Arc<WrappedText>>,
    index: u16,
    column: u16,
) -> (Vec<TextSpan>, usize) {
    let Some(side) = side else {
        return (
            vec![TextSpan::new(
                " ".repeat(usize::from(column)),
                Style::default(),
            )],
            0,
        );
    };
    let mut spans = Vec::new();
    let mut used = 0u16;
    let mut bytes = 0usize;
    let fixed = if index == 0 {
        side.fixed.clone()
    } else {
        " ".repeat(usize::from(width(&side.fixed)))
    };
    if !fixed.is_empty() {
        used = width(&fixed);
        bytes = if index == 0 { fixed.len() } else { 0 };
        spans.push(TextSpan::new(fixed, side.style));
    }
    let range = wrapped
        .as_ref()
        .and_then(|wrapped| wrapped.row_range(usize::from(index)));
    if let (Some(cursor), Some(range)) = (cursor, range) {
        for span in cursor.clip(range) {
            bytes = bytes.saturating_add(span.text.len());
            used = used.saturating_add(width(&span.text));
            spans.push(span);
        }
    }
    if used < column {
        spans.push(TextSpan::new(
            " ".repeat(usize::from(column - used)),
            Style::default(),
        ));
    } else {
        spans = trim_to(spans, column);
    }
    (spans, bytes)
}

/// 极窄栏里固定前缀加正文可能超过栏宽：按列宽剪掉尾巴，分隔线才不会漂
fn trim_to(spans: Vec<TextSpan>, column: u16) -> Vec<TextSpan> {
    let mut left = column;
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        if left == 0 {
            break;
        }
        let span_width = width(&span.text);
        if span_width <= left {
            left -= span_width;
            out.push(span);
        } else {
            out.push(TextSpan::new(head(&span.text, left), span.style));
            left = 0;
        }
    }
    out
}

fn side_parts(
    line: &DiffLine,
    widths: LineWidths,
    left: bool,
    language: Option<Language>,
    theme: &Theme,
) -> SideText {
    let mut fixed = String::new();
    if left {
        if widths.old > 0 {
            push_number(&mut fixed, line.old_no, widths.old);
            fixed.push(' ');
        }
        fixed.push(if line.kind == DiffLineKind::Del {
            '-'
        } else {
            ' '
        });
    } else {
        if widths.new > 0 {
            push_number(&mut fixed, line.new_no, widths.new);
            fixed.push(' ');
        }
        fixed.push(if line.kind == DiffLineKind::Add {
            '+'
        } else {
            ' '
        });
    }
    let style = line_style(theme, line.kind);
    SideText {
        fixed,
        body: line.text.clone(),
        spans: highlight::spans_or(&line.text, language, theme, style),
        style,
    }
}

fn wrap_body(cache: &mut TextCache, side: &SideText, column: u16) -> Arc<WrappedText> {
    let width = column.saturating_sub(width(&side.fixed)).max(1);
    cache.wrap(&side.body, width, WrapMode::Wrap)
}

fn wrapped_height(wrapped: &Option<Arc<WrappedText>>) -> u16 {
    wrapped.as_ref().map_or(0, |wrapped| wrapped.height())
}

fn push_full(out: &mut SplitRows, text: &str, style: Style, width: u16, limit: usize) {
    out.total = out.total.saturating_add(1);
    if out.rows.len() < limit {
        out.rows.push(full_row(text, style, width));
    }
}

fn push_blank(out: &mut SplitRows, width: u16, limit: usize) {
    out.total = out.total.saturating_add(1);
    if out.rows.len() < limit {
        out.rows.push(blank_row(width));
    }
}

fn full_row(text: &str, style: Style, width: u16) -> SplitRow {
    let mut text = sanitize(text);
    text.retain(|ch| ch != '\n');
    let text = truncate(&text, width);
    let bytes = text.len();
    SplitRow {
        node: TextNode::styled(text, style),
        bytes,
    }
}

/// 文件之间的空行也要铺满卡片底色；空字符串会被 Card 跳过，所以用空格行
fn blank_row(width: u16) -> SplitRow {
    SplitRow {
        node: TextNode::styled(" ".repeat(usize::from(width)), Style::default()),
        bytes: 0,
    }
}
