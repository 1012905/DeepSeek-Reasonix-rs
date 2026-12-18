//! The fatal-log file one host launch leaves in its crash directory
//! (docs/contracts/host.md §1.6): created when the launch installs it, removed
//! on a clean exit, kept with the exit code and the last reported line on any
//! other. Port of Go `crashreport.InstallFatalLog`, minus the runtime's
//! crash-output redirect: this build records the exit, and the fatal machine
//! that fills the same file with a stack lands with the runtime slice.
//! The listing Go keeps beside it (`ListFatalLogs`) answers the logs route.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};

use crate::studio_logs::{
    FATAL_LOG_KEEP, FATAL_LOG_PREFIX, FATAL_LOG_SUFFIX, MAX_FATAL_LOG_BYTES, MAX_LISTED_FATAL_LOGS,
    fatal_log_name,
};

/// The crash log one launch owns. No path when the directory refused it: the
/// launch then runs unrecorded rather than failing.
#[derive(Debug, Default)]
pub struct FatalLog {
    path: Option<PathBuf>,
}

impl FatalLog {
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// A clean run wrote nothing worth keeping.
    pub fn release(&self) {
        if let Some(path) = &self.path {
            let _ = fs::remove_file(path);
        }
    }

    /// A run that returned a failure code prints nothing on its own, so the
    /// record is what the shell's exit notice and a person reading the file get.
    pub fn record(&self, code: u8, reason: &str) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(mut file) = OpenOptions::new().append(true).open(path) else {
            return;
        };
        let _ = writeln!(file, "host exited with code {code}: {}", reason.trim());
    }
}

/// Installs the crash log for this launch in `dir` (Go `InstallFatalLog`).
pub fn install(dir: &Path, version: &str) -> FatalLog {
    install_at(dir, version, Utc::now(), std::process::id())
}

pub fn install_at(dir: &Path, version: &str, at: DateTime<Utc>, pid: u32) -> FatalLog {
    if dir.as_os_str().is_empty() {
        return FatalLog::default();
    }
    if fs::create_dir_all(dir).is_err() {
        return FatalLog::default();
    }
    prune(dir);
    let name = fatal_log_name(&at.format("%Y%m%dT%H%M%SZ").to_string(), version, pid);
    let path = dir.join(name);
    match File::create(&path) {
        Ok(_) => FatalLog { path: Some(path) },
        Err(_) => FatalLog::default(),
    }
}

/// One crash file an earlier launch left behind (Go `crashreport.FatalLogInfo`).
#[derive(Debug)]
pub struct FatalLogInfo {
    pub name: String,
    /// When the file was last written.
    pub at: SystemTime,
    pub bytes: u64,
}

/// Lists the crash files in `dir` newest first, at most
/// `MAX_LISTED_FATAL_LOGS` of them and without opening one; the flag says some
/// were left out. A missing or unreadable directory lists nothing and is no
/// failure — a kernel that never crashed has no file to show (Go `ListFatalLogs`).
pub fn list_fatal_logs(dir: &Path) -> (Vec<FatalLogInfo>, bool) {
    let Ok(entries) = fs::read_dir(dir) else {
        return (Vec::new(), false);
    };
    let mut found: Vec<FatalLogInfo> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        // A zero-length log is a launch that installed it and never wrote: no
        // cause to read, so nothing to show.
        if !meta.is_file() || meta.len() == 0 || !is_fatal_log(&path) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        found.push(FatalLogInfo {
            name: name.to_owned(),
            at: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            bytes: meta.len(),
        });
    }
    found.sort_by_key(|log| std::cmp::Reverse(log.at));
    let truncated = found.len() > MAX_LISTED_FATAL_LOGS;
    found.truncate(MAX_LISTED_FATAL_LOGS);
    (found, truncated)
}

/// Drops empty logs, keeps the newest `FATAL_LOG_KEEP - 1` (room for the file
/// about to be opened) and cuts each survivor to the tail a crash is printed in.
fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut kept: Vec<(PathBuf, std::time::SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() || !is_fatal_log(&path) {
            continue;
        }
        if meta.len() == 0 {
            let _ = fs::remove_file(&path);
            continue;
        }
        kept.push((
            path,
            meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH),
        ));
    }
    // std writes no access/modification times back, so a cut log reads as
    // newer than its launch; the ring still bounds the directory's size.
    kept.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    for (index, (path, _)) in kept.into_iter().enumerate() {
        if index >= FATAL_LOG_KEEP - 1 {
            let _ = fs::remove_file(path);
        } else {
            cut_to_tail(&path);
        }
    }
}

fn is_fatal_log(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.starts_with(FATAL_LOG_PREFIX) && name.ends_with(FATAL_LOG_SUFFIX)
}

