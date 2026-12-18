//! diff 的卡内渲染：展开态统一 diff 视图
//!
//! 行号与 `+`/`-` 标记保留行色，正文按文件后缀分词着色；认不得的语言整行回落行色，
//! 与接入高亮之前逐字节一致。截断必须发生在分词之前：span 的字节偏移是按截断后的
//! 正文算的

use tui_model::DiffStatus;
use tui_render::{Style, TextNode, TextSpan, WrapMode};
use tui_shell::DiffFile;

use rikka_tui::highlight::{self, Language};
use rikka_tui::text::{truncate, width};

use crate::diff::{DiffLine, HUNK_JOINER, LineWidths, ParsedPatch, line_prefix, line_style, parse};
use crate::i18n::{t, tf};

use super::RowBuilder;
use super::card::Card;
use super::diff_split;

/// 一张卡最多画多少屏幕行；统一视图按逻辑行计，并排视图还计入栏内换行续行
const MAX_DIFF_LINES: usize = 400;
/// 一张卡最多画多少字节的正文；并排视图只算真实内容，不计补白
const MAX_DIFF_BYTES: usize = 32 * 1024;

/// 展开态的一份文件连同解析结果
pub(super) struct DiffRender<'a> {
    pub(super) file: &'a DiffFile,
    pub(super) parsed: ParsedPatch,
}

pub(super) fn diff_renders(diffs: &[DiffFile]) -> Vec<DiffRender<'_>> {
    diffs
        .iter()
        .map(|file| DiffRender {
            file,
            parsed: parse(&file.patch, file.status),
        })
        .collect()
}

