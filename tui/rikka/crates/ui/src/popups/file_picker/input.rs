//! 输入分派：键盘、命中区、滚动与悬停，都收到选择器自己的状态变更上

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use tui_input::EditCommand;
use tui_input::{KeyCode, KeyEvent};
use tui_shell::Action;

use super::dir::sort_entries;
use super::nav::crumbs;
use super::{
    CLOSE, COLUMN_PREFIX, CRUMB_PREFIX, EntryKind, FilePick, FilePickMode, FilePickerOverlay,
    HIDDEN, ITEM_PREFIX, NAV_PREFIX, PARENT, PATH_BUTTON, PATH_REGION, PopupOutcome, SEARCH_REGION,
    SELECT, SYSTEM_PICKER, SortColumn, SortState,
};
use crate::UiAction;
use crate::i18n::{t, tf};
use crate::input::{CaretTarget, apply_edit};
use rikka_tui::list::{ClickEntry, click_row, find_next, hover_row, initial_matches};
use rikka_tui::notification::NotificationKind;

/// 系统选择器请求编号：同一次运行内唯一，迟到的结果不会落进后来的选择器
static NEXT_SYSTEM_PICK: AtomicU64 = AtomicU64::new(1);

impl FilePickerOverlay {
    fn move_selection(&mut self, delta: i32) {
        self.cursor.move_selection(delta, self.visible_count());
    }

    /// `Home`/`End`：选中可见集的首项或末项
    fn select_edge(&mut self, end: bool) {
        let count = self.visible_count();
        if count == 0 {
            return;
        }
        let index = if end { count - 1 } else { 0 };
        self.cursor.select(index, count);
    }

    /// `→`：进入高亮的目录；父行与盘符同样算「进入」，文件不动
    fn enter_selected(&mut self) {
        let Some(entry) = self.visible_at(self.cursor.selected()).cloned() else {
            return;
        };
        match entry.kind {
            EntryKind::Parent => self.go_up(),
            EntryKind::Drive | EntryKind::Dir => {
                self.load_dir(entry.path);
            }
            EntryKind::File => {}
        }
    }

    /// `Ctrl+E`：把高亮项交给宿主在资源管理器定位；父行定位当前目录
    fn reveal_selected(&mut self, outcome: &mut PopupOutcome) {
        let Some(entry) = self.visible_at(self.cursor.selected()) else {
            return;
        };
        let (kind, path) = (entry.kind, entry.path.clone());
        let path = match kind {
            EntryKind::Parent => self.current.clone(),
            _ => Some(path),
        };
        if let Some(path) = path {
            outcome.actions.push(UiAction::RevealPath { path });
        }
    }

    fn scroll(&mut self, delta: i32) {
        self.cursor.scroll(delta, self.visible_count());
    }

    /// 普通字符：跳到可见列表里下一个以该字母开头的项；`..` 不参与跳转
    fn jump_to_letter(&mut self, letter: char) {
        let entries: Vec<&super::Entry> = self.visible().collect();
        let found = find_next(&entries, self.cursor.selected(), |entry| {
            entry.kind != EntryKind::Parent && initial_matches(&entry.name, letter)
        });
        if let Some(index) = found {
            self.cursor.select(index, entries.len());
        }
    }

    /// `/`：键盘交给搜索行；路径编辑同时收起
    fn start_search(&mut self) {
        // 搜索行没画出来时不进：看不见的过滤比搜不到更糟
        if !self.search_drawn {
            return;
        }
        self.editing = false;
        self.filter.focus();
        self.cursor.clear_hover();
    }

    /// 过滤词变化后复位选中：空词回首行，有词落到第一个匹配的真实条目
    fn reset_after_filter(&mut self) {
        if self.filter.is_empty() {
            self.cursor.reset();
            return;
        }
        let count = self.visible_count();
        let index = usize::from(self.parent.is_some() && count > 1);
        self.cursor.select(index, count);
    }

    /// 搜索行的 Esc：清空过滤词并回列表
    fn leave_search(&mut self) {
        if self.filter.leave() {
            self.cursor.reset();
        }
        self.cursor.clear_hover();
    }

    /// Tab 离开搜索：词留着，键盘回列表；清词只走 Esc
    fn unfocus_search(&mut self) {
        self.filter.unfocus();
        self.cursor.clear_hover();
    }

    /// 点搜索行：先聚焦，再把落点交给同一个编辑器
    fn click_search(&mut self, effect: &crate::Effect) -> bool {
        let crate::Effect::Caret { point, .. } = effect else {
            return false;
        };
        if point.region != SEARCH_REGION {
            return false;
        }
        self.editing = false;
        self.filter.focus();
        self.cursor.clear_hover();
        let target = CaretTarget {
            region: SEARCH_REGION,
            window: self.filter.window(),
            len: self.filter.text().len(),
        };
        apply_edit(effect, self.filter.editor_mut(), Some(target));
        true
    }

