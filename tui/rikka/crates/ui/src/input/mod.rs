//! 通用编辑入口：`Action::Edit`、裸按键与粘贴落到 `Editor`
//!
//! 消息怎么走由 `dispatch` 定；各屏自己的键位、命中与滚动在屏目录里

mod edit;
mod host;

pub(crate) use edit::{CaretTarget, apply_edit, cut_text};
pub(crate) use host::{DRAG_TICK_MS, FieldHost};
