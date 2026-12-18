//! 回退窗口：列出带用户消息的回合，选一轮删掉它及其之后的对话

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_model::{TurnId, caps};
use tui_render::{Constraint, Direction, Node, Rect, StackNode, TextPoint, TextSpan};
use tui_shell::{Action, SessionEntry, TranscriptItem, TurnEntry};

use super::list_body::{self, Nav};
use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, SyncCx, dismisses};
use crate::UiAction;
use crate::i18n::{t, tf};
use crate::shortcuts::Entry;
use rikka_tui::button::{Item, Primary};
use rikka_tui::list::{ClickEntry, ListCursor};
use rikka_tui::surface::{
    Anchor, Extent, Footer, Shell, Title, fit, inner_width, list_row, place, push_line, shell,
    strip_break, text_row,
};
use rikka_tui::theme::Theme;

const PANEL: &str = "rewind-panel";
const ITEM: &str = "rewind:";
const SURFACE: &str = "overlay-rewind";
const CLOSE: &str = "rewind:close";
const CONFIRM: &str = "rewind:confirm";
const VISIBLE_ROWS: usize = 8;
const MAX_WIDTH: u16 = 70;

pub(super) fn outside() -> Outside {
    Outside {
        hits: &[PANEL, CLOSE, CONFIRM],
        prefixes: &[ITEM],
        surfaces: &[SURFACE],
    }
}

#[derive(Debug, Clone, Default)]
pub struct RewindOverlay {
    pub cursor: ListCursor,
}

/// 打开回退列表；`at` 有值时把游标预选到该回合，找不到就选最近一轮
pub fn open_rewind(session: &SessionEntry, at: Option<&TurnId>) -> RewindOverlay {
    let len = rewind_rows(session).count();
    let index = at
        .and_then(|at| rewind_rows(session).position(|(_, turn, _)| &turn.turn == at))
        .unwrap_or(0);
    let mut cursor = ListCursor::default();
    cursor.select(index, len);
    RewindOverlay { cursor }
}

pub(super) fn compose(
    session: &SessionEntry,
    rewind: &mut RewindOverlay,
    content: Rect,
    input: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    let total = session
        .projection
        .as_ref()
        .map_or(0, |projection| projection.turns.len());
    let len = rewind_rows(session).count();
    let count = len.clamp(1, VISIBLE_ROWS);
    // 上下边框 + 最多 8 行；有回合才加两行底栏
    let height = u16::try_from(count + if len == 0 { 2 } else { 4 })
        .unwrap_or(12)
        .min(content.height);
    let rect = place(
        Extent {
            width: content.width.min(MAX_WIDTH),
            height,
        },
        Anchor::AboveInput,
        content,
        input,
    );
    let inner = inner_width(rect.width);
    let mut stack = StackNode::new(Direction::Vertical);
    let mut hint = None;
    if len == 0 {
        let mut spans = Vec::new();
        push_line(
            &mut spans,
            fit(&format!("  {}", t("rewind.empty")), inner),
            theme.dim(),
            None,
        );
        strip_break(&mut spans);
        stack = stack.child(Constraint::Length(1), text_row(spans));
    } else {
        rewind.cursor.set_visible(count);
        rewind.cursor.clamp(len);
        let start = rewind.cursor.start(len);
        for (offset, (index, _, text)) in rewind_rows(session).skip(start).take(count).enumerate() {
            let at = start + offset;
            let mut spans: Vec<TextSpan> = Vec::new();
            let fill =
                list_body::push_row(&mut spans, &preview(text), at, &rewind.cursor, inner, theme);
            stack = stack.child(
                Constraint::Length(1),
                list_row(
                    SURFACE,
                    format!("{SURFACE}#{index}"),
                    at,
                    inner,
                    fill,
                    Some(format!("{ITEM}{at}")),
                    spans,
                ),
            );
        }
        hint = rewind_rows(session)
            .nth(rewind.cursor.selected())
            .map(|(index, _, _)| {
                tf(
                    "rewind.delete_count",
                    &[("count", &(total - index).to_string())],
                )
            });
    }
    let mut spec = Shell::new(theme.overlay_border())
        .shield(PANEL)
        .title(Title::new(t("rewind.title")).close(CLOSE))
        .hover(hover);
    if let Some(hint) = hint {
        spec = spec.footer(
            Footer::hints(vec![
                Item::label(t("overlay.options_select")),
                Item::label(hint),
            ])
            .primary(Primary::solid(CONFIRM, t("rewind.confirm"), theme)),
        );
    }
    Some((shell(rect, spec, theme, Node::Stack(stack)), None))
}

