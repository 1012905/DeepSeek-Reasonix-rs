//! 编辑命令：插入、删除、kill/yank 与命令入口

use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use tui_input::{EditCommand, KillTarget};

use super::atom::Bias;
use super::history::{EditKind, MERGE_WINDOW};
use super::text::{line_end, line_start, normalize_text, truncate_bytes, word_start};
use super::{EditMode, Editor, LineMode};

/// kill ring 保留最近若干次删除，`Ctrl+Y` 取最新一条
const KILL_DEPTH: usize = 16;

/// 删除内容的暂存：连续 kill 拼成一条，`Ctrl+Y` 取最新
#[derive(Default)]
struct KillRing {
    entries: Vec<String>,
}

static KILL_RING: Mutex<KillRing> = Mutex::new(KillRing {
    entries: Vec::new(),
});

fn kill_ring() -> MutexGuard<'static, KillRing> {
    KILL_RING
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl KillRing {
    fn push(&mut self, text: String, append: bool) {
        if append && let Some(last) = self.entries.last_mut() {
            last.push_str(&text);
            return;
        }
        self.entries.push(text);
        if self.entries.len() > KILL_DEPTH {
            self.entries.remove(0);
        }
    }

    fn latest(&self) -> Option<&str> {
        self.entries.last().map(String::as_str)
    }
}

impl Editor {
    pub fn insert_text(&mut self, raw: &str) {
        self.insert_at(raw, Some(EditKind::Insert), Instant::now());
    }

    /// 粘贴：整段插入且单独成一步撤销，不与前后打字合并
    pub fn paste(&mut self, raw: &str) {
        self.insert_at(raw, None, Instant::now());
    }

    pub(super) fn insert_at(&mut self, raw: &str, kind: Option<EditKind>, now: Instant) {
        let normalized = normalize_text(raw, self.spec.lines);
        if normalized.is_empty() {
            return;
        }
        self.record(kind, now);
        let replaced = self.replace_selection();
        // 替换只对单字符输入生效；粘贴整段文本仍按插入处理。
        // 选区已经替换掉时不再额外删除，否则会多丢一个字形
        if !replaced
            && self.mode == EditMode::Replace
            && normalized.chars().count() == 1
            && let Some(end) = self.forward_unit_end(self.caret)
        {
            self.text.replace_range(self.caret..end, "");
            self.on_text_replaced(self.caret, end - self.caret, 0);
        }
        let normalized = self.fit_chars(&normalized, self.text.chars().count());
        let room = self.spec.max_bytes.saturating_sub(self.text.len());
        let insert = truncate_bytes(&normalized, room);
        if insert.is_empty() {
            return;
        }
        self.text.insert_str(self.caret, &insert);
        self.on_text_replaced(self.caret, 0, insert.len());
        self.caret += insert.len();
        self.after_edit();
    }

    /// 按字符上限截断待插入片段；`used` 是写入后仍保留的字符数
    pub(super) fn fit_chars(&self, insert: &str, used: usize) -> String {
        let Some(max) = self.spec.max_chars else {
            return insert.to_owned();
        };
        let room = max.saturating_sub(used);
        insert.chars().take(room).collect()
    }

    pub fn backspace(&mut self) {
        self.backspace_at(Instant::now());
    }

    fn backspace_at(&mut self, now: Instant) {
        if self.selection().is_some() {
            self.record(None, now);
            self.replace_selection();
            self.after_edit();
            return;
        }
        let Some(start) = self.backward_unit_start(self.caret) else {
            return;
        };
        self.record(Some(EditKind::DeleteBefore), now);
        self.text.replace_range(start..self.caret, "");
        self.on_text_replaced(start, self.caret - start, 0);
        self.caret = start;
        self.after_edit();
    }

    fn delete_forward_at(&mut self, now: Instant) {
        if self.selection().is_some() {
            self.record(None, now);
            self.replace_selection();
            self.after_edit();
            return;
        }
        let Some(end) = self.forward_unit_end(self.caret) else {
            return;
        };
        self.record(Some(EditKind::DeleteAfter), now);
        self.text.replace_range(self.caret..end, "");
        self.on_text_replaced(self.caret, end - self.caret, 0);
        self.after_edit();
    }

