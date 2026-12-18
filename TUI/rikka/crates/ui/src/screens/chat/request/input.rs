//! 面板的输入：命中、键位、光标、页切换与提交
//!
//! 面板在时键盘先归它；草稿这一帧不画也不收字。焦点路由由 `ChatView` 回答，
//! 这里只处理落到面板上的消息

use tui_input::{EditCommand, KeyCode, KeyEvent, Motion};
use tui_model::{ResolvedCapabilities, SessionId, UiRequest};
use tui_shell::request_surfaces_available;
use tui_shell::{Action, SessionEntry};

use super::{Answer, PageKind, RequestPanel, answer};
use crate::input::{CaretTarget, apply_edit, cut_text};
use crate::screens::chat::ChatView;
use crate::{Effect, Outcome, UiAction};
use rikka_tui::list::row_index;

/// 面板处理完一条消息后是留着还是收起
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Stay,
    Close,
}

impl ChatView {
    /// 面板在时先接一条消息；返回是否消费
    pub(crate) fn handle_panel(
        &mut self,
        entry: &SessionEntry,
        capabilities: &ResolvedCapabilities,
        effect: &Effect,
        outcome: &mut Outcome,
    ) -> bool {
        if self.panel.is_none() {
            return false;
        }
        // 请求引用：已经显示这一条就只是消费；别的请求交给 `handle_hit` 换面板
        if let Effect::Action(Action::OpenRequest(id)) = effect {
            if let Some(pending) = entry.pending_requests.get(id)
                && !pending.responding
                && request_surfaces_available(capabilities, pending.request.kind)
            {
                if self.panel.as_ref().is_some_and(|panel| &panel.id == id) {
                    return true;
                }
                let namespace = self.namespace.clone();
                self.panel = Some(RequestPanel::new(&pending.request, &namespace));
            }
            return true;
        }
        let Some(id) = self.panel.as_ref().map(|panel| panel.id.clone()) else {
            return false;
        };
        let Some(pending) = entry.pending_requests.get(&id) else {
            self.panel = None;
            return true;
        };
        if pending.responding {
            self.panel = None;
            return true;
        }
        let request = &pending.request;
        let session = &entry.meta.id;
        let namespace = self.namespace.clone();
        let flow = {
            let panel = self.panel.as_mut().expect("panel checked above");
            match effect {
                Effect::Hit { id, .. } => id
                    .strip_prefix(&namespace)
                    .and_then(|rest| panel.handle_hit(request, rest, session, outcome)),
                Effect::Hover(target) => {
                    let rest = target
                        .as_deref()
                        .and_then(|id| id.strip_prefix(namespace.as_str()));
                    panel.handle_hover(rest);
                    Some(Flow::Stay)
                }
                Effect::Key(key) => Some(panel.handle_key(request, *key, session, outcome)),
                Effect::Action(action) => match action {
                    Action::Edit(command) => {
                        panel.handle_edit(command.clone(), outcome);
                        Some(Flow::Stay)
                    }
                    Action::Escape => Some(if panel.escape(request, session, outcome) {
                        Flow::Close
                    } else {
                        Flow::Stay
                    }),
                    Action::Confirm | Action::SendPrompt => {
                        Some(if panel.enter(request, session, outcome) {
                            Flow::Close
                        } else {
                            Flow::Stay
                        })
                    }
                    Action::QueueFollowUp => {
                        panel.next_page();
                        Some(Flow::Stay)
                    }
                    Action::CycleAgent => {
                        // 对话屏把 Shift+Tab 解析成 CycleAgent；面板开着时它归“上一题”
                        panel.prev_page();
                        Some(Flow::Stay)
                    }
                    Action::InterruptAndSend => Some(
                        // Ctrl+↵ 是直接提交，不先开自定义行
                        if answer::submit(panel, session, request, outcome) {
                            Flow::Close
                        } else {
                            Flow::Stay
                        },
                    ),
                    Action::OpenContextPanel => {
                        // Ctrl+P：请求面板里当“光标上移”
                        panel.cursor_up();
                        Some(Flow::Stay)
                    }
                    // 面板握着键盘时其余动作都不落到下层草稿
                    _ => Some(Flow::Stay),
                },
                Effect::Paste(_) => {
                    if let Some(index) = panel.editing_index() {
                        apply_edit(effect, &mut panel.editors[index], None);
                        panel.after_edit(index);
                    }
                    Some(Flow::Stay)
                }
                Effect::Caret { point, .. } => {
                    let region = point
                        .region
                        .strip_prefix(namespace.as_str())
                        .unwrap_or(point.region.as_str());
                    panel.handle_caret(region, effect)
                }
                Effect::Scroll { point, lines, .. } => {
                    if panel.rect.contains(point.x, point.y) {
                        panel.scroll_options(*lines);
                        Some(Flow::Stay)
                    } else {
                        None
                    }
                }
                Effect::CopyText(text) => {
                    // 视图这条路不像浮层那样有统一的出口，复制要自己交出去
                    outcome.actions.push(UiAction::Copy(text.clone()));
                    Some(Flow::Stay)
                }
                Effect::SelectionChanged => Some(Flow::Stay),
                Effect::Drag { region, .. } => region
                    .strip_prefix(namespace.as_str())
                    .is_some_and(|rest| rest.starts_with("request:input:"))
                    .then_some(Flow::Stay),
                _ => None,
            }
        };
        match flow {
            Some(Flow::Stay) => true,
            Some(Flow::Close) => {
                self.panel = None;
                true
            }
            None => false,
        }
    }
}