fn cut_to_tail(path: &Path) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    let size = meta.len();
    if size <= MAX_FATAL_LOG_BYTES {
        return;
    }
    let window = MAX_FATAL_LOG_BYTES as usize;
    let Ok(mut file) = File::open(path) else {
        return;
    };
    if file
        .seek(SeekFrom::End(-(MAX_FATAL_LOG_BYTES as i64)))
        .is_err()
    {
        return;
    }
    let mut tail = vec![0u8; window];
    let Ok(n) = file.read(&mut tail) else {
        return;
    };
    tail.truncate(n);
    let _ = fs::write(path, &tail);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tempdir;
    use chrono::TimeZone;

    fn stamp() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 4, 5, 6, 7).unwrap()
    }

    #[test]
    fn the_log_is_named_for_this_launch() {
        let dir = tempdir();
        let log = install_at(dir.path(), "2.10.0", stamp(), 4242);
        assert_eq!(
            log.path()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned()),
            Some("host-20260304T050607Z-2.10.0-4242.log".to_string())
        );
        assert!(log.path().unwrap().exists());
    }

    #[test]
    fn a_clean_exit_leaves_nothing_behind() {
        let dir = tempdir();
        let log = install_at(dir.path(), "dev", stamp(), 1);
        log.release();
        assert_eq!(log.path().map(|p| p.exists()), Some(false));
    }

    #[test]
    fn a_failed_exit_keeps_the_code_and_the_reason() {
        let dir = tempdir();
        let log = install_at(dir.path(), "dev", stamp(), 2);
        log.record(1, "  reasonix-studio-host: bind failed  ");
        let body = fs::read_to_string(log.path().unwrap()).unwrap();
        assert_eq!(
            body,
            "host exited with code 1: reasonix-studio-host: bind failed\n"
        );
    }

    #[test]
    fn no_directory_names_no_log() {
        let log = install(Path::new(""), "dev");
        assert_eq!(log.path(), None);
        log.release();
        log.record(1, "anything");
    }

    #[test]
    fn pruning_drops_empty_logs_and_bounds_the_ring() {
        let dir = tempdir();
        let crash = dir.path().join("crash");
        fs::create_dir_all(&crash).unwrap();
        for i in 0..4 {
            fs::write(crash.join(format!("host-old{i}.log")), b"x").unwrap();
        }
        fs::write(crash.join("host-empty.log"), b"").unwrap();
        fs::write(crash.join("shell.log"), b"not a crash log").unwrap();
        let log = install_at(&crash, "dev", stamp(), 3);
        let left: Vec<String> = fs::read_dir(&crash)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            left.iter().filter(|n| is_fatal_log(Path::new(n))).count(),
            FATAL_LOG_KEEP
        );
        assert!(left.contains(&"shell.log".to_string()), "left: {left:?}");
        assert!(left.iter().any(|n| n.ends_with("-3.log")), "left: {left:?}");
        log.release();
    }

    #[test]
    fn an_oversized_survivor_keeps_only_its_tail() {
        let dir = tempdir();
        let crash = dir.path().join("crash");
        fs::create_dir_all(&crash).unwrap();
        let big = crash.join("host-big.log");
        let mut body = vec![b'a'; MAX_FATAL_LOG_BYTES as usize + 4096];
        for (i, byte) in body.iter_mut().take(4096).enumerate() {
            *byte = if i % 2 == 0 { b'a' } else { b'b' };
        }
        fs::write(&big, &body).unwrap();
        let log = install_at(&crash, "dev", stamp(), 4);
        let kept = fs::read(&big).unwrap();
        assert_eq!(kept.len(), MAX_FATAL_LOG_BYTES as usize);
        assert_eq!(kept, body[body.len() - MAX_FATAL_LOG_BYTES as usize..]);
        log.release();
    }

    #[test]
    fn listing_reads_non_empty_fatal_logs_and_nothing_else() {
        let dir = tempdir();
        let crash = dir.path().join("crash");
        fs::create_dir_all(crash.join("host-inside-dir.log")).unwrap();
        fs::write(crash.join("host-first.log"), b"the first cause").unwrap();
        fs::write(crash.join("host-second.log"), b"a longer second cause").unwrap();
        fs::write(crash.join("host-empty.log"), b"").unwrap();
        fs::write(crash.join("shell.log"), b"not a crash log").unwrap();
        let (listed, truncated) = list_fatal_logs(&crash);
        assert!(!truncated, "three files list under the bound");
        let mut names: Vec<&str> = listed.iter().map(|log| log.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["host-first.log", "host-second.log"]);
        let second = listed
            .iter()
            .find(|log| log.name == "host-second.log")
            .unwrap();
        assert_eq!(second.bytes, b"a longer second cause".len() as u64);
    }

    #[test]
    fn listing_is_newest_first_by_the_time_the_file_was_written() {
        let dir = tempdir();
        let crash = dir.path().join("crash");
        fs::create_dir_all(&crash).unwrap();
        for name in ["host-a.log", "host-b.log", "host-c.log"] {
            fs::write(crash.join(name), b"cause").unwrap();
        }
        let (listed, _) = list_fatal_logs(&crash);
        assert_eq!(listed.len(), 3);
        let newest = listed
            .iter()
            .map(|log| {
                fs::metadata(crash.join(&log.name))
                    .unwrap()
                    .modified()
                    .unwrap()
            })
            .max()
            .unwrap();
        assert_eq!(listed[0].at, newest, "the first line is the newest file");
        assert!(
            listed.windows(2).all(|pair| pair[0].at >= pair[1].at),
            "listed: {listed:?}"
        );
    }

    #[test]
    fn listing_stops_at_the_bound_and_says_some_were_left_out() {
        let dir = tempdir();
        let crash = dir.path().join("crash");
        fs::create_dir_all(&crash).unwrap();
        for i in 0..MAX_LISTED_FATAL_LOGS + 7 {
            fs::write(crash.join(format!("host-{i:03}.log")), b"cause").unwrap();
        }
        let (listed, truncated) = list_fatal_logs(&crash);
        assert_eq!(listed.len(), MAX_LISTED_FATAL_LOGS);
        assert!(truncated, "seven files sat outside the listing");
    }

    #[test]
    fn an_absent_crash_directory_lists_nothing_and_is_no_failure() {
        let dir = tempdir();
        let (listed, truncated) = list_fatal_logs(&dir.path().join("crash"));
        assert!(listed.is_empty());
        assert!(!truncated);
    }
}
