//! WSL distribution discovery (Go `internal/platform/wsl`), the dependency-free
//! half of the remote host book: what this machine has, read before a row names
//! one of it.
//!
//! Everything here is read-only and launches `wsl.exe` from System32 with a
//! fixed argv, never through a shell. Discovery reads the *structure* of
//! `wsl -l -v` — a header line, an optional default marker, a name, a state
//! word, a version — rather than its words, because the state words and the
//! header are localized.
//!
//! The transport half of that package (attach, exec, probe inside a
//! distribution) stays unported with the SSH machine behind it.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// What one `wsl.exe` run may hand back (wsl.go:31).
pub const MAX_OUTPUT: usize = 64 << 10;

/// How long a listing may take before this build stops waiting for it. The
/// reference bounds the same read by the request context (wsl.go:32).
pub const LIST_TIMEOUT: Duration = Duration::from_secs(30);

/// One installed distribution. `version` is its WSL generation, 1 or 2.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Distro {
    pub name: String,
    pub default: bool,
    pub version: i64,
}

/// Why WSL could not answer. The arms are three different things to do next, so
/// the caller never reads a sentence to tell them apart.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WslError {
    /// This machine cannot run WSL, or wsl.exe is not there (wsl.go:22). Not a
    /// failure: a page with no WSL to list draws no WSL choice.
    #[error("wsl: not available on this machine")]
    Unavailable,
    /// `wsl.exe` ran and did not succeed — with nothing installed it exits
    /// non-zero and says so in prose (wsl.go:142-148).
    #[error("wsl: the listing did not succeed")]
    Failed,
    /// `wsl.exe` never answered inside [`LIST_TIMEOUT`].
    #[error("wsl: the listing did not answer in time")]
    Timeout,
    /// It answered, but not as a machine a kernel runs on (wsl.go:26).
    #[error("wsl: unsupported distribution: {detail}")]
    Unsupported { detail: String },
}

/// Runs `wsl.exe` with `args` and returns what it wrote to stdout.
pub trait Runner {
    fn run(&self, args: &[&str]) -> Result<Vec<u8>, WslError>;
}

/// The `wsl.exe` in System32, so a PATH entry cannot stand in for it.
#[derive(Debug, Default, Clone, Copy)]
pub struct System;

impl Runner for System {
    fn run(&self, args: &[&str]) -> Result<Vec<u8>, WslError> {
        run_system(args)
    }
}

/// The installed distributions. A machine with none has an empty list and no
/// error (wsl.go:136-150).
pub fn list(run: &dyn Runner) -> Result<Vec<Distro>, WslError> {
    match run.run(&["-l", "-v"]) {
        Ok(out) => parse_list(&decode(&out)),
        Err(WslError::Unavailable) => Err(WslError::Unavailable),
        // A machine with nothing installed is a real answer, not a failure.
        Err(WslError::Failed) => Ok(Vec::new()),
        Err(WslError::Timeout) => Err(WslError::Timeout),
        Err(error) => Err(error),
    }
}

