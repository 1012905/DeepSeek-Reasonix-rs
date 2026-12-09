// The marker that tells the next launch the kernel died on its own.
//
// A kernel that dies after its handshake without the shell asking it to leaves
// a marker behind: the cause goes to the shell log now, and the next launch
// says so once, because a person who was not there cannot see the death.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MARKER: &str = "unexpected-host-exit.json";
pub const CRASH_DIR: &str = "crash";
const TAIL_BYTES: u64 = 8192;
const TAIL_LINES: usize = 30;

/// What the shell knows about a kernel that died on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub at: String,
    pub code: Option<i32>,
    pub signal: Option<String>,
    #[serde(rename = "crashFile")]
    pub crash_file: String,
}

/// What the next launch says about it.
pub struct Notice {
    pub message: String,
    pub ok: String,
    pub detail: String,
}

pub fn crash_dir(logs: &Path) -> PathBuf {
    logs.join(CRASH_DIR)
}

pub fn marker_file(config: &Path) -> PathBuf {
    config.join(MARKER)
}

/// The crash file this launch may own: the newest one written while the
/// kernel was running. A file from an earlier launch is not this death.
pub fn newest_crash_file(dir: &Path, started_at: SystemTime) -> String {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return String::new();
    };
    let mut best: Option<(SystemTime, String)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_crash_file(&name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if modified < started_at {
            continue;
        }
        if best.as_ref().is_none_or(|(at, _)| modified > *at) {
            best = Some((modified, name));
        }
    }
    best.map(|(_, name)| name).unwrap_or_default()
}

fn is_crash_file(name: &str) -> bool {
    name.starts_with("host-") && name.ends_with(".log")
}

/// The last words of a crash file: the tail of it, and the last lines of that.
pub fn tail_of(file: &Path) -> String {
    let Ok(meta) = std::fs::metadata(file) else {
        return String::new();
    };
    let len = meta.len().min(TAIL_BYTES);
    let Ok(mut file) = std::fs::File::open(file) else {
        return String::new();
    };
    use std::io::{Read, Seek, SeekFrom};
    if file.seek(SeekFrom::Start(meta.len() - len)).is_err() {
        return String::new();
    }
    let mut buf = vec![0u8; len as usize];
    if file.read_exact(&mut buf).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text
        .split(['\r', '\n'])
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines
        .iter()
        .skip(lines.len().saturating_sub(TAIL_LINES))
        .copied()
        .collect::<Vec<&str>>()
        .join("\n")
}

/// Records a kernel that died without being asked to, and returns what the
/// next launch will say about it.
pub fn record(
    config: &Path,
    logs: &Path,
    code: Option<i32>,
    signal: Option<&str>,
    started_at: SystemTime,
) -> Marker {
    let crash = newest_crash_file(&crash_dir(logs), started_at);
    let marker = Marker {
        at: iso8601(SystemTime::now()),
        code,
        signal: signal.map(str::to_string),
        crash_file: crash.clone(),
    };
    write_marker(config, &marker);
    marker
}

fn write_marker(config: &Path, marker: &Marker) {
    let _ = std::fs::create_dir_all(config);
    let path = marker_file(config);
    let Ok(body) = serde_json::to_string(marker) else {
        return;
    };
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let Ok(mut file) = options.open(path) else {
        return;
    };
    use std::io::Write;
    let _ = file.write_all(body.as_bytes());
}

/// The death the next launch has not been told about yet.
pub fn pending(config: &Path) -> Option<Marker> {
    let text = std::fs::read_to_string(marker_file(config)).ok()?;
    serde_json::from_str::<Marker>(&text).ok()
}

/// The marker stays until the person has seen the notice.
pub fn clear(config: &Path) {
    let _ = std::fs::remove_file(marker_file(config));
}