    fn activate_selected(&mut self, outcome: &mut PopupOutcome) {
        let index = self.cursor.selected();
        self.activate(index, outcome);
    }

    fn activate(&mut self, index: usize, outcome: &mut PopupOutcome) {
        let Some(entry) = self.visible_at(index).cloned() else {
            return;
        };
        match entry.kind {
            EntryKind::Parent => self.go_up(),
            EntryKind::Drive | EntryKind::Dir => {
                self.load_dir(entry.path);
            }
            EntryKind::File => self.pick(entry.path, outcome),
        }
    }

    fn confirm(&mut self, outcome: &mut PopupOutcome) {
        match self.mode {
            FilePickMode::Dir => {
                if let Some(current) = self.current.clone() {
                    self.pick(current, outcome);
                }
            }
            FilePickMode::File => {
                let index = self.cursor.selected();
                if let Some(entry) = self.visible_at(index).cloned()
                    && entry.kind == EntryKind::File
                {
                    self.pick(entry.path, outcome);
                }
            }
        }
    }

    pub(super) fn pick(&mut self, path: PathBuf, outcome: &mut PopupOutcome) {
        outcome.file_pick = Some(FilePick {
            mode: self.mode,
            path,
        });
        outcome.close = true;
    }

    /// 收起窗口；等系统选择器时不收，结果回来前只有原生对话框能结束这次请求
    fn close(&mut self, outcome: &mut PopupOutcome) {
        if self.system_pending.is_some() {
            return;
        }
        outcome.close = true;
    }

    /// 系统选择器入口：同一层只等一个原生对话框，连点不重复起进程
    fn open_system_picker(&mut self, outcome: &mut PopupOutcome) {
        if self.system_pending.is_some() {
            return;
        }
        let request = NEXT_SYSTEM_PICK.fetch_add(1, Ordering::Relaxed);
        self.system_pending = Some(request);
        let title = match self.mode {
            FilePickMode::Dir => t("file_picker.title_dir"),
            FilePickMode::File => t("file_picker.title_file"),
        };
        outcome.actions.push(UiAction::OpenSystemPicker {
            request,
            mode: self.mode,
            start: self.current.clone(),
            title: title.to_owned(),
        });
    }

    /// 原生对话框回传：只收还在等的那一个请求；选中即按当前模式落定并关窗
    /// 过期请求返回 `None`
    pub(crate) fn system_pick_done(
        &mut self,
        request: u64,
        result: Result<Option<PathBuf>, String>,
    ) -> Option<PopupOutcome> {
        let mut outcome = PopupOutcome::default();
        if self.system_pending != Some(request) {
            return None;
        }
        self.system_pending = None;
        match result {
            Ok(Some(path)) => {
                let detail = match self.mode {
                    FilePickMode::Dir => match tui_fs::is_dir(&path) {
                        Ok(true) => {
                            self.pick(path, &mut outcome);
                            return Some(outcome);
                        }
                        Ok(false) => t("file_picker.not_dir").to_owned(),
                        Err(error) => tf("file_picker.error", &[("detail", &error.to_string())]),
                    },
                    FilePickMode::File => match std::fs::metadata(&path) {
                        Ok(meta) if meta.is_dir() => t("file_picker.not_file").to_owned(),
                        Ok(_) => {
                            self.pick(path, &mut outcome);
                            return Some(outcome);
                        }
                        Err(error) => tf("file_picker.error", &[("detail", &error.to_string())]),
                    },
                };
                outcome.notices.push((NotificationKind::Error, detail));
            }
            Ok(None) => {}
            Err(detail) => {
                let text = tf("file_picker.system_failed", &[("detail", &detail)]);
                outcome.notices.push((NotificationKind::Error, text));
            }
        }
        Some(outcome)
    }

    fn apply_sort(&mut self, column: SortColumn) {
        if self.sort.column == column {
            self.sort.descending = !self.sort.descending;
        } else {
            self.sort = SortState {
                column,
                descending: false,
            };
        }
        let selected = self
            .visible_at(self.cursor.selected())
            .map(|e| e.path.clone());
        sort_entries(&mut self.entries, self.sort);
        let count = self.visible_count();
        match selected {
            Some(path) => {
                let index = self
                    .visible()
                    .position(|entry| entry.path == path)
                    .unwrap_or(0);
                self.cursor.select(index, count);
            }
            None => {
                self.cursor.clamp(count);
            }
        }
    }

    fn start_edit(&mut self) {
        let text = self
            .current
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        self.path.replace_text(&text);
        self.editing = true;
        self.filter.unfocus();
        self.cursor.clear_hover();
    }

    fn cancel_edit(&mut self) {
        self.editing = false;
        self.cursor.clear_hover();
    }

