//! 流式 Markdown → 文本块。只产出可换行的 `TextNode`，布局交给 render
//!
//! 配色：行内代码取浅绿且不铺底，无序列表符号取天蓝，标题与强调取浅棕；围栏代码块
//! 保持正文色，只铺底色。链接色压过强调色，强调色压过引用色
//!
//! 表格画成带外框与行线的网格；列宽先按整表最宽单元格取，超出可用列数就收窄并把
//! 单元格内折行（优先断空格，CJK 逐字）
//! 行内公式由调用方提供的解析器取线性化文本（通常是媒体 worker 的缓存结果），
//! 本模块不解析公式；块级公式交给媒体行

use std::sync::Arc;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use tui_render::{Style, TextCache, TextNode, TextSpan, WrapMode};
use unicode_width::UnicodeWidthStr;

use crate::highlight::{self, Language};
use crate::i18n::t;
use crate::theme::Theme;

/// 过长的行内公式直接回落源码，不进入 worker 队列
const MAX_INLINE_MATH_CHARS: usize = 512;

#[derive(Debug, Clone)]
pub enum MarkdownBlock {
    Text {
        node: TextNode,
        wrap: WrapMode,
        spacing: u16,
    },
    /// 围栏代码块：正文不带尾巴空行，底色交给卡片；`lang` 是围栏标签认出来的语言，
    /// 认不得就是 `None`，卡片按正文色铺
    Code {
        node: TextNode,
        lang: Option<Language>,
    },
    Math {
        source: Arc<str>,
        spacing: u16,
    },
    Mermaid {
        source: Arc<str>,
        spacing: u16,
    },
}

pub fn render_markdown(
    text: &str,
    theme: &Theme,
    columns: u16,
    inline_math: &mut dyn FnMut(&str) -> Option<String>,
) -> Vec<MarkdownBlock> {
    let mut builder = Builder::new(*theme, columns, inline_math);
    for event in Parser::new_ext(
        text,
        Options::ENABLE_TABLES
            | Options::ENABLE_STRIKETHROUGH
            | Options::ENABLE_TASKLISTS
            | Options::ENABLE_MATH,
    ) {
        builder.event(event);
    }
    builder.finish()
}

struct Builder<'a> {
    theme: Theme,
    /// 表格可用列数：整表（含边框）不超过它，超出就收窄列宽并折行
    columns: u16,
    inline_math: &'a mut dyn FnMut(&str) -> Option<String>,
    blocks: Vec<MarkdownBlock>,
    spans: Vec<TextSpan>,
    bold: usize,
    italic: usize,
    heading: Option<u8>,
    link: Option<String>,
    quote: bool,
    list_depth: usize,
    /// 每个未闭合列表的下一个条目前缀；嵌套列表结束后自然回到外层
    list_prefixes: Vec<String>,
    /// 与列表项一一对应；条目结束即弹出
    items: Vec<ItemState>,
    table: Option<TableState>,
    code: Option<CodeState>,
}

struct CodeState {
    mermaid: bool,
    lang: Option<Language>,
    text: String,
}

struct TableState {
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
    aligns: Vec<Alignment>,
}

/// 一个未闭合的列表项：悬挂缩进取内容起始列，判断这一项是否已经出过正文
struct ItemState {
    hang: u16,
    emitted: bool,
}

impl<'a> Builder<'a> {
    fn new(
        theme: Theme,
        columns: u16,
        inline_math: &'a mut dyn FnMut(&str) -> Option<String>,
    ) -> Self {
        Self {
            theme,
            columns,
            inline_math,
            blocks: Vec::new(),
            spans: Vec::new(),
            bold: 0,
            italic: 0,
            heading: None,
            link: None,
            quote: false,
            list_depth: 0,
            list_prefixes: Vec::new(),
            items: Vec::new(),
            table: None,
            code: None,
        }
    }

