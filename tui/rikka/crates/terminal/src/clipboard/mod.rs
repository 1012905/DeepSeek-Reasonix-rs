//! Clipboard：写走 OSC 52 + 本机异步线程，读只在需要时取一次位图。
//!
//! 两侧不对称：写入必须立即让终端与外部的剪贴板都拿到文本，所以序列先写出去，
//! 再由后台线程补 arboard / tmux；读取要有结果才能继续，调用方在自己的 worker
//! 线程里同步等 [`read_image`]，不要在 UI 线程上调用

mod text;

#[cfg(any(windows, test))]
mod dib;
mod image;
#[cfg(any(windows, test))]
mod png;

pub use image::{ClipboardImage, ClipboardImageError, MAX_IMAGE_BYTES, read_image};
pub use text::{ClipboardPath, copy};

/// 远端会话：进程跑在别的机器上，剪贴板属于那台机器，不是用户眼前这台
fn is_remote_session() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
}
