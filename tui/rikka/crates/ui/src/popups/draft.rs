//! 全屏草稿：把输入卡内容铺满内容区编辑
//!
//! 宿主给出草稿铺满的矩形（状态行之上），窗口只在这块矩形里排版
//!
//! 长草稿的窗口、滚轮与贴边拖选都与对话草稿同一套：跟随 caret，被拉走后
//! 原地不动，光标一动再吸附回来；拖选越过可见窗口时按 tick 推进

use tui_input::DragEdge;
use tui_input::{EditCommand, KeyCode, KeyEvent, Motion};
use tui_render::{Node, Size, TextCache, TextPoint};
use tui_shell::Action;
use tui_shell::SessionEntry;

use super::{Ctx, HandleCx, Layout, Overlay, OverlayId, PopupOutcome, TextSlot, dismisses};
use crate::UiAction;
use crate::focus::FocusEdit;
use crate::i18n::t;
use crate::input::{CaretTarget, apply_edit, cut_text};
use crate::screens::chat::OVERLAY_DRAFT_ID;
use crate::shortcuts::{Entry, note};
use rikka_tui::editor::{Editor, LineMode};
use rikka_tui::field::{FieldFrame, FieldScroll, FieldSpec, FieldTone, mode_tag_window};
use rikka_tui::surface::{Anchor, Extent, place};
use rikka_tui::theme::Theme;

/// 贴边推进的间隔；与对话草稿同一条节奏
const DRAG_TICK_MS: u64 = 50;

/// 全屏草稿的窗口状态：滚动、待应用的滚轮与贴边拖选
#[derive(Debug, Clone, Default)]
pub struct FullDraftState {
    scroll: FieldScroll,
    /// 滚轮只记意图：窗口几何要到排版时才量得出来
    pending: i32,
    drag: Option<DragEdge>,
    tick: Option<u64>,
}

impl FullDraftState {
    /// 拖选贴边时每轮都要补帧推进
    pub(super) fn dragging(&self) -> bool {
        self.drag.is_some()
    }
}

pub(super) fn compose<'a>(
    draft: &mut Editor,
    layout: Layout,
    state: &'a mut FullDraftState,
    theme: &Theme,
    cache: &mut TextCache,
) -> Option<(Node<'a>, Option<TextPoint>)> {
    let content = layout.content;
    let now_ms = layout.now_ms;
    // 铺到状态行之上为止，卡片底边正对状态行
    let rect = place(
        Extent {
            width: content.width,
            height: content.height.saturating_sub(u16::from(layout.status)),
        },
        Anchor::Fill,
        content,
        layout.input,
    );
    let spec = FieldSpec {
        region: OVERLAY_DRAFT_ID,
        prefix: "",
        tag: None,
        placeholder: t("editor.placeholder"),
        lines: LineMode::Multi,
        frame: FieldFrame::Card { focused: true },
        tone: FieldTone::Draft,
        mask: false,
        icon: None,
    }
    .with_mode_tag(draft);
    let inner = spec.inner_width(rect.width).max(1);
    let visible = usize::from(rect.height.saturating_sub(2));
    let lines = std::mem::take(&mut state.pending);
    if lines != 0 {
        let rows = usize::from(spec.rows(draft, rect.width, cache));
        state.scroll.scroll_by(lines, rows, visible);
    }
    if let Some(edge) = state.drag
        && state
            .tick
            .is_none_or(|last| now_ms.saturating_sub(last) >= DRAG_TICK_MS)
    {
        state.tick = Some(now_ms);
        spec.drag(draft, inner, visible, &mut state.scroll, edge, cache);
    }
    let view = spec.view_scrolled(
        draft,
        Size::new(rect.width, rect.height),
        &mut state.scroll,
        theme,
        cache,
    );
    let caret = view.caret;
    Some((
        Node::Area {
            rect,
            child: Box::new(view.node),
        },
        Some(caret),
    ))
}

pub(super) fn handle(
    effect: &crate::Effect,
    draft: &mut Editor,
    state: &mut FullDraftState,
    outcome: &mut PopupOutcome,
) {
    if dismisses(effect) {
        outcome.close = true;
        return;
    }
    if matches!(effect, crate::Effect::Action(Action::SendPrompt)) {
        outcome.close = true;
        outcome.submit = true;
        return;
    }
    match effect {
        crate::Effect::Scroll { lines, .. } => {
            state.pending = state.pending.saturating_add(*lines);
            return;
        }
        crate::Effect::Drag { edge, .. } => {
            if edge.is_some() && state.drag.is_none() {
                // 贴边第一次立刻推进一行，不用等满一个间隔
                state.tick = None;
            }
            state.drag = *edge;
            return;
        }
        _ => {}
    }
    // 纵向移动要软换行几何，这个窗口拿不到；按硬换行近似，扩选共用同一条路径
    let vertical = match effect {
        crate::Effect::Action(Action::Edit(EditCommand::Move { motion, extend })) => match motion {
            Motion::VisualUp => Some((true, *extend)),
            Motion::VisualDown => Some((false, *extend)),
            _ => None,
        },
        _ => None,
    };
    if let Some((up, extend)) = vertical {
        let target = if up {
            draft.move_line(-1)
        } else {
            draft.move_line(1)
        };
        draft.move_to(target, extend);
        state.scroll.follow();
        return;
    }
    let target = CaretTarget {
        region: OVERLAY_DRAFT_ID,
        window: mode_tag_window(draft),
        len: draft.text().len(),
    };
    // 剪切（Kill 选区）与 Ctrl+C 同一条出口：文本交给前端写系统剪贴板
    let cut = match effect {
        crate::Effect::Action(Action::Edit(command)) => cut_text(command, draft),
        _ => None,
    };
    if apply_edit(effect, draft, Some(target)) {
        // 打字与落点都把窗口拉回光标，滚轮拉走的窗口到此为止
        state.scroll.follow();
    }
    if let Some(text) = cut {
        outcome.actions.push(UiAction::Copy(text));
    }
}

impl Overlay for FullDraftState {
    fn kind(&self) -> OverlayId {
        OverlayId::FULL_DRAFT
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        if let Some(draft) = cx.draft.as_deref_mut() {
            handle(effect, draft, self, &mut outcome);
        }
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        // 窗口里的输入位指的是宿主草稿，没有草稿就画不出来
        let draft = cx.draft.as_deref_mut()?;
        compose(draft, cx.layout, self, cx.theme, cx.cache)
    }

    fn text_slot(&self, _session: Option<&SessionEntry>) -> Option<TextSlot> {
        Some(TextSlot::Draft)
    }

    /// `Draft` 槽的编辑器是宿主草稿，由窗口就地改
    fn edit(
        &mut self,
        _session: Option<&SessionEntry>,
        slot: TextSlot,
        draft: Option<&mut Editor>,
        edit: FocusEdit,
    ) -> bool {
        match (slot, draft) {
            (TextSlot::Draft, Some(draft)) => edit.apply(draft),
            _ => false,
        }
    }

    /// 贴边拖选还在推进
    fn animating(&self, _now_ms: u64) -> bool {
        self.dragging()
    }

    /// 全屏草稿是编辑器：裸键都归它，收尾只有 Esc 与发送
    fn claims(&self, key: KeyEvent) -> bool {
        matches!(key.code, KeyCode::Esc | KeyCode::Enter)
            || (!key.modifiers.ctrl && !key.modifiers.alt)
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        vec![
            Entry::key(KeyCode::Esc, t("shortcut.dismiss_draft").to_owned()),
            note(t("shortcut.edit_active").to_owned()),
        ]
    }
}
