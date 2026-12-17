//! 光标移动与选区
//!
//! 原子按整枚对待：字形移动整跳，词移动吸附到边界，点击与上下移动落到
//! 最近边界；任何落点都不会停在原子内部

use tui_input::Motion;

use super::Editor;
use super::atom::Bias;
use super::text::{line_end, line_start, offset_at_column, snap, word_end, word_start};

impl Editor {
    /// 移动语义的唯一实现：`extend` 为真时保留 anchor，形成或延长选区
    pub fn move_motion(&mut self, motion: Motion, extend: bool) {
        let target = match motion {
            Motion::GraphemeBack => self.step_back(self.caret),
            Motion::GraphemeForward => self.step_forward(self.caret),
            Motion::WordBack => self.clamp_atom(word_start(&self.text, self.caret), Bias::Backward),
            Motion::WordForward => self.clamp_atom(word_end(&self.text, self.caret), Bias::Forward),
            Motion::LineStart => line_start(&self.text, self.caret),
            Motion::LineEnd => line_end(&self.text, self.caret),
            Motion::DocStart => 0,
            Motion::DocEnd => self.text.len(),
            // 纵向移动要软换行宽度，宿主解析成偏移后走 `move_to`
            Motion::VisualUp | Motion::VisualDown => return,
        };
        self.move_to(target, extend);
    }

    /// 把光标放到字节偏移；`extend` 决定是否留下 anchor。
    /// 落在原子内部时归到较近边界
    pub fn move_to(&mut self, offset: usize, extend: bool) {
        self.last_edit = None;
        if extend {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = self.clamp_atom(snap(&self.text, offset), Bias::Nearest);
    }

    /// 指针下的整词；落在空白上时选中前一个词。词范围与原子相交时扩到整枚
    pub fn select_word_at(&mut self, offset: usize) {
        self.last_edit = None;
        let offset = self.clamp_atom(snap(&self.text, offset), Bias::Nearest);
        let start = word_start(&self.text, offset);
        let end = word_end(&self.text, offset);
        let (start, end) = self.expand_over_atoms(start, end);
        if start == end {
            self.move_to(offset, false);
            return;
        }
        self.anchor = Some(start);
        self.caret = end;
    }

    /// 按硬换行上下移动一行，返回落点；首末行原地不动
    ///
    /// 软换行的视觉行要渲染宽度，由宿主用 `chat::visual_target` 解析后再 `move_to`
    pub fn move_line(&self, delta: i32) -> usize {
        let start = line_start(&self.text, self.caret);
        let column = crate::text::width(&self.text[start..self.caret]);
        let target = if delta > 0 {
            let end = line_end(&self.text, self.caret);
            if end == self.text.len() {
                return self.caret;
            }
            end + 1
        } else {
            if start == 0 {
                return self.caret;
            }
            line_start(&self.text, start - 1)
        };
        self.clamp_atom(offset_at_column(&self.text, target, column), Bias::Nearest)
    }

    pub fn set_caret(&mut self, offset: usize) {
        self.move_to(offset, false);
    }

    pub fn select_all(&mut self) {
        self.last_edit = None;
        self.anchor = Some(0);
        self.caret = self.text.len();
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }
}
