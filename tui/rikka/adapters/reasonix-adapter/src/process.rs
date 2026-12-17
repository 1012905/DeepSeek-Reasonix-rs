//! 退出旧 Studio host：先等它自己收尾，超过窗口再强制结束。
//!
//! GUI 退出时 host 的 HTTP listener 先关，但 `http.Server.Shutdown` 会等
//! 还挂着的 SSE。适配器停掉自己的订阅后，剩下的只有 GUI renderer 的连接；
//! 它们在窗口关闭时应该很快断开。等一小段时间还没退，就结束进程，避免
//! 新 host 打开会话时只拿到 read-only lease。

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };

    /// 结束后再等一小会儿，让文件句柄和 lease 落盘。
    const AFTER_TERMINATE: Duration = Duration::from_secs(1);

    /// 等进程退出；超时就 `TerminateProcess`。返回结束时进程是否已退出。
    pub fn wait_or_terminate(pid: u32, wait: Duration) -> bool {
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid);
            if handle.is_null() {
                // 进程已经不在了就是成功；拒绝访问则无法保证
                return GetLastError() == ERROR_INVALID_PARAMETER;
            }
            let millis = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
            if WaitForSingleObject(handle, millis) == WAIT_OBJECT_0 {
                CloseHandle(handle);
                return true;
            }
            let _ = TerminateProcess(handle, 1);
            let exited =
                WaitForSingleObject(handle, AFTER_TERMINATE.as_millis() as u32) == WAIT_OBJECT_0;
            CloseHandle(handle);
            exited
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::time::Duration;

    /// 非 Windows 没有进程 hook，不会走到这里。
    pub fn wait_or_terminate(_pid: u32, _wait: Duration) -> bool {
        true
    }
}

pub use imp::wait_or_terminate;

#[cfg(all(test, windows))]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    use super::wait_or_terminate;

    #[test]
    fn terminates_a_process_that_does_not_exit_in_time() {
        let mut child = Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .expect("spawn a sleeper");
        let pid = child.id();
        assert!(wait_or_terminate(pid, Duration::from_millis(20)));
        let _ = child.wait();
    }
}
