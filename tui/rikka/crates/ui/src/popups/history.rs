//! 历史窗口：从用户消息里检索并回填草稿

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_render::{Constraint, Direction, Node, Rect, StackNode, TextPoint, TextSpan};
use tui_shell::Action;
use tui_shell::{SessionEntry, TranscriptItem};

use super::list_body::{self, Nav};
use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, dismisses};
use crate::i18n::t;
use crate::shortcuts::{Entry, note};
use rikka_tui::button::{Item, Primary};
use rikka_tui::editor::Editor;
use rikka_tui::list::{ClickEntry, ListCursor};
use rikka_tui::surface::{
    Anchor, Extent, Footer, Shell, Title, fit, inner_width, list_row, place, push_line, shell,
    strip_break, text_row,
};
use rikka_tui::theme::Theme;

const PANEL: &str = "history-panel";
const ITEM: &str = "history:";
const SURFACE: &str = "overlay-history";
const CLOSE: &str = "history:close";
const CONFIRM: &str = "history:confirm";

pub(super) fn outside() -> Outside {
    Outside {
        hits: &[PANEL, CLOSE, CONFIRM],
        prefixes: &[ITEM],
        surfaces: &[SURFACE],
    }
}

#[derive(Debug, Clone)]
pub struct HistoryOverlay {
    pub query: String,
    pub cursor: ListCursor,
}

pub fn open_history() -> HistoryOverlay {
    HistoryOverlay {
        query: String::new(),
        cursor: ListCursor::default(),
    }
}

pub(super) fn compose(
    session: &SessionEntry,
    history: &mut HistoryOverlay,
    content: Rect,
    input: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    let filtered: Vec<&str> = history_rows(session, &history.query).collect();
    let visible = 8;
    let count = filtered.len().min(visible);
    history.cursor.set_visible(count.max(1));
    history.cursor.clamp(filtered.len());
    let start = history.cursor.start(filtered.len());
    let height = u16::try_from(count + 5).unwrap_or(14).min(content.height);
    let rect = place(
        Extent {
            width: content.width.min(70),
            height,
        },
        Anchor::AboveInput,
        content,
        input,
    );
    let inner = inner_width(rect.width);
    let mut stack = StackNode::new(Direction::Vertical);
    let mut header = Vec::new();
    push_line(
        &mut header,
        fit(&format!("  / {}", history.query), inner),
        theme.accent(),
        None,
    );
    strip_break(&mut header);
    stack = stack.child(Constraint::Length(1), text_row(header));
    for (offset, entry) in filtered.iter().skip(start).take(count).enumerate() {
        let index = start + offset;
        let mut spans: Vec<TextSpan> = Vec::new();
        let fill = list_body::push_row(&mut spans, entry, index, &history.cursor, inner, theme);
        stack = stack.child(
            Constraint::Length(1),
            list_row(
                SURFACE,
                format!("{SURFACE}#{index}"),
                index,
                inner,
                fill,
                Some(format!("{ITEM}{index}")),
                spans,
            ),
        );
    }
    let footer = Footer::hints(vec![Item::label(t("overlay.options_select"))])
        .primary(Primary::solid(CONFIRM, t("history.adopt"), theme));
    Some((
        shell(
            rect,
            Shell::new(theme.overlay_border())
                .shield(PANEL)
                .title(Title::new(t("history.title")).close(CLOSE))
                .footer(footer)
                .hover(hover),
            theme,
            Node::Stack(stack),
        ),
        None,
    ))
}

pub(super) fn handle(
    session: &SessionEntry,
    overlay: &mut HistoryOverlay,
    effect: &crate::Effect,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    match effect {
        _ if dismisses(effect) => outcome.close = true,
        crate::Effect::Action(Action::SendPrompt | Action::Confirm)
        | crate::Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            ..
        }) => apply_history(session, overlay, draft, outcome),
        crate::Effect::Key(key) => match key.code {
            KeyCode::Char(ch) if !key.modifiers.ctrl && !key.modifiers.alt => {
                overlay.query.push(ch);
                overlay.cursor.reset();
            }
            KeyCode::Backspace => {
                overlay.query.pop();
                overlay.cursor.reset();
            }
            KeyCode::Up | KeyCode::Down => navigate_list(session, overlay, effect, draft, outcome),
            _ => {}
        },
        crate::Effect::Hit { id, .. } if id == CLOSE => outcome.close = true,
        crate::Effect::Hit { id, .. } if id == CONFIRM => {
            apply_history(session, overlay, draft, outcome);
        }
        crate::Effect::Hit { .. } | crate::Effect::Scroll { .. } | crate::Effect::Hover(_) => {
            navigate_list(session, overlay, effect, draft, outcome)
        }
        _ => {}
    }
}

fn navigate_list(
    session: &SessionEntry,
    overlay: &mut HistoryOverlay,
    effect: &crate::Effect,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    let len = history_rows(session, &overlay.query).count();
    match list_body::navigate(&mut overlay.cursor, len, effect, ITEM, ClickEntry::Single) {
        Some(Nav::Entered(_)) => apply_history(session, overlay, draft, outcome),
        Some(Nav::Changed) => {}
        None => {}
    }
}

fn apply_history(
    session: &SessionEntry,
    overlay: &mut HistoryOverlay,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    let Some(entry) = history_rows(session, &overlay.query).nth(overlay.cursor.selected()) else {
        return;
    };
    draft.clear();
    draft.insert_text(entry);
    outcome.close = true;
}

/// 用户消息逆序迭代；过滤不缓存，流式期间投影变化下一帧就能看到
///
/// 只借投影里的原文，不复制；`compose` 收集可见行，计数只走 `count()`
fn history_rows<'a>(session: &'a SessionEntry, query: &str) -> impl Iterator<Item = &'a str> + 'a {
    let needle = query.to_lowercase();
    session
        .projection
        .iter()
        .flat_map(|projection| projection.turns.iter().rev())
        .flat_map(|turn| turn.items.iter().rev())
        .filter_map(move |item| {
            let TranscriptItem::User { text, .. } = item else {
                return None;
            };
            let text = text.trim();
            (!text.is_empty() && rikka_tui::text::contains_lower(text, &needle)).then_some(text)
        })
}

impl Overlay for HistoryOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::HISTORY
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        let (Some(session), Some(draft)) = (cx.session, cx.draft.as_deref_mut()) else {
            return outcome;
        };
        handle(session, self, effect, draft, &mut outcome);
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

    fn claims(&self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Up | KeyCode::Down | KeyCode::Backspace => {
                true
            }
            KeyCode::Char(_) => !key.modifiers.ctrl && !key.modifiers.alt,
            _ => false,
        }
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        vec![
            Entry::new(
                vec![bare(KeyCode::Up), bare(KeyCode::Down)],
                t("shortcut.move").to_owned(),
            ),
            Entry::key(KeyCode::Enter, t("shortcut.adopt").to_owned()),
            Entry::key(KeyCode::Esc, t("shortcut.close").to_owned()),
            note(t("shortcut.filter").to_owned()),
        ]
    }
}
