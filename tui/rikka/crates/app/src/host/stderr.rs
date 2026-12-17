//! TUI 期间的 stderr 兜底
//!
//! 三方库会直接 `eprintln!`（ratex-unicode-font 的字体发现就是一例），备用屏
//! 里这些字节不经过帧缓冲，会糊到界面上。进屏前把进程 stderr 指到临时日志，
//! 终端会话结束（守卫 Drop）或 panic 时还原；panic 先还原再交给既有 hook，
//! 消息仍能上屏

use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

/// 安装前的 stderr；守卫与 panic hook 共用，`restore` 幂等
static SAVED: Mutex<Option<platform::Saved>> = Mutex::new(None);

/// 日志文件：系统临时目录下固定名字，每次启动截断
pub(crate) fn log_path() -> PathBuf {
    std::env::temp_dir().join("agent-tui.stderr.log")
}

/// 安装重定向；失败时调用方继续跑，只是日志不收口
pub(crate) fn redirect() -> io::Result<Guard> {
    let (redirect, saved) = platform::Redirect::install(&log_path())?;
    *SAVED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(saved);
    install_panic_restore();
    Ok(Guard {
        _redirect: redirect,
    })
}

/// 把 stderr 还原到安装前；重复调用无副作用
pub(crate) fn restore() {
    let saved = SAVED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(saved) = saved {
        platform::apply(saved);
    }
}

/// 在既有 hook 前插一层：先把 stderr 还原，再让终端恢复与消息打印照旧
fn install_panic_restore() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        previous(info);
    }));
}

/// 持有日志句柄；Drop 时还原 stderr
pub(crate) struct Guard {
    _redirect: platform::Redirect,
}

impl Drop for Guard {
    fn drop(&mut self) {
        restore();
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    /// `(DWORD)-12`，kernel32 的 STD_ERROR_HANDLE
    const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
        fn SetStdHandle(which: u32, handle: *mut core::ffi::c_void) -> i32;
    }

    pub(crate) type Saved = usize;

    pub(crate) struct Redirect {
        _file: File,
    }

    impl Redirect {
        pub(crate) fn install(path: &Path) -> io::Result<(Self, Saved)> {
            let file = File::create(path)?;
            let saved = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
            // 没有可还原的 stderr（无控制台）就不接管：接管了也退不回去
            if saved.is_null() || saved as usize == usize::MAX {
                return Err(io::Error::other("stderr is unavailable"));
            }
            let handle = file.as_raw_handle();
            if unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok((Self { _file: file }, saved as usize))
        }
    }

    pub(crate) fn apply(saved: Saved) {
        let handle = saved as *mut core::ffi::c_void;
        unsafe {
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
mod platform {
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    pub(crate) type Saved = i32;

    pub(crate) struct Redirect {
        _file: File,
    }

    impl Redirect {
        pub(crate) fn install(path: &Path) -> io::Result<(Self, Saved)> {
            let file = File::create(path)?;
            let saved = unsafe { libc::dup(2) };
            if saved == -1 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { libc::dup2(file.as_raw_fd(), 2) } == -1 {
                let error = io::Error::last_os_error();
                unsafe {
                    libc::close(saved);
                }
                return Err(error);
            }
            Ok((Self { _file: file }, saved))
        }
    }

    pub(crate) fn apply(saved: Saved) {
        unsafe {
            libc::dup2(saved, 2);
            libc::close(saved);
        }
    }
}
