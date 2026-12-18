//! 技能列表：裸 `/skill` 的本地列举
//!
//! 只读发现：不建会话、不跑模型、不调工具。选中一行把 `/skill:<name>` 填回草稿，
//! 任务仍由用户自己写；进入时由宿主重取一次目录，旧列表先顶上

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_model::SkillSpec;
use tui_render::{Constraint, Direction, Node, Rect, StackNode, TextPoint, TextSpan};
use tui_shell::Action;
use tui_shell::SessionEntry;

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

const PANEL: &str = "skills-panel";
const ITEM: &str = "skills:";
const SURFACE: &str = "overlay-skills";
const CLOSE: &str = "skills:close";
const ADOPT: &str = "skills:adopt";

pub(super) fn outside() -> Outside {
    Outside {
        hits: &[PANEL, CLOSE, ADOPT],
        prefixes: &[ITEM],
        surfaces: &[SURFACE],
    }
}

#[derive(Debug, Clone, Default)]
pub struct SkillsOverlay {
    pub cursor: ListCursor,
}

pub fn open_skills() -> SkillsOverlay {
    SkillsOverlay::default()
}

pub(super) fn compose(
    skills: &[SkillSpec],
    overlay: &mut SkillsOverlay,
    content: Rect,
    input: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    let count = skills.len();
    let visible = 8.min(count).max(1);
    overlay.cursor.set_visible(visible);
    overlay.cursor.clamp(count);
    let start = overlay.cursor.start(count);
    let height = u16::try_from(visible + 5).unwrap_or(13).min(content.height);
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
    if skills.is_empty() {
        let mut spans = Vec::new();
        push_line(&mut spans, fit(t("skills.empty"), inner), theme.dim(), None);
        strip_break(&mut spans);
        stack = stack.child(Constraint::Length(1), text_row(spans));
    }
    for (offset, skill) in skills.iter().skip(start).take(visible).enumerate() {
        let index = start + offset;
        let text = format!("{:26} · {}", skill.name, skill.description);
        let mut spans: Vec<TextSpan> = Vec::new();
        let fill = list_body::push_row(&mut spans, &text, index, &overlay.cursor, inner, theme);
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
        .primary(Primary::solid(ADOPT, t("skills.adopt"), theme));
    Some((
        shell(
            rect,
            Shell::new(theme.overlay_border())
                .shield(PANEL)
                .title(Title::new(t("skills.title")).close(CLOSE))
                .footer(footer)
                .hover(hover),
            theme,
            Node::Stack(stack),
        ),
        None,
    ))
}

pub(super) fn handle(
    skills: &[SkillSpec],
    overlay: &mut SkillsOverlay,
    effect: &crate::Effect,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    match effect {
        _ if dismisses(effect) => outcome.close = true,
        crate::Effect::Hit { id, .. } if id == CLOSE => outcome.close = true,
        crate::Effect::Hit { id, .. } if id == ADOPT => adopt(skills, overlay, draft, outcome),
        crate::Effect::Action(Action::SendPrompt | Action::Confirm)
        | crate::Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            ..
        }) => adopt(skills, overlay, draft, outcome),
        crate::Effect::Key(KeyEvent {
            code: KeyCode::Up | KeyCode::Down,
            ..
        })
        | crate::Effect::Hit { .. }
        | crate::Effect::Scroll { .. }
        | crate::Effect::Hover(_) => navigate(skills, overlay, effect, draft, outcome),
        _ => {}
    }
}

fn navigate(
    skills: &[SkillSpec],
    overlay: &mut SkillsOverlay,
    effect: &crate::Effect,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    match list_body::navigate(
        &mut overlay.cursor,
        skills.len(),
        effect,
        ITEM,
        ClickEntry::Single,
    ) {
        Some(Nav::Entered(_)) => adopt(skills, overlay, draft, outcome),
        Some(Nav::Changed) => {}
        None => {}
    }
}

fn adopt(
    skills: &[SkillSpec],
    overlay: &mut SkillsOverlay,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    let Some(skill) = skills.get(overlay.cursor.selected()) else {
        outcome.close = true;
        return;
    };
    let text = format!("/skill:{} ", skill.name);
    draft.clear();
    draft.insert_text(&text);
    outcome.close = true;
}

impl Overlay for SkillsOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::SKILLS
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        let (session, app) = (cx.session, cx.app);
        let skills = match session {
            Some(entry) => entry.skills.as_slice(),
            None => app.dir_skills.skills.as_slice(),
        };
        if let Some(draft) = cx.draft.as_deref_mut() {
            handle(skills, self, effect, draft, &mut outcome);
        }
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        let skills = match cx.session {
            Some(entry) => entry.skills.as_slice(),
            None => cx.app.dir_skills.skills.as_slice(),
        };
        compose(
            skills,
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
        matches!(
            key.code,
            KeyCode::Esc
                | KeyCode::Enter
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
        )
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
            note(t("skills.hint").to_owned()),
        ]
    }
}