impl RequestPanel {
    fn handle_hit(
        &mut self,
        request: &UiRequest,
        id: &str,
        session: &SessionId,
        outcome: &mut Outcome,
    ) -> Option<Flow> {
        match id {
            "request:submit" => Some(if answer::submit(self, session, request, outcome) {
                Flow::Close
            } else {
                Flow::Stay
            }),
            "request:cancel" => {
                answer::dismiss(session, request, outcome);
                Some(Flow::Close)
            }
            _ => {
                if let Some(index) = id.strip_prefix("request:tab:") {
                    if let Ok(index) = index.parse::<usize>()
                        && index < self.pages.len()
                    {
                        self.active = index;
                        self.finish_page_switch();
                    }
                    return Some(Flow::Stay);
                }
                if let Some(index) = id.strip_prefix("request:option:") {
                    if let Ok(index) = index.parse::<usize>() {
                        let single = matches!(
                            self.pages[self.active].kind,
                            PageKind::Choice { multiple: false }
                        );
                        let count = self.pages[self.active].options.len();
                        self.activate_option(index);
                        // 单选点中选项即前进；自定义行只进入编辑
                        if single && index < count {
                            return Some(self.advance_or_submit(request, session, outcome));
                        }
                    }
                    return Some(Flow::Stay);
                }
                if let Some(other) = id.strip_prefix("request:") {
                    // 同一条请求的引用只是消费；别的请求由 `handle_hit` 换面板
                    if other == self.id.as_str() {
                        return Some(Flow::Stay);
                    }
                }
                None
            }
        }
    }

    fn handle_hover(&mut self, id: Option<&str>) {
        let active = self.active;
        let len = self.row_count(active);
        let hover = id.and_then(|id| row_index(id, "request:option:", len));
        self.cursors[active].set_hover(hover, len);
    }

