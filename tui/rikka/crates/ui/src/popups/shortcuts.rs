//! 快捷键速查：按 F1 弹出当前上下文的键位清单
//!
//! 内容是按下那一刻的快照，开着不做对账——切屏后面板不跟着变；重算要扩 `Ctx`，不值
//!
//! 版面按宽度选单栏或双栏：两列都放得下键列与动作名才并排，放不下退回单栏。
//! 条目超出可视高度就滚动，标题右侧给 `n/总数` 的进度

use tui_input::{EditCommand, KeyCode, Motion};
use tui_render::{
    Constraint, Direction, Node, Rect, StackNode, TextNode, TextPoint, TextSpan, WrapMode,
};
use tui_shell::Action;

use crate::i18n::t;
use crate::popups::Ctx;
use crate::shortcuts::{Group, Sheet, too_small};
use rikka_tui::button::Item;
use rikka_tui::surface::{Anchor, Extent, Footer, Shell, Title, fit, inner_width, place, shell};
use rikka_tui::text;
use rikka_tui::theme::Theme;

use super::{HandleCx, Outside, Overlay, OverlayId, PopupOutcome};

/// 面板遮罩：点在面板上不算「点外面」
const PANEL: &str = "shortcuts:panel";
const CLOSE: &str = "shortcuts:close";
/// 面板外宽：至少 32，最多 112（双栏要放得下两组键名）
const MIN_WIDTH: u16 = 32;
const MAX_WIDTH: u16 = 112;
/// 键列宽：每列按内容统一，太短对不齐；不设上限，宁可面板加宽也不截断键名
const KEY_MIN: u16 = 6;
/// 行首、键列之后与两栏之间都留这么宽
const GAP: u16 = 2;
/// 双栏至少要这么宽
const TWO_COLUMN_MIN: u16 = 56;
/// 再窄只画标题与提示
const NARROW_WIDTH: u16 = 40;
const NARROW_HEIGHT: u16 = 12;
/// 面板外宽与内宽之差：边框 2 + 左右内边距 2
const CHROME: u16 = 4;
/// 上下边框占的行数
const CHROME_ROWS: u16 = 2;
/// 可滚时底栏占的行数：分隔线 + 键位
const HINT_ROWS: u16 = 2;

pub(crate) struct ShortcutsOverlay {
    /// 单栏与双栏各排一份，按宽度挑
    single: Layout,
    pair: Layout,
    scroll: usize,
    /// 上一帧的可视行数与总行数：滚动键按它们夹住偏移
    visible: usize,
    total: usize,
}

impl ShortcutsOverlay {
    pub(crate) fn new(sheet: Sheet) -> Self {
        let single = Layout::new(&sheet.groups, false);
        let pair = Layout::new(&sheet.groups, true);
        let total = single.rows.len();
        Self {
            single,
            pair,
            scroll: 0,
            visible: 0,
            total,
        }
    }
}

/// 一栏的键与动作
struct Cell {
    keys: String,
    label: String,
}

/// 一行面板内容：分组标题、空行、一条（右栏为空）或两条并排
enum Row {
    Title(String),
    Blank,
    Pair(Cell, Option<Cell>),
}

impl Row {
    fn width(&self, metrics: &Metrics) -> u16 {
        match self {
            Self::Title(title) => GAP + text::width(title),
            Self::Blank => 0,
            Self::Pair(_, _) => metrics.left() + metrics.gutter(),
        }
    }
}

/// 两栏的键列与动作列宽度；单栏时右栏为 0
#[derive(Default, Clone, Copy)]
struct Metrics {
    left_key: u16,
    left_label: u16,
    right_key: u16,
    right_label: u16,
}

impl Metrics {
    fn of(rows: &[Row]) -> Self {
        let mut metrics = Self::default();
        for row in rows {
            let Row::Pair(left, right) = row else {
                continue;
            };
            if !left.keys.is_empty() {
                metrics.left_key = metrics.left_key.max(text::width(&left.keys));
            }
            metrics.left_label = metrics.left_label.max(text::width(&left.label));
            if let Some(cell) = right {
                if !cell.keys.is_empty() {
                    metrics.right_key = metrics.right_key.max(text::width(&cell.keys));
                }
                metrics.right_label = metrics.right_label.max(text::width(&cell.label));
            }
        }
        metrics.left_key = metrics.left_key.max(KEY_MIN);
        // 没有右栏时留 0：宽度算出来就是单栏
        if metrics.right_label > 0 {
            metrics.right_key = metrics.right_key.max(KEY_MIN);
        }
        metrics
    }

    /// 左栏占的宽度：行首两格 + 键列 + 两格 + 动作名
    fn left(&self) -> u16 {
        GAP + self.left_key + GAP + self.left_label
    }

    fn right(&self) -> u16 {
        if self.right_label == 0 {
            return 0;
        }
        GAP + self.right_key + GAP + self.right_label
    }

    /// 左栏之后还有没有右栏：有就先补一个栏间距
    fn gutter(&self) -> u16 {
        if self.right() == 0 {
            0
        } else {
            GAP + self.right()
        }
    }
}