    fn event(&mut self, event: Event<'_>) {
        if self.code.is_some() {
            match event {
                Event::Text(text) => {
                    if let Some(code) = self.code.as_mut() {
                        code.text.push_str(&text);
                    }
                }
                Event::End(TagEnd::CodeBlock) => {
                    if let Some(code) = self.code.take() {
                        self.finish_code(code, true);
                    }
                }
                _ => {}
            }
            return;
        }
        if matches!(event, Event::End(TagEnd::Table)) {
            if let Some(state) = self.table.take() {
                self.table_blocks(state);
            }
            return;
        }
        if let Some(state) = self.table.as_mut() {
            Self::table_event(&event, state);
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.push_text(&text),
            // 行内代码只换字色，不铺底：底色会把正文切出一块块补丁，打断阅读
            Event::Code(text) => {
                let style = self.style().fg(self.theme.code);
                self.spans.push(TextSpan::new(text.to_string(), style));
            }
            Event::SoftBreak => self.push_text(" "),
            Event::HardBreak => self.push_text("\n"),
            Event::Rule => {
                self.flush(1);
                self.blocks.push(MarkdownBlock::Text {
                    node: TextNode::styled("─".repeat(12), self.theme.dim()),
                    wrap: WrapMode::Wrap,
                    spacing: 1,
                });
            }
            Event::InlineMath(text) => self.inline_math(&text),
            Event::DisplayMath(text) => {
                self.flush(0);
                self.blocks.push(MarkdownBlock::Math {
                    source: Arc::from(text.trim()),
                    spacing: 1,
                });
            }
            Event::Html(_) | Event::InlineHtml(_) | Event::FootnoteReference(_) => {}
            Event::TaskListMarker(checked) => {
                self.push_text(if checked { "[x] " } else { "[ ] " });
            }
        }
    }

