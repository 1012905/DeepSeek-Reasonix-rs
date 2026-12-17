//! 从系统剪贴板取一张图，出口统一成 PNG。
//!
//! 平台路径：Windows 先认注册的 `PNG` 格式（截图工具直接给的现成字节），再退到
//! `CF_DIBV5` / `CF_DIB` 自己编码；macOS 用 osascript 把 `«class PNGf»` 落成临时
//! 文件；Linux 用 `wl-paste` 回退 `xclip`。命令一律带超时与输出上限，子进程结束
//! 必须 `wait`。
//!
//! 所有路径都要过同一道闸门：编码后 8 MiB、边长 16384、像素 16M。远端会话、超限与
//! 「没有图」分开报，前两者值得告诉用户原因

#[cfg(unix)]
use std::io::Read as _;
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(all(unix, not(target_os = "macos")))]
use std::sync::Arc;
#[cfg(all(unix, not(target_os = "macos")))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::thread;
#[cfg(unix)]
use std::time::{Duration, Instant};

/// 单张编码后的上限。前端不做质量降采样，超了就是超了
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// 边长上限，与像素上限一起当解压炸弹闸门
#[cfg(any(windows, test))]
const MAX_DIMENSION: u32 = 16_384;
/// 像素上限：16M 像素按 32 位算正好 64 MiB，是内存峰值的天花板
#[cfg(any(windows, test))]
const MAX_PIXELS: usize = 16 * 1024 * 1024;
/// 读原始位图的上限：16M 像素 × 4 字节再留余量
#[cfg(windows)]
const MAX_RAW_BYTES: usize = 64 * 1024 * 1024;
/// 平台命令的整体超时
#[cfg(unix)]
const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);
/// 剪贴板被别的进程占着时的重试次数与间隔
#[cfg(windows)]
const OPEN_ATTEMPTS: usize = 10;
#[cfg(windows)]
const OPEN_RETRY: std::time::Duration = std::time::Duration::from_millis(5);

/// 剪贴板里取到的一张图，字节已经是 PNG（Linux 上可能是原样透传的 JPEG）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardImageError {
    /// 剪贴板里没有图，或者拿到的字节解不开
    Unavailable,
    /// 进程跑在远端会话里，读到的不是用户眼前的剪贴板
    Remote,
    /// 有图，但超出体积、边长或像素上限
    TooLarge,
}

/// 模块内部的拒收原因，出口再折叠成 [`ClipboardImageError`]。排序按严重程度：
/// 同一份数据试过几条路都失败时，报最靠后的那个原因
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Reject {
    Malformed,
    Oversized,
}

impl From<Reject> for ClipboardImageError {
    fn from(reject: Reject) -> Self {
        match reject {
            Reject::Malformed => Self::Unavailable,
            Reject::Oversized => Self::TooLarge,
        }
    }
}

/// 读一次系统剪贴板。远端会话、没有图与超限都算失败，调用方据此决定要不要提示
pub fn read_image() -> Result<ClipboardImage, ClipboardImageError> {
    // 远端会话读到的是那台机器的剪贴板，不是用户眼前的这台
    if super::is_remote_session() {
        return Err(ClipboardImageError::Remote);
    }
    platform::read_image()
}

