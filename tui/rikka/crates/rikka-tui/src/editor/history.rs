//! 撤销栈、编辑合并窗口与历史召回

use std::time::{Duration, Instant};

use super::Atom;
use super::Editor;

const MAX_UNDO: usize = 100;
/// 快照预算：100 份 8 MiB 草稿会把内存拖到不可接受，按字节数再封一层顶
const MAX_UNDO_BYTES: usize = 32 * 1024 * 1024;
/// 连续同类编辑在这个窗口内合并成一步撤销
pub(super) const MERGE_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub(super) text: String,
    pub(super) caret: usize,
    /// 原子随快照往返；载荷是 `Arc`，快照之间共享字节
    pub(super) atoms: Vec<Atom>,
}

/// 历史召回：连续上下键在已发文本间移动，回到最新一条时恢复在写的草稿
#[derive(Debug, Clone, Default)]
pub(super) struct History {
    entries: Vec<String>,
    index: Option<usize>,
    stash: Option<Snapshot>,
}

/// 一次编辑的粒度；同种类的连续编辑合并成一步撤销
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditKind {
    Insert,
    DeleteBefore,
    DeleteAfter,
    Kill,
    /// vim 普通模式的单次改动：每次都单独成一步，不与相邻改动合并
    Vim,
}

impl Editor {
    pub fn undo(&mut self) {
        let Some(previous) = self.undo.pop() else {
            return;
        };
        self.redo.push(Snapshot {
            text: self.text.clone(),
            caret: self.caret,
            atoms: self.atoms.clone(),
        });
        self.text = previous.text;
        self.atoms = previous.atoms;
        self.caret = previous.caret.min(self.text.len());
        self.anchor = None;
        self.reset_history();
    }

    pub fn redo(&mut self) {
        let Some(next) = self.redo.pop() else {
            return;
        };
        self.undo.push(Snapshot {
            text: self.text.clone(),
            caret: self.caret,
            atoms: self.atoms.clone(),
        });
        self.text = next.text;
        self.atoms = next.atoms;
        self.caret = next.caret.min(self.text.len());
        self.anchor = None;
        self.reset_history();
    }

    pub fn push_history(&mut self, text: &str) {
        let text = text.trim_end();
        if text.is_empty() {
            return;
        }
        if self.history.entries.last().is_none_or(|last| last != text) {
            self.history.entries.push(text.to_owned());
        }
        self.history.index = None;
        self.history.stash = None;
    }

    pub fn history_prev(&mut self) -> bool {
        if self.history.entries.is_empty() {
            return false;
        }
        match self.history.index {
            None => {
                self.history.stash = Some(Snapshot {
                    text: self.text.clone(),
                    caret: self.caret,
                    atoms: self.atoms.clone(),
                });
                self.history.index = Some(self.history.entries.len() - 1);
            }
            Some(0) => return false,
            Some(index) => self.history.index = Some(index - 1),
        }
        self.apply_history();
        true
    }

    pub fn history_next(&mut self) -> bool {
        let Some(index) = self.history.index else {
            return false;
        };
        if index + 1 < self.history.entries.len() {
            self.history.index = Some(index + 1);
            self.apply_history();
        } else {
            self.history.index = None;
            if let Some(stash) = self.history.stash.take() {
                self.text = stash.text;
                self.atoms = stash.atoms;
                self.caret = stash.caret.min(self.text.len());
            }
            self.anchor = None;
        }
        true
    }

    fn apply_history(&mut self) {
        self.last_edit = None;
        let Some(index) = self.history.index else {
            return;
        };
        let Some(text) = self.history.entries.get(index) else {
            return;
        };
        // 历史条目只存文本：召回时原子退化为显示文字
        self.text = text.clone();
        self.atoms.clear();
        self.caret = self.text.len();
        self.anchor = None;
    }

    pub(super) fn reset_history(&mut self) {
        self.history.index = None;
        self.history.stash = None;
    }

    /// 记一次撤销点；同种类且间隔在窗口内的编辑并到上一步
    pub(super) fn record(&mut self, kind: Option<EditKind>, now: Instant) {
        #[cfg(feature = "vim")]
        let vim_insert = self.vim.insert_group();
        #[cfg(not(feature = "vim"))]
        let vim_insert = false;
        // vim 插入会话内的所有改动并成一步；普通模式的单次改动永不合并
        let merge = kind.is_some()
            && kind != Some(EditKind::Vim)
            && !self.undo.is_empty()
            && ((vim_insert && self.last_edit.is_some())
                || (kind == self.last_edit
                    && self
                        .last_at
                        .is_some_and(|last| now.saturating_duration_since(last) < MERGE_WINDOW)));
        self.last_edit = kind;
        self.last_at = Some(now);
        self.redo.clear();
        if merge {
            return;
        }
        self.undo.push(Snapshot {
            text: self.text.clone(),
            caret: self.caret,
            atoms: self.atoms.clone(),
        });
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        while self.undo.len() > 1 && self.undo_bytes() > MAX_UNDO_BYTES {
            self.undo.remove(0);
        }
    }

    fn undo_bytes(&self) -> usize {
        self.undo.iter().map(|snapshot| snapshot.text.len()).sum()
    }

    /// 草稿与撤销/重做/历史暂存里仍被引用的原子；载荷随这些引用存活
    pub fn retained_atoms(&self) -> impl Iterator<Item = &Atom> {
        self.atoms
            .iter()
            .chain(self.undo.iter().flat_map(|snapshot| snapshot.atoms.iter()))
            .chain(self.redo.iter().flat_map(|snapshot| snapshot.atoms.iter()))
            .chain(
                self.history
                    .stash
                    .iter()
                    .flat_map(|snapshot| snapshot.atoms.iter()),
            )
    }
}