pub(super) fn handle(
    session: &SessionEntry,
    overlay: &mut RewindOverlay,
    effect: &crate::Effect,
    outcome: &mut PopupOutcome,
) {
    let len = rewind_rows(session).count();
    match effect {
        _ if dismisses(effect) => outcome.close = true,
        crate::Effect::Action(Action::SendPrompt | Action::Confirm)
        | crate::Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            ..
        }) => apply(session, overlay, outcome),
        crate::Effect::Hit { id, .. } if id == CLOSE => outcome.close = true,
        crate::Effect::Hit { id, .. } if id == CONFIRM => apply(session, overlay, outcome),
        crate::Effect::Key(KeyEvent {
            code: KeyCode::Up | KeyCode::Down,
            ..
        })
        | crate::Effect::Hit { .. }
        | crate::Effect::Scroll { .. }
        | crate::Effect::Hover(_) => {
            match list_body::navigate(&mut overlay.cursor, len, effect, ITEM, ClickEntry::Double) {
                Some(Nav::Entered(_)) => apply(session, overlay, outcome),
                Some(Nav::Changed) => {}
                None => {}
            }
        }
        _ => {}
    }
}

fn apply(session: &SessionEntry, overlay: &mut RewindOverlay, outcome: &mut PopupOutcome) {
    let Some((_, turn, _)) = rewind_rows(session).nth(overlay.cursor.selected()) else {
        return;
    };
    outcome.actions.push(UiAction::Rewind {
        session: session.meta.id.clone(),
        at: turn.turn.clone(),
    });
    outcome.close = true;
}

/// 倒序列出带用户消息的回合；删除范围从该回合一直到会话末尾，所以越靠前的
/// 一轮删得越多。只借投影里的原文，预览由调用方按需生成
fn rewind_rows<'a>(
    session: &'a SessionEntry,
) -> impl Iterator<Item = (usize, &'a TurnEntry, &'a str)> + 'a {
    session
        .projection
        .iter()
        .flat_map(|projection| projection.turns.iter().enumerate().rev())
        .filter_map(|(index, turn)| {
            let text = turn.items.iter().find_map(|item| match item {
                TranscriptItem::User { text, .. } => Some(text.as_str()),
                _ => None,
            })?;
            Some((index, turn, text))
        })
}

/// 列表一行只放一段：空白折叠，空消息给一个占位
fn preview(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        t("rewind.blank").to_owned()
    } else {
        text
    }
}

impl Overlay for RewindOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::REWIND
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        let Some(session) = cx.session else {
            return outcome;
        };
        handle(session, self, effect, &mut outcome);
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        compose(
            cx.session?,
            self,
            cx.layout.content,
            cx.layout.input,
            cx.theme,
            cx.hover,
        )
    }

    fn outside(&self) -> Option<Outside> {
        Some(outside())
    }

    /// 能力位消失、投影被回收或会话开始跑：窗口不再可用，直接收起
    fn sync(&mut self, cx: &SyncCx<'_>) -> bool {
        let Some(session) = cx.session else {
            return true;
        };
        !cx.app.has(caps::SESSIONS_REWIND)
            || session.projection.is_none()
            || matches!(
                session.meta.status,
                tui_model::SessionStatus::Working | tui_model::SessionStatus::Waiting
            )
    }

    fn claims(&self, key: KeyEvent) -> bool {
        matches!(
            key.code,
            KeyCode::Esc | KeyCode::Enter | KeyCode::Up | KeyCode::Down
        )
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        vec![
            Entry::new(
                vec![bare(KeyCode::Up), bare(KeyCode::Down)],
                t("shortcut.move").to_owned(),
            ),
            Entry::key(KeyCode::Enter, t("shortcut.rewind").to_owned()),
            Entry::key(KeyCode::Esc, t("shortcut.cancel").to_owned()),
        ]
    }
}
