//! 系统文件选择器：各平台调起原生对话框，在 worker 里等用户选完
//!
//! 对话框是模态的，进程可能挂几十秒，不能占 UI 主线程；请求按编号排队，
//! 结果经通道回主循环。Windows 用 PowerShell + WinForms，macOS 用 osascript，
//! Linux 依次尝试 zenity、kdialog；选中返回路径，取消返回 `None`

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tui_work::{Pool, Shutdown};

/// 退出时不等还开着的对话框，放走 worker 即可
const SHUTDOWN_WAIT: Duration = Duration::from_millis(300);
/// 同时挂着的对话框上限：人工点击到不了这个数
const MAX_PENDING: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PickKind {
    Dir,
    File,
}

/// worker 回主循环的结果；`request` 用来对上发起的那一层选择器
pub(crate) struct PickerResult {
    pub request: u64,
    pub result: Result<Option<PathBuf>, String>,
}

struct Job {
    request: u64,
    kind: PickKind,
    start: Option<PathBuf>,
    title: String,
}

pub(crate) struct NativePicker {
    pool: Pool<u64, Job, ()>,
    results: Receiver<PickerResult>,
}

impl NativePicker {
    pub fn new() -> Self {
        let (sender, results) = channel();
        let pool = Pool::new(
            "tui-native-picker",
            1,
            MAX_PENDING,
            Shutdown::Wait(SHUTDOWN_WAIT),
            |job: Job, ()| PickerResult {
                result: pick(job.kind, job.start.as_deref(), &job.title),
                request: job.request,
            },
            sender,
        );
        Self { pool, results }
    }

    /// 排队一次原生对话框；编号由 UI 递增分配，同一编号不会重复提交
    pub fn submit(&self, request: u64, kind: PickKind, start: Option<PathBuf>, title: String) {
        let _ = self.pool.submit(
            request,
            Job {
                request,
                kind,
                start,
                title,
            },
            (),
        );
    }

    pub fn try_result(&self) -> Option<PickerResult> {
        self.results.try_recv().ok()
    }
}

fn pick(kind: PickKind, start: Option<&Path>, title: &str) -> Result<Option<PathBuf>, String> {
    platform::pick(kind, start, title)
}

/// Unix 工具输出的单行路径：只剥换行，不动路径本身的首尾空格
#[cfg(unix)]
fn parse_line(bytes: &[u8]) -> Option<PathBuf> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.trim_end_matches(['\r', '\n']);
    (!line.is_empty()).then(|| PathBuf::from(line))
}

