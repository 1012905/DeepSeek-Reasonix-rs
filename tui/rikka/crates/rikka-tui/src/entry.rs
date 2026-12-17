//! 列表条目：两行的工作区条与单行的勾选选项
//!
//! 列表里“两行一条”的画法只有这一份：底色与命中区铺满两行，选中块不会只
//! 亮一行。矩形相对父节点给的位置算；截断只按给定宽度，副标题要中间省略的
//! 由调用方先按 [`TwoLine::subtitle_room`] 处理。单行选项由 [`Choice`] 画，
//! 勾选符号、引子、说明列与右尾注的列位都在那里定

use tui_render::{Align, Node, Rect, Style, TextNode, TextSpan, WrapMode};

use crate::{node, text};

/// 左侧缩进：标记占一列，再空一列再起正文
pub const INSET: u16 = 2;
/// 尾注右对齐时行尾让出的列数，给分隔线前留出空白
const TRAILING_MARGIN: u16 = 2;
/// 副标题右侧留白
const SUBTITLE_MARGIN: u16 = 1;

/// 两行条目；`marker` 与 `trailing` 传空串就是不画
#[derive(Debug, Clone, Copy)]
pub struct TwoLine<'a> {
    /// 点击与悬停共用的命中 id，命中区两行高
    pub hit: &'a str,
    pub title: &'a str,
    pub subtitle: &'a str,
    /// 行首一列标记（`▌` 之类），只在选中时给
    pub marker: &'a str,
    /// 主标题行右对齐的尾注（计数之类）
    pub trailing: &'a str,
    /// 整块两行的底色：选中 `accent_soft`、悬停 `hover`
    pub fill: Option<Style>,
    pub title_style: Style,
    pub subtitle_style: Style,
    pub trailing_style: Style,
    pub marker_style: Style,
}

impl TwoLine<'_> {
    /// 副标题可用列数：扣掉左侧缩进与右留白
    pub fn subtitle_room(width: u16) -> u16 {
        width.saturating_sub(INSET).saturating_sub(SUBTITLE_MARGIN)
    }

    /// 画在 `rect` 上，固定占两行（`rect.height` 不看，命中区同样两行）
    pub fn node(&self, rect: Rect) -> Node<'static> {
        let width = rect.width;
        let block = Rect::new(rect.x, rect.y, width, 2);
        let mut layers = Vec::with_capacity(6);
        if let Some(fill) = self.fill {
            layers.push(node::fill(block, fill));
        }
        layers.push(node::hit(block, self.hit));
        if !self.marker.is_empty() {
            layers.push(node::text(
                Rect::new(rect.x, rect.y, 1, 1),
                TextNode::styled(self.marker, self.marker_style).wrap(WrapMode::NoWrap),
            ));
        }
        let trailing_width = text::width(self.trailing);
        let gap = if trailing_width > 0 { 2 } else { 0 };
        let title_room = width
            .saturating_sub(INSET)
            .saturating_sub(trailing_width)
            .saturating_sub(gap);
        layers.push(node::text(
            Rect::new(rect.x.saturating_add(INSET), rect.y, title_room, 1),
            TextNode::styled(text::truncate(self.title, title_room), self.title_style)
                .wrap(WrapMode::NoWrap),
        ));
        if trailing_width > 0 {
            layers.push(node::text(
                Rect::new(rect.x, rect.y, width.saturating_sub(TRAILING_MARGIN), 1),
                TextNode::styled(self.trailing, self.trailing_style)
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ));
        }
        if !self.subtitle.is_empty() {
            let room = Self::subtitle_room(width);
            layers.push(node::text(
                Rect::new(
                    rect.x.saturating_add(INSET),
                    rect.y.saturating_add(1),
                    room,
                    1,
                ),
                TextNode::styled(text::truncate(self.subtitle, room), self.subtitle_style)
                    .wrap(WrapMode::NoWrap),
            ));
        }
        node::layers(layers)
    }
}

/// 勾选符号：行首方框（多选）或标签后打勾（单选）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    /// 行首方框 `[x]`/`[ ]`，连同后一格间隔占 4 列
    Check,
    /// 行首不画符号；选中时标签后紧跟 `✓`，预留 2 列
    Mark,
}

