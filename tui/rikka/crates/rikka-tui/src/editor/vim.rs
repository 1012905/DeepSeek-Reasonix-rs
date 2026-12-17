//! Vim 输入层：模式、计数、操作符与动作，落在现有 `Editor` 的字节坐标上
//!
//! 只接管普通/可视模式的裸字符；插入模式仍走原有编辑路径。按键边界按混合
//! 方案：Enter、Tab、Esc、方向键与退格等已绑定键仍归宿主，不在这里截获。
//!
//! 动作范围先按纯文本算，再经 `expand_over_atoms` 扩到整枚原子；删除只留
//! 显示文字，不碰宿主载荷。

use std::ops::Range;
use std::time::Instant;

use tui_input::{KeyCode, KeyEvent};

use super::atom::Bias;
use super::history::EditKind;
use super::text::{grapheme_after, grapheme_before, line_end, line_start, offset_at_column, snap};
use super::{EditMode, Editor};

/// 输入模式；`Insert` 之外都由本模块接管裸字符
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VimMode {
    #[default]
    Normal,
    Insert,
    Visual,
    VisualLine,
}

#[derive(Debug, Clone)]
struct Register {
    text: String,
    linewise: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    Delete,
    Change,
    Yank,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Find {
    forward: bool,
    till: bool,
    ch: char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Pending {
    #[default]
    None,
    /// 操作符 + 操作符计数
    Operator(Operator, u32),
    /// `dgg` 的第二段：操作符 + 计数
    OperatorG(Operator, u32),
    /// `df`/`dt` 等第二段：操作符 + 方向 + 计数
    OperatorFind(Operator, Find, u32),
    /// `g` 的第二段
    G(u32),
    /// `f`/`F`/`t`/`T` 的目标字符
    Find(Find, u32),
    /// `r` 的替换字符
    Replace(u32),
    /// `diw` 一类：操作符 + around + 计数
    TextObject(Operator, bool, u32),
    /// 可视模式里的 `iw`/`aw`
    VisualObject(bool),
}

#[derive(Debug, Clone, Default)]
pub(super) struct VimState {
    enabled: bool,
    mode: VimMode,
    pending: Pending,
    count: u32,
    register: Option<Register>,
    /// 插入会话内所有改动并成一步撤销；Esc 收口
    insert_group: bool,
    /// j/k 的期望显示列
    preferred: Option<u16>,
    last_find: Option<Find>,
}

impl VimState {
    pub(super) fn insert_group(&self) -> bool {
        self.enabled && self.insert_group
    }

    /// 可视选区：`Visual` 含光标下字符，`VisualLine` 含整行与行尾换行。
    /// 选区锚点仍存在 `Editor::anchor`
    pub(super) fn visual_selection(
        &self,
        text: &str,
        anchor: Option<usize>,
        caret: usize,
    ) -> Option<Range<usize>> {
        if !self.enabled {
            return None;
        }
        let anchor = anchor?;
        match self.mode {
            VimMode::Visual => {
                let start = anchor.min(caret);
                let end = anchor.max(caret);
                let end = grapheme_after(text, end).unwrap_or(end);
                (start < end).then_some(start..end)
            }
            VimMode::VisualLine => {
                let start = line_start(text, anchor.min(caret));
                let mut end = line_end(text, anchor.max(caret));
                if end < text.len() {
                    end += 1;
                }
                (start < end).then_some(start..end)
            }
            VimMode::Normal | VimMode::Insert => None,
        }
    }
}

/// 一次动作算出的编辑范围
#[derive(Debug, Clone)]
struct Motion {
    /// 实际删除范围；整行删除时可能包含前一行末尾的换行
    range: Range<usize>,
    /// 逻辑选区：change 留行、yank 取这段文字
    raw: Range<usize>,
    linewise: bool,
    /// 整行动作写入寄存器的文字（带行尾换行）
    register: Option<String>,
}

impl Motion {
    fn chars(range: Range<usize>) -> Self {
        Self {
            raw: range.clone(),
            range,
            linewise: false,
            register: None,
        }
    }

    fn text(&self, doc: &str) -> String {
        self.register
            .clone()
            .unwrap_or_else(|| doc[self.raw.clone()].to_owned())
    }
}

impl Editor {
    /// 打开/关闭 vim。首次打开从普通模式开始；关闭时回到插入，清干净待决状态
    pub fn set_vim_enabled(&mut self, enabled: bool) {
        if self.vim.enabled == enabled {
            return;
        }
        self.vim = VimState {
            enabled,
            mode: if enabled {
                VimMode::Normal
            } else {
                VimMode::Insert
            },
            ..VimState::default()
        };
        self.mode = EditMode::Insert;
        self.anchor = None;
        self.last_edit = None;
        self.last_at = None;
        if enabled {
            self.snap_normal_caret();
        }
    }

    pub fn vim_enabled(&self) -> bool {
        self.vim.enabled
    }

    pub fn vim_mode(&self) -> Option<VimMode> {
        self.vim.enabled.then_some(self.vim.mode)
    }

    /// 普通/可视模式的裸字符入口；返回是否消费。插入模式与带修饰键的按键不下手
    pub fn vim_key(&mut self, key: KeyEvent) -> bool {
        if !self.vim.enabled || self.vim.mode == VimMode::Insert {
            return false;
        }
        if key.modifiers.ctrl || key.modifiers.alt {
            return false;
        }
        let KeyCode::Char(ch) = key.code else {
            return false;
        };
        // 斜杠命令是输入位的入口，不是正文：空草稿的 `/` 按字面插入，
        // 之后整行交给普通编辑，否则 Normal 下的 `/vim` 会被当成动作拆散
        if self.text.starts_with('/') {
            return false;
        }
        if self.text.is_empty() && ch == '/' {
            self.vim.pending = Pending::None;
            self.vim.count = 0;
            self.vim.preferred = None;
            self.insert_text("/");
            return true;
        }
        let now = Instant::now();
        match self.vim.mode {
            VimMode::Normal => self.vim_normal(ch, now),
            VimMode::Visual | VimMode::VisualLine => self.vim_visual(ch, now),
            VimMode::Insert => {}
        }
        true
    }

    /// Esc：插入→普通，可视→普通并收选区；普通模式有待决命令时只取消命令。
    /// 返回 false 表示普通模式没有待决状态，Esc 仍归宿主（清草稿/返回/关浮层）
    pub fn vim_escape(&mut self) -> bool {
        if !self.vim.enabled {
            return false;
        }
        match self.vim.mode {
            VimMode::Insert => {
                self.exit_insert();
                true
            }
            VimMode::Visual | VimMode::VisualLine => {
                self.vim.mode = VimMode::Normal;
                self.vim.pending = Pending::None;
                self.vim.count = 0;
                self.vim.preferred = None;
                self.anchor = None;
                true
            }
            VimMode::Normal => {
                if self.vim.pending != Pending::None || self.vim.count > 0 {
                    self.vim.pending = Pending::None;
                    self.vim.count = 0;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// `Insert` 键在普通模式等价于 `i`，别让替换模式与普通模式搅在一起
    pub fn vim_insert(&mut self) -> bool {
        if self.vim.enabled && self.vim.mode == VimMode::Normal {
            self.enter_insert();
            true
        } else {
            false
        }
    }

    fn enter_insert(&mut self) {
        self.vim.mode = VimMode::Insert;
        self.vim.pending = Pending::None;
        self.vim.count = 0;
        self.vim.preferred = None;
        self.vim.insert_group = true;
        self.mode = EditMode::Insert;
        self.last_edit = None;
        self.last_at = Some(Instant::now());
        self.anchor = None;
    }

    fn exit_insert(&mut self) {
        self.vim.mode = VimMode::Normal;
        self.vim.insert_group = false;
        self.vim.pending = Pending::None;
        self.vim.count = 0;
        self.vim.preferred = None;
        self.mode = EditMode::Insert;
        self.last_edit = None;
        self.anchor = None;
        // vim：离开插入时光标左移一格，行首除外
        let start = line_start(&self.text, self.caret);
        if self.caret > start {
            let target = self.step_back(self.caret).max(start);
            self.caret = self.clamp_atom(target, Bias::Nearest);
        }
    }

    fn snap_normal_caret(&mut self) {
        if self.text.is_empty() {
            self.caret = 0;
            return;
        }
        let mut offset = self.clamp_atom(snap(&self.text, self.caret), Bias::Nearest);
        let start = line_start(&self.text, offset);
        let end = line_end(&self.text, offset);
        if offset >= end && end > start {
            offset = grapheme_before(&self.text, end).unwrap_or(offset);
        }
        self.caret = offset;
    }

    fn set_normal_caret(&mut self, offset: usize) {
        self.last_edit = None;
        self.caret = self.clamp_atom(snap(&self.text, offset), Bias::Nearest);
        if self.vim.mode == VimMode::Normal {
            self.anchor = None;
        }
        self.snap_normal_caret();
    }

    fn push_count(&mut self, ch: char) -> bool {
        let Some(digit) = ch.to_digit(10) else {
            return false;
        };
        if ch == '0' && self.vim.count == 0 {
            return false;
        }
        self.vim.count = self.vim.count.saturating_mul(10).saturating_add(digit);
        true
    }

    fn take_count(&mut self) -> u32 {
        let count = self.vim.count.max(1);
        self.vim.count = 0;
        count
    }

    fn vim_normal(&mut self, ch: char, now: Instant) {
        let count_allowed = matches!(
            self.vim.pending,
            Pending::None | Pending::Operator(..) | Pending::OperatorG(..) | Pending::G(..)
        );
        if count_allowed && self.push_count(ch) {
            return;
        }
        if self.handle_pending(ch, now) {
            return;
        }
        let had_count = self.vim.count > 0;
        let count = self.take_count();
        match ch {
            'h' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let line = line_start(&self.text, target);
                    let next = self.step_back(target).max(line);
                    if next == target {
                        break;
                    }
                    target = next;
                }
                self.set_normal_caret(target);
            }
            'l' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let end = line_end(&self.text, target);
                    let next = self.step_forward(target);
                    if next > end {
                        break;
                    }
                    target = next;
                }
                self.set_normal_caret(target);
            }
            'j' => self.vim_vertical(i32::try_from(count).unwrap_or(i32::MAX)),
            'k' => self.vim_vertical(i32::try_from(count).unwrap_or(i32::MAX).saturating_neg()),
            '0' => {
                self.vim.preferred = None;
                self.set_normal_caret(line_start(&self.text, self.caret));
            }
            '^' => {
                self.vim.preferred = None;
                self.set_normal_caret(first_non_blank(&self.text, self.caret));
            }
            '$' => {
                self.vim.preferred = None;
                self.set_normal_caret(line_end(&self.text, self.caret));
            }
            'w' | 'W' => {
                self.vim.preferred = None;
                self.move_word_forward(count, ch == 'W');
            }
            'b' | 'B' => {
                self.vim.preferred = None;
                self.move_word_back(count, ch == 'B');
            }
            'e' | 'E' => {
                self.vim.preferred = None;
                self.move_word_end(count, ch == 'E');
            }
            'G' => self.goto_line(had_count.then_some(count)),
            'g' => self.vim.pending = Pending::G(count),
            'f' | 'F' | 't' | 'T' => {
                let find = Find {
                    forward: matches!(ch, 'f' | 't'),
                    till: matches!(ch, 't' | 'T'),
                    ch: '\0',
                };
                self.vim.pending = Pending::Find(find, count);
            }
            ';' | ',' => {
                if let Some(find) = self.vim.last_find {
                    let mut find = find;
                    if ch == ',' {
                        find.forward = !find.forward;
                    }
                    self.move_to_find(find, count);
                }
            }
            'i' => self.enter_insert(),
            'a' => {
                let end = line_end(&self.text, self.caret);
                if self.caret < end {
                    let target = self.step_forward(self.caret);
                    self.caret = self.clamp_atom(target, Bias::Nearest);
                }
                self.enter_insert();
            }
            'I' => {
                self.caret = first_non_blank(&self.text, self.caret);
                self.enter_insert();
            }
            'A' => {
                self.caret = line_end(&self.text, self.caret);
                self.enter_insert();
            }
            'o' => self.open_line(false, now),
            'O' => self.open_line(true, now),
            'v' => self.enter_visual(VimMode::Visual),
            'V' => self.enter_visual(VimMode::VisualLine),
            'd' => self.vim.pending = Pending::Operator(Operator::Delete, count),
            'c' => self.vim.pending = Pending::Operator(Operator::Change, count),
            'y' => self.vim.pending = Pending::Operator(Operator::Yank, count),
            'x' => self.delete_chars(count, false, EditKind::Vim, now),
            'X' => self.delete_chars(count, true, EditKind::Vim, now),
            's' => {
                self.enter_insert();
                self.delete_chars(count, false, EditKind::Insert, now);
            }
            'S' => {
                let (start, end) = self.line_content(self.caret);
                self.enter_insert();
                self.set_register(self.text[start..end].to_owned(), true);
                self.replace_range(start..end, "", EditKind::Insert);
            }
            'D' => {
                let end = line_end(&self.text, self.caret);
                self.delete_motion(Motion::chars(self.caret..end), now);
            }
            'C' => {
                let end = line_end(&self.text, self.caret);
                if end == self.caret {
                    self.enter_insert();
                } else {
                    self.change_motion(Motion::chars(self.caret..end));
                }
            }
            'Y' => {
                let (start, end, register) = self.line_block(self.caret, 1);
                self.set_register(register, true);
                let _ = (start, end);
            }
            'p' => self.vim_paste(false, count, now),
            'P' => self.vim_paste(true, count, now),
            'u' => {
                self.last_edit = None;
                self.undo();
            }
            'r' => self.vim.pending = Pending::Replace(count),
            'J' => self.join_lines(count, now),
            '~' => self.toggle_case(count, now),
            _ => {}
        }
    }

    fn handle_pending(&mut self, ch: char, now: Instant) -> bool {
        match self.vim.pending {
            Pending::None => false,
            Pending::Operator(op, op_count) => {
                let motion_count = self.take_count();
                self.vim.pending = Pending::None;
                if ch == operator_key(op) {
                    let _ = self.operator_lines(op, op_count.saturating_mul(motion_count), now);
                    return true;
                }
                if matches!(ch, 'i' | 'a') {
                    self.vim.pending = Pending::TextObject(op, ch == 'a', op_count);
                    return true;
                }
                if ch == 'g' {
                    self.vim.pending = Pending::OperatorG(op, op_count);
                    return true;
                }
                if matches!(ch, 'f' | 'F' | 't' | 'T') {
                    let find = Find {
                        forward: matches!(ch, 'f' | 't'),
                        till: matches!(ch, 't' | 'T'),
                        ch: '\0',
                    };
                    self.vim.pending = Pending::OperatorFind(op, find, op_count);
                    return true;
                }
                let total = op_count.saturating_mul(motion_count);
                // vim 的 cw 特例：光标在非空白上时按词尾处理（同 ce）
                let motion = if op == Operator::Change
                    && matches!(ch, 'w' | 'W')
                    && self.on_non_blank(ch == 'W')
                {
                    self.motion_range(if ch == 'w' { 'e' } else { 'E' }, total)
                } else {
                    self.motion_range(ch, total)
                };
                if let Some(motion) = motion {
                    self.execute_operator(op, motion, now);
                }
                true
            }
            Pending::OperatorG(op, op_count) => {
                self.vim.pending = Pending::None;
                if ch == 'g' {
                    let count = self.take_count().saturating_mul(op_count);
                    if let Some(motion) = self.motion_to_line(Some(1), count) {
                        self.execute_operator(op, motion, now);
                    }
                }
                true
            }
            Pending::OperatorFind(op, mut find, op_count) => {
                self.vim.pending = Pending::None;
                let count = self.take_count().saturating_mul(op_count);
                find.ch = ch;
                self.vim.last_find = Some(find);
                if let Some(motion) = self.find_motion(find, count) {
                    self.execute_operator(op, motion, now);
                }
                true
            }
            Pending::G(count) => {
                self.vim.pending = Pending::None;
                if ch == 'g' {
                    self.goto_line((count > 0).then_some(count));
                }
                true
            }
            Pending::Find(mut find, count) => {
                self.vim.pending = Pending::None;
                find.ch = ch;
                self.vim.last_find = Some(find);
                self.move_to_find(find, count);
                true
            }
            Pending::Replace(count) => {
                self.vim.pending = Pending::None;
                self.replace_chars(ch, count, now);
                true
            }
            Pending::TextObject(op, around, count) => {
                self.vim.pending = Pending::None;
                if let Some(range) = self.text_object(ch, around, count) {
                    self.execute_operator(op, Motion::chars(range), now);
                }
                true
            }
            Pending::VisualObject(around) => {
                self.vim.pending = Pending::None;
                if let Some(range) = self.text_object(ch, around, 1)
                    && range.start < range.end
                {
                    self.anchor = Some(range.start);
                    let last = grapheme_before(&self.text, range.end).unwrap_or(range.start);
                    self.caret = last;
                }
                true
            }
        }
    }

    fn vim_vertical(&mut self, delta: i32) {
        let text = &self.text;
        let start = line_start(text, self.caret);
        let column = self
            .vim
            .preferred
            .unwrap_or_else(|| crate::text::width(&text[start..self.caret]));
        self.vim.preferred = Some(column);
        let lines = line_count(text);
        let current = line_index(text, self.caret);
        let target = (current as i64 + i64::from(delta)).clamp(0, lines as i64 - 1) as usize;
        let target_start = line_start_at(text, target);
        let offset = offset_at_column(text, target_start, column);
        self.caret = self.clamp_atom(snap(text, offset), Bias::Nearest);
        self.snap_normal_caret();
    }

    fn move_word_forward(&mut self, count: u32, big: bool) {
        let mut target = self.caret;
        for _ in 0..count {
            let next = word_forward(&self.text, target, big);
            if next >= self.text.len() {
                target = line_end(&self.text, self.caret);
                break;
            }
            target = next;
        }
        self.set_normal_caret(target);
    }

    fn move_word_back(&mut self, count: u32, big: bool) {
        let mut target = self.caret;
        for _ in 0..count {
            let next = word_back(&self.text, target, big);
            if next == target {
                break;
            }
            target = next;
        }
        self.set_normal_caret(target);
    }

    fn move_word_end(&mut self, count: u32, big: bool) {
        let mut target = self.caret;
        for _ in 0..count {
            let next = word_end_offset(&self.text, target, big);
            if next <= target {
                break;
            }
            target = next;
        }
        let caret = grapheme_before(&self.text, target).unwrap_or(target);
        self.set_normal_caret(caret);
    }

    fn goto_line(&mut self, line: Option<u32>) {
        let text = &self.text;
        if text.is_empty() {
            self.caret = 0;
            return;
        }
        let index = match line {
            Some(number) => (number.saturating_sub(1) as usize).min(line_count(text) - 1),
            None => line_count(text) - 1,
        };
        let start = line_start_at(text, index);
        self.set_normal_caret(first_non_blank(text, start));
    }

    fn enter_visual(&mut self, mode: VimMode) {
        if self.vim.mode == mode {
            self.vim.mode = VimMode::Normal;
            self.anchor = None;
            return;
        }
        self.vim.mode = mode;
        self.vim.pending = Pending::None;
        self.vim.count = 0;
        self.vim.preferred = None;
        self.anchor = Some(self.caret);
    }

    fn vim_visual(&mut self, ch: char, now: Instant) {
        if self.push_count(ch) {
            return;
        }
        if self.handle_pending(ch, now) {
            return;
        }
        let count = self.take_count();
        match ch {
            'h' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let line = line_start(&self.text, target);
                    let next = self.step_back(target).max(line);
                    if next == target {
                        break;
                    }
                    target = next;
                }
                self.set_visual_caret(target);
            }
            'l' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let end = line_end(&self.text, target);
                    let next = self.step_forward(target);
                    if next > end {
                        break;
                    }
                    target = next;
                }
                self.set_visual_caret(target);
            }
            'j' => self.vim_vertical(i32::try_from(count).unwrap_or(i32::MAX)),
            'k' => self.vim_vertical(i32::try_from(count).unwrap_or(i32::MAX).saturating_neg()),
            '0' => {
                self.vim.preferred = None;
                self.set_visual_caret(line_start(&self.text, self.caret));
            }
            '^' => {
                self.vim.preferred = None;
                self.set_visual_caret(first_non_blank(&self.text, self.caret));
            }
            '$' => {
                self.vim.preferred = None;
                self.set_visual_caret(line_end(&self.text, self.caret));
            }
            'w' | 'W' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let next = word_forward(&self.text, target, ch == 'W');
                    if next >= self.text.len() {
                        break;
                    }
                    target = next;
                }
                self.set_visual_caret(target);
            }
            'b' | 'B' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let next = word_back(&self.text, target, ch == 'B');
                    if next == target {
                        break;
                    }
                    target = next;
                }
                self.set_visual_caret(target);
            }
            'e' | 'E' => {
                self.vim.preferred = None;
                let mut target = self.caret;
                for _ in 0..count {
                    let next = word_end_offset(&self.text, target, ch == 'E');
                    if next <= target {
                        break;
                    }
                    target = next;
                }
                let caret = grapheme_before(&self.text, target).unwrap_or(target);
                self.set_visual_caret(caret);
            }
            'G' => {
                let line = (count > 1).then_some(count);
                if let Some(offset) = self.line_target(line) {
                    self.set_visual_caret(offset);
                }
            }
            'g' => self.vim.pending = Pending::G(count),
            'o' => {
                let anchor = self.anchor;
                self.anchor = Some(self.caret);
                if let Some(anchor) = anchor {
                    self.set_visual_caret(anchor);
                }
            }
            'v' => {
                self.vim.mode = if self.vim.mode == VimMode::Visual {
                    VimMode::Normal
                } else {
                    VimMode::Visual
                };
                if self.vim.mode == VimMode::Normal {
                    self.anchor = None;
                }
            }
            'V' => {
                self.vim.mode = if self.vim.mode == VimMode::VisualLine {
                    VimMode::Normal
                } else {
                    VimMode::VisualLine
                };
                if self.vim.mode == VimMode::Normal {
                    self.anchor = None;
                }
            }
            'i' => self.vim.pending = Pending::VisualObject(false),
            'a' => self.vim.pending = Pending::VisualObject(true),
            'd' | 'x' => self.visual_delete(now),
            'c' => self.visual_change(now),
            'y' => self.visual_yank(),
            'p' => self.visual_paste(now),
            '~' => self.visual_toggle(now),
            'J' => self.visual_join(now),
            _ => {}
        }
    }

    fn set_visual_caret(&mut self, offset: usize) {
        self.last_edit = None;
        self.caret = self.clamp_atom(snap(&self.text, offset), Bias::Nearest);
        self.snap_normal_caret();
    }

    fn line_target(&self, line: Option<u32>) -> Option<usize> {
        if self.text.is_empty() {
            return Some(0);
        }
        let index = match line {
            Some(number) => (number.saturating_sub(1) as usize).min(line_count(&self.text) - 1),
            None => line_count(&self.text) - 1,
        };
        Some(first_non_blank(
            &self.text,
            line_start_at(&self.text, index),
        ))
    }

    /// 光标是否落在非空白字符上；cw 据此在 ce 与 dw 之间选
    fn on_non_blank(&self, big: bool) -> bool {
        class_at(&self.text, self.caret, big).is_some_and(|class| class != CharClass::Space)
    }

    fn motion_range(&self, ch: char, count: u32) -> Option<Motion> {
        match ch {
            'h' => {
                let mut start = self.caret;
                for _ in 0..count {
                    let line = line_start(&self.text, start);
                    let next = self.step_back(start).max(line);
                    if next == start {
                        break;
                    }
                    start = next;
                }
                (start < self.caret).then(|| Motion::chars(start..self.caret))
            }
            'l' => {
                let mut end = self.caret;
                for _ in 0..count {
                    let line = line_end(&self.text, self.caret);
                    let next = self.step_forward(end);
                    if next > line {
                        break;
                    }
                    end = next;
                }
                (end > self.caret).then(|| Motion::chars(self.caret..end))
            }
            'j' | 'k' => {
                let current = line_index(&self.text, self.caret);
                let lines = line_count(&self.text);
                let target = if ch == 'j' {
                    (current + count as usize).min(lines - 1)
                } else {
                    current.saturating_sub(count as usize)
                };
                if target == current {
                    return None;
                }
                let (start, end) = if target > current {
                    (current, target)
                } else {
                    (target, current)
                };
                Some(self.linewise_lines(start, end))
            }
            '0' => {
                let start = line_start(&self.text, self.caret);
                (start < self.caret).then(|| Motion::chars(start..self.caret))
            }
            '^' => {
                let start = first_non_blank(&self.text, self.caret);
                (start < self.caret).then(|| Motion::chars(start..self.caret))
            }
            '$' => {
                let end = line_end(&self.text, self.caret);
                (end > self.caret).then(|| Motion::chars(self.caret..end))
            }
            'w' | 'W' => {
                let big = ch == 'W';
                let mut end = self.caret;
                for _ in 0..count {
                    let next = word_forward(&self.text, end, big);
                    if next >= self.text.len() {
                        end = line_end(&self.text, self.caret);
                        break;
                    }
                    end = next;
                }
                (end > self.caret).then(|| Motion::chars(self.caret..end))
            }
            'b' | 'B' => {
                let big = ch == 'B';
                let mut start = self.caret;
                for _ in 0..count {
                    let next = word_back(&self.text, start, big);
                    if next == start {
                        break;
                    }
                    start = next;
                }
                (start < self.caret).then(|| Motion::chars(start..self.caret))
            }
            'e' | 'E' => {
                let big = ch == 'E';
                let mut end = self.caret;
                for _ in 0..count {
                    let next = word_end_offset(&self.text, end, big);
                    if next <= end {
                        break;
                    }
                    end = next;
                }
                (end > self.caret).then(|| Motion::chars(self.caret..end))
            }
            'G' => {
                let line = (count > 1).then_some(count);
                self.motion_to_line(line, count)
            }
            _ => None,
        }
    }

    fn motion_to_line(&self, line: Option<u32>, count: u32) -> Option<Motion> {
        let current = line_index(&self.text, self.caret);
        let index = match line {
            Some(number) => (number.saturating_sub(1) as usize).min(line_count(&self.text) - 1),
            None => {
                if count > 1 {
                    (count.saturating_sub(1) as usize).min(line_count(&self.text) - 1)
                } else {
                    line_count(&self.text) - 1
                }
            }
        };
        if index == current {
            return None;
        }
        let (start, end) = if index > current {
            (current, index)
        } else {
            (index, current)
        };
        Some(self.linewise_lines(start, end))
    }

    /// 整行块：`start`/`end` 是 0 基行号，范围含末行换行
    fn linewise_lines(&self, start: usize, end: usize) -> Motion {
        let start_offset = line_start_at(&self.text, start);
        let end_offset = line_end_inclusive(&self.text, line_start_at(&self.text, end));
        let mut register = self.text[start_offset..end_offset].to_owned();
        if !register.ends_with('\n') {
            register.push('\n');
        }
        let delete_start = if end_offset == self.text.len() && start_offset > 0 {
            start_offset - 1
        } else {
            start_offset
        };
        Motion {
            range: delete_start..end_offset,
            raw: start_offset..end_offset,
            linewise: true,
            register: Some(register),
        }
    }

    /// 当前行起 `count` 行的内容范围（不含前一行换行）
    fn line_block(&self, from: usize, count: u32) -> (usize, usize, String) {
        let start = line_start(&self.text, from);
        let index = line_index(&self.text, from);
        let end_index = (index + count.max(1) as usize - 1).min(line_count(&self.text) - 1);
        let end = line_end_inclusive(&self.text, line_start_at(&self.text, end_index));
        let mut register = self.text[start..end].to_owned();
        if !register.ends_with('\n') {
            register.push('\n');
        }
        (start, end, register)
    }

    fn line_content(&self, from: usize) -> (usize, usize) {
        (line_start(&self.text, from), line_end(&self.text, from))
    }

    fn execute_operator(&mut self, op: Operator, motion: Motion, now: Instant) {
        match op {
            Operator::Yank => {
                self.set_register(motion.text(&self.text), motion.linewise);
                if !motion.linewise {
                    self.set_normal_caret(motion.raw.start);
                }
            }
            Operator::Delete => self.delete_motion(motion, now),
            Operator::Change => self.change_motion(motion),
        }
    }

    fn delete_motion(&mut self, motion: Motion, _now: Instant) {
        if motion.range.is_empty() {
            return;
        }
        self.set_register(motion.text(&self.text), motion.linewise);
        self.replace_range(motion.range, "", EditKind::Vim);
        self.set_normal_caret(self.caret);
    }

    fn change_motion(&mut self, motion: Motion) {
        if motion.raw.is_empty() {
            return;
        }
        self.set_register(motion.text(&self.text), motion.linewise);
        self.enter_insert();
        // 行级 change 只删行内容，保留最后一行的换行，不能把下一行并上来
        let mut range = motion.raw;
        if motion.linewise && self.text[..range.end].ends_with('\n') {
            range.end -= 1;
        }
        self.replace_range(range, "", EditKind::Insert);
    }

    fn operator_lines(&mut self, op: Operator, count: u32, now: Instant) -> bool {
        let (start, end, register) = self.line_block(self.caret, count);
        match op {
            Operator::Yank => {
                self.set_register(register, true);
                false
            }
            Operator::Delete => {
                self.set_register(register, true);
                let delete_start = if end == self.text.len() && start > 0 {
                    start - 1
                } else {
                    start
                };
                self.replace_range(delete_start..end, "", EditKind::Vim);
                self.set_normal_caret(self.caret);
                let _ = now;
                true
            }
            Operator::Change => {
                self.set_register(register, true);
                self.enter_insert();
                // 保留块末行的换行：change 留一行，不并下一行
                let content_end = if end > start && self.text[..end].ends_with('\n') {
                    end - 1
                } else {
                    end
                };
                self.replace_range(start..content_end, "", EditKind::Insert);
                true
            }
        }
    }

    fn delete_chars(&mut self, count: u32, before: bool, kind: EditKind, _now: Instant) {
        if !before && self.caret == line_end(&self.text, self.caret) {
            // 空行上的 x/s 不吞换行；C 与 cc 另有入口
            return;
        }
        let range = if before {
            let line = line_start(&self.text, self.caret);
            let mut start = self.caret;
            for _ in 0..count {
                if start <= line {
                    break;
                }
                start = self.step_back(start).max(line);
            }
            start..self.caret
        } else {
            let mut end = self.caret;
            for _ in 0..count {
                let Some(next) = self.forward_unit_end(end) else {
                    break;
                };
                end = next;
            }
            self.caret..end
        };
        if range.is_empty() {
            return;
        }
        self.set_register(self.text[range.clone()].to_owned(), false);
        self.replace_range(range, "", kind);
        if kind == EditKind::Vim {
            self.set_normal_caret(self.caret);
        }
    }

    fn replace_chars(&mut self, ch: char, count: u32, _now: Instant) {
        let line = line_end(&self.text, self.caret);
        let mut end = self.caret;
        for _ in 0..count {
            let Some(next) = self.forward_unit_end(end) else {
                break;
            };
            if next > line {
                break;
            }
            end = next;
        }
        if end == self.caret {
            return;
        }
        let replacement: String = self.text[self.caret..end].chars().map(|_| ch).collect();
        let start = self.caret;
        self.replace_range(start..end, &replacement, EditKind::Vim);
        self.set_normal_caret(start);
    }

    fn open_line(&mut self, above: bool, now: Instant) {
        let at = if above {
            line_start(&self.text, self.caret)
        } else {
            line_end(&self.text, self.caret)
        };
        self.enter_insert();
        self.caret = at;
        // 与随后的键入同属一个插入会话，一起撤销
        self.insert_at("\n", Some(EditKind::Insert), now);
        self.caret = if above { at } else { at + 1 };
    }

    /// `count` 是 vim 的计数：并成几行，至少两行
    fn join_lines(&mut self, count: u32, _now: Instant) {
        for _ in 0..(count.max(2) - 1) {
            let end = line_end(&self.text, self.caret);
            if end >= self.text.len() {
                break;
            }
            let next_start = end + 1;
            let next_end = line_end(&self.text, next_start);
            let next = &self.text[next_start..next_end];
            let trimmed = next.trim_start_matches([' ', '\t']);
            let skip = next.len() - trimmed.len();
            let left = &self.text[..end];
            let separator = if left.ends_with(' ')
                || trimmed.is_empty()
                || trimmed.starts_with(')')
                || trimmed.starts_with(']')
                || trimmed.starts_with('}')
            {
                ""
            } else {
                " "
            };
            self.replace_range(end..next_start + skip, separator, EditKind::Vim);
            self.caret = end + separator.len();
        }
        self.set_normal_caret(self.caret);
    }

    fn toggle_case(&mut self, count: u32, _now: Instant) {
        let line = line_end(&self.text, self.caret);
        let mut end = self.caret;
        for _ in 0..count {
            let next = self.step_forward(end);
            if next > line {
                break;
            }
            end = next;
        }
        if end == self.caret {
            return;
        }
        let replacement: String = self.text[self.caret..end]
            .chars()
            .map(toggle_case_char)
            .collect();
        self.replace_range(self.caret..end, &replacement, EditKind::Vim);
        self.set_normal_caret(self.caret);
    }

    fn find_motion(&self, find: Find, count: u32) -> Option<Motion> {
        let target = self.find_target(find, count)?;
        if find.forward {
            if find.till {
                Some(Motion::chars(self.caret..target))
            } else {
                let end = grapheme_after(&self.text, target)?;
                Some(Motion::chars(self.caret..end))
            }
        } else if find.till {
            let start = grapheme_after(&self.text, target)?;
            Some(Motion::chars(start..self.caret))
        } else {
            Some(Motion::chars(target..self.caret))
        }
    }

    fn move_to_find(&mut self, find: Find, count: u32) {
        let Some(target) = self.find_target(find, count) else {
            return;
        };
        let caret = if find.till {
            if find.forward {
                grapheme_before(&self.text, target).unwrap_or(target)
            } else {
                grapheme_after(&self.text, target).unwrap_or(target)
            }
        } else {
            target
        };
        self.set_normal_caret(caret);
    }

    fn find_target(&self, find: Find, count: u32) -> Option<usize> {
        let line_start = line_start(&self.text, self.caret);
        let line_end = line_end(&self.text, self.caret);
        let mut at = self.caret;
        for _ in 0..count.max(1) {
            if find.forward {
                let from = grapheme_after(&self.text, at)?;
                if from > line_end {
                    return None;
                }
                let index = self.text[from..line_end].find(find.ch)?;
                at = from + index;
            } else {
                let haystack = &self.text[line_start..at];
                let index = haystack.rfind(find.ch)?;
                at = line_start + index;
            }
        }
        Some(at)
    }

    fn vim_paste(&mut self, before: bool, count: u32, now: Instant) {
        let Some(register) = self.vim.register.clone() else {
            return;
        };
        if register.linewise {
            let body = register.text.trim_end_matches('\n').to_owned();
            if self.text.is_empty() {
                self.insert_at(&body, None, now);
                self.set_normal_caret(0);
                return;
            }
            if before {
                let at = line_start(&self.text, self.caret);
                let mut insert = body;
                insert.push('\n');
                self.caret = at;
                self.insert_at(&insert, None, now);
                self.caret = at;
            } else {
                let at = line_end(&self.text, self.caret);
                let insert = format!("\n{body}");
                self.caret = at;
                self.insert_at(&insert, None, now);
                self.caret = at + 1;
            }
        } else {
            let content = register.text.repeat(count.max(1) as usize);
            let at = if before {
                self.caret
            } else {
                let end = line_end(&self.text, self.caret);
                if self.caret < end {
                    self.step_forward(self.caret)
                } else {
                    self.caret
                }
            };
            self.caret = at;
            self.insert_at(&content, None, now);
            let inserted_end = self.caret;
            self.caret = if before {
                at
            } else {
                grapheme_before(&self.text, inserted_end).unwrap_or(at)
            };
        }
        self.set_normal_caret(self.caret);
    }

    fn visual_range(&self) -> Option<Range<usize>> {
        self.vim
            .visual_selection(&self.text, self.anchor, self.caret)
    }

    fn visual_delete(&mut self, _now: Instant) {
        let Some(range) = self.visual_range() else {
            return;
        };
        let linewise = self.vim.mode == VimMode::VisualLine;
        self.set_register(self.text[range.clone()].to_owned(), linewise);
        let start = range.start;
        self.replace_range(range, "", EditKind::Vim);
        self.vim.mode = VimMode::Normal;
        self.anchor = None;
        self.set_normal_caret(start);
    }

    fn visual_change(&mut self, _now: Instant) {
        let Some(range) = self.visual_range() else {
            return;
        };
        let linewise = self.vim.mode == VimMode::VisualLine;
        self.set_register(self.text[range.clone()].to_owned(), linewise);
        let start = range.start;
        self.enter_insert();
        // 行选择保留行尾换行，change 留一行
        let mut range = range;
        if linewise && self.text[..range.end].ends_with('\n') {
            range.end -= 1;
        }
        self.replace_range(range, "", EditKind::Insert);
        self.caret = start;
    }

    fn visual_yank(&mut self) {
        let Some(range) = self.visual_range() else {
            return;
        };
        let linewise = self.vim.mode == VimMode::VisualLine;
        self.set_register(self.text[range.clone()].to_owned(), linewise);
        let start = range.start;
        self.vim.mode = VimMode::Normal;
        self.anchor = None;
        self.set_normal_caret(start);
    }

    fn visual_paste(&mut self, now: Instant) {
        let Some(range) = self.visual_range() else {
            return;
        };
        let Some(register) = self.vim.register.clone() else {
            return;
        };
        let content = if register.linewise {
            if self.text[..range.end].ends_with('\n') {
                // 行寄存器覆盖整行：连行尾换行一起替换，保持行结构
                register.text
            } else {
                register.text.trim_end_matches('\n').to_owned()
            }
        } else {
            register.text
        };
        self.replace_range(range, &content, EditKind::Vim);
        self.vim.mode = VimMode::Normal;
        self.anchor = None;
        self.set_normal_caret(self.caret);
        let _ = now;
    }

    fn visual_toggle(&mut self, now: Instant) {
        let Some(range) = self.visual_range() else {
            return;
        };
        let anchor = self.anchor;
        let replacement: String = self.text[range.clone()]
            .chars()
            .map(toggle_case_char)
            .collect();
        self.replace_range(range, &replacement, EditKind::Vim);
        self.anchor = anchor;
        let _ = now;
    }

    fn visual_join(&mut self, now: Instant) {
        self.vim.mode = VimMode::Normal;
        self.anchor = None;
        self.join_lines(1, now);
    }

    fn set_register(&mut self, text: String, linewise: bool) {
        if text.is_empty() {
            return;
        }
        self.vim.register = Some(Register { text, linewise });
    }

    /// vim 改动落到缓冲区：一次性快照、原子随区间销毁/平移
    fn replace_range(&mut self, range: Range<usize>, text: &str, kind: EditKind) {
        let (start, end) = self.expand_over_atoms(range.start, range.end);
        let removed = end - start;
        let used = self.text.chars().count() - self.text[start..end].chars().count();
        let normalized = self.fit_chars(text, used);
        let room = self
            .spec
            .max_bytes
            .saturating_sub(self.text.len() - removed);
        let normalized = super::text::truncate_bytes(&normalized, room);
        if start == end && normalized.is_empty() {
            return;
        }
        self.record(Some(kind), Instant::now());
        self.text.replace_range(start..end, &normalized);
        self.on_text_replaced(start, removed, normalized.len());
        self.caret = start + normalized.len();
        self.anchor = None;
        self.after_edit();
    }

    fn text_object(&self, ch: char, around: bool, count: u32) -> Option<Range<usize>> {
        match ch {
            'w' | 'W' => self.word_object(around, count, ch == 'W'),
            '"' | '\'' | '`' => self.quote_object(ch, around),
            '(' | ')' | 'b' => self.bracket_object('(', ')', around, count),
            '[' | ']' => self.bracket_object('[', ']', around, count),
            '{' | '}' => self.bracket_object('{', '}', around, count),
            '<' | '>' => self.bracket_object('<', '>', around, count),
            _ => None,
        }
    }

    fn word_object(&self, around: bool, count: u32, big: bool) -> Option<Range<usize>> {
        if self.text.is_empty() {
            return None;
        }
        let at = self.caret.min(self.text.len().saturating_sub(1));
        let (mut start, mut end) = class_run(&self.text, at, big);
        if start == end {
            return None;
        }
        for _ in 1..count.max(1) {
            let next = word_forward(&self.text, end, big);
            if next >= self.text.len() {
                break;
            }
            let run = class_run(&self.text, next, big);
            end = run.1;
        }
        if around && end < self.text.len() {
            let mut extra = end;
            while extra < self.text.len() {
                let ch = self.text[extra..].chars().next()?;
                if !ch.is_whitespace() {
                    break;
                }
                extra += ch.len_utf8();
            }
            if extra > end {
                end = extra;
            } else {
                let mut extra = start;
                while extra > 0 {
                    let prev = grapheme_before(&self.text, extra)?;
                    let ch = self.text[prev..extra].chars().next()?;
                    if !ch.is_whitespace() {
                        break;
                    }
                    extra = prev;
                }
                start = extra;
            }
        }
        (start < end).then_some(start..end)
    }

    fn quote_object(&self, quote: char, around: bool) -> Option<Range<usize>> {
        let start_line = line_start(&self.text, self.caret);
        let end_line = line_end(&self.text, self.caret);
        let line = &self.text[start_line..end_line];
        let mut positions = Vec::new();
        for (index, ch) in line.char_indices() {
            if ch == quote {
                positions.push(start_line + index);
            }
        }
        if positions.len() < 2 {
            return None;
        }
        let mut pair = None;
        for &[open, close] in positions.as_chunks::<2>().0 {
            if open <= self.caret && self.caret <= close {
                pair = Some((open, close));
                break;
            }
        }
        if pair.is_none() {
            pair = positions
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[open, close]| (open, close))
                .find(|(open, _)| *open >= self.caret);
        }
        let (open, close) = pair?;
        if around {
            Some(open..close + quote.len_utf8())
        } else {
            Some(open + quote.len_utf8()..close)
        }
    }

    fn bracket_object(
        &self,
        open: char,
        close: char,
        around: bool,
        count: u32,
    ) -> Option<Range<usize>> {
        let chars: Vec<(usize, char)> = self.text.char_indices().collect();
        let caret_index = chars
            .iter()
            .position(|(offset, _)| *offset >= self.caret)
            .unwrap_or(chars.len());
        let mut pair = if caret_index < chars.len() && chars[caret_index].1 == close {
            self.match_open(&chars, caret_index, open, close)
                .map(|open_index| (open_index, caret_index))
        } else if caret_index < chars.len() && chars[caret_index].1 == open {
            self.match_close(&chars, caret_index, open, close)
                .map(|close_index| (caret_index, close_index))
        } else {
            self.match_open(&chars, caret_index, open, close)
                .and_then(|open_index| {
                    self.match_close(&chars, open_index, open, close)
                        .map(|close_index| (open_index, close_index))
                })
        };
        for _ in 1..count.max(1) {
            let Some((open_index, _)) = pair else {
                break;
            };
            let outer = self
                .match_open(&chars, open_index, open, close)
                .and_then(|outer_open| {
                    self.match_close(&chars, outer_open, open, close)
                        .map(|outer_close| (outer_open, outer_close))
                });
            if outer.is_none() {
                break;
            }
            pair = outer;
        }
        let (open_index, close_index) = pair?;
        let open_offset = chars[open_index].0;
        let close_offset = chars[close_index].0;
        if around {
            Some(open_offset..close_offset + close.len_utf8())
        } else {
            Some(open_offset + open.len_utf8()..close_offset)
        }
    }

    fn match_open(
        &self,
        chars: &[(usize, char)],
        before: usize,
        open: char,
        close: char,
    ) -> Option<usize> {
        let mut depth = 0usize;
        for index in (0..before.min(chars.len())).rev() {
            let ch = chars[index].1;
            if ch == close {
                depth += 1;
            } else if ch == open {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
        }
        None
    }

    fn match_close(
        &self,
        chars: &[(usize, char)],
        open_index: usize,
        open: char,
        close: char,
    ) -> Option<usize> {
        let mut depth = 0usize;
        for (index, (_, ch)) in chars.iter().enumerate().skip(open_index + 1) {
            if *ch == open {
                depth += 1;
            } else if *ch == close {
                if depth == 0 {
                    return Some(index);
                }
                depth -= 1;
            }
        }
        None
    }
}