    fn handle_key(&mut self, key: KeyEvent, outcome: &mut PopupOutcome) {
        match key.code {
            KeyCode::Esc => self.close(outcome),
            KeyCode::Enter if key.modifiers.ctrl => self.confirm(outcome),
            KeyCode::Enter => self.activate_selected(outcome),
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Down => self.move_selection(1),
            KeyCode::Home => self.select_edge(false),
            KeyCode::End => self.select_edge(true),
            KeyCode::Left => self.go_up(),
            KeyCode::Right => self.enter_selected(),
            // Win32 输入记录把 Ctrl+H 折成 0x08；纯 VT 的 Ctrl+H 由键位层接
            KeyCode::Backspace if key.modifiers.ctrl => self.toggle_hidden(),
            KeyCode::Char('l' | 'L') if key.modifiers.ctrl => self.start_edit(),
            KeyCode::Backspace if !key.modifiers.ctrl && !key.modifiers.alt => {
                // 点离搜索行后词还留着：先一键清掉过滤，空词时才回上级
                if self.filter.clear() {
                    self.cursor.reset();
                } else {
                    self.go_up();
                }
            }
            KeyCode::Char('/') if !key.modifiers.ctrl && !key.modifiers.alt => {
                self.start_search();
            }
            KeyCode::Tab | KeyCode::BackTab
                if !key.modifiers.ctrl && !key.modifiers.alt && self.search_drawn =>
            {
                self.start_search();
            }
            KeyCode::Char(ch) if !key.modifiers.ctrl && !key.modifiers.alt => {
                self.jump_to_letter(ch);
            }
            _ => {}
        }
    }

    fn handle_hit(&mut self, id: &str, count: u8, outcome: &mut PopupOutcome) {
        // 点进列表、侧栏或列头，都把键盘从输入位交还列表；过滤词留着
        self.editing = false;
        self.filter.unfocus();
        match id {
            CLOSE => self.close(outcome),
            PARENT => self.go_up(),
            SELECT => self.confirm(outcome),
            PATH_BUTTON => self.start_edit(),
            HIDDEN => self.toggle_hidden(),
            SYSTEM_PICKER => self.open_system_picker(outcome),
            _ if id.starts_with(COLUMN_PREFIX) => {
                let column = match id {
                    "file-picker:col:name" => SortColumn::Name,
                    "file-picker:col:modified" => SortColumn::Modified,
                    "file-picker:col:size" => SortColumn::Size,
                    _ => return,
                };
                self.apply_sort(column);
            }
            _ if id.starts_with(CRUMB_PREFIX) => {
                let Some(index) = id
                    .strip_prefix(CRUMB_PREFIX)
                    .and_then(|index| index.parse::<usize>().ok())
                else {
                    return;
                };
                let crumbs = crumbs(self.current.as_deref());
                let Some(crumb) = crumbs.get(index) else {
                    return;
                };
                if crumb.path.as_os_str().is_empty() {
                    self.load_drives();
                } else {
                    self.load_dir(crumb.path.clone());
                }
            }
            _ if id.starts_with(NAV_PREFIX) => {
                let Some(index) = id
                    .strip_prefix(NAV_PREFIX)
                    .and_then(|index| index.parse().ok())
                else {
                    return;
                };
                let Some(path) = self.nav_item(index).map(|item| item.path.clone()) else {
                    return;
                };
                self.load_dir(path);
            }
            _ => {
                let len = self.visible_count();
                let Some((index, entered)) = click_row(
                    &mut self.cursor,
                    id,
                    ITEM_PREFIX,
                    len,
                    count,
                    ClickEntry::Double,
                ) else {
                    return;
                };
                if entered {
                    self.activate(index, outcome);
                }
            }
        }
    }
}

