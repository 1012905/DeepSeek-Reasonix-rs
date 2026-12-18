//! 启动组选择器：`/kernel` 无参时列出 `startup.toml` 的组，选中后进确认框

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_render::{Constraint, Direction, Node, Rect, StackNode, TextPoint, TextSpan};
use tui_shell::Action;
use tui_shell::SessionEntry;

use super::list_body::{self, Nav};
use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, dismisses};
use crate::KernelEntry;
use crate::i18n::t;
use crate::shortcuts::{Entry, note};
use rikka_tui::button::{Item, Primary};
use rikka_tui::list::{ClickEntry, ListCursor};
use rikka_tui::surface::{
    Anchor, Extent, Footer, Shell, Title, inner_width, list_row, place, shell,
};
use rikka_tui::theme::Theme;

const PANEL: &str = "kernel-panel";
const ITEM: &str = "kernel:";
const SURFACE: &str = "overlay-kernel";
const CLOSE: &str = "kernel:close";
const ADOPT: &str = "kernel:adopt";

pub(super) fn outside() -> Outside {
    Outside {
        hits: &[PANEL, CLOSE, ADOPT],
        prefixes: &[ITEM],
        surfaces: &[SURFACE],
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct KernelOverlay {
    kernels: Vec<KernelEntry>,
    cursor: ListCursor,
    /// 引导屏的启动选择：必选、居中、无关闭入口（Esc/点外/关闭按钮都不收），
    /// Ctrl+C 仍按浮层通用策略收起
    startup: bool,
}

pub(crate) fn open_kernels(kernels: &[KernelEntry]) -> KernelOverlay {
    KernelOverlay {
        kernels: kernels.to_vec(),
        cursor: ListCursor::default(),
        startup: false,
    }
}

pub(crate) fn open_kernels_startup(kernels: &[KernelEntry]) -> KernelOverlay {
    KernelOverlay {
        kernels: kernels.to_vec(),
        cursor: ListCursor::default(),
        startup: true,
    }
}

pub(super) fn compose(
    kernels: &[KernelEntry],
    cursor: &mut ListCursor,
    startup: bool,
    content: Rect,
    input: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    let count = kernels.len();
    let visible = 8.min(count).max(1);
    cursor.set_visible(visible);
    cursor.clamp(count);
    let start = cursor.start(count);
    let height = u16::try_from(visible + 5).unwrap_or(13).min(content.height);
    let anchor = if startup {
        Anchor::Center
    } else {
        Anchor::AboveInput
    };
    let rect = place(
        Extent {
            width: content.width.min(70),
            height,
        },
        anchor,
        content,
        input,
    );
    let inner = inner_width(rect.width);
    let mut stack = StackNode::new(Direction::Vertical);
    for (offset, kernel) in kernels.iter().skip(start).take(visible).enumerate() {
        let index = start + offset;
        let text = match kernel.description.as_deref() {
            Some(description) => format!("{} · {description}", kernel.id),
            None => kernel.id.clone(),
        };
        let mut spans: Vec<TextSpan> = Vec::new();
        let fill = list_body::push_row(&mut spans, &text, index, cursor, inner, theme);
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
    let footer = Footer::hints(vec![Item::label(t("overlay.options_select"))]).primary(
        Primary::solid(ADOPT, format!("↵ {}", t("shortcut.adopt")), theme),
    );
    let title = if startup {
        Title::new(t("kernel.title"))
    } else {
        Title::new(t("kernel.title")).close(CLOSE)
    };
    Some((
        shell(
            rect,
            Shell::new(theme.overlay_border())
                .shield(PANEL)
                .title(title)
                .footer(footer)
                .hover(hover),
            theme,
            Node::Stack(stack),
        ),
        None,
    ))
}

pub(super) fn handle(
    kernels: &[KernelEntry],
    cursor: &mut ListCursor,
    startup: bool,
    effect: &crate::Effect,
    outcome: &mut PopupOutcome,
) {
    match effect {
        _ if !startup && dismisses(effect) => outcome.close = true,
        crate::Effect::Hit { id, .. } if !startup && id == CLOSE => outcome.close = true,
        crate::Effect::Hit { id, .. } if id == ADOPT => pick(kernels, cursor, startup, outcome),
        crate::Effect::Action(Action::SendPrompt | Action::Confirm)
        | crate::Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            ..
        }) => pick(kernels, cursor, startup, outcome),
        crate::Effect::Key(KeyEvent {
            code: KeyCode::Up | KeyCode::Down,
            ..
        })
        | crate::Effect::Hit { .. }
        | crate::Effect::Scroll { .. }
        | crate::Effect::Hover(_) => {
            if let Some(Nav::Entered(_)) =
                list_body::navigate(cursor, kernels.len(), effect, ITEM, ClickEntry::Single)
            {
                pick(kernels, cursor, startup, outcome);
            }
        }
        _ => {}
    }
}

fn pick(kernels: &[KernelEntry], cursor: &ListCursor, startup: bool, outcome: &mut PopupOutcome) {
    let Some(kernel) = kernels.get(cursor.selected()) else {
        outcome.close = true;
        return;
    };
    outcome.kernel_pick = Some(super::KernelPick {
        id: kernel.id.clone(),
        startup,
    });
    outcome.close = true;
}

impl Overlay for KernelOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::KERNEL
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        let Self {
            kernels,
            cursor,
            startup,
        } = self;
        handle(kernels, cursor, *startup, effect, &mut outcome);
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        let Self {
            kernels,
            cursor,
            startup,
        } = self;
        compose(
            kernels,
            cursor,
            *startup,
            cx.layout.content,
            cx.layout.input,
            cx.theme,
            cx.hover,
        )
    }

    fn outside(&self) -> Option<Outside> {
        (!self.startup).then(outside)
    }

    fn claims(&self, key: KeyEvent) -> bool {
        matches!(
            key.code,
            KeyCode::Enter | KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
        ) || (!self.startup && matches!(key.code, KeyCode::Esc))
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        let mut entries = vec![
            Entry::new(
                vec![bare(KeyCode::Up), bare(KeyCode::Down)],
                t("shortcut.move").to_owned(),
            ),
            Entry::key(KeyCode::Enter, t("shortcut.adopt").to_owned()),
        ];
        if !self.startup {
            entries.push(Entry::key(KeyCode::Esc, t("shortcut.close").to_owned()));
        }
        entries.push(note(
            if self.startup {
                t("kernel.startup_hint")
            } else {
                t("kernel.hint")
            }
            .to_owned(),
        ));
        entries
    }
}
