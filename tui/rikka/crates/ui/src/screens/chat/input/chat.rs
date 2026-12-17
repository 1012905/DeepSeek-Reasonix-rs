//! 对话视图：会话级消息的分派与补帧判定
//!
//! 窗口与全局键处理完之后才走到这里；视图只产出 `Outcome`，不碰窗口集合

use std::borrow::Cow;

use rikka_tui::spinner;
use tui_render::{Rect, TextCache};
use tui_shell::Action;

use crate::focus::{FocusEdit, TextFocus, ViewRoute};
use crate::screens::chat;
use crate::screens::chat::{ChatView, rows_key};
#[cfg(feature = "media")]
use crate::view::thumbnail_columns;
use crate::view::{Cx, Surface, View, ViewTask, content_columns, elapsed_seconds};
use crate::{Outcome, STREAM_REBUILD_MS, UiAction};

const CLOSE_CONFIRM_MS: u64 = 2_914;

impl View for ChatView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, cache: &mut TextCache) -> Outcome {
        let mut outcome = Outcome::default();
        let Some(entry) = cx.app.sessions.get(&self.session) else {
            return outcome;
        };
        // 面板在时先归它：命中、键位、粘贴、落点与滚轮都先问面板
        if self.panel.is_some() && self.handle_panel(entry, &cx.app.resolved, msg, &mut outcome) {
            return outcome;
        }
        match msg {
            crate::Effect::Action(action) => {
                self.handle_action(cx, entry, action, &mut outcome, cache);
            }
            crate::Effect::Hit { id, action, .. } => {
                let action = action.as_ref().and_then(|payload| payload.get::<Action>());
                self.handle_hit(cx, entry, id, action, &mut outcome, cache);
            }
            crate::Effect::Key(key) => {
                self.handle_key(cx, entry, *key, &mut outcome, cache);
            }
            // 终端自己把 Ctrl+V 吃掉时只回一个空粘贴：这是图片粘贴的第二条触发
            crate::Effect::Paste(paste) if paste.text.is_empty() => {
                self.request_image(&cx.app.resolved, &mut outcome);
            }
            crate::Effect::Paste(_) => {
                self.apply_editor_effect(msg);
            }
            // 点空白、点非消息的可选文字都算点了别处：消息聚焦随之取消
            crate::Effect::Caret { .. } => {
                self.message_focus.take();
                self.apply_editor_effect(msg);
            }
            crate::Effect::Mouse(event)
                if matches!(
                    event.kind,
                    tui_input::MouseEventKind::Up(tui_input::MouseButton::Left)
                ) =>
            {
                self.message_focus.take();
            }
            crate::Effect::CopyText(text) => outcome.actions.push(UiAction::Copy(text.clone())),
            crate::Effect::CopyRefused(_) => {}
            crate::Effect::Scroll { point, lines, .. } => {
                self.handle_scroll(*point, *lines, cache);
            }
            crate::Effect::Drag { region, edge } => {
                self.handle_drag(region, *edge);
            }
            crate::Effect::SelectionDrag { surface, edge } => {
                self.handle_transcript_drag(surface, *edge);
            }
            // 拖选只改选择几何，选区渲染每帧按几何现画
            crate::Effect::SelectionChanged => {}
            // 失焦后收不到抬起事件：贴边推进必须停，否则每轮空转补帧
            crate::Effect::Focus(false) => {
                self.field.drag = None;
            }
            // 新的一次按下接管手势：上一次没收到抬起的贴边推进到此为止
            crate::Effect::Press { .. } => self.transcript_drag = None,
            _ => {}
        }
        outcome
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        crate::screens::chat::view::render_chat(self, cx, area, cache)
    }

    /// 裸 Ctrl+C 只清草稿、再按关屏，与会话是否正在跑无关；打断走 Esc
    fn control_c(&mut self, cx: &Cx<'_>) -> Outcome {
        let mut outcome = Outcome::default();
        // 面板握着键盘时 `edit` 落到它的当前输入框：有字才清得掉；没字就
        // 继续走本屏的关屏节奏，不碰被面板遮住的草稿
        if self.edit(FocusEdit::Clear) {
            self.close_armed_at = None;
            return outcome;
        }
        // 空稿不再直接关屏：先弹提示，窗口内再按一次才关
        if self
            .close_armed_at
            .is_some_and(|armed| cx.now_ms.saturating_sub(armed) <= CLOSE_CONFIRM_MS)
        {
            self.close_armed_at = None;
            outcome.close_screen();
            return outcome;
        }
        self.close_armed_at = Some(cx.now_ms);
        outcome
            .tasks
            .push(ViewTask::Info(crate::t("chat.close_confirm").to_owned()));
        outcome
    }

    fn text_focus(&self) -> Option<TextFocus<'_>> {
        if let Some(panel) = &self.panel {
            return panel.text_focus();
        }
        Some(TextFocus {
            region: Cow::Borrowed(self.draft_region.as_str()),
            editor: &self.draft,
            window: chat::draft_field(&self.draft_region, &self.draft).window(),
        })
    }

    fn edit(&mut self, edit: FocusEdit) -> bool {
        if let Some(panel) = &mut self.panel {
            return panel.edit(edit);
        }
        let changed = edit.apply(&mut self.draft);
        if changed {
            // caret 位置变了，记住的显示列不再可靠，窗口跟住新光标
            self.field.touch();
        }
        changed
    }

    fn route(&self) -> ViewRoute {
        if let Some(panel) = &self.panel {
            return if panel.is_editing() {
                ViewRoute::EDITING
            } else {
                ViewRoute::NONE
            };
        }
        ViewRoute::EDITING
    }

    fn claims(&self, _app: &tui_shell::AppState, key: tui_input::KeyEvent) -> bool {
        self.panel.as_ref().is_some_and(|panel| panel.claims(key))
    }

    fn shortcuts(&self, _app: &tui_shell::AppState) -> Vec<crate::shortcuts::Entry> {
        self.panel
            .as_ref()
            .map(|panel| panel.shortcuts())
            .unwrap_or_default()
    }

    fn wants_frame(&self, cx: &Cx<'_>) -> bool {
        let Some(entry) = cx.app.sessions.get(&self.session) else {
            return false;
        };
        // 与 `render_chat` 写入的 `rendered_countdown` 同源：被上层窗口压住的
        // 请求仍要按自己的倒计时补帧，不能拿栈顶的「没有倒计时」去比
        let countdown = self
            .panel
            .as_ref()
            .and_then(|panel| panel.seconds_left(cx.now_ms));
        if countdown != self.rendered_countdown {
            return true;
        }
        // 正文拖选贴边逐帧推进；已经顶到内容首/末行就不再补帧，免得空转
        if let Some(edge) = self.transcript_drag {
            let state = self.virtual_state.borrow();
            let can = match edge {
                tui_input::DragEdge::Up => !state.at_top(self.last_viewport),
                tui_input::DragEdge::Down => !state.at_bottom(),
            };
            if can {
                return true;
            }
        }
        // 宽度要取对话列自己的：正文行按列宽测量，拿整帧宽度比会永远不等
        #[cfg(feature = "media")]
        let key = rows_key(
            entry,
            cx.theme,
            self.expanded_rev,
            self.media_rev,
            thumbnail_columns(cx.width, cx.geometry),
            content_columns(cx.width),
            cx.syntax,
            cx.protocol,
        );
        #[cfg(not(feature = "media"))]
        let key = rows_key(
            entry,
            cx.theme,
            self.expanded_rev,
            content_columns(cx.width),
            cx.syntax,
        );
        let stale = self.rows_key.as_ref() != Some(&key);
        if stale && cx.now_ms.saturating_sub(self.last_build_ms) >= STREAM_REBUILD_MS {
            return true;
        }
        if entry.meta.status != tui_model::SessionStatus::Working {
            return false;
        }
        if elapsed_seconds(self.working_since, cx.now_ms) != self.rendered_elapsed {
            return true;
        }
        // 运行指示按相位取帧；行被矮屏撤掉时相位不重要，免得藏在屏幕外空转
        self.working_shown
            && spinner::index(
                self.working_since
                    .map_or(0, |since| cx.now_ms.saturating_sub(since)),
            ) != self.rendered_spin
    }
}
