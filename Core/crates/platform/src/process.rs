//! Process liveness probe shared by ACP attach paths.
//!
//! The attach shim must tell a live Studio host apart from a stale endpoint
//! file left behind by a crashed exit. This is the one place that probes the
//! OS process table; callers keep the result as a boolean and branch on the
//! typed refusal the transport layer builds.

/// True when a process with `pid` still exists. A zero pid is never alive.
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        windows_alive(pid)
    }
    #[cfg(not(windows))]
    {
        unix_alive(pid)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(desired_access: u32, inherit_handle: i32, pid: u32) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

#[cfg(windows)]
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

/// Opens the process for query only; a null handle means it is gone. The
/// handle is closed on every path, so no handle leaks past the probe.
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_alive(pid: u32) -> bool {
    // SAFETY: `OpenProcess` returns either a valid handle or 0; the returned
    // handle is closed below and owned for no longer than this probe.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle == 0 {
        return false;
    }
    // SAFETY: `handle` is the value OpenProcess returned and is not reused.
    unsafe {
        CloseHandle(handle);
    }
    true
}

/// `kill -0` sends no signal; the exit status alone answers existence. The
/// command is looked up on PATH, matching the rest of the Unix process calls
/// in this workspace.
#[cfg(not(windows))]
fn unix_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_pid_is_alive_and_zero_is_not() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(0));
    }

    #[test]
    fn an_unused_pid_is_reported_gone() {
        // Pids this large are not reused by a live test runner; the probe must
        // answer gone rather than panic.
        assert!(!pid_alive(4_194_303));
    }
}
