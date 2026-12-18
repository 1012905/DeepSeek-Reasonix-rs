//! 编辑器：规范化文本、字节坐标 caret、内联原子、选择、撤销与历史召回
//!
//! 不变量：缓冲区只保存可渲染的规范化文本（无控制符、Tab 已展开），
//! 因此 caret 偏移与渲染 `TextMap` 使用同一份字节坐标；原子是文本区间上的
//! 旁注，显示文字就是普通文本，caret 与编辑不得进入区间内部

mod atom;
mod edit;
mod history;
mod motion;
mod text;
#[cfg(feature = "vim")]
mod vim;

#[cfg(test)]
mod tests;

pub use atom::{Atom, AtomId, AtomTone};
#[cfg(feature = "vim")]
pub use vim::VimMode;

use std::ops::Range;
use std::time::Instant;

use history::{EditKind, History, Snapshot};

const MAX_BYTES: usize = 8 * 1024 * 1024;

/// 宿主对换行的态度：单行字段把换行折成空格，`Newline` 命令直接无效
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineMode {
    Single,
    Multi,
}

/// 宿主约束：对话草稿按字节封顶，表单字段按字符限长
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorSpec {
    pub lines: LineMode,
    pub max_bytes: usize,
    pub max_chars: Option<usize>,
}

impl Default for EditorSpec {
    fn default() -> Self {
        Self::multiline()
    }
}

impl EditorSpec {
    pub const fn multiline() -> Self {
        Self {
            lines: LineMode::Multi,
            max_bytes: MAX_BYTES,
            max_chars: None,
        }
    }

    pub const fn single() -> Self {
        Self {
            lines: LineMode::Single,
            max_bytes: MAX_BYTES,
            max_chars: None,
        }
    }

    pub const fn with_chars(mut self, max: usize) -> Self {
        self.max_chars = Some(max);
        self
    }
}

/// 插入覆盖光标下的字形；粘贴与多字符输入仍按插入处理
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EditMode {
    #[default]
    Insert,
    Replace,
}

#[derive(Debug, Clone)]
pub struct Editor {
    text: String,
    /// 内联原子：按区间升序、互不重叠；显示文字就在 `text` 里
    atoms: Vec<Atom>,
    next_atom: u64,
    caret: usize,
    anchor: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    history: History,
    spec: EditorSpec,
    /// 上一次编辑的种类与时刻；同类且相邻的编辑并成一步撤销
    last_edit: Option<EditKind>,
    last_at: Option<Instant>,
    mode: EditMode,
    #[cfg(feature = "vim")]
    vim: vim::VimState,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(EditorSpec::default())
    }
}

impl Editor {
    pub fn new(spec: EditorSpec) -> Self {
        Self {
            text: String::new(),
            atoms: Vec::new(),
            next_atom: 0,
            caret: 0,
            anchor: None,
            undo: Vec::new(),
            redo: Vec::new(),
            history: History::default(),
            spec,
            last_edit: None,
            last_at: None,
            mode: EditMode::Insert,
            #[cfg(feature = "vim")]
            vim: vim::VimState::default(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        #[cfg(feature = "vim")]
        if let Some(range) = self
            .vim
            .visual_selection(&self.text, self.anchor, self.caret)
        {
            return Some(range);
        }
        let anchor = self.anchor?;
        if anchor == self.caret {
            return None;
        }
        Some(anchor.min(self.caret)..anchor.max(self.caret))
    }

    pub fn selected_text(&self) -> Option<String> {
        let range = self.selection()?;
        self.text.get(range).map(str::to_owned)
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn mode(&self) -> EditMode {
        self.mode
    }

    pub fn toggle_replace(&mut self) {
        self.mode = match self.mode {
            EditMode::Insert => EditMode::Replace,
            EditMode::Replace => EditMode::Insert,
        };
    }
}