/// Turns `wsl.exe` output into text: UTF-16 when it is piped, UTF-8 when the
/// machine was asked for it, either way without the byte-order mark (wsl.go:90-99).
pub fn decode(bytes: &[u8]) -> String {
    if !bytes.contains(&0) {
        return String::from_utf8_lossy(strip_bom(bytes)).into_owned();
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(strip_bom_units(&units))
}

fn strip_bom(bytes: &[u8]) -> &[u8] {
    // The UTF-8 encoding of U+FEFF, which is what a piped wsl.exe prepends.
    const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    if bytes.starts_with(BOM) { &bytes[BOM.len()..] } else { bytes }
}

fn strip_bom_units(units: &[u16]) -> &[u16] {
    if units.first() == Some(&0xFEFF) { &units[1..] } else { units }
}

/// Reads `wsl -l -v`: after the header line, each row is an optional `*`, the
/// name, a state word and the version (wsl.go:103-132).
pub fn parse_list(out: &str) -> Result<Vec<Distro>, WslError> {
    let mut list = Vec::new();
    let mut header = true;
    for line in out.replace('\r', "").lines() {
        let mut fields = line.split_whitespace();
        let first = match fields.next() {
            None => continue,
            Some(field) => field,
        };
        if header {
            header = false;
            continue;
        }
        let mut rest: Vec<&str> = fields.collect();
        let mut distro = Distro::default();
        if first == "*" {
            distro.default = true;
        } else {
            rest.insert(0, first);
        }
        if rest.len() != 3 {
            return Err(unreadable_row(line));
        }
        let version: i64 = rest[2].parse().map_err(|_| unreadable_row(line))?;
        if version != 1 && version != 2 {
            return Err(unreadable_row(line));
        }
        distro.name = rest[0].to_owned();
        distro.version = version;
        list.push(distro);
    }
    Ok(list)
}

fn unreadable_row(line: &str) -> WslError {
    WslError::Unsupported {
        detail: format!("unexpected list row {:?}", line.trim()),
    }
}

#[cfg(windows)]
fn run_system(args: &[&str]) -> Result<Vec<u8>, WslError> {
    let exe = system_wsl_path()?;
    let mut command = Command::new(&exe);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    hide_window(&mut command);
    let mut child = command.spawn().map_err(|_| WslError::Failed)?;
    let Some(pipe) = child.stdout.take() else {
        let _ = child.wait();
        return Err(WslError::Failed);
    };
    let (sender, receiver) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = pipe.take(MAX_OUTPUT as u64).read_to_end(&mut buf);
        let _ = sender.send(buf);
    });
    let status = match wait_child(&mut child) {
        Ok(status) => status,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
    };
    let out = match reader.join() {
        Ok(()) => receiver.recv().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    if status.success() {
        Ok(out)
    } else {
        Err(WslError::Failed)
    }
}

/// Polls for the exit until [`LIST_TIMEOUT`] passes, so a `wsl.exe` that never
/// returns cannot hold a request open.
fn wait_child(child: &mut std::process::Child) -> Result<std::process::ExitStatus, WslError> {
    let deadline = Instant::now() + LIST_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(WslError::Timeout);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return Err(WslError::Failed),
        }
    }
}

#[cfg(not(windows))]
fn run_system(_args: &[&str]) -> Result<Vec<u8>, WslError> {
    Err(WslError::Unavailable)
}

/// The system directory the OS reports, not the one an environment variable
/// names, so a changed environment cannot stand in for it (wsl.go,
/// `systemDirectory`).
#[cfg(windows)]
fn system_wsl_path() -> Result<PathBuf, WslError> {
    let mut path = PathBuf::from(windows_system_directory()?);
    path.push("wsl.exe");
    if path.is_file() {
        Ok(path)
    } else {
        Err(WslError::Unavailable)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_system_directory() -> Result<PathBuf, WslError> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let mut buffer = [0u16; 260];
    // SAFETY: the API writes at most `size` wide characters into a buffer of
    // that length and returns the count it wrote, taking no ownership; the
    // over-sized return is dropped rather than read.
    let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    if written == 0 || written as usize > buffer.len() {
        return Err(WslError::Unavailable);
    }
    Ok(PathBuf::from(OsString::from_wide(
        &buffer[..written as usize],
    )))
}

#[cfg(windows)]
fn hide_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(test)]
mod tests {
    use super::{Distro, LIST_TIMEOUT, MAX_OUTPUT, Runner, WslError, decode, list, parse_list};
    use std::time::Duration;

