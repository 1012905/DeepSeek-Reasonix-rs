//! 轨迹屏的版面：抬头、正文行、展开体与底栏
//!
//! 行在绘制前就拼好：可见窗口之外不生成字符串；命中区与行同高，悬停与点击
//! 都按条目序号算

use tui_render::{
    BlockNode, Constraint, Direction, Node, Rect, StackNode, Style, TextCache, TextSpan,
};
use tui_shell::{ItemStamp, SessionEntry, ToolOutcome, TranscriptItem, TurnStatus};

use crate::format::format_duration;
use crate::layout::content_rect;
use crate::screens::trajectory::lanes::Lanes;
use crate::screens::trajectory::{Row, TrajectoryView, lines};
use crate::view::{Cx, Surface, View};
use crate::{Outcome, t, tf};
use rikka_tui::button::{self, Button};
use rikka_tui::node;
use rikka_tui::surface::{selectable_row, strip_break};
use rikka_tui::text;
use rikka_tui::theme::Theme;

/// 抬头占 1 行；底栏与截断提示各自可撤
const HEADER_ROWS: u16 = 1;
/// 三条泳道与它们下面的分隔线
const LANE_ROWS: u16 = 3;
const LANE_SEPARATOR_ROWS: u16 = 1;
/// 泳道标签占的列：两个汉字
const LANE_LABEL: u16 = 4;
/// 泳道与行尾时刻的宽度门槛
const LANES_MIN_WIDTH: u16 = 40;
const LANES_MIN_HEIGHT: u16 = 16;
const TIME_MIN_WIDTH: u16 = 56;
/// 正文高度低于它就先撤底栏与统计
const HINT_MIN_HEIGHT: u16 = 10;

struct PaintLine {
    /// 相对内容区顶部的行号
    y: u16,
    segs: Vec<lines::Piece>,
    /// 行内底色块：起点列、宽度、样式
    fills: Vec<(u16, u16, Style)>,
    hit: Option<String>,
}

/// 内容按显示行拆成可选节点：滚轮只挪行，同一行的 region id 与文字不变
///
/// 命中区画在文字下层：轨迹的点击区是按整行铺的，若压在文字上会把选区
/// 挡死；点击按命中区自己解析，不依赖文字层
fn body_node(
    paint: &[PaintLine],
    height: u16,
    session: &tui_model::SessionId,
    width: u16,
    top: usize,
    body_start: u16,
    body_rows: u16,
) -> Node<'static> {
    let surface = format!("trajectory:{}", session.as_str());
    let body_end = body_start.saturating_add(body_rows);
    let mut stack = StackNode::new(Direction::Vertical);
    let mut cursor = 0usize;
    for y in 0..height {
        let line = paint.get(cursor).filter(|line| line.y == y);
        let Some(line) = line else {
            // 窗口外的空气行只是占位，不参与选区
            stack = stack.child(Constraint::Length(1), Node::Empty);
            continue;
        };
        cursor += 1;
        let mut spans = if line.segs.is_empty() {
            vec![TextSpan::new(" ", Style::new())]
        } else {
            let last = line.segs.len() - 1;
            line.segs
                .iter()
                .enumerate()
                .map(|(index, piece)| {
                    let text = if index == last {
                        format!("{}\n", piece.text)
                    } else {
                        piece.text.clone()
                    };
                    TextSpan::new(text, piece.style)
                })
                .collect()
        };
        strip_break(&mut spans);
        if spans.iter().all(|span| span.text.is_empty()) {
            spans = vec![TextSpan::new(" ", Style::new())];
        }
        // 抬头与泳道固定在顶部；正文按显示行号取 id，滚动时同一行仍是同一个
        // id；截断提示挂在底部，固定 id
        let key = if y < body_start {
            format!("chrome:{y}")
        } else if y < body_end {
            format!("line:{}", top.saturating_add(usize::from(y - body_start)))
        } else {
            format!("fixed:{y}")
        };
        stack = stack.child(
            Constraint::Length(1),
            selectable_row(
                &surface,
                format!("{surface}#{key}"),
                top.saturating_add(usize::from(y)),
                spans,
            ),
        );
    }
    let mut layers = Vec::new();
    for line in paint {
        for (x, width, style) in &line.fills {
            layers.push(node::fill(Rect::new(*x, line.y, *width, 1), *style));
        }
    }
    // 命中层先于文字层：同格的文字 z 更高，正文才可选
    for line in paint {
        if let Some(id) = &line.hit {
            layers.push(node::hit(Rect::new(0, line.y, width, 1), id.clone()));
        }
    }
    layers.push(Node::Stack(stack));
    node::layers(layers)
}

