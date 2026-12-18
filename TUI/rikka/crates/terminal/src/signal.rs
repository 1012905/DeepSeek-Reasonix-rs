//! 操作系统终止信号：与控制台按键分开，走独立路径。
//!
//! raw 模式下 Ctrl+C 通常是输入字节，不会到驱动；只有终端恢复 cooked、
//! 外部进程发信号或控制台关闭时才走这里。信号线程只投递一个
//! `InputEvent::Signal`，真正的终端恢复由 `TerminalSession` 的 Drop 完成。

use std::sync::atomic::{AtomicBool, Ordering};

use tui_input::Signal;

/// raw 模式是否正在接管终端；外部编辑器占用终端时停止抢 SIGINT
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// 信号已到达：输入泵队列可能丢事件，宿主每轮补查这个标志
static TERMINATE: AtomicBool = AtomicBool::new(false);
/// `ctrlc` 只能安装一个处理器；重复进入会话时不再安装
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// 安装 Ctrl+C / SIGINT 处理器；只能在进程内装一次
pub fn install() -> Result<(), ctrlc::Error> {
    if INSTALLED.load(Ordering::Acquire) {
        return Ok(());
    }
    ctrlc::set_handler(|| {
        if ACTIVE.load(Ordering::Acquire) {
            TERMINATE.store(true, Ordering::Release);
            crate::input::signal(Signal::Terminate);
        }
    })?;
    INSTALLED.store(true, Ordering::Release);
    Ok(())
}

/// raw 模式接管/交还终端时同步；外部编辑器期间不抢信号
pub(crate) fn set_active(active: bool) {
    ACTIVE.store(active, Ordering::Release);
    if !active {
        TERMINATE.store(false, Ordering::Release);
    }
}

/// 宿主每轮检查：即使输入泵队列没送到，也能看到终止请求
pub fn terminate_requested() -> bool {
    TERMINATE.load(Ordering::Acquire)
}