    fn inline_math(&mut self, source: &str) {
        let source = source.trim();
        if source.chars().count() <= MAX_INLINE_MATH_CHARS
            && let Some(text) = (self.inline_math)(source)
        {
            let style = self.style();
            self.spans.push(TextSpan::new(format!(" {text} "), style));
            return;
        }
        self.spans
            .push(TextSpan::new(format!(" ${source}$ "), self.theme.dim()));
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.heading = Some(level as u8);
                let marker = "#".repeat(level as usize);
                self.push_text(&format!("{marker} "));
            }
            Tag::Strong => self.bold += 1,
            Tag::Emphasis => self.italic += 1,
            Tag::CodeBlock(kind) => {
                self.bold = 0;
                self.italic = 0;
                self.spans.clear();
                // 围栏标签只取第一个词：`mermaid` 交给媒体块，其余认成语言
                let info = match &kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_owned()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                let mermaid = info.eq_ignore_ascii_case("mermaid");
                self.code = Some(CodeState {
                    mermaid,
                    lang: (!mermaid).then(|| highlight::from_tag(&info)).flatten(),
                    text: String::new(),
                });
            }
            Tag::Link { dest_url, .. } => self.link = Some(dest_url.to_string()),
            Tag::Image { dest_url, .. } => {
                self.push_text(t("chat.image"));
                self.link = Some(dest_url.to_string());
            }
            Tag::List(numbering) => {
                // 嵌套列表另起一段，首项不再并进父项文本
                self.flush(0);
                self.list_depth += 1;
                self.list_prefixes.push(match numbering {
                    Some(start) => format!("{start}. "),
                    None => "• ".to_owned(),
                });
            }
            Tag::Item => {
                let indent = "  ".repeat(self.list_depth.saturating_sub(1));
                let prefix = self
                    .list_prefixes
                    .last()
                    .cloned()
                    .unwrap_or_else(|| "• ".to_owned());
                let hang = u16::try_from(
                    UnicodeWidthStr::width(indent.as_str())
                        .saturating_add(UnicodeWidthStr::width(prefix.as_str())),
                )
                .unwrap_or(u16::MAX);
                self.items.push(ItemState {
                    hang,
                    emitted: false,
                });
                if !indent.is_empty() {
                    self.push_text(&indent);
                }
                // 只有无序符号染色；编号列表的 `1. ` 跟正文同色
                let style = if prefix.starts_with('•') {
                    self.style().fg(self.theme.bullet)
                } else {
                    self.style()
                };
                self.spans.push(TextSpan::new(prefix, style));
                if let Some(prefix) = self.list_prefixes.last_mut()
                    && let Some(value) = prefix.trim_end_matches(". ").parse::<u64>().ok()
                {
                    *prefix = format!("{}. ", value + 1);
                }
            }
            Tag::BlockQuote(_) => {
                self.quote = true;
                self.push_text("│ ");
            }
            Tag::Table(aligns) => {
                self.table = Some(TableState {
                    rows: Vec::new(),
                    row: Vec::new(),
                    cell: String::new(),
                    aligns,
                });
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(1),
            TagEnd::Heading(_) => {
                self.heading = None;
                self.flush(1);
            }
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Link => {
                if let Some(url) = self.link.take()
                    && !url.is_empty()
                {
                    self.spans
                        .push(TextSpan::new(format!(" ({url})"), self.theme.dim()));
                }
            }
            TagEnd::Image => {
                if let Some(url) = self.link.take()
                    && !url.is_empty()
                {
                    self.spans
                        .push(TextSpan::new(format!(" ({url})"), self.theme.dim()));
                }
            }
            TagEnd::List(_) => {
                self.list_depth = self.list_depth.saturating_sub(1);
                self.list_prefixes.pop();
                if !self.spans.is_empty() {
                    self.flush(1);
                } else if self.list_depth == 0 {
                    // 列表项之间用 spacing 0 收紧，尾空行只能补在最后一行上；
                    // 此时 spans 已空，再 flush 不会留下任何行
                    if let Some(MarkdownBlock::Text { spacing, .. }) = self.blocks.last_mut() {
                        *spacing = (*spacing).max(1);
                    }
                }
            }
            TagEnd::Item => {
                self.flush(0);
                self.items.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.quote = false;
                self.flush(1);
            }
            TagEnd::Table => {
                if let Some(state) = self.table.take() {
                    self.table_blocks(state);
                }
            }
            _ => {}
        }
    }

    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.spans
            .push(TextSpan::new(text.to_owned(), self.style()));
    }

    fn style(&self) -> Style {
        let mut style = self.theme.body();
        // 引用先上底色，标题与强调再压过去；链接最后覆盖，最外层的语义最具体
        if self.quote {
            style = style.fg(self.theme.muted).italic();
        }
        if self.heading.is_some() {
            style = style.fg(self.theme.markup).bold();
        }
        if self.bold > 0 || self.italic > 0 {
            style = style.fg(self.theme.markup);
        }
        if self.bold > 0 {
            style = style.bold();
        }
        if self.italic > 0 {
            style = style.italic();
        }
        if self.link.is_some() {
            style = style.underline().fg(self.theme.user);
        }
        style
    }

    fn flush(&mut self, spacing: u16) {
        if self.spans.is_empty() {
            return;
        }
        // 同一项的后续段落不带符号，补一段内容列宽的空格；悬挂缩进把续行也对到同一列
        let hang = self.items.last().map_or(0, |item| item.hang);
        let indent = self
            .items
            .last()
            .is_some_and(|item| item.emitted && item.hang > 0);
        if indent {
            let style = self.style();
            self.spans
                .insert(0, TextSpan::new(" ".repeat(usize::from(hang)), style));
        }
        if let Some(item) = self.items.last_mut() {
            item.emitted = true;
        }
        let spans = take_spans(&mut self.spans);
        self.blocks.push(MarkdownBlock::Text {
            node: TextNode::from_spans(spans).hang(hang),
            wrap: WrapMode::Wrap,
            spacing,
        });
    }

    fn finish_code(&mut self, code: CodeState, closed: bool) {
        // 围栏内容自带收尾换行；留着会让卡片多出一行空底色
        let text = code.text.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            return;
        }
        if code.mermaid && closed {
            let source = text.trim();
            if !source.is_empty() {
                self.blocks.push(MarkdownBlock::Mermaid {
                    source: Arc::from(source),
                    spacing: 1,
                });
                return;
            }
        }
        self.blocks.push(MarkdownBlock::Code {
            node: TextNode::styled(text, self.theme.body()),
            lang: code.lang,
        });
    }

    fn finish(mut self) -> Vec<MarkdownBlock> {
        if let Some(code) = self.code.take() {
            self.finish_code(code, false);
        }
        if self.spans.is_empty() {
            return self.blocks;
        }
        self.flush(1);
        self.blocks
    }

    fn table_event(event: &Event<'_>, state: &mut TableState) {
        match event {
            Event::Start(Tag::TableCell) => state.cell.clear(),
            Event::End(TagEnd::TableCell) => {
                let cell = std::mem::take(&mut state.cell);
                state.row.push(cell.trim().to_owned());
            }
            Event::End(TagEnd::TableRow) => {
                let row = std::mem::take(&mut state.row);
                if !row.is_empty() {
                    state.rows.push(row);
                }
            }
            Event::End(TagEnd::TableHead) => {
                let row = std::mem::take(&mut state.row);
                if !row.is_empty() {
                    state.rows.push(row);
                }
            }
            Event::Text(text) | Event::Code(text) => state.cell.push_str(text),
            _ => {}
        }
    }

    fn table_blocks(&mut self, state: TableState) {
        let columns = state.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let mut natural = vec![0usize; columns];
        for row in &state.rows {
            for (index, cell) in row.iter().enumerate() {
                natural[index] = natural[index].max(UnicodeWidthStr::width(cell.as_str()));
            }
        }
        let widths = fit_widths(&natural, usize::from(self.columns));
        let aligns = (0..columns)
            .map(|index| state.aligns.get(index).copied().unwrap_or(Alignment::None))
            .collect::<Vec<_>>();
        let border = self.theme.border();
        let header = self.theme.body().bold();
        let body = self.theme.body();
        let mut cache = TextCache::default();

        let mut lines = vec![border_line(('┌', '┬', '┐'), &widths, border)];
        if let Some(row) = state.rows.first() {
            let cells = wrapped_row(row, &widths, &mut cache);
            lines.extend(cell_lines(&cells, &widths, &aligns, border, header));
        }
        for row in state.rows.iter().skip(1) {
            lines.push(border_line(('├', '┼', '┤'), &widths, border));
            let cells = wrapped_row(row, &widths, &mut cache);
            lines.extend(cell_lines(&cells, &widths, &aligns, border, body));
        }
        lines.push(border_line(('└', '┴', '┘'), &widths, border));

        let mut spans = Vec::new();
        for (index, line) in lines.into_iter().enumerate() {
            if index > 0 {
                push_segment(&mut spans, "\n", border);
            }
            for (text, style) in line {
                push_segment(&mut spans, &text, style);
            }
        }
        self.blocks.push(MarkdownBlock::Text {
            node: TextNode::from_spans(spans),
            wrap: WrapMode::NoWrap,
            spacing: 1,
        });
    }
}