impl Tick {
    /// 行首占位：引子与标签之间空出的列数
    pub const fn lead_width(self) -> u16 {
        match self {
            Tick::Check => 4,
            Tick::Mark => 0,
        }
    }

    /// 标签后预留：给勾位留出的列数
    pub const fn tail_width(self) -> u16 {
        match self {
            Tick::Check => 0,
            Tick::Mark => 2,
        }
    }

    /// 行首字形，含后面一格间隔；`Mark` 不画行首
    pub fn lead_glyph(self, checked: bool) -> Option<&'static str> {
        match self {
            Tick::Check => Some(if checked { "[x] " } else { "[ ] " }),
            Tick::Mark => None,
        }
    }

    /// 标签后的字形，含前面一格间隔；只有 `Mark` 选中时画
    pub fn tail_glyph(self, checked: bool) -> Option<&'static str> {
        match (self, checked) {
            (Tick::Mark, true) => Some(" ✓"),
            _ => None,
        }
    }
}

/// 最右图标列的宽度（图片支持标记之类）
const MARK_WIDTH: u16 = 3;

/// 单行选项；引子、说明、尾注、图标传空串就是不画
#[derive(Debug, Clone, Copy)]
pub struct Choice<'a> {
    /// 点击与悬停共用的命中 id，命中区整行
    pub hit: &'a str,
    /// 勾选符号前的引子（编号之类），左对齐
    pub lead: &'a str,
    pub label: &'a str,
    pub checked: bool,
    pub tick: Tick,
    /// 标签右侧的说明，从 [`Choice::description_start`] 算出的列起笔
    pub description: &'a str,
    /// 说明列相对条目左沿的列号
    pub description_column: u16,
    /// 右对齐的尾注，贴行尾（有图标时让出图标列）
    pub trailing: &'a str,
    /// 最右一列的图标
    pub mark: &'a str,
    /// 整行底色：选中 `accent_soft`、悬停 `hover`
    pub fill: Option<Style>,
    pub lead_style: Style,
    pub label_style: Style,
    pub tick_style: Style,
    pub description_style: Style,
    pub trailing_style: Style,
    pub mark_style: Style,
    /// 正文可拖选时的 surface 与序号；不需要就 `None`
    pub select: Option<(&'a str, u32)>,
}

