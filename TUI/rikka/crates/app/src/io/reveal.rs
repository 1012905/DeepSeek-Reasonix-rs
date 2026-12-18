//! 文件树的「在资源管理器打开」：只有 Windows 有落点
//!
//! UI 只把路径交到 outbox，真正的进程起在这里；explorer 会对文件要求
//! `/select,` 才定位到那一项，目录直接打开自身

#[cfg(windows)]
pub(crate) fn open(path: &std::path::Path) {
    use std::os::windows::process::CommandExt;

    // 不弹控制台窗口。explorer 自己解析命令行，带空格的路径要自己补引号；
    // 但 std 的 `arg` 会给已带引号的参数再转义一层，引号会进到路径里，这里
    // 用 `raw_arg` 原样送达，等价于在 cmd 里敲 `/select,"<path>"`
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = std::process::Command::new("explorer");
    if path.is_dir() {
        command.arg(path);
    } else {
        command.raw_arg(format!("/select,\"{}\"", path.display()));
    }
    let _ = command.creation_flags(CREATE_NO_WINDOW).spawn();
}

#[cfg(not(windows))]
pub(crate) fn open(_path: &std::path::Path) {}
