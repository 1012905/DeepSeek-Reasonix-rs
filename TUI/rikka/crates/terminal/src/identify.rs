//! 终端身份：which-terminal 探测当前终端与版本
//!
//! 探测不到就是空串，名片整行不出现

/// 终端名与版本，形如 `Windows Terminal (1.22.10731.0)`
pub fn identify() -> String {
    which_terminal::which_terminal()
        .map(|info| info.to_string())
        .unwrap_or_default()
}