fn describe_failure(output: &Output, tool: &str) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if !detail.is_empty() {
        return detail.to_owned();
    }
    match output.status.code() {
        Some(code) => format!("{tool} exited with code {code}"),
        None => format!("{tool} was terminated by a signal"),
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::OsStr;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{PickKind, describe_failure};

    /// 不弹控制台窗口：TUI 占着终端，对话框是独立的图形窗口
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const DIR_SCRIPT: &str = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$dialog = New-Object System.Windows.Forms.FolderBrowserDialog
$dialog.Description = $env:RIKKA_TUI_PICKER_TITLE
$dialog.ShowNewFolderButton = $true
$start = $env:RIKKA_TUI_PICKER_INIT
if ($start -and (Test-Path -LiteralPath $start -PathType Container)) {
    $dialog.SelectedPath = $start
}
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.ShowInTaskbar = $false
$owner.Opacity = 0
$owner.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
$owner.Location = [System.Drawing.Point]::new(-10000, -10000)
$owner.Size = [System.Drawing.Size]::new(1, 1)
$owner.Show()
$result = $dialog.ShowDialog($owner)
$owner.Close()
if ($result -eq [System.Windows.Forms.DialogResult]::OK) {
    [System.IO.File]::WriteAllText($env:RIKKA_TUI_PICKER_OUT, $dialog.SelectedPath, [System.Text.UTF8Encoding]::new($false))
}
"#;

    const FILE_SCRIPT: &str = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$dialog = New-Object System.Windows.Forms.OpenFileDialog
$dialog.Title = $env:RIKKA_TUI_PICKER_TITLE
$dialog.Multiselect = $false
$dialog.CheckFileExists = $true
$dialog.CheckPathExists = $true
$dialog.Filter = 'All files (*.*)|*.*'
$start = $env:RIKKA_TUI_PICKER_INIT
if ($start -and (Test-Path -LiteralPath $start -PathType Container)) {
    $dialog.InitialDirectory = $start
}
$owner = New-Object System.Windows.Forms.Form
$owner.TopMost = $true
$owner.ShowInTaskbar = $false
$owner.Opacity = 0
$owner.StartPosition = [System.Windows.Forms.FormStartPosition]::Manual
$owner.Location = [System.Drawing.Point]::new(-10000, -10000)
$owner.Size = [System.Drawing.Size]::new(1, 1)
$owner.Show()
$result = $dialog.ShowDialog($owner)
$owner.Close()
if ($result -eq [System.Windows.Forms.DialogResult]::OK) {
    [System.IO.File]::WriteAllText($env:RIKKA_TUI_PICKER_OUT, $dialog.FileName, [System.Text.UTF8Encoding]::new($false))
}
"#;

    pub(super) fn pick(
        kind: PickKind,
        start: Option<&Path>,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        let temp = tempfile::tempdir().map_err(|error| error.to_string())?;
        let out = temp.path().join("picked.txt");
        let script = match kind {
            PickKind::Dir => DIR_SCRIPT,
            PickKind::File => FILE_SCRIPT,
        };
        let mut command = Command::new("powershell.exe");
        command
            .arg("-NoProfile")
            .arg("-STA")
            .arg("-EncodedCommand")
            .arg(encode_command(script))
            .env(
                "RIKKA_TUI_PICKER_INIT",
                start.map(Path::as_os_str).unwrap_or(OsStr::new("")),
            )
            .env("RIKKA_TUI_PICKER_TITLE", title)
            .env("RIKKA_TUI_PICKER_OUT", &out)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        let output = command
            .output()
            .map_err(|error| format!("powershell.exe: {error}"))?;
        if !output.status.success() {
            return Err(describe_failure(&output, "powershell.exe"));
        }
        // 取消时脚本不写文件；路径走 UTF-8 文件而不是 stdout，中文路径不经过代码页
        match std::fs::read_to_string(&out) {
            Ok(text) => {
                let path = text.trim_end_matches(['\r', '\n']);
                Ok((!path.is_empty()).then(|| PathBuf::from(path)))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    /// PowerShell `-EncodedCommand` 要 UTF-16LE 的 base64
    fn encode_command(script: &str) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let first = u32::from(chunk[0]);
            let second = chunk.get(1).copied().map_or(0, u32::from);
            let third = chunk.get(2).copied().map_or(0, u32::from);
            let bits = (first << 16) | (second << 8) | third;
            encoded.push(TABLE[((bits >> 18) & 63) as usize] as char);
            encoded.push(TABLE[((bits >> 12) & 63) as usize] as char);
            encoded.push(if chunk.len() > 1 {
                TABLE[((bits >> 6) & 63) as usize] as char
            } else {
                '='
            });
            encoded.push(if chunk.len() > 2 {
                TABLE[(bits & 63) as usize] as char
            } else {
                '='
            });
        }
        encoded
    }

    #[cfg(test)]
    mod tests {
        use super::encode_command;

        #[test]
        fn commands_encode_as_utf16le_base64() {
            assert_eq!(encode_command("A"), "QQA=");
            assert_eq!(encode_command("中"), "LU4=");
            assert_eq!(encode_command("AB"), "QQBCAA==");
            assert_eq!(encode_command(""), "");
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::OsStr;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{PickKind, describe_failure, parse_line};

    const DIR_SCRIPT: &str = r#"set startDir to system attribute "RIKKA_TUI_PICKER_INIT"
set startTitle to system attribute "RIKKA_TUI_PICKER_TITLE"
if startDir is "" then
    set chosen to choose folder with prompt startTitle
else
    set chosen to choose folder with prompt startTitle default location (POSIX file startDir)
end if
return POSIX path of chosen"#;

    const FILE_SCRIPT: &str = r#"set startDir to system attribute "RIKKA_TUI_PICKER_INIT"
set startTitle to system attribute "RIKKA_TUI_PICKER_TITLE"
if startDir is "" then
    set chosen to choose file with prompt startTitle
else
    set chosen to choose file with prompt startTitle default location (POSIX file startDir)
end if
return POSIX path of chosen"#;

    pub(super) fn pick(
        kind: PickKind,
        start: Option<&Path>,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        let script = match kind {
            PickKind::Dir => DIR_SCRIPT,
            PickKind::File => FILE_SCRIPT,
        };
        let output = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .env(
                "RIKKA_TUI_PICKER_INIT",
                start.map(Path::as_os_str).unwrap_or(OsStr::new("")),
            )
            .env("RIKKA_TUI_PICKER_TITLE", title)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("osascript: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // 用户取消是 AppleScript 的 -128；其余才是真失败
            if stderr.contains("-128")
                || stderr.contains("User canceled")
                || stderr.contains("User cancelled")
            {
                return Ok(None);
            }
            return Err(describe_failure(&output, "osascript"));
        }
        let Some(path) = parse_line(&output.stdout) else {
            return Ok(None);
        };
        // `POSIX path of` 给目录带尾斜杠；去掉后再交给选择器，根目录保留 `/`
        let text = path.to_string_lossy();
        let trimmed = text.trim_end_matches('/');
        Ok(Some(if trimmed.is_empty() {
            PathBuf::from("/")
        } else {
            PathBuf::from(trimmed)
        }))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod platform {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    use super::{PickKind, describe_failure, parse_line};

    pub(super) fn pick(
        kind: PickKind,
        start: Option<&Path>,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        if available("zenity") {
            zenity(kind, start, title)
        } else if available("kdialog") {
            kdialog(kind, start, title)
        } else {
            Err("neither zenity nor kdialog is installed".to_owned())
        }
    }

    fn available(tool: &str) -> bool {
        Command::new(tool)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn zenity(
        kind: PickKind,
        start: Option<&Path>,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        let mut command = Command::new("zenity");
        command.arg("--file-selection");
        if kind == PickKind::Dir {
            command.arg("--directory");
        }
        let mut title_arg = OsString::from("--title=");
        title_arg.push(title);
        command.arg(title_arg);
        if let Some(start) = start {
            // 尾斜杠让 zenity 落在这个目录里，而不是选中它的上一级
            let mut dir = start.as_os_str().to_os_string();
            if !dir.to_string_lossy().ends_with('/') {
                dir.push("/");
            }
            let mut filename = OsString::from("--filename=");
            filename.push(dir);
            command.arg(filename);
        }
        run(command, "zenity")
    }

    fn kdialog(
        kind: PickKind,
        start: Option<&Path>,
        title: &str,
    ) -> Result<Option<PathBuf>, String> {
        let mut command = Command::new("kdialog");
        command.arg("--title").arg(title);
        match kind {
            PickKind::Dir => command.arg("--getexistingdirectory"),
            PickKind::File => command.arg("--getopenfilename"),
        };
        command.arg(start.unwrap_or_else(|| Path::new(".")));
        run(command, "kdialog")
    }

    fn run(mut command: Command, tool: &str) -> Result<Option<PathBuf>, String> {
        let output = command
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{tool}: {error}"))?;
        match output.status.code() {
            Some(0) => Ok(parse_line(&output.stdout)),
            Some(1) => Ok(None),
            _ => Err(describe_failure(&output, tool)),
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use std::path::{Path, PathBuf};

    use super::PickKind;

    pub(super) fn pick(
        _kind: PickKind,
        _start: Option<&Path>,
        _title: &str,
    ) -> Result<Option<PathBuf>, String> {
        Err("system file picker is unsupported on this platform".to_owned())
    }
}
