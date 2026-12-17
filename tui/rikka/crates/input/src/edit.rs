//! 编辑词汇：光标移动、删除目标与一次编辑意图
//!
//! 编辑器、键位表与宿主共用这一层，它不是领域模型的一部分

/// 光标移动语义；扩选是同一套移动加 `extend`，不另设动作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    GraphemeBack,
    GraphemeForward,
    WordBack,
    WordForward,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    /// 纵向移动依赖软换行宽度，由宿主解析成偏移后回填
    VisualUp,
    VisualDown,
}

/// 删除目标：选区、到行尾/行首，或前一个词
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillTarget {
    Selection,
    ToLineEnd,
    ToLineStart,
    WordBefore,
}

/// 一次编辑意图；键位表与配置别名都解析到这一层
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditCommand {
    Insert(String),
    Newline,
    Backspace,
    Delete,
    Kill(KillTarget),
    Yank,
    Move {
        motion: Motion,
        extend: bool,
    },
    SelectAll,
    ClearSelection,
    Undo,
    Redo,
    /// 插入与替换互切；替换模式覆盖光标下的字形
    ToggleReplace,
}