/// 尺寸闸门：先卡边长再卡像素，避免先乘出大数
#[cfg(any(windows, test))]
pub(super) fn check_dimensions(width: u32, height: u32) -> Result<(), Reject> {
    if width == 0 || height == 0 {
        return Err(Reject::Malformed);
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(Reject::Oversized);
    }
    if width as usize * height as usize > MAX_PIXELS {
        return Err(Reject::Oversized);
    }
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn png_image(bytes: Vec<u8>) -> ClipboardImage {
    ClipboardImage {
        bytes,
        mime: "image/png",
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::OnceLock;
    use std::thread;

    use super::{
        ClipboardImage, ClipboardImageError, MAX_IMAGE_BYTES, MAX_RAW_BYTES, OPEN_ATTEMPTS,
        OPEN_RETRY, Reject, png_image,
    };
    use crate::clipboard::{dib, png};

    const CF_DIB: u32 = 8;
    const CF_DIBV5: u32 = 17;
    /// 注册的 PNG 格式由截图工具直接写入，GlobalSize 会带分配器尾巴，多留一截
    const PNG_SLACK: usize = 64 * 1024;

    static PNG_FORMAT: OnceLock<Option<u32>> = OnceLock::new();

    pub(super) fn read_image() -> Result<ClipboardImage, ClipboardImageError> {
        let _open = Open::acquire().ok_or(ClipboardImageError::Unavailable)?;

        let mut worst = Reject::Malformed;
        match read_registered_png() {
            Ok(Some(bytes)) => return Ok(png_image(bytes)),
            Ok(None) => {}
            Err(reject) => worst = worst.max(reject),
        }

        for format in [CF_DIBV5, CF_DIB] {
            let bytes = match read_format(format, MAX_RAW_BYTES) {
                Ok(bytes) => bytes,
                Err(reject) => {
                    worst = worst.max(reject);
                    continue;
                }
            };
            match dib::to_png(&bytes) {
                Ok(bytes) => return Ok(png_image(bytes)),
                Err(reject) => worst = worst.max(reject),
            }
        }

        Err(worst.into())
    }

    /// 截图工具与浏览器都会写注册格式 `PNG`：字节已经是成品，省掉一次编码
    fn read_registered_png() -> Result<Option<Vec<u8>>, Reject> {
        let Some(format) = *PNG_FORMAT
            .get_or_init(|| clipboard_win::raw::register_format("PNG").map(|format| format.get()))
        else {
            return Ok(None);
        };
        match read_format(format, MAX_IMAGE_BYTES + PNG_SLACK) {
            Ok(bytes) => png::validate(&bytes).map(Some),
            // 格式在但读不出来，交给 DIB 兜底
            Err(Reject::Malformed) => Ok(None),
            Err(reject) => Err(reject),
        }
    }

    fn read_format(format: u32, limit: usize) -> Result<Vec<u8>, Reject> {
        let size = clipboard_win::raw::size(format)
            .ok_or(Reject::Malformed)?
            .get();
        if size > limit {
            return Err(Reject::Oversized);
        }
        let mut bytes = Vec::new();
        clipboard_win::raw::get_vec(format, &mut bytes).map_err(|_| Reject::Malformed)?;
        if bytes.is_empty() {
            return Err(Reject::Malformed);
        }
        Ok(bytes)
    }

    /// 打开剪贴板并保证关闭。别的进程占着时短暂重试，和系统对话框抢半毫秒不值得
    struct Open;

    impl Open {
        fn acquire() -> Option<Self> {
            for attempt in 0..OPEN_ATTEMPTS {
                if clipboard_win::raw::open().is_ok() {
                    return Some(Self);
                }
                if attempt + 1 < OPEN_ATTEMPTS {
                    thread::sleep(OPEN_RETRY);
                }
            }
            None
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            let _ = clipboard_win::raw::close();
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::env;

    use super::{ClipboardImage, ClipboardImageError, Reject, capture, matches_signature};

    pub(super) fn read_image() -> Result<ClipboardImage, ClipboardImageError> {
        let wayland = env::var_os("WAYLAND_DISPLAY").is_some();
        let x11 = env::var_os("DISPLAY").is_some();
        let mut too_large = false;

        for (mime, signature) in [("image/png", "png"), ("image/jpeg", "jpg")] {
            if wayland {
                match capture("wl-paste", &["--type", mime]) {
                    Ok(bytes) if matches_signature(signature, &bytes) => {
                        return Ok(ClipboardImage { bytes, mime });
                    }
                    Ok(_) => {}
                    Err(Reject::Oversized) => too_large = true,
                    Err(Reject::Malformed) => {}
                }
            }
            if x11 {
                match capture("xclip", &["-selection", "clipboard", "-t", mime, "-o"]) {
                    Ok(bytes) if matches_signature(signature, &bytes) => {
                        return Ok(ClipboardImage { bytes, mime });
                    }
                    Ok(_) => {}
                    Err(Reject::Oversized) => too_large = true,
                    Err(Reject::Malformed) => {}
                }
            }
        }

        Err(if too_large {
            ClipboardImageError::TooLarge
        } else {
            ClipboardImageError::Unavailable
        })
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::io::Read as _;
    use std::path::Path;

    use super::{
        ClipboardImage, ClipboardImageError, MAX_IMAGE_BYTES, matches_signature, png_image,
        run_status,
    };

    pub(super) fn read_image() -> Result<ClipboardImage, ClipboardImageError> {
        // AppleScript 写不了二进制到 stdout，落到临时文件再读回；文件随 TempFile 一起删
        let file = tempfile::Builder::new()
            .prefix("rikka-tui-clipboard-")
            .suffix(".png")
            .tempfile()
            .map_err(|_| ClipboardImageError::Unavailable)?;
        let path = file.path().to_path_buf();
        let script = format!(
            "set png_data to (the clipboard as «class PNGf»)\n\
             set fp to open for access POSIX file \"{}\" with write permission\n\
             write png_data to fp\n\
             close access fp",
            path.display()
        );
        if !run_status("osascript", &["-e", &script]) {
            return Err(ClipboardImageError::Unavailable);
        }

        let bytes = read_limited(&path)?;
        if !matches_signature("png", &bytes) {
            return Err(ClipboardImageError::Unavailable);
        }
        Ok(png_image(bytes))
    }

    fn read_limited(path: &Path) -> Result<Vec<u8>, ClipboardImageError> {
        let file = std::fs::File::open(path).map_err(|_| ClipboardImageError::Unavailable)?;
        let mut bytes = Vec::new();
        file.take(MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ClipboardImageError::Unavailable)?;
        if bytes.is_empty() {
            return Err(ClipboardImageError::Unavailable);
        }
        if bytes.len() > MAX_IMAGE_BYTES {
            return Err(ClipboardImageError::TooLarge);
        }
        Ok(bytes)
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use super::{ClipboardImage, ClipboardImageError};

    pub(super) fn read_image() -> Result<ClipboardImage, ClipboardImageError> {
        Err(ClipboardImageError::Unavailable)
    }
}

#[cfg(unix)]
fn matches_signature(signature: &str, bytes: &[u8]) -> bool {
    match signature {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        _ => false,
    }
}

/// 跑一条命令并把 stdout 读回，超时与超量都杀掉
#[cfg(unix)]
fn capture(program: &str, args: &[&str]) -> Result<Vec<u8>, Reject> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Reject::Malformed)?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Reject::Malformed);
    };

    // 读线程只读上限 +1 字节；超了就置标志让主循环立刻杀进程，不用等满超时
    let overflow = Arc::new(AtomicBool::new(false));
    let flagged = Arc::clone(&overflow);
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout
            .take(MAX_IMAGE_BYTES as u64 + 1)
            .read_to_end(&mut bytes);
        if bytes.len() > MAX_IMAGE_BYTES {
            flagged.store(true, Ordering::Relaxed);
        }
        bytes
    });

    let deadline = Instant::now() + COMMAND_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if overflow.load(Ordering::Relaxed) || Instant::now() >= deadline => {
                break None;
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => break None,
        }
    };

    let Some(status) = status else {
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        return Err(if overflow.load(Ordering::Relaxed) {
            Reject::Oversized
        } else {
            Reject::Malformed
        });
    };

    let bytes = reader.join().map_err(|_| Reject::Malformed)?;
    if !status.success() || bytes.is_empty() {
        return Err(Reject::Malformed);
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(Reject::Oversized);
    }
    Ok(bytes)
}

/// 跑一条只关心成功与否的命令，结束时一定 wait
#[cfg(target_os = "macos")]
fn run_status(program: &str, args: &[&str]) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    let deadline = Instant::now() + COMMAND_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_allow_the_common_screenshot() {
        assert!(check_dimensions(3840, 2160).is_ok());
        assert!(check_dimensions(16384, 1024).is_ok());
    }

    #[test]
    fn dimensions_reject_the_edge_and_the_bomb() {
        assert_eq!(check_dimensions(0, 10), Err(Reject::Malformed));
        assert_eq!(check_dimensions(10, 0), Err(Reject::Malformed));
        assert_eq!(check_dimensions(16_385, 10), Err(Reject::Oversized));
        // 4096 × 4096 = 16M 正好踩线，多一行就超
        assert!(check_dimensions(4096, 4096).is_ok());
        assert_eq!(check_dimensions(4096, 4097), Err(Reject::Oversized));
    }

    #[test]
    fn rejects_collapse_into_the_two_reasons() {
        assert_eq!(
            ClipboardImageError::from(Reject::Malformed),
            ClipboardImageError::Unavailable
        );
        assert_eq!(
            ClipboardImageError::from(Reject::Oversized),
            ClipboardImageError::TooLarge
        );
    }
}
