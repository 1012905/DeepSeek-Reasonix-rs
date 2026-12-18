//! 对话屏的输入：键位、命中、滚轮与编辑落点
//!
//! 通用的编辑效果仍在 `crate::input`；这里只放对话视图自己的语义

use tui_model::SessionStatus;
use tui_shell::SessionEntry;

mod attach;
mod chat;
mod hit;
mod keys;
mod scroll;

/// 有正在执行或等待用户应答的回合：排队与打断都按这一条判
pub(crate) fn running(entry: &SessionEntry) -> bool {
    matches!(
        entry.meta.status,
        SessionStatus::Working | SessionStatus::Waiting
    )
}