    /// 删除并暂存：选区、到行尾/行首、前一个词
    fn kill_at(&mut self, target: KillTarget, now: Instant) -> bool {
        let range = match target {
            KillTarget::Selection => self.selection(),
            KillTarget::ToLineEnd => Some(self.caret..line_end(&self.text, self.caret)),
            KillTarget::ToLineStart => Some(line_start(&self.text, self.caret)..self.caret),
            KillTarget::WordBefore => Some(
                self.clamp_atom(word_start(&self.text, self.caret), Bias::Backward)..self.caret,
            ),
        };
        let Some(range) = range.filter(|range| !range.is_empty()) else {
            return false;
        };
        let killed = self.text[range.clone()].to_owned();
        self.record(None, now);
        self.text.replace_range(range.clone(), "");
        self.on_text_replaced(range.start, range.len(), 0);
        self.caret = range.start;
        self.anchor = None;
        let append = self.last_edit == Some(EditKind::Kill)
            && self
                .last_at
                .is_some_and(|last| now.saturating_duration_since(last) < MERGE_WINDOW);
        kill_ring().push(killed, append);
        self.last_edit = Some(EditKind::Kill);
        self.last_at = Some(now);
        self.reset_history();
        true
    }

    /// 把最近一次删除的内容插到光标处；yank 不是 kill，不参与 kill 合并
    fn yank_at(&mut self, now: Instant) -> bool {
        let Some(text) = kill_ring().latest().map(str::to_owned) else {
            return false;
        };
        self.insert_at(&text, None, now);
        true
    }

    /// 命令入口：所有编辑动作都从这里落到缓冲区
    pub fn apply(&mut self, command: EditCommand) {
        self.apply_at(command, Instant::now());
    }

    /// 带时钟的命令入口；测试据此控制撤销合并的窗口
    pub fn apply_at(&mut self, command: EditCommand, now: Instant) {
        match command {
            EditCommand::Insert(text) => self.insert_at(&text, Some(EditKind::Insert), now),
            EditCommand::Newline => {
                if self.spec.lines == LineMode::Multi {
                    self.insert_at("\n", None, now);
                }
            }
            EditCommand::Backspace => self.backspace_at(now),
            EditCommand::Delete => self.delete_forward_at(now),
            EditCommand::Kill(target) => {
                self.kill_at(target, now);
            }
            EditCommand::Yank => {
                self.yank_at(now);
            }
            EditCommand::Move { motion, extend } => {
                self.last_edit = None;
                self.move_motion(motion, extend);
            }
            EditCommand::SelectAll => {
                self.last_edit = None;
                self.select_all();
            }
            EditCommand::ClearSelection => {
                self.last_edit = None;
                self.clear_selection();
            }
            EditCommand::Undo => {
                self.last_edit = None;
                self.undo();
            }
            EditCommand::Redo => {
                self.last_edit = None;
                self.redo();
            }
            EditCommand::ToggleReplace => self.toggle_replace(),
        }
    }

    pub fn clear(&mut self) {
        if self.text.is_empty() {
            return;
        }
        self.record(None, Instant::now());
        self.text.clear();
        self.atoms.clear();
        self.caret = 0;
        self.anchor = None;
        self.reset_history();
    }

    /// 外部编辑器读回：整体替换为规范化文本，作为一次可撤销编辑，caret 置尾；
    /// 原子不随纯文本回填写回
    pub fn replace_text(&mut self, raw: &str) {
        let text = normalize_text(raw, self.spec.lines);
        let text = self.fit_chars(&text, 0);
        let text = truncate_bytes(&text, self.spec.max_bytes);
        if text == self.text {
            self.caret = self.text.len();
            self.anchor = None;
            return;
        }
        self.record(None, Instant::now());
        self.text = text;
        self.atoms.clear();
        self.caret = self.text.len();
        self.after_edit();
    }

    /// 取走全文交还宿主；原子不随文本带走，宿主先经 `expand` 展开
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.atoms.clear();
        self.caret = 0;
        self.anchor = None;
        self.undo.clear();
        self.redo.clear();
        text
    }

    pub(super) fn replace_selection(&mut self) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        self.text.replace_range(range.clone(), "");
        self.on_text_replaced(range.start, range.len(), 0);
        self.caret = range.start;
        self.anchor = None;
        true
    }

    pub(super) fn after_edit(&mut self) {
        self.anchor = None;
        self.reset_history();
    }
}