    /// A canned `wsl -l -v` answer, as the tool spells it when piped.
    fn utf16(text: &str) -> Vec<u8> {
        let mut bytes: Vec<u8> = Vec::new();
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    struct Fake(&'static [(&'static str, &'static str)]);

    impl Runner for Fake {
        fn run(&self, _args: &[&str]) -> Result<Vec<u8>, WslError> {
            match self.0.first() {
                None => Err(WslError::Unavailable),
                Some((_, out)) => Ok(utf16(out)),
            }
        }
    }

    #[test]
    fn a_piped_listing_is_utf16_and_the_bom_is_not_a_distro_name() {
        let out = decode(&utf16("\u{FEFF}  NAME  STATE  VERSION\r\n* Ubuntu  Running  2\r\n"));
        assert_eq!(out, "  NAME  STATE  VERSION\r\n* Ubuntu  Running  2\r\n");
    }

    #[test]
    fn a_utf8_listing_decodes_without_a_bom_too() {
        let raw = "\u{FEFF}NAME\r\nDebian  Stopped  1\r\n";
        assert_eq!(decode(raw.as_bytes()), "NAME\r\nDebian  Stopped  1\r\n");
    }

    #[test]
    fn the_header_is_skipped_and_the_marker_marks_the_default() {
        let distros = parse_list("  NAME  STATE  VERSION\n* Ubuntu  Running  2\nDebian  Stopped  1\n").expect("rows parse");
        assert_eq!(
            distros,
            vec![
                Distro {
                    name: "Ubuntu".to_owned(),
                    default: true,
                    version: 2
                },
                Distro {
                    name: "Debian".to_owned(),
                    default: false,
                    version: 1
                },
            ]
        );
    }

    #[test]
    fn a_row_that_is_not_a_listing_is_an_identity_not_a_sentence() {
        for body in [
            "NAME\nUbuntu  Running\n",
            "NAME\nUbuntu  Running  3\n",
            "NAME\nUbuntu  Running  x\n",
            "NAME\n* Ubuntu  extra  2  more\n",
        ] {
            let error = parse_list(body).expect_err("row refused");
            assert!(
                matches!(error, WslError::Unsupported { .. }),
                "{body:?} answered {error}"
            );
        }
    }

    #[test]
    fn a_localized_header_line_is_still_only_a_header() {
        // The state words and the header are localized; the shape is not.
        let distros = parse_list("  名称  状态  版本\n* Ubuntu  运行中  2\n").expect("parses");
        assert_eq!(distros.len(), 1);
        assert_eq!(distros[0].name, "Ubuntu");
        assert!(distros[0].default);
    }

    #[test]
    fn an_empty_machine_lists_nothing_and_is_not_a_failure() {
        assert_eq!(parse_list("").expect("no rows"), vec![]);
        assert_eq!(list(&Fake(&[("exit", "")])).expect("empty"), vec![]);
    }

    #[test]
    fn a_machine_with_no_wsl_is_answered_as_unavailable() {
        struct Absent;
        impl Runner for Absent {
            fn run(&self, _args: &[&str]) -> Result<Vec<u8>, WslError> {
                Err(WslError::Unavailable)
            }
        }
        assert_eq!(list(&Absent), Err(WslError::Unavailable));
    }

    #[test]
    fn wsl_exiting_non_zero_reads_as_a_machine_with_nothing_installed() {
        struct Failed;
        impl Runner for Failed {
            fn run(&self, _args: &[&str]) -> Result<Vec<u8>, WslError> {
                Err(WslError::Failed)
            }
        }
        assert_eq!(list(&Failed), Ok(Vec::new()));
    }

    #[test]
    fn the_bound_on_one_run_is_the_reference_ceiling() {
        assert_eq!(MAX_OUTPUT, 64 << 10);
        assert_eq!(LIST_TIMEOUT, Duration::from_secs(30));
    }

    #[cfg(not(windows))]
    #[test]
    fn off_windows_there_is_no_wsl_to_ask() {
        // The live wsl.exe path is not exercised here: this runner has no WSL.
        assert_eq!(list(&super::System), Err(WslError::Unavailable));
    }
}