    fn handle_key(
        &mut self,
        request: &UiRequest,
        key: KeyEvent,
        session: &SessionId,
        outcome: &mut Outcome,
    ) -> Flow {
        if key.modifiers.ctrl && !key.modifiers.alt {
            return match key.code {
                KeyCode::Char('p') => {
                    self.cursor_up();
                    Flow::Stay
                }
                KeyCode::Char('n') => {
                    self.cursor_down();
                    Flow::Stay
                }
                KeyCode::Enter => {
                    if answer::submit(self, session, request, outcome) {
                        Flow::Close
                    } else {
                        Flow::Stay
                    }
                }
                _ => Flow::Stay,
            };
        }
        if key.modifiers.alt {
            return Flow::Stay;
        }
        if self.is_editing() {
            return match key.code {
                KeyCode::Esc => {
                    if matches!(self.pages[self.active].kind, PageKind::Choice { .. }) {
                        self.close_custom();
                        Flow::Stay
                    } else {
                        answer::dismiss(session, request, outcome);
                        Flow::Close
                    }
                }
                KeyCode::Tab => {
                    self.next_page();
                    Flow::Stay
                }
                KeyCode::BackTab => {
                    self.prev_page();
                    Flow::Stay
                }
                KeyCode::Enter => self.advance_or_submit(request, session, outcome),
                _ => {
                    let active = self.active;
                    apply_edit(&Effect::Key(key), &mut self.editors[active], None);
                    self.after_edit(active);
                    Flow::Stay
                }
            };
        }
        match key.code {
            KeyCode::Esc => {
                answer::dismiss(session, request, outcome);
                Flow::Close
            }
            KeyCode::Enter => self.enter_page(request, session, outcome),
            KeyCode::Tab => {
                self.next_page();
                Flow::Stay
            }
            KeyCode::BackTab => {
                self.prev_page();
                Flow::Stay
            }
            KeyCode::Up => {
                self.cursor_up();
                Flow::Stay
            }
            KeyCode::Down => {
                self.cursor_down();
                Flow::Stay
            }
            KeyCode::Left => {
                self.prev_page();
                Flow::Stay
            }
            KeyCode::Right => {
                self.next_page();
                Flow::Stay
            }
            KeyCode::Char(' ') => {
                self.space();
                Flow::Stay
            }
            KeyCode::Char(_) => {
                self.type_custom(key);
                Flow::Stay
            }
            _ => Flow::Stay,
        }
    }

    fn handle_edit(&mut self, command: EditCommand, outcome: &mut Outcome) {
        if self.is_editing() {
            let active = self.active;
            let cut = cut_text(&command, &self.editors[active]);
            apply_edit(
                &Effect::Action(Action::Edit(command)),
                &mut self.editors[active],
                None,
            );
            if let Some(text) = cut {
                outcome.actions.push(UiAction::Copy(text));
            }
            self.after_edit(active);
            return;
        }
        match command {
            EditCommand::Move {
                motion: Motion::VisualUp,
                extend: false,
            } => self.cursor_up(),
            EditCommand::Move {
                motion: Motion::VisualDown,
                extend: false,
            } => self.cursor_down(),
            _ => {}
        }
    }

    fn handle_caret(&mut self, region: &str, effect: &Effect) -> Option<Flow> {
        let index = region
            .strip_prefix("request:input:")?
            .parse::<usize>()
            .ok()?;
        if index >= self.pages.len() {
            return None;
        }
        self.active = index;
        if matches!(self.pages[index].kind, PageKind::Choice { .. }) {
            self.custom_open[index] = true;
            let row = self.custom_row(index);
            let rows = self.row_count(index);
            self.cursors[index].select(row, rows);
        }
        let full = self.region(index);
        let window = self.windows[index];
        let changed = {
            let editor = &mut self.editors[index];
            let target = CaretTarget {
                region: &full,
                window,
                len: editor.text().len(),
            };
            apply_edit(effect, editor, Some(target))
        };
        if changed {
            self.after_edit(index);
        }
        Some(Flow::Stay)
    }

    fn escape(&mut self, request: &UiRequest, session: &SessionId, outcome: &mut Outcome) -> bool {
        if matches!(self.pages[self.active].kind, PageKind::Choice { .. })
            && self.custom_open[self.active]
        {
            self.close_custom();
            false
        } else {
            answer::dismiss(session, request, outcome);
            true
        }
    }

    fn enter(&mut self, request: &UiRequest, session: &SessionId, outcome: &mut Outcome) -> bool {
        match self.enter_page(request, session, outcome) {
            Flow::Close => true,
            Flow::Stay => false,
        }
    }

    /// 回车：光标停在自定义行就进编辑，单选先选中光标那一项；末页的“前进”即提交
    fn enter_page(
        &mut self,
        request: &UiRequest,
        session: &SessionId,
        outcome: &mut Outcome,
    ) -> Flow {
        let active = self.active;
        let page = &self.pages[active];
        if page.custom && self.custom_open[active] {
            return self.advance_or_submit(request, session, outcome);
        }
        if self.on_custom() {
            self.open_custom();
            return Flow::Stay;
        }
        if matches!(page.kind, PageKind::Choice { multiple: false }) && !page.options.is_empty() {
            let selected = self.cursors[active].selected();
            self.select_one(selected);
        }
        self.advance_or_submit(request, session, outcome)
    }