/// 表格总宽 = 各列内容宽 + 每列两侧内边距 + 竖线；超出可用列数时统一收窄，
/// 每列至少一格（放得下双宽字时至少两格），余量再补给还没吃满的列
fn fit_widths(natural: &[usize], available: usize) -> Vec<usize> {
    let columns = natural.len();
    if columns == 0 {
        return Vec::new();
    }
    let overhead = columns * 3 + 1;
    let total: usize = natural.iter().sum::<usize>() + overhead;
    if total <= available {
        return natural.to_vec();
    }
    let budget = available.saturating_sub(overhead);
    let min = if budget >= columns * 2 { 2 } else { 1 };
    if budget <= columns * min {
        return vec![min; columns];
    }
    let max = natural.iter().copied().max().unwrap_or(min).max(min);
    let (mut low, mut high) = (min, max);
    while low < high {
        let mid = (low + high).div_ceil(2);
        let sum: usize = natural.iter().map(|&width| width.clamp(min, mid)).sum();
        if sum <= budget {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut widths: Vec<usize> = natural.iter().map(|&width| width.clamp(min, low)).collect();
    let mut sum: usize = widths.iter().sum();
    while sum < budget {
        let mut grew = false;
        for (index, width) in widths.iter_mut().enumerate() {
            if sum == budget {
                break;
            }
            if *width < natural[index] {
                *width += 1;
                sum += 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    widths
}

/// 按列宽把一行单元格折断：断点与正文同一条规则（优先空格，CJK 逐字），空单元格占一行
fn wrapped_row(row: &[String], widths: &[usize], cache: &mut TextCache) -> Vec<Vec<String>> {
    widths
        .iter()
        .enumerate()
        .map(|(index, width)| {
            let text = row.get(index).map_or("", String::as_str);
            let width = u16::try_from(*width).unwrap_or(u16::MAX).max(1);
            let wrapped = cache.wrap(text, width, WrapMode::Wrap);
            (0..wrapped.line_count())
                .map(|line| wrapped.line(line).unwrap_or_default())
                .collect()
        })
        .collect()
}

/// 一条横线：左外框、列间交叉、右外框三个字形，列宽两侧各加一格
fn border_line(edges: (char, char, char), widths: &[usize], style: Style) -> Vec<(String, Style)> {
    let mut text = String::new();
    text.push(edges.0);
    for (index, width) in widths.iter().enumerate() {
        text.extend(std::iter::repeat_n('─', width + 2));
        if index + 1 < widths.len() {
            text.push(edges.1);
        }
    }
    text.push(edges.2);
    vec![(text, style)]
}

/// 一个逻辑行折出来的全部物理行：每格左右各留一格，竖线走边框色
fn cell_lines(
    cells: &[Vec<String>],
    widths: &[usize],
    aligns: &[Alignment],
    border: Style,
    cell: Style,
) -> Vec<Vec<(String, Style)>> {
    let height = cells.iter().map(Vec::len).max().unwrap_or(0).max(1);
    (0..height)
        .map(|line| {
            let mut segments = Vec::with_capacity(widths.len() * 2 + 1);
            segments.push(("│".to_owned(), border));
            for (index, width) in widths.iter().enumerate() {
                let text = cells
                    .get(index)
                    .and_then(|lines| lines.get(line))
                    .map_or("", String::as_str);
                let align = aligns.get(index).copied().unwrap_or(Alignment::None);
                segments.push((format!(" {} ", pad_cell(text, *width, align)), cell));
                segments.push(("│".to_owned(), border));
            }
            segments
        })
        .collect()
}

/// 按显示宽度补空格；单元格已按列宽折过行，这里只做对齐
fn pad_cell(text: &str, width: usize, align: Alignment) -> String {
    let pad = width.saturating_sub(UnicodeWidthStr::width(text));
    let (left, right) = match align {
        Alignment::Right => (pad, 0),
        Alignment::Center => (pad / 2, pad - pad / 2),
        Alignment::Left | Alignment::None => (0, pad),
    };
    let mut out = String::with_capacity(text.len() + pad);
    out.extend(std::iter::repeat_n(' ', left));
    out.push_str(text);
    out.extend(std::iter::repeat_n(' ', right));
    out
}

fn push_segment(spans: &mut Vec<TextSpan>, text: &str, style: Style) {
    if let Some(last) = spans.last_mut()
        && last.style == style
    {
        last.text.push_str(text);
        return;
    }
    spans.push(TextSpan::new(text, style));
}

fn take_spans(spans: &mut Vec<TextSpan>) -> Vec<TextSpan> {
    std::mem::take(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用解析器：模拟 worker 的线性化结果；表格按 120 列排
    fn render(text: &str) -> Vec<MarkdownBlock> {
        render_width(text, 120)
    }

    fn render_width(text: &str, columns: u16) -> Vec<MarkdownBlock> {
        let mut resolve = |source: &str| tui_media::math::linearize(source).ok();
        render_markdown(text, &Theme::default(), columns, &mut resolve)
    }

    fn text_blocks(blocks: &[MarkdownBlock]) -> Vec<&str> {
        blocks
            .iter()
            .filter_map(|block| match block {
                MarkdownBlock::Text { node, .. } | MarkdownBlock::Code { node, .. } => {
                    Some(node.text())
                }
                MarkdownBlock::Math { .. } | MarkdownBlock::Mermaid { .. } => None,
            })
            .collect()
    }

    /// 第一个代码块的语言；`text` 标签与认不得的标签都算 `None`
    fn code_lang(blocks: &[MarkdownBlock]) -> Option<Language> {
        blocks.iter().find_map(|block| match block {
            MarkdownBlock::Code { lang, .. } => *lang,
            _ => None,
        })
    }

    #[test]
    fn paragraphs_lists_and_code_become_blocks() {
        let blocks = render("hello **bold**\n\n- one\n- two\n\n```\nfn main() {}\n```");
        assert!(blocks.len() >= 4);
        let texts = text_blocks(&blocks);
        assert!(texts[0].contains("hello"));
        assert!(texts.iter().any(|text| text.contains("fn main")));
        assert!(
            blocks
                .iter()
                .any(|block| matches!(block, MarkdownBlock::Code { .. }))
        );
    }

    #[test]
    fn a_code_block_drops_the_trailing_newline_of_its_fence() {
        let blocks = render("```\nfetch a\npush b\n```");
        let code = blocks
            .iter()
            .find_map(|block| match block {
                MarkdownBlock::Code { node, .. } => Some(node.text()),
                _ => None,
            })
            .expect("fenced block");
        assert_eq!(code, "fetch a\npush b");
    }

    #[test]
    fn a_table_becomes_a_boxed_grid() {
        let blocks = render("| a | b |\n|---|---|\n| 1 | 22 |\n");
        let text = text_blocks(&blocks).join("");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "┌───┬────┐",
                "│ a │ b  │",
                "├───┼────┤",
                "│ 1 │ 22 │",
                "└───┴────┘"
            ]
        );
    }

    #[test]
    fn a_long_cell_wraps_to_the_available_columns() {
        let source = "| 序号 | 说明 |\n|---|---|\n| 01 | 这是一段很长很长的说明文字，需要在单元格里折成好几行 |\n";
        let blocks = render_width(source, 30);
        let text = text_blocks(&blocks).join("");
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.len() >= 6, "{text}");
        let width = UnicodeWidthStr::width(lines[0]);
        assert!(width <= 30, "{width}: {text}");
        for line in &lines {
            assert_eq!(UnicodeWidthStr::width(*line), width, "{text}");
        }
        assert!(
            lines[0].starts_with('┌') && lines[0].ends_with('┐'),
            "{text}"
        );
        assert!(
            lines.last().is_some_and(|line| line.starts_with('└')),
            "{text}"
        );
    }

    #[test]
    fn an_unbreakable_token_wraps_instead_of_overflowing() {
        let source = "| id | url |\n|---|---|\n| 1 | https://example.com/a/very/long/path |\n";
        let blocks = render_width(source, 24);
        let text = text_blocks(&blocks).join("");
        for line in text.lines() {
            assert!(UnicodeWidthStr::width(line) <= 24, "{text}");
        }
        assert!(text.lines().count() >= 5, "{text}");
    }

    #[test]
    fn table_cells_pad_wide_glyphs_and_follow_alignment() {
        let blocks = render("| 名称 | 值 |\n|:---|--:|\n| 中文 | 1 |\n");
        let text = text_blocks(&blocks).join("");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "┌──────┬────┐",
                "│ 名称 │ 值 │",
                "├──────┼────┤",
                "│ 中文 │  1 │",
                "└──────┴────┘"
            ]
        );
    }

    #[test]
    fn a_rule_is_its_own_block() {
        let blocks = render("before\n\n---\n\nafter\n");
        let texts = text_blocks(&blocks);
        assert!(texts.contains(&"────────────"), "{texts:?}");
        assert!(
            texts.contains(&"after"),
            "rule must not prefix the next paragraph: {texts:?}"
        );
    }

    #[test]
    fn nested_lists_keep_the_outer_numbering() {
        let blocks = render("1. one\n   - a\n   - b\n2. two\n");
        let texts = text_blocks(&blocks);
        assert!(texts.contains(&"1. one"), "{texts:?}");
        assert!(texts.contains(&"  • a"), "{texts:?}");
        assert!(texts.contains(&"  • b"), "{texts:?}");
        assert!(texts.contains(&"2. two"), "{texts:?}");
    }

    #[test]
    fn list_items_hang_their_continuation_lines_under_the_text() {
        let blocks = render("1. ordered\n\n- bullet\n\n- [ ] task\n");
        let hang_of = |marker: &str| {
            blocks
                .iter()
                .find_map(|block| match block {
                    MarkdownBlock::Text { node, .. } if node.text().starts_with(marker) => {
                        Some(node.hang_width())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {marker}"))
        };
        assert_eq!(hang_of("1. "), 3, "编号宽度进悬挂列");
        assert_eq!(hang_of("• "), 2);
        assert_eq!(hang_of("• [ ] "), 2, "任务标记不影响悬挂列");
    }

    #[test]
    fn nested_list_items_hang_past_their_own_marker() {
        let blocks = render("- outer\n  - inner\n");
        let inner = blocks
            .iter()
            .find_map(|block| match block {
                MarkdownBlock::Text { node, .. } if node.text().starts_with("  • inner") => {
                    Some(node.hang_width())
                }
                _ => None,
            })
            .expect("nested item");
        assert_eq!(inner, 4);
    }

    #[test]
    fn a_later_paragraph_of_a_list_item_starts_at_the_content_column() {
        let blocks = render("1. one\n\n   two long paragraph\n\n2. three\n");
        let second = blocks
            .iter()
            .find_map(|block| match block {
                MarkdownBlock::Text { node, .. } if node.text().starts_with("   two") => Some(node),
                _ => None,
            })
            .expect("second paragraph");
        assert_eq!(second.hang_width(), 3);
        assert!(
            second.text().starts_with("   two long paragraph"),
            "{}",
            second.text()
        );
    }

    #[test]
    fn inline_math_linearizes_and_falls_back_to_source() {
        let blocks = render("能量 $E=mc^2$ 结束");
        let text = text_blocks(&blocks).join("");
        assert!(text.contains("E = mc²"), "{text}");

        let blocks = render(r"坏公式 $\frac$ 结束");
        let text = text_blocks(&blocks).join("");
        assert!(text.contains(r"$\frac$"), "{text}");
    }

    #[test]
    fn unresolved_inline_math_stays_dim_source_and_does_not_block_the_paragraph() {
        let mut pending = |_: &str| None;
        let blocks = render_markdown("能量 $E=mc^2$ 结束", &Theme::default(), 120, &mut pending);
        let text = text_blocks(&blocks).join("");
        assert!(text.contains("$E=mc^2$"), "{text}");
        assert!(text.contains("能量") && text.contains("结束"), "{text}");
    }

    #[test]
    fn display_math_becomes_a_media_block() {
        let blocks = render("前\n\n$$\\frac{a}{b}$$\n\n后");
        let math = blocks
            .iter()
            .find_map(|block| match block {
                MarkdownBlock::Math { source, .. } => Some(source.as_ref()),
                MarkdownBlock::Text { .. }
                | MarkdownBlock::Code { .. }
                | MarkdownBlock::Mermaid { .. } => None,
            })
            .expect("display math must be its own block");
        assert_eq!(math, r"\frac{a}{b}");
    }

    #[test]
    fn mermaid_fences_become_media_blocks_case_insensitively() {
        let blocks = render("```Mermaid\nflowchart LR\n  A --> B\n```");
        let source = blocks
            .iter()
            .find_map(|block| match block {
                MarkdownBlock::Mermaid { source, .. } => Some(source.as_ref()),
                MarkdownBlock::Text { .. }
                | MarkdownBlock::Code { .. }
                | MarkdownBlock::Math { .. } => None,
            })
            .expect("mermaid fence must be its own block");
        assert!(source.contains("flowchart LR"), "{source}");
        assert!(source.contains("A --> B"), "{source}");
    }

    #[test]
    fn other_fences_stay_textual() {
        let blocks = render("```rust\nfn main() {}\n```");
        assert!(
            text_blocks(&blocks)
                .iter()
                .any(|text| text.contains("fn main"))
        );
    }

    /// 围栏标签留下来给卡片分词；认不得的标签与 `text` 一律 `None`
    #[test]
    fn a_fence_keeps_the_language_of_its_tag() {
        let lang_of = |source: &str| code_lang(&render(source));
        assert_eq!(lang_of("```rust\nfn main() {}\n```"), Some(Language::Rust));
        assert_eq!(
            lang_of("```rs ignore\nfn main() {}\n```"),
            Some(Language::Rust)
        );
        assert_eq!(lang_of("```Python\nx = 1\n```"), Some(Language::Python));
        assert_eq!(lang_of("```text\nplain\n```"), None);
        assert_eq!(lang_of("```\nplain\n```"), None);
        // Mermaid 走媒体块，不再是代码块
        assert_eq!(lang_of("```mermaid\nflowchart LR\nA --> B\n```"), None);
    }

    /// 流式到一半的围栏也要带上语言：卡片按标签先着色，闭合后再补内容
    #[test]
    fn an_unclosed_fence_still_carries_its_language() {
        let blocks = render("```python\ndef f():");
        let code = blocks
            .iter()
            .find_map(|block| match block {
                MarkdownBlock::Code { lang, .. } => Some(*lang),
                _ => None,
            })
            .expect("partial fence is a code block");
        assert_eq!(code, Some(Language::Python));
    }

    /// 行内代码取浅绿且不铺底，无序列表符号取天蓝；两者都不动正文色
    #[test]
    fn inline_code_and_bullets_take_their_own_colors() {
        let theme = Theme::default();
        let mut resolve = |source: &str| tui_media::math::linearize(source).ok();
        let mut builder = Builder::new(theme, 120, &mut resolve);

        builder.event(Event::Start(Tag::Paragraph));
        builder.event(Event::Code("cargo".into()));
        let code = builder.spans.last().expect("inline code span").style;
        assert_eq!(code.fg, Some(theme.code));
        assert_eq!(code.bg, None, "行内代码不铺底");

        builder.event(Event::End(TagEnd::Paragraph));
        builder.event(Event::Start(Tag::List(None)));
        builder.event(Event::Start(Tag::Item));
        let bullet = builder.spans.last().expect("bullet span").style;
        assert_eq!(bullet.fg, Some(theme.bullet));
    }

    /// 标题与强调取浅棕；链接色压过强调，引用色退到最底
    #[test]
    fn headings_and_emphasis_take_the_markup_color() {
        let theme = Theme::default();
        let mut resolve = |_: &str| None;
        let mut builder = Builder::new(theme, 120, &mut resolve);

        builder.heading = Some(2);
        assert_eq!(builder.style().fg, Some(theme.markup));
        assert!(builder.style().bold, "标题保留加粗");

        builder.heading = None;
        builder.bold = 1;
        assert_eq!(builder.style().fg, Some(theme.markup));

        builder.bold = 0;
        builder.italic = 1;
        assert_eq!(builder.style().fg, Some(theme.markup));

        builder.link = Some("https://example.com".to_owned());
        assert_eq!(builder.style().fg, Some(theme.user));
    }
}