impl Choice<'_> {
    /// 标签起笔的列号：引子宽度加行首占位
    pub fn label_start(lead_width: u16, tick: Tick) -> u16 {
        lead_width.saturating_add(tick.lead_width())
    }

    /// 说明列相对条目左沿的列号：标签列之后留出勾位，再空两格
    pub fn description_start(lead_width: u16, tick: Tick, label_width: u16) -> u16 {
        Self::label_start(lead_width, tick)
            .saturating_add(label_width)
            .saturating_add(tick.tail_width())
            .saturating_add(2)
    }

    /// 画在 `rect` 上，固定占一行（`rect.height` 不看，命中区同样一行）
    pub fn node(&self, rect: Rect) -> Node<'static> {
        let width = rect.width;
        let row = Rect::new(rect.x, rect.y, width, 1);
        let lead_width = text::width(self.lead);
        let lead_tick = self.tick.lead_width();
        let tail_tick = self.tick.tail_width();
        let label_x = rect.x.saturating_add(lead_width).saturating_add(lead_tick);
        let mark_room = if self.mark.is_empty() { 0 } else { MARK_WIDTH };
        let trailing_width = text::width(self.trailing);
        let trailing_room = if trailing_width > 0 {
            trailing_width
                .saturating_add(TRAILING_MARGIN)
                .saturating_add(2)
        } else {
            0
        };
        let has_description = !self.description.is_empty();
        let description_x = rect.x.saturating_add(self.description_column);
        let label_room = if has_description {
            description_x
                .saturating_sub(label_x)
                .saturating_sub(tail_tick)
        } else {
            width
                .saturating_sub(lead_width)
                .saturating_sub(lead_tick)
                .saturating_sub(tail_tick)
                .saturating_sub(mark_room)
                .saturating_sub(trailing_room)
        };

        let mut layers = Vec::with_capacity(6);
        if let Some(fill) = self.fill {
            layers.push(node::fill(row, fill));
        }
        layers.push(node::hit(row, self.hit));

        let label = text::truncate(self.label, label_room);
        let mut spans = Vec::with_capacity(7);
        if !self.lead.is_empty() {
            spans.push(TextSpan::new(self.lead, self.lead_style));
        }
        if let Some(glyph) = self.tick.lead_glyph(self.checked) {
            spans.push(TextSpan::new(glyph, self.tick_style));
        }
        spans.push(TextSpan::new(label.clone(), self.label_style));
        let tail = self.tick.tail_glyph(self.checked);
        let tail_used = tail.map_or(0, |glyph| text::width(glyph));
        if let Some(glyph) = tail {
            spans.push(TextSpan::new(glyph, self.tick_style));
        }
        if has_description {
            // 标签短就补空格，标签顶满说明列就紧挨着
            let used = label_x
                .saturating_add(text::width(&label))
                .saturating_add(tail_used);
            spans.push(TextSpan::new(
                " ".repeat(usize::from(description_x.saturating_sub(used))),
                self.description_style,
            ));
            let room = width
                .saturating_sub(self.description_column)
                .saturating_sub(mark_room);
            spans.push(TextSpan::new(
                text::truncate(self.description, room),
                self.description_style,
            ));
        }
        let mut body = TextNode::from_spans(spans).wrap(WrapMode::NoWrap);
        if let Some((surface, order)) = self.select {
            body = body.selectable_in(surface, format!("{surface}:{order}"), order);
        }
        layers.push(node::text(Rect::new(rect.x, rect.y, width, 1), body));

        if trailing_width > 0 {
            layers.push(node::text(
                Rect::new(
                    rect.x,
                    rect.y,
                    width
                        .saturating_sub(mark_room)
                        .saturating_sub(TRAILING_MARGIN),
                    1,
                ),
                TextNode::styled(self.trailing, self.trailing_style)
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ));
        }
        if mark_room > 0 {
            layers.push(node::text(
                Rect::new(
                    rect.x.saturating_add(width.saturating_sub(MARK_WIDTH)),
                    rect.y,
                    MARK_WIDTH,
                    1,
                ),
                TextNode::styled(self.mark, self.mark_style)
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ));
        }
        node::layers(layers)
    }
}

#[cfg(test)]
mod tests {
    use tui_render::{Color, Renderer};

    use super::*;