pub(crate) fn render_trajectory(
    view: &mut TrajectoryView,
    cx: &Cx<'_>,
    area: Rect,
    _cache: &mut TextCache,
) -> Surface {
    let content = content_rect(area.width, area.height);
    let theme = cx.theme;
    let session = view.session().clone();
    let entry = cx.app.sessions.get(&session);
    let timestamps = cx.app.has(tui_model::caps::EVENTS_TIMESTAMP);
    let context = cx.app.has(tui_model::caps::CONTEXT_INJECT);
    let diffs = cx.app.has(tui_model::caps::CHAT_DIFF);
    view.sync(
        entry,
        content.width,
        theme,
        timestamps,
        context,
        diffs,
        cx.syntax,
    );
    // 悬停按全局命中 id 解析：轨迹列不是焦点列时也要亮
    let hover = cx.hover.and_then(|id| view.ordinal_from_hit(id));

    let header = if content.height >= 1 { HEADER_ROWS } else { 0 };
    let lanes = view.lanes().cloned();
    let lanes_shown =
        lanes.is_some() && content.width >= LANES_MIN_WIDTH && content.height >= LANES_MIN_HEIGHT;
    let lane_rows = if lanes_shown {
        LANE_ROWS + LANE_SEPARATOR_ROWS
    } else {
        0
    };
    let hint = content.height >= HINT_MIN_HEIGHT;
    let truncated = entry
        .and_then(|entry| entry.projection.as_ref())
        .is_some_and(|projection| projection.truncated_turns > 0 || projection.dropped_items > 0);
    let notice = truncated && content.height >= 6;
    let chrome = header + lane_rows + u16::from(hint) + u16::from(notice);
    let body_rows = content.height.saturating_sub(chrome);
    let top = view.viewport(body_rows);

    let mut out = Vec::new();
    if header > 0 {
        out.push(PaintLine {
            y: 0,
            segs: header_line(
                entry,
                &session,
                content.width,
                content.height,
                cx.focused,
                lanes.as_ref(),
                theme,
            ),
            fills: Vec::new(),
            hit: None,
        });
    }
    if lanes_shown && let Some(lanes) = &lanes {
        out.extend(lane_lines(lanes, header, content.width, cx.focused, theme));
    }
    let body_y = header + lane_rows;
    fill_rows(
        &mut out,
        view,
        entry,
        &session,
        top,
        body_rows,
        hover,
        body_y,
        content.width,
        timestamps,
        cx.utc_offset_seconds,
        theme,
    );
    if view.total() == 0 && body_rows > 0 {
        // 回放还在路上时投影也是空的：这时候不能说「没有轨迹」
        let text = match entry {
            Some(entry) if entry.loading || entry.projection.is_none() => t("trajectory.loading"),
            _ => t("trajectory.empty"),
        };
        out.push(PaintLine {
            y: body_y,
            segs: vec![
                lines::Piece {
                    text: "  ".to_owned(),
                    style: theme.dim(),
                },
                lines::Piece {
                    text: text.to_owned(),
                    style: theme.dim(),
                },
            ],
            fills: Vec::new(),
            hit: None,
        });
    }
    if notice {
        out.push(PaintLine {
            y: body_y.saturating_add(body_rows),
            segs: vec![
                lines::Piece {
                    text: "  ".to_owned(),
                    style: theme.faint(),
                },
                lines::Piece {
                    text: t("trajectory.truncated").to_owned(),
                    style: theme.faint(),
                },
            ],
            fills: Vec::new(),
            hit: None,
        });
    }
    let body = body_node(
        &out,
        content.height,
        &session,
        content.width,
        top,
        body_y,
        body_rows,
    );
    let base = Node::Block(BlockNode::new().style(theme.surface()).child(Node::Area {
        rect: content,
        child: Box::new(body),
    }));
    let mut layers = vec![base];
    if hint {
        // 底栏提示走按钮层：`Enter 展开` 与 `Esc 返回` 可点，悬停铺底色
        layers.push(Node::Area {
            rect: Rect::new(
                content.x,
                content.y.saturating_add(content.height).saturating_sub(1),
                content.width,
                1,
            ),
            child: Box::new(button::row_node(
                hint_items(&session, content.width, theme),
                cx.hover,
                theme,
                !cx.focused,
            )),
        });
    }
    Surface {
        root: node::layers(layers),
        content: content.offset(area.x, 0),
        input: content.offset(area.x, 0),
        status: false,
        host: None,
        slots: Vec::new(),
        caret: None,
        cursor: tui_render::CursorShape::Bar,
        popup_caret: false,
        suppress_caret: false,
        notify_rows: content.height.saturating_sub(1),
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rows(
    out: &mut Vec<PaintLine>,
    view: &TrajectoryView,
    entry: Option<&SessionEntry>,
    session: &tui_model::SessionId,
    top: usize,
    body: u16,
    hover: Option<usize>,
    y_offset: u16,
    width: u16,
    timestamps: bool,
    offset_seconds: i32,
    theme: Theme,
) {
    let rows = view.rows();
    let heights = view.heights();
    let len = view.total();
    // 从顶行落到第一个可见行，同时数出这是第几条条目
    let mut row = 0usize;
    let mut start = 0usize;
    while row < len {
        let height = usize::from(heights.get(row).copied().unwrap_or(1));
        if start.saturating_add(height) > top {
            break;
        }
        start = start.saturating_add(height);
        row += 1;
    }
    let mut ordinal = rows[..row.min(len)]
        .iter()
        .filter(|row| !matches!(row, Row::Turn { .. }))
        .count();
    let mut y = 0u16;
    while row < len && y < body {
        let height = usize::from(heights.get(row).copied().unwrap_or(1));
        let skip = top.saturating_sub(start);
        match rows[row] {
            Row::System => {
                let selected = ordinal == view.selected();
                let id = format!("trajectory:{}:{ordinal}", session.as_str());
                let fills = if selected {
                    vec![(0, width, theme.accent_soft())]
                } else if hover == Some(ordinal) {
                    vec![(0, width, theme.hover())]
                } else {
                    Vec::new()
                };
                let Some(record) = entry
                    .and_then(|entry| entry.projection.as_ref())
                    .and_then(|projection| projection.system.as_ref())
                else {
                    ordinal += 1;
                    start = start.saturating_add(height);
                    row += 1;
                    continue;
                };
                if skip == 0 {
                    out.push(PaintLine {
                        y: y_offset.saturating_add(y),
                        segs: lines::system_row(record, width, theme),
                        fills: fills.clone(),
                        hit: Some(id.clone()),
                    });
                    y = y.saturating_add(1);
                }
                if view.key_at(row).is_some_and(|key| view.is_expanded(&key)) {
                    let room = width.saturating_sub(lines::BODY_INDENT);
                    for segs in lines::system_body(record, room, theme)
                        .iter()
                        .skip(skip.saturating_sub(1))
                    {
                        if y >= body {
                            break;
                        }
                        out.push(PaintLine {
                            y: y_offset.saturating_add(y),
                            segs: body_line(segs, theme),
                            fills: fills.clone(),
                            hit: Some(id.clone()),
                        });
                        y = y.saturating_add(1);
                    }
                }
                ordinal += 1;
            }
            Row::Turn { index } => {
                if skip == 0
                    && let Some(turn) = entry
                        .and_then(|entry| entry.projection.as_ref())
                        .and_then(|projection| projection.turns.get(index))
                {
                    out.push(PaintLine {
                        y: y_offset.saturating_add(y),
                        segs: lines::separator(index + 1, turn, width, theme),
                        fills: Vec::new(),
                        hit: None,
                    });
                    y = y.saturating_add(1);
                }
            }
            Row::Item { turn, item } => {
                let selected = ordinal == view.selected();
                let id = format!("trajectory:{}:{ordinal}", session.as_str());
                // 只有高亮行铺满整行；其余行不填，免得把面板底色盖掉
                let fills = if selected {
                    vec![(0, width, theme.accent_soft())]
                } else if hover == Some(ordinal) {
                    vec![(0, width, theme.hover())]
                } else {
                    Vec::new()
                };
                let Some(item_ref) = entry
                    .and_then(|entry| entry.projection.as_ref())
                    .and_then(|projection| projection.turns.get(turn))
                    .and_then(|entry| entry.items.get(item))
                else {
                    ordinal += 1;
                    start = start.saturating_add(height);
                    row += 1;
                    continue;
                };
                if skip == 0 {
                    let stamp = entry
                        .and_then(|entry| entry.projection.as_ref())
                        .and_then(|projection| projection.turns.get(turn))
                        .map(|turn| turn.stamp(item))
                        .unwrap_or_default();
                    let tail = tail_for(item_ref, stamp, width, timestamps, offset_seconds, theme);
                    out.push(PaintLine {
                        y: y_offset.saturating_add(y),
                        segs: lines::row_line(item_ref, width, theme, tail, view.diffs()),
                        fills: fills.clone(),
                        hit: Some(id.clone()),
                    });
                    y = y.saturating_add(1);
                }
                if view.key_at(row).is_some_and(|key| view.is_expanded(&key)) {
                    let room = width.saturating_sub(lines::BODY_INDENT);
                    for segs in lines::body(item_ref, room, theme, view.diffs(), view.syntax())
                        .iter()
                        .skip(skip.saturating_sub(1))
                    {
                        if y >= body {
                            break;
                        }
                        out.push(PaintLine {
                            y: y_offset.saturating_add(y),
                            segs: body_line(segs, theme),
                            fills: fills.clone(),
                            hit: Some(id.clone()),
                        });
                        y = y.saturating_add(1);
                    }
                }
                ordinal += 1;
            }
        }
        start = start.saturating_add(height);
        row += 1;
    }
}

/// 展开体的一行：缩进 6 格、`│` 与一格间隔
fn body_line(segs: &[lines::Piece], theme: Theme) -> Vec<lines::Piece> {
    let mut line = vec![
        lines::Piece {
            text: "      ".to_owned(),
            style: Style::new(),
        },
        lines::Piece {
            text: "│ ".to_owned(),
            style: theme.border(),
        },
    ];
    line.extend(segs.iter().cloned());
    line
}

#[allow(clippy::too_many_arguments)]
fn header_line(
    entry: Option<&SessionEntry>,
    session: &tui_model::SessionId,
    width: u16,
    height: u16,
    focused: bool,
    lanes: Option<&Lanes>,
    theme: Theme,
) -> Vec<lines::Piece> {
    let title = entry
        .map(|entry| entry.meta.title.as_str())
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| session.as_str());
    let title = format!("{} · {title}", t("trajectory.title"));
    let stats = stats_text(entry, width, height, lanes);
    let title_style = if focused {
        theme.accent_bold()
    } else {
        theme.faint()
    };
    let stats_style = if focused { theme.dim() } else { theme.faint() };
    let stats_width = text::width(&stats);
    let gap = u16::from(!stats.is_empty());
    let room = width.saturating_sub(stats_width.saturating_add(gap));
    let mut segs = vec![lines::Piece {
        text: text::truncate(&title, room),
        style: title_style,
    }];
    if !stats.is_empty() {
        let used = text::width(&segs[0].text);
        segs.push(lines::Piece {
            text: " ".repeat(usize::from(room.saturating_sub(used))),
            style: Style::new(),
        });
        segs.push(lines::Piece {
            text: stats,
            style: stats_style,
        });
    }
    segs
}

/// 抬头右侧：`N 轮 · M 工具 · E 错误 · 总时长`。矮屏先撤统计，窄屏只留轮数
fn stats_text(
    entry: Option<&SessionEntry>,
    width: u16,
    height: u16,
    lanes: Option<&Lanes>,
) -> String {
    if height < HINT_MIN_HEIGHT {
        return String::new();
    }
    // 载入中还没有可统计的内容，别报「0 轮」
    if entry.is_some_and(|entry| entry.loading) {
        return String::new();
    }
    let Some(projection) = entry.and_then(|entry| entry.projection.as_ref()) else {
        return String::new();
    };
    let turns = projection
        .turns
        .iter()
        .filter(|turn| turn.turn.as_str() != "session")
        .count();
    // 矮屏或窄列只留轮数：工具、错误与总时长都跟着泳道一起撤
    let full = width >= LANES_MIN_WIDTH && height >= LANES_MIN_HEIGHT;
    let mut parts = vec![tf("trajectory.turns", &[("n", &turns.to_string())])];
    if full {
        let tools = projection
            .turns
            .iter()
            .flat_map(|turn| turn.items.iter())
            .filter(|item| matches!(item, TranscriptItem::ToolCall { .. }))
            .count();
        parts.push(tf("trajectory.tools", &[("n", &tools.to_string())]));
        let failed = projection
            .turns
            .iter()
            .filter(|turn| turn.status == TurnStatus::Failed)
            .count();
        let errored = projection
            .turns
            .iter()
            .flat_map(|turn| turn.items.iter())
            .filter(|item| {
                matches!(
                    item,
                    TranscriptItem::ToolCall {
                        result: Some(ToolOutcome { is_error: true, .. }),
                        ..
                    } | TranscriptItem::ToolResult { is_error: true, .. }
                )
            })
            .count();
        let errors = failed + errored;
        if errors > 0 {
            parts.push(tf("trajectory.errors", &[("n", &errors.to_string())]));
        }
    }
    if full && let Some(lanes) = lanes {
        let mut duration = format_duration(lanes.end.saturating_sub(lanes.start));
        // 还没收尾的回合让总时长继续走：加省略号表示不是最终值
        if projection
            .turns
            .iter()
            .any(|turn| turn.status == TurnStatus::Running)
        {
            duration.push('…');
        }
        parts.push(duration);
    }
    parts.join(" · ")
}

/// 三条泳道 + 一条分隔线；轨道是底色块，不画字形
fn lane_lines(lanes: &Lanes, y0: u16, width: u16, focused: bool, theme: Theme) -> Vec<PaintLine> {
    let label_style = if focused { theme.dim() } else { theme.faint() };
    let track = width.saturating_sub(LANE_LABEL);
    let rows = [
        (t("trajectory.lane_input"), &lanes.input, theme.accent),
        (t("trajectory.lane_model"), &lanes.model, theme.gold),
        (t("trajectory.lane_tool"), &lanes.tool, theme.warning),
    ];
    let mut out = Vec::new();
    for (index, (label, spans, color)) in rows.into_iter().enumerate() {
        let mut fills = vec![(LANE_LABEL, track, theme.surface_muted())];
        for span in spans {
            let (start, end) = lanes.cells(*span, track);
            if end > start {
                fills.push((
                    LANE_LABEL.saturating_add(start),
                    end - start,
                    Style::new().bg(color),
                ));
            }
        }
        out.push(PaintLine {
            y: y0.saturating_add(index as u16),
            segs: vec![lines::Piece {
                text: lines::pad(label, LANE_LABEL),
                style: label_style,
            }],
            fills,
            hit: None,
        });
    }
    out.push(PaintLine {
        y: y0.saturating_add(LANE_ROWS),
        segs: vec![lines::Piece {
            text: "─".repeat(usize::from(width)),
            style: theme.border(),
        }],
        fills: Vec::new(),
        hit: None,
    });
    out
}

/// 行尾时刻与工具耗时：列窄或没有时间戳就整段不画
fn tail_for(
    item: &TranscriptItem,
    stamp: ItemStamp,
    width: u16,
    timestamps: bool,
    offset_seconds: i32,
    theme: Theme,
) -> Option<Vec<lines::Piece>> {
    if !timestamps || width < TIME_MIN_WIDTH {
        return None;
    }
    let at = stamp.at_ms?;
    let clock = matches!(
        item,
        TranscriptItem::User { .. }
            | TranscriptItem::Text { .. }
            | TranscriptItem::ToolCall { .. }
            | TranscriptItem::ToolResult { .. }
    );
    if !clock {
        return None;
    }
    let mut pieces = vec![lines::Piece {
        text: text::clock(at, offset_seconds),
        style: theme.dim(),
    }];
    if let Some(end) = stamp.end_ms {
        pieces.push(lines::Piece {
            text: " ".to_owned(),
            style: Style::new(),
        });
        pieces.push(lines::Piece {
            text: format_duration(end.saturating_sub(at)),
            style: theme.dim(),
        });
    }
    Some(pieces)
}

/// 底栏项：`Enter 展开` 与 `Esc 返回` 是可点的按钮，走与对应按键相同的落点；
/// `↑↓ 选择` 只说明键位，没有确定的点击方向，留在纯文本里。放不下时说明项
/// 先撤，再按 `fit` 丢掉中间项，末项（返回）始终保留
fn hint_items(
    session: &tui_model::SessionId,
    width: u16,
    theme: Theme,
) -> Vec<button::Item<'static>> {
    let prefix = super::hint_prefix(session);
    let mut items = vec![
        button::Item::label(t("trajectory.hint_move")),
        button::Item::button(Button::new(
            format!("{prefix}expand"),
            t("trajectory.hint_expand"),
            theme.dim(),
        )),
        button::Item::button(Button::new(
            format!("{prefix}back"),
            t("trajectory.hint_back"),
            theme.dim(),
        )),
    ];
    if button::row_width(&items) > width {
        items.remove(0);
    }
    button::fit(items, width)
}

impl View for TrajectoryView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, cache: &mut TextCache) -> Outcome {
        TrajectoryView::handle(self, cx, msg, cache)
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        render_trajectory(self, cx, area, cache)
    }

    fn claims(&self, _app: &tui_shell::AppState, key: tui_input::KeyEvent) -> bool {
        super::claims(key)
    }

    fn shortcuts(&self, _app: &tui_shell::AppState) -> Vec<crate::shortcuts::Entry> {
        super::sheet_entries()
    }
}