pub(super) fn handle(
    picker: &mut FilePickerOverlay,
    effect: &crate::Effect,
    outcome: &mut PopupOutcome,
) {
    // 点搜索行先聚焦；落点与编辑都归同一个输入位
    if picker.click_search(effect) {
        return;
    }
    if picker.editing {
        match effect {
            crate::Effect::Action(Action::Escape | Action::Dismiss) => {
                picker.cancel_edit();
                return;
            }
            crate::Effect::Key(key) if key.code == KeyCode::Esc => {
                picker.cancel_edit();
                return;
            }
            crate::Effect::Action(Action::SendPrompt | Action::InterruptAndSend)
            | crate::Effect::Action(Action::Edit(EditCommand::Newline)) => {
                picker.commit_path(outcome);
                return;
            }
            crate::Effect::Key(key) if key.code == KeyCode::Enter => {
                picker.commit_path(outcome);
                return;
            }
            crate::Effect::Action(Action::Edit(_))
            | crate::Effect::Key(_)
            | crate::Effect::Paste(_)
            | crate::Effect::Caret { .. } => {
                let target = CaretTarget {
                    region: PATH_REGION,
                    window: picker.path_window,
                    len: picker.path.text().len(),
                };
                apply_edit(effect, &mut picker.path, Some(target));
                return;
            }
            _ => {}
        }
    }
    // 搜索态：编辑键与粘贴落到过滤词；Tab 交还键盘但留词，Esc 清词退出
    if picker.filter.is_focused() {
        match effect {
            crate::Effect::Action(Action::Escape | Action::Dismiss) => picker.leave_search(),
            crate::Effect::Key(key) if key.code == KeyCode::Esc => picker.leave_search(),
            crate::Effect::Key(key)
                if matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
                    && !key.modifiers.ctrl
                    && !key.modifiers.alt =>
            {
                picker.unfocus_search();
            }
            crate::Effect::Action(Action::SendPrompt) => picker.activate_selected(outcome),
            crate::Effect::Action(Action::InterruptAndSend) => picker.confirm(outcome),
            crate::Effect::Key(key) if key.code == KeyCode::Enter => {
                picker.activate_selected(outcome);
            }
            // 搜索时方向键与翻页不接管列表：选中项停在原处，滚轮照旧可滚
            crate::Effect::Key(key)
                if matches!(
                    key.code,
                    KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
                ) => {}
            crate::Effect::Action(Action::PageUp | Action::PageDown) => {}
            crate::Effect::Action(Action::ScrollUp) => picker.scroll(-1),
            crate::Effect::Action(Action::ScrollDown) => picker.scroll(1),
            crate::Effect::Scroll { lines, .. } => picker.scroll(lines.signum()),
            crate::Effect::Hover(_) => {
                picker.cursor.clear_hover();
            }
            crate::Effect::Action(Action::Edit(_))
            | crate::Effect::Key(_)
            | crate::Effect::Paste(_)
            | crate::Effect::Caret { .. } => {
                let target = CaretTarget {
                    region: SEARCH_REGION,
                    window: picker.filter.window(),
                    len: picker.filter.text().len(),
                };
                let before = picker.filter.text().len();
                apply_edit(effect, picker.filter.editor_mut(), Some(target));
                if picker.filter.text().len() != before {
                    picker.reset_after_filter();
                }
            }
            // 点任何命中区都交还键盘：过滤词留着，列表继续过滤
            crate::Effect::Hit { id, count, .. } => picker.handle_hit(id, *count, outcome),
            _ => {}
        }
        return;
    }
    match effect {
        crate::Effect::Action(Action::Escape | Action::Dismiss) => picker.close(outcome),
        crate::Effect::Action(Action::SendPrompt) => picker.activate_selected(outcome),
        crate::Effect::Action(Action::InterruptAndSend) => picker.confirm(outcome),
        crate::Effect::Action(Action::ScrollUp) => picker.scroll(-1),
        crate::Effect::Action(Action::ScrollDown) => picker.scroll(1),
        crate::Effect::Action(Action::PageUp) => picker.move_selection(-10),
        crate::Effect::Action(Action::PageDown) => picker.move_selection(10),
        crate::Effect::Action(Action::FilesRefresh) => picker.refresh(),
        crate::Effect::Action(Action::FilesToggleHidden) => picker.toggle_hidden(),
        crate::Effect::Action(Action::FilesReveal) => picker.reveal_selected(outcome),
        crate::Effect::Action(_) => {}
        crate::Effect::Key(key) => picker.handle_key(*key, outcome),
        crate::Effect::Hit { id, count, .. } => picker.handle_hit(id, *count, outcome),
        crate::Effect::Scroll { lines, .. } => picker.scroll(lines.signum()),
        crate::Effect::Hover(target) => {
            // 编辑态与搜索态都不收列表悬停：键盘只有一个主人，指针只提示可点按钮
            let len = picker.visible_count();
            let hover = if picker.editing || picker.filter.is_focused() {
                None
            } else {
                hover_row(target.as_deref(), ITEM_PREFIX, len)
            };
            picker.cursor.set_hover(hover, len);
        }
        crate::Effect::Caret { .. }
        | crate::Effect::CopyText(_)
        | crate::Effect::CopyRefused(_)
        | crate::Effect::CopyFocus
        | crate::Effect::SelectionChanged
        | crate::Effect::ControlC
        | crate::Effect::Mouse(_)
        | crate::Effect::Press { .. }
        | crate::Effect::Drag { .. }
        | crate::Effect::SelectionDrag { .. }
        | crate::Effect::Focus(_)
        | crate::Effect::Resize { .. }
        | crate::Effect::DragOver { .. }
        | crate::Effect::Drop { .. }
        | crate::Effect::Paste(_)
        | crate::Effect::DragCancel => {}
    }
}
