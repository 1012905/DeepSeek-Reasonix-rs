//! 目标详情：点提示行上的芯片弹出，只读
//!
//! 芯片只画阶段，进度、目标与附注都收在这里；内容按面板宽度折行，标签列对齐

use tui_input::KeyCode;
use tui_model::GoalState;
use tui_render::{
    Constraint, Direction, Node, Rect, StackNode, TextCache, TextNode, TextPoint, TextSpan,
    WrapMode,
};
use tui_shell::Action;

use crate::format::{GoalRole, goal_segments};
use crate::i18n::t;
use crate::popups::Ctx;
use rikka_tui::surface::{Anchor, Extent, Shell, Title, inner_width, place, shell};
use rikka_tui::text;
use rikka_tui::theme::Theme;

use super::{HandleCx, Outside, Overlay, OverlayId, PopupOutcome};

/// 面板遮罩：点在面板上不算「点外面」
const PANEL: &str = "goal:panel";
const CLOSE: &str = "goal:close";
const MIN_WIDTH: u16 = 32;
const MAX_WIDTH: u16 = 72;
/// 上下边框占的行数
const CHROME_ROWS: u16 = 2;
/// 边框与左右内边距占的列数，和 `surface::inner_width` 一起看
const CHROME_COLS: u16 = 4;

pub(crate) struct GoalOverlay {
    goal: GoalState,
}

impl GoalOverlay {
    pub(crate) fn new(goal: GoalState) -> Self {
        Self { goal }
    }
}

fn label(role: GoalRole) -> &'static str {
    match role {
        GoalRole::Phase => t("goal.detail_phase"),
        GoalRole::Progress => t("goal.detail_progress"),
        GoalRole::Objective => t("goal.detail_objective"),
        GoalRole::Reason => t("goal.detail_reason"),
    }
}

/// 详情行：标签按最长的那个补空格，值跟在后面；标签列宽也当悬挂缩进的宽度
fn fields(goal: &GoalState) -> (Vec<(String, String)>, u16) {
    let parts = goal_segments(goal);
    let column = parts
        .iter()
        .map(|(role, _)| text::width(label(*role)))
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let rows = parts
        .into_iter()
        .map(|(role, value)| {
            let name = label(role);
            let pad = " ".repeat(usize::from(column.saturating_sub(text::width(name))));
            (format!("{name}{pad}"), value)
        })
        .collect();
    (rows, column)
}

fn compose(
    goal: &GoalState,
    content: Rect,
    theme: &Theme,
    cache: &mut TextCache,
    hover: Option<&str>,
) -> Node<'static> {
    let (fields, hang) = fields(goal);
    let natural = fields
        .iter()
        .map(|(label, value)| text::width(label).saturating_add(text::width(value)))
        .max()
        .unwrap_or(0);
    let width = natural
        .saturating_add(CHROME_COLS)
        .clamp(MIN_WIDTH, MAX_WIDTH)
        .min(content.width);
    let inner = inner_width(width);
    let heights: Vec<u16> = fields
        .iter()
        .map(|(label, value)| {
            let line = format!("{label}{value}");
            cache
                .wrap_hanging(&line, inner, hang, WrapMode::Wrap)
                .height()
        })
        .collect();
    let rows = heights
        .iter()
        .fold(0u16, |sum, height| sum.saturating_add(*height));
    let rect = place(
        Extent {
            width,
            height: rows.saturating_add(CHROME_ROWS),
        },
        Anchor::Center,
        content,
        content,
    );

    let mut stack = StackNode::new(Direction::Vertical);
    for ((label, value), height) in fields.iter().zip(heights) {
        let node = TextNode::from_spans(vec![
            TextSpan::new(label.clone(), theme.dim()),
            TextSpan::new(value.clone(), theme.body()),
        ])
        .wrap(WrapMode::Wrap)
        .hang(hang);
        stack = stack.child(Constraint::Length(height), Node::Text(node));
    }
    shell(
        rect,
        Shell::new(theme.overlay_border())
            .shield(PANEL)
            .title(Title::new(t("goal.detail_title")).close(CLOSE))
            .hover(hover),
        theme,
        Node::Stack(stack),
    )
}

impl Overlay for GoalOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::GOAL
    }

    /// 与选择器同层：都只是看，谁后开谁在上
    fn rank(&self) -> u8 {
        20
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
        PopupOutcome::default()
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        Some((
            compose(&self.goal, cx.layout.content, cx.theme, cx.cache, cx.hover),
            None,
        ))
    }

    fn outside(&self) -> Option<Outside> {
        Some(Outside {
            hits: &[PANEL, CLOSE],
            prefixes: &[],
            surfaces: &[],
        })
    }
}