impl RowBuilder<'_> {
    /// 展开态：文件头、hunk 头、旧/新行号、每行配色；hunk 之间用省略行连接
    pub(super) fn push_diff_body(
        &self,
        card: &mut Card,
        renders: &[DiffRender<'_>],
        indent: u16,
        budget: u16,
    ) {
        if budget >= diff_split::MIN_WIDTH {
            self.push_split_diff(card, renders, indent, budget);
        } else {
            self.push_unified_diff(card, renders, indent, budget);
        }
    }

    fn push_unified_diff(
        &self,
        card: &mut Card,
        renders: &[DiffRender<'_>],
        indent: u16,
        budget: u16,
    ) {
        let total = row_count(renders);
        let mut sink = Sink::default();
        'files: for render in renders {
            let (adds, dels) = render_counts(render);
            let head = truncate(&file_head(render.file, (adds, dels)), budget);
            if !sink.push(card, TextNode::styled(head, self.theme.accent()), indent) {
                break;
            }
            let widths = LineWidths::of(&render.parsed);
            let language = self.language(highlight::from_path(&render.file.path));
            for (index, hunk) in render.parsed.hunks.iter().enumerate() {
                if index > 0
                    && !sink.push(
                        card,
                        TextNode::styled(HUNK_JOINER, self.theme.dim()),
                        indent,
                    )
                {
                    break 'files;
                }
                if !hunk.header.is_empty() {
                    let header = truncate(&hunk.header, budget);
                    if !sink.push(card, TextNode::styled(header, self.theme.dim()), indent) {
                        break 'files;
                    }
                }
                for line in &hunk.lines {
                    let node = self.diff_line(line, widths, language, budget);
                    if !sink.push(card, node, indent) {
                        break 'files;
                    }
                }
            }
        }
        let truncated = renders.iter().any(|render| render.file.truncated);
        self.push_diff_hint(card, sink.shown, total, false, truncated, indent, budget);
    }

    /// 一行：行首固定段走行色，正文按语言着色后接上
    fn diff_line(
        &self,
        line: &DiffLine,
        widths: LineWidths,
        language: Option<Language>,
        budget: u16,
    ) -> TextNode {
        let prefix = line_prefix(line, widths);
        let style = line_style(&self.theme, line.kind);
        let room = budget.saturating_sub(width(&prefix));
        let body = truncate(&line.text, room);
        let mut spans = vec![TextSpan::new(prefix, style)];
        spans.extend(highlight::spans_or(&body, language, &self.theme, style));
        TextNode::from_spans(spans)
    }

    fn push_split_diff(
        &self,
        card: &mut Card,
        renders: &[DiffRender<'_>],
        indent: u16,
        budget: u16,
    ) {
        let split = diff_split::rows(renders, budget, &self.theme, MAX_DIFF_LINES, self.syntax);
        let total = split.total;
        let more = split.more;
        let mut shown = 0;
        let mut bytes = 0usize;
        for row in split.rows {
            if bytes.saturating_add(row.bytes) > MAX_DIFF_BYTES {
                break;
            }
            bytes = bytes.saturating_add(row.bytes);
            shown += 1;
            card.push(row.node, WrapMode::Truncate, indent);
        }
        let truncated = renders.iter().any(|render| render.file.truncated);
        self.push_diff_hint(card, shown, total, more, truncated, indent, budget);
    }

    #[allow(clippy::too_many_arguments)]
    fn push_diff_hint(
        &self,
        card: &mut Card,
        shown: usize,
        total: usize,
        more: bool,
        truncated: bool,
        indent: u16,
        budget: u16,
    ) {
        if !more && shown >= total {
            return;
        }
        let mut hint = if more {
            t("chat.diff_more").to_owned()
        } else {
            let count = (total - shown).to_string();
            tf("chat.diff_more_lines", &[("count", &count)])
        };
        if truncated {
            hint.push_str(" · ");
            hint.push_str(t("chat.diff_truncated"));
        }
        card.push(
            TextNode::styled(truncate(&hint, budget), self.theme.dim()),
            WrapMode::Truncate,
            indent,
        );
    }

    /// 挂不上工具调用的 diff 仍单独成卡，正文与卡内完全同源
    pub(super) fn diff_card(&mut self, file: &DiffFile) {
        let renders = diff_renders(std::slice::from_ref(file));
        let indent = 2;
        let budget = self.content_columns.saturating_sub(indent);
        let mut card = Card::new(Some(Style::new().bg(self.theme.code_background)));
        self.push_diff_body(&mut card, &renders, indent, budget);
        self.push_card(card, None, false);
    }
}

/// 统一视图的行数与字节预算：过线就停，再往后只报还剩几行
#[derive(Default)]
struct Sink {
    shown: usize,
    bytes: usize,
}

impl Sink {
    fn push(&mut self, card: &mut Card, node: TextNode, indent: u16) -> bool {
        let size = node.text().len();
        if self.shown >= MAX_DIFF_LINES || self.bytes.saturating_add(size) > MAX_DIFF_BYTES {
            return false;
        }
        self.shown += 1;
        self.bytes = self.bytes.saturating_add(size);
        card.push(node, WrapMode::Truncate, indent);
        true
    }
}

pub(super) fn file_head(file: &DiffFile, (adds, dels): (u32, u32)) -> String {
    let mut text = format!("{}{}", t("chat.diff_header"), file.path);
    text.push_str(" · ");
    text.push_str(t(status_key(file.status)));
    text.push_str(&format!(" (+{adds} -{dels})"));
    if file.truncated {
        text.push_str(" · ");
        text.push_str(t("chat.diff_truncated"));
    }
    text
}

pub(super) fn render_counts(render: &DiffRender<'_>) -> (u32, u32) {
    (
        render.file.additions.unwrap_or(render.parsed.additions),
        render.file.deletions.unwrap_or(render.parsed.deletions),
    )
}

/// 展开态的总行数，只数不建字符串，供“还有 N 行”用
fn row_count(renders: &[DiffRender<'_>]) -> usize {
    renders
        .iter()
        .map(|render| {
            1 + render
                .parsed
                .hunks
                .iter()
                .enumerate()
                .map(|(index, hunk)| {
                    usize::from(index > 0) + usize::from(!hunk.header.is_empty()) + hunk.lines.len()
                })
                .sum::<usize>()
        })
        .sum()
}

fn status_key(status: DiffStatus) -> &'static str {
    match status {
        DiffStatus::Added => "chat.diff_added",
        DiffStatus::Deleted => "chat.diff_deleted",
        DiffStatus::Modified => "chat.diff_modified",
    }
}