/// What the next launch says about a kernel that died on its own.
pub fn notice(chinese: bool, marker: &Marker, logs: &Path) -> Notice {
    let how = match (&marker.signal, marker.code) {
        (Some(signal), _) => format!("signal {signal}"),
        (None, Some(code)) => format!("code {code}"),
        (None, None) => "an unknown code".to_string(),
    };
    if chinese {
        return Notice {
            message: "上次运行时内核异常退出了".into(),
            ok: "知道了".into(),
            detail: format!(
                "内核进程在上次使用中途停止（{how}）。会话记录不受影响。反馈问题时请附上这个目录里的 shell.log、host.log 和 crash 文件夹：\n\n{}",
                logs.display()
            ),
        };
    }
    Notice {
        message: "The kernel exited unexpectedly last time".into(),
        ok: "OK".into(),
        detail: format!(
            "The kernel process stopped partway through the last session ({how}). Your sessions are not affected. When reporting a problem, attach shell.log, host.log and the crash folder from:\n\n{}",
            logs.display()
        ),
    }
}

/// The moment in the shape a person reads: ISO 8601 in UTC.
fn iso8601(at: SystemTime) -> String {
    let secs = at
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// The civil date of a day counted from 1970-01-01 (Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_death_is_recorded_and_read_back() {
        let dir = crate::scratch("hostexit");
        let config = dir.join("config");
        let logs = dir.join("logs");
        std::fs::create_dir_all(&config).expect("config");
        std::fs::create_dir_all(&logs).expect("logs");
        let marker = record(&config, &logs, Some(3), None, SystemTime::now());
        assert_eq!(marker.code, Some(3));
        assert!(marker.crash_file.is_empty());
        assert_eq!(pending(&config), Some(marker));
        clear(&config);
        assert_eq!(pending(&config), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_marker_names_the_crash_file_of_this_launch() {
        let dir = crate::scratch("hostexit-crash");
        let config = dir.join("config");
        let logs = dir.join("logs");
        std::fs::create_dir_all(crash_dir(&logs)).expect("crash dir");
        let file = crash_dir(&logs).join("host-2026.log");
        std::fs::write(&file, "first\nsecond\n").expect("write");
        let began = SystemTime::now() - Duration::from_secs(5);
        let marker = record(&config, &logs, Some(1), Some("SIGSEGV"), began);
        assert_eq!(marker.crash_file, "host-2026.log");
        assert_eq!(marker.signal.as_deref(), Some("SIGSEGV"));
        assert_eq!(tail_of(&file), "first\nsecond");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_crash_file_from_an_earlier_launch_is_not_this_death() {
        let dir = crate::scratch("hostexit-old");
        let config = dir.join("config");
        let logs = dir.join("logs");
        std::fs::create_dir_all(crash_dir(&logs)).expect("crash dir");
        std::fs::write(crash_dir(&logs).join("host-old.log"), "old").expect("write");
        let later = SystemTime::now() + Duration::from_secs(3600);
        let marker = record(&config, &logs, Some(1), None, later);
        assert_eq!(marker.crash_file, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_tail_keeps_the_last_lines_only() {
        let dir = crate::scratch("hostexit-tail");
        let file = dir.join("host-many.log");
        let body: String = (0..80).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&file, body).expect("write");
        let tail = tail_of(&file);
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), TAIL_LINES);
        assert_eq!(lines[0], "line 50");
        assert_eq!(lines[TAIL_LINES - 1], "line 79");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_notice_names_the_cause_and_the_log_directory() {
        let marker = Marker {
            at: "2026-11-30T00:00:00Z".into(),
            code: Some(9),
            signal: None,
            crash_file: String::new(),
        };
        let english = notice(false, &marker, Path::new("/logs"));
        assert!(english.detail.contains("code 9"));
        assert!(english.detail.contains("/logs"));
        let zh = notice(true, &marker, Path::new("/logs"));
        assert!(zh.message.contains("内核"));
        assert_eq!(zh.ok, "知道了");
    }

    #[test]
    fn the_moment_is_readable() {
        let at = UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        assert_eq!(iso8601(at), "2026-01-01T00:00:00Z");
        assert_eq!(iso8601(UNIX_EPOCH), "1970-01-01T00:00:00Z");
    }
}