struct Layout {
    rows: Vec<Row>,
    metrics: Metrics,
}

impl Layout {
    fn new(groups: &[Group], pairwise: bool) -> Self {
        let rows = rows_of(groups, pairwise);
        let metrics = Metrics::of(&rows);
        Self { rows, metrics }
    }

    fn width(&self) -> u16 {
        self.rows
            .iter()
            .map(|row| row.width(&self.metrics))
            .max()
            .unwrap_or(0)
    }
}

fn rows_of(groups: &[Group], pairwise: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    for (index, group) in groups.iter().enumerate() {
        if index > 0 {
            rows.push(Row::Blank);
        }
        rows.push(Row::Title(group.title.clone()));
        let cells = group.entries.iter().map(|entry| Cell {
            keys: entry.keys.clone(),
            label: entry.label.clone(),
        });
        if !pairwise {
            rows.extend(cells.map(|cell| Row::Pair(cell, None)));
            continue;
        }
        // 说明项没有键，独占一行；其余两两并排，落单的靠左
        let mut pending: Option<Cell> = None;
        for cell in cells {
            if cell.keys.is_empty() {
                rows.extend(pending.take().map(|left| Row::Pair(left, None)));
                rows.push(Row::Pair(cell, None));
                continue;
            }
            match pending.take() {
                Some(left) => rows.push(Row::Pair(left, Some(cell))),
                None => pending = Some(cell),
            }
        }
        rows.extend(pending.take().map(|left| Row::Pair(left, None)));
    }
    rows
}

fn cell_spans(cell: &Cell, key_width: u16, label_width: u16, theme: &Theme) -> Vec<TextSpan> {
    let pad = " ".repeat(usize::from(
        key_width.saturating_sub(text::width(&cell.keys)),
    ));
    let tail = " ".repeat(usize::from(
        label_width.saturating_sub(text::width(&cell.label)),
    ));
    let keys = TextSpan::new(
        format!("{}{}{}", " ".repeat(usize::from(GAP)), cell.keys, pad),
        theme.body(),
    );
    if cell.label.is_empty() {
        return vec![keys];
    }
    vec![
        keys,
        TextSpan::new(
            format!("{}{}{}", " ".repeat(usize::from(GAP)), cell.label, tail),
            theme.dim(),
        ),
    ]
}

fn row_node(row: &Row, metrics: &Metrics, theme: &Theme) -> TextNode {
    let spans = match row {
        Row::Title(title) => vec![TextSpan::new(
            format!("{}{}", " ".repeat(usize::from(GAP)), title),
            theme.dim(),
        )],
        Row::Blank => vec![TextSpan::new(String::new(), theme.dim())],
        Row::Pair(left, right) => {
            let mut spans = cell_spans(left, metrics.left_key, metrics.left_label, theme);
            if let Some(gutter) = (metrics.gutter() > 0).then_some(GAP) {
                spans.push(TextSpan::new(" ".repeat(usize::from(gutter)), theme.body()));
                match right {
                    Some(cell) => spans.extend(cell_spans(
                        cell,
                        metrics.right_key,
                        metrics.right_label,
                        theme,
                    )),
                    // 右栏空着也铺满，两个半栏的行宽才对齐
                    None => spans.push(TextSpan::new(
                        " ".repeat(usize::from(metrics.right())),
                        theme.body(),
                    )),
                }
            }
            spans
        }
    };
    TextNode::from_spans(spans).wrap(WrapMode::NoWrap)
}

fn compose(
    layout: &Layout,
    scroll: &mut usize,
    visible: &mut usize,
    content: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Node<'static> {
    let rows = &layout.rows;
    let metrics = &layout.metrics;
    let scrollable = rows
        .len()
        .saturating_add(usize::from(CHROME_ROWS))
        .saturating_add(usize::from(HINT_ROWS))
        > usize::from(content.height);
    let chrome = CHROME_ROWS.saturating_add(if scrollable { HINT_ROWS } else { 0 });
    let room = usize::from(content.height.saturating_sub(chrome)).max(1);
    let max_scroll = rows.len().saturating_sub(room);
    *scroll = (*scroll).min(max_scroll);
    let shown = rows.len().min(room);
    *visible = shown;

    let width = (layout.width() + CHROME)
        .clamp(MIN_WIDTH, MAX_WIDTH)
        .min(content.width.saturating_sub(GAP));
    let height = u16::try_from(shown)
        .unwrap_or(u16::MAX)
        .saturating_add(chrome);
    let rect = place(Extent { width, height }, Anchor::Center, content, content);

    let mut stack = StackNode::new(Direction::Vertical);
    for row in &rows[*scroll..*scroll + shown] {
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(row_node(row, metrics, theme)),
        );
    }
    // 进度放上边框右端，滚不动时整个底栏都不出现，键盘面板不占多余两行
    let mut spec = Shell::new(theme.overlay_border())
        .shield(PANEL)
        .title(Title::new(t("shortcuts.title")).close(CLOSE))
        .hover(hover);
    if scrollable {
        spec = spec
            .title(
                Title::new(t("shortcuts.title"))
                    .meta(format!("{}/{}", *scroll + shown, rows.len()))
                    .close(CLOSE),
            )
            .footer(Footer::hints(vec![Item::label(t("shortcuts.scroll_hint"))]));
    }
    shell(rect, spec, theme, Node::Stack(stack))
}