    fn advance_or_submit(
        &mut self,
        request: &UiRequest,
        session: &SessionId,
        outcome: &mut Outcome,
    ) -> Flow {
        if self.active + 1 < self.pages.len() {
            self.active += 1;
            self.finish_page_switch();
            Flow::Stay
        } else if answer::submit(self, session, request, outcome) {
            Flow::Close
        } else {
            Flow::Stay
        }
    }

    fn cursor_up(&mut self) {
        let active = self.active;
        let rows = self.row_count(active);
        self.cursors[active].move_selection(-1, rows);
    }

    fn cursor_down(&mut self) {
        let active = self.active;
        let rows = self.row_count(active);
        self.cursors[active].move_selection(1, rows);
    }

    fn space(&mut self) {
        let active = self.active;
        match self.pages[active].kind {
            PageKind::Bool => {
                let on = matches!(self.answers[active], Answer::Bool(true));
                self.answers[active] = Answer::Bool(!on);
            }
            PageKind::Choice { .. } if self.on_custom() => {
                // 空格只把光标送进自定义行；空格本身不能再写进答案
                self.open_custom();
            }
            PageKind::Choice { multiple: true } => {
                let index = self.cursors[active].selected();
                self.toggle_many(index);
            }
            PageKind::Choice { multiple: false } => {
                let index = self.cursors[active].selected();
                self.select_one(index);
            }
            PageKind::Text { .. } => {}
        }
    }

    /// 选择页直接键入字符：有自定义输入位就自动聚焦并写入该字符
    fn type_custom(&mut self, key: KeyEvent) {
        let active = self.active;
        if !self.pages[active].custom {
            return;
        }
        if !self.custom_open[active] {
            self.open_custom();
        }
        apply_edit(&Effect::Key(key), &mut self.editors[active], None);
        self.after_edit(active);
    }

    fn activate_option(&mut self, index: usize) {
        let active = self.active;
        if index >= self.pages[active].options.len() {
            self.open_custom();
            return;
        }
        match self.pages[active].kind {
            PageKind::Bool => {
                let on = matches!(self.answers[active], Answer::Bool(true));
                self.answers[active] = Answer::Bool(!on);
            }
            PageKind::Choice { multiple: true } => self.toggle_many(index),
            PageKind::Choice { multiple: false } => self.select_one(index),
            PageKind::Text { .. } => {}
        }
    }

    fn select_one(&mut self, index: usize) {
        let active = self.active;
        let rows = self.row_count(active);
        let Some(option) = self.pages[active].options.get(index) else {
            return;
        };
        let id = option.id.clone();
        self.answers[active] = Answer::One(id);
        self.editors[active].clear();
        self.custom_open[active] = false;
        self.cursors[active].select(index, rows);
    }

    fn toggle_many(&mut self, index: usize) {
        let active = self.active;
        let rows = self.row_count(active);
        let Some(option) = self.pages[active].options.get(index) else {
            return;
        };
        let id = option.id.clone();
        if let Answer::Many(values) = &mut self.answers[active] {
            if let Some(position) = values.iter().position(|value| value == &id) {
                values.remove(position);
            } else {
                values.push(id);
            }
        } else {
            self.answers[active] = Answer::Many(vec![id]);
        }
        self.cursors[active].select_keeping_window(index, rows);
    }
}

/// 速查面板要的骨架：面板状态自己回答当前页的键
impl RequestPanel {
    pub(crate) fn claims(&self, key: KeyEvent) -> bool {
        if key.modifiers.ctrl {
            return matches!(
                key.code,
                KeyCode::Char('p') | KeyCode::Char('n') | KeyCode::Enter
            );
        }
        match key.code {
            KeyCode::Esc
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::BackTab
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Backspace => true,
            KeyCode::Char(_) => !key.modifiers.alt,
            _ => false,
        }
    }
}