    fn entry<'a>(
        hit: &'a str,
        title: &'a str,
        subtitle: &'a str,
        trailing: &'a str,
    ) -> TwoLine<'a> {
        let style = Style::new();
        TwoLine {
            hit,
            title,
            subtitle,
            marker: "▌",
            trailing,
            fill: None,
            title_style: style,
            subtitle_style: style,
            trailing_style: style,
            marker_style: style,
        }
    }

    #[test]
    fn the_title_and_subtitle_start_after_the_marker_gutter() {
        let mut node = entry("row:0", "name", "~/work", "").node(Rect::new(0, 0, 12, 2));
        let mut renderer = Renderer::new();
        let frame = renderer.render(12, 2, &mut node);
        let text = frame.snapshot().text();
        assert!(
            text.lines()
                .next()
                .is_some_and(|line| line.starts_with("▌ name")),
            "上行从标记后起笔: {text:?}"
        );
        assert!(
            text.lines()
                .nth(1)
                .is_some_and(|line| line.starts_with("  ~/work")),
            "下行与上行同一缩进: {text:?}"
        );
    }

    #[test]
    fn the_fill_and_hit_cover_both_rows() {
        let fill = Style::new().bg(Color::Rgb(1, 2, 3));
        let mut line = entry("row:0", "name", "meta", "12");
        line.fill = Some(fill);
        let mut node = line.node(Rect::new(0, 0, 10, 2));
        let mut renderer = Renderer::new();
        let frame = renderer.render(10, 2, &mut node);
        let hit = frame
            .hits()
            .iter()
            .find(|hit| hit.id == "row:0")
            .expect("hit");
        assert_eq!(hit.rect, Rect::new(0, 0, 10, 2), "命中区两行高");
        assert_eq!(
            frame.snapshot().style_at(0, 1).and_then(|style| style.bg),
            fill.bg,
            "第二行也要铺整块底色"
        );
        let text = frame.snapshot().text();
        let first = text.lines().next().unwrap_or_default();
        assert!(first.trim_end().ends_with("12"), "尾注贴右沿: {first:?}");
    }

    fn choice<'a>(label: &'a str, description: &'a str, column: u16) -> Choice<'a> {
        let style = Style::new();
        Choice {
            hit: "row:0",
            lead: "1. ",
            label,
            checked: true,
            tick: Tick::Check,
            description,
            description_column: column,
            trailing: "",
            mark: "",
            fill: None,
            lead_style: style,
            label_style: style,
            tick_style: style,
            description_style: style,
            trailing_style: style,
            mark_style: style,
            select: None,
        }
    }

    #[test]
    fn the_choice_starts_with_lead_and_box() {
        let mut node = choice("ab", "note", 12).node(Rect::new(0, 0, 24, 1));
        let mut renderer = Renderer::new();
        let frame = renderer.render(24, 1, &mut node);
        let line = frame.snapshot().text();
        assert!(line.starts_with("1. [x] ab"), "引子与方框: {line:?}");
        assert_eq!(line.find("note"), Some(12), "说明从给定列起笔: {line:?}");
    }

    #[test]
    fn a_marked_choice_puts_the_tick_after_the_label() {
        let column = Choice::description_start(3, Tick::Mark, 2);
        assert_eq!(column, 9, "标签列后要留勾位与间隔");
        let color = Color::Rgb(1, 2, 3);

        let mut plain = choice("ab", "note", column);
        plain.tick = Tick::Mark;
        plain.checked = false;
        let mut node = plain.node(Rect::new(0, 0, 24, 1));
        let mut renderer = Renderer::new();
        let frame = renderer.render(24, 1, &mut node);
        let line = frame.snapshot().text();
        assert!(line.starts_with("1. ab"), "单选没有行首方框: {line:?}");
        assert!(!line.contains('['), "不能出现方框: {line:?}");
        assert!(!line.contains('✓'), "未选中不留勾: {line:?}");
        let byte = line.find("note").expect("说明");
        assert_eq!(
            text::width(&line[..byte]),
            column,
            "说明列不能移动: {line:?}"
        );

        let mut marked = choice("ab", "note", column);
        marked.tick = Tick::Mark;
        marked.checked = true;
        marked.tick_style = Style::new().fg(color);
        let mut node = marked.node(Rect::new(0, 0, 24, 1));
        let frame = renderer.render(24, 1, &mut node);
        let line = frame.snapshot().text();
        assert!(line.starts_with("1. ab ✓"), "勾要紧跟标签后: {line:?}");
        let byte = line.find('✓').expect("勾");
        let x = text::width(&line[..byte]);
        assert_eq!(
            frame.snapshot().style_at(x, 0).and_then(|style| style.fg),
            Some(color),
            "勾用调用方给的颜色"
        );
        let byte = line.find("note").expect("说明");
        assert_eq!(
            text::width(&line[..byte]),
            column,
            "选中后说明列也不动: {line:?}"
        );
    }

    #[test]
    fn the_choice_trailing_and_mark_sit_at_the_right_edge() {
        let fill = Style::new().bg(Color::Rgb(1, 2, 3));
        let mut row = choice("name", "", 0);
        row.trailing = "1M";
        row.mark = "✓";
        row.fill = Some(fill);
        let mut node = row.node(Rect::new(0, 0, 20, 1));
        let mut renderer = Renderer::new();
        let frame = renderer.render(20, 1, &mut node);
        let line = frame.snapshot().text();
        assert_eq!(line.find("1M"), Some(13), "尾注贴行尾: {line:?}");
        assert_eq!(line.find('✓'), Some(19), "图标贴最右一列: {line:?}");
        let hit = frame
            .hits()
            .iter()
            .find(|hit| hit.id == "row:0")
            .expect("hit");
        assert_eq!(hit.rect, Rect::new(0, 0, 20, 1), "命中区整行");
        assert_eq!(
            frame.snapshot().style_at(19, 0).and_then(|style| style.bg),
            fill.bg
        );
    }
}
