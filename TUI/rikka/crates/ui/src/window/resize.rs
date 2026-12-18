//! 分隔线拖拽与键盘调宽：只改相邻两列的宽度，其余列保持按下时的实际宽

use super::layout::{drag_floor, min_width};
use super::{MIN_WEIGHT, WindowId, WindowManager};

/// 一次 `Alt+,` / `Alt+.` 改多少权重：120 列两列时约 6 列
const RESIZE_STEP: u16 = 20;

/// 分隔线拖动：记下这一对列、按下点与起始宽；每次指针位置都从起始点绝对换算，
/// 不能把上次结果当基准，否则连续 `DragOver` 会把位移叠加两次
#[derive(Debug, Clone, Copy)]
pub(super) struct ResizeDrag {
    left: WindowId,
    right: WindowId,
    start_x: u16,
    start_left: u16,
    start_right: u16,
    last_left: u16,
    last_right: u16,
    min_left: u16,
    min_right: u16,
}

impl WindowManager {
    /// 按住分隔线开始调宽：`at` 是按下时的 x，左右必须是相邻的可见列
    ///
    /// 下限取当前档位：普通宽度用最小宽，已经在压缩档用硬下限，否则拖不动
    pub fn begin_resize(&mut self, left: WindowId, right: WindowId, at: u16) -> bool {
        let Some(li) = self.index_of(left) else {
            return false;
        };
        let Some(ri) = self.index_of(right) else {
            return false;
        };
        if li >= ri {
            return false;
        }
        let left_width = self.items[li].width;
        let right_width = self.items[ri].width;
        if left_width == 0 || right_width == 0 {
            return false;
        }
        let min_left = drag_floor(&self.items[li].screen, left_width);
        let min_right = drag_floor(&self.items[ri].screen, right_width);
        let pair = left_width.saturating_add(right_width);
        if pair < min_left.saturating_add(min_right) {
            return false;
        }
        self.drag = Some(ResizeDrag {
            left,
            right,
            start_x: at,
            start_left: left_width,
            start_right: right_width,
            last_left: left_width,
            last_right: right_width,
            min_left,
            min_right,
        });
        true
    }

    /// 指针移到 `x`：只在这对列之间挪宽度，其余列按末次实际宽保留
    pub fn drag_to(&mut self, x: u16) -> bool {
        let Some(drag) = self.drag else {
            return false;
        };
        if self.index_of(drag.left).is_none() || self.index_of(drag.right).is_none() {
            self.drag = None;
            return false;
        }
        let pair = drag.start_left.saturating_add(drag.start_right);
        let max_left = pair.saturating_sub(drag.min_right);
        if max_left < drag.min_left {
            return false;
        }
        let delta = i32::from(x) - i32::from(drag.start_x);
        let left = i32::from(drag.start_left)
            .saturating_add(delta)
            .clamp(i32::from(drag.min_left), i32::from(max_left));
        let left = u16::try_from(left).unwrap_or(drag.min_left);
        let right = pair.saturating_sub(left);
        if left == drag.last_left && right == drag.last_right {
            return false;
        }
        // 权重改写成本次实际宽：可见列精确落位，折叠列宽回来也按末次宽排
        for column in &mut self.items {
            let width = if column.id == drag.left {
                left
            } else if column.id == drag.right {
                right
            } else if column.width == 0 {
                // 还没排过版的新列：保留它原来的权重，别压成 1
                column.weight
            } else {
                column.width
            };
            column.weight = width.max(MIN_WEIGHT);
        }
        self.drag = Some(ResizeDrag {
            last_left: left,
            last_right: right,
            ..drag
        });
        true
    }

    /// 松手、取消或终端改尺寸：结束这次拖动
    pub fn end_resize(&mut self) -> bool {
        self.drag.take().is_some()
    }

    /// 正在拖的分隔线是哪两列：渲染按它换高亮字形
    pub(crate) fn dragging(&self) -> Option<(WindowId, WindowId)> {
        self.drag.map(|drag| (drag.left, drag.right))
    }

    /// 调焦点列宽；已经贴到最小宽就不再缩
    pub fn resize(&mut self, wider: bool, total: u16) -> bool {
        if self.items.len() < 2 {
            return false;
        }
        let Some(widths) = self.widths(total) else {
            return false;
        };
        if !wider && widths[self.focused] <= min_width(&self.items[self.focused].screen) {
            return false;
        }
        let weight = if wider {
            self.items[self.focused].weight.saturating_add(RESIZE_STEP)
        } else {
            self.items[self.focused]
                .weight
                .saturating_sub(RESIZE_STEP)
                .max(MIN_WEIGHT)
        };
        if weight == self.items[self.focused].weight {
            return false;
        }
        self.drag = None;
        self.items[self.focused].weight = weight;
        true
    }
}