fn operator_key(op: Operator) -> char {
    match op {
        Operator::Delete => 'd',
        Operator::Change => 'c',
        Operator::Yank => 'y',
    }
}

fn toggle_case_char(ch: char) -> char {
    if ch.is_uppercase() {
        ch.to_lowercase().next().unwrap_or(ch)
    } else if ch.is_lowercase() {
        ch.to_uppercase().next().unwrap_or(ch)
    } else {
        ch
    }
}

fn line_count(text: &str) -> usize {
    text.matches('\n').count() + 1
}

fn line_index(text: &str, offset: usize) -> usize {
    text[..offset.min(text.len())].matches('\n').count()
}

fn line_start_at(text: &str, index: usize) -> usize {
    if index == 0 {
        return 0;
    }
    let mut seen = 0;
    for (offset, ch) in text.char_indices() {
        if ch == '\n' {
            seen += 1;
            if seen == index {
                return offset + 1;
            }
        }
    }
    text.len()
}

fn line_end_inclusive(text: &str, from: usize) -> usize {
    let end = line_end(text, from);
    if end < text.len() { end + 1 } else { end }
}

fn first_non_blank(text: &str, offset: usize) -> usize {
    let start = line_start(text, offset);
    let end = line_end(text, offset);
    let mut at = start;
    while at < end {
        let ch = text[at..].chars().next().unwrap_or(' ');
        if !ch.is_whitespace() {
            break;
        }
        at += ch.len_utf8();
    }
    if at == end { start } else { at }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

fn class_of(ch: char, big: bool) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Space
    } else if big || ch == '_' || ch.is_alphanumeric() {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

fn class_at(text: &str, offset: usize, big: bool) -> Option<CharClass> {
    text[offset..].chars().next().map(|ch| class_of(ch, big))
}

fn step_grapheme(text: &str, offset: usize) -> usize {
    let ch = text[offset..].chars().next();
    match ch {
        Some(ch) => offset + ch.len_utf8(),
        None => offset,
    }
}

fn step_grapheme_back(text: &str, offset: usize) -> usize {
    grapheme_before(text, offset).unwrap_or(offset)
}

fn word_forward(text: &str, offset: usize, big: bool) -> usize {
    let mut at = offset.min(text.len());
    if at >= text.len() {
        return at;
    }
    let class = class_at(text, at, big);
    if let Some(class) = class
        && class != CharClass::Space
    {
        while at < text.len() && class_at(text, at, big) == Some(class) {
            at = step_grapheme(text, at);
        }
    }
    while at < text.len() && class_at(text, at, big) == Some(CharClass::Space) {
        at = step_grapheme(text, at);
    }
    at
}

fn word_back(text: &str, offset: usize, big: bool) -> usize {
    let mut at = offset.min(text.len());
    while at > 0 {
        let prev = step_grapheme_back(text, at);
        match class_at(text, prev, big) {
            Some(CharClass::Space) => at = prev,
            _ => break,
        }
    }
    if at > 0 {
        let prev = step_grapheme_back(text, at);
        if let Some(class) = class_at(text, prev, big) {
            while at > 0 {
                let prev = step_grapheme_back(text, at);
                if class_at(text, prev, big) != Some(class) {
                    break;
                }
                at = prev;
            }
        }
    }
    at
}

fn word_end_offset(text: &str, offset: usize, big: bool) -> usize {
    let mut at = offset.min(text.len());
    while at < text.len() && class_at(text, at, big) == Some(CharClass::Space) {
        at = step_grapheme(text, at);
    }
    if at >= text.len() {
        return at;
    }
    let class = class_at(text, at, big);
    while at < text.len() && class_at(text, at, big) == class {
        at = step_grapheme(text, at);
    }
    at
}

fn class_run(text: &str, offset: usize, big: bool) -> (usize, usize) {
    let Some(class) = class_at(text, offset, big) else {
        return (offset, offset);
    };
    let mut start = offset;
    while start > 0 {
        let prev = step_grapheme_back(text, start);
        if class_at(text, prev, big) != Some(class) {
            break;
        }
        start = prev;
    }
    let mut end = offset;
    while end < text.len() && class_at(text, end, big) == Some(class) {
        end = step_grapheme(text, end);
    }
    (start, end)
}