/// 窄屏：只说明放大窗口，条目放下也没地方滚
fn compose_narrow(content: Rect, theme: &Theme, hover: Option<&str>) -> Node<'static> {
    let message = too_small();
    let longest = [t("shortcuts.title"), &message]
        .iter()
        .map(|line| text::width(line))
        .max()
        .unwrap_or(0);
    let width = (longest + GAP * 2)
        .clamp(MIN_WIDTH, MAX_WIDTH)
        .min(content.width);
    let height = content.height.min(CHROME_ROWS + 1);
    let rect = place(Extent { width, height }, Anchor::Center, content, content);
    let inner = inner_width(rect.width);
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(
        Constraint::Length(1),
        Node::Text(TextNode::styled(fit(&message, inner), theme.dim()).wrap(WrapMode::NoWrap)),
    );
    shell(
        rect,
        Shell::new(theme.overlay_border())
            .shield(PANEL)
            .title(Title::new(t("shortcuts.title")).close(CLOSE))
            .hover(hover),
        theme,
        Node::Stack(stack),
    )
}

impl Overlay for ShortcutsOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::SHORTCUTS
    }

    /// 高于普通浮层、低于确认框：审批弹出来时永远压在上面
    fn rank(&self) -> u8 {
        25
    }

    /// 只遮自己的矩形：下层的屏还看得见，用户知道自己正在查哪一屏
    fn covers(&self) -> bool {
        false
    }

    fn outside(&self) -> Option<Outside> {
        Some(Outside {
            hits: &[PANEL, CLOSE],
            prefixes: &[],
            surfaces: &[],
        })
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let close = matches!(
            effect,
            crate::Effect::Action(Action::Escape | Action::Dismiss)
        ) || matches!(effect, crate::Effect::Key(key) if key.code == KeyCode::Esc)
            || matches!(effect, crate::Effect::Hit { id, .. } if id == CLOSE);
        if close {
            return PopupOutcome {
                close: true,
                ..PopupOutcome::default()
            };
        }
        // 其余键吞掉：面板是模态遮挡，打字不该落到下层
        let Some(target) = self.target(effect) else {
            return PopupOutcome::default();
        };
        if target == self.scroll {
            return PopupOutcome::default();
        }
        self.scroll = target;
        PopupOutcome {
            ..PopupOutcome::default()
        }
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        let content = cx.layout.content;
        if content.width < NARROW_WIDTH || content.height < NARROW_HEIGHT {
            return Some((compose_narrow(content, cx.theme, cx.hover), None));
        }
        let max_width = content.width.saturating_sub(GAP).min(MAX_WIDTH);
        let pairwise = max_width >= TWO_COLUMN_MIN && self.pair.width() + CHROME <= max_width;
        let layout = if pairwise {
            &mut self.pair
        } else {
            &mut self.single
        };
        let node = compose(
            layout,
            &mut self.scroll,
            &mut self.visible,
            content,
            cx.theme,
            cx.hover,
        );
        Some((node, None))
    }
}

impl ShortcutsOverlay {
    /// 这一下要滚到哪一行；不是滚动键就 `None`（键照样吞掉）
    fn target(&self, effect: &crate::Effect) -> Option<usize> {
        let max = self.total.saturating_sub(self.visible.max(1)) as i32;
        let page = self.visible.max(1) as i32;
        let at = self.scroll as i32;
        let target = match effect {
            crate::Effect::Action(Action::ScrollUp) => at - 1,
            crate::Effect::Action(Action::ScrollDown) => at + 1,
            crate::Effect::Action(Action::PageUp) => at - page,
            crate::Effect::Action(Action::PageDown) => at + page,
            crate::Effect::Action(Action::ScrollTop) => 0,
            crate::Effect::Action(Action::ScrollBottom) => max,
            // 有输入位时方向键先被键位表翻成编辑移动，面板占着键盘就当滚动
            crate::Effect::Action(Action::Edit(EditCommand::Move {
                motion: Motion::VisualUp,
                ..
            })) => at - 1,
            crate::Effect::Action(Action::Edit(EditCommand::Move {
                motion: Motion::VisualDown,
                ..
            })) => at + 1,
            crate::Effect::Key(key) => match key.code {
                KeyCode::Up => at - 1,
                KeyCode::Down => at + 1,
                KeyCode::PageUp => at - page,
                KeyCode::PageDown => at + page,
                KeyCode::Home => 0,
                KeyCode::End => max,
                _ => return None,
            },
            // 只有落在面板上的滚轮会送到这里
            crate::Effect::Scroll { lines, .. } => match lines.signum() {
                -1 => at - 1,
                1 => at + 1,
                _ => return None,
            },
            _ => return None,
        };
        Some(target.clamp(0, max) as usize)
    }
}
