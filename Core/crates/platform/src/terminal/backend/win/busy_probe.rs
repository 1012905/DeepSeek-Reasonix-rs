//! The Windows busy probe (busy_windows.go): a console-attached process that
//! is neither the shell's own image nor a known console helper means the
//! shell is waiting on a command.

use std::ffi::c_void;

const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_CONSOLE_HOST_PROCESS: i32 = 49;
const INVALID_HANDLE: isize = -1;

#[repr(C)]
#[allow(dead_code)]
struct ProcessEntry32W {
    dw_size: u32,
    cnt_usage: u32,
    th32_process_id: u32,
    th32_default_heap_id: usize,
    th32_module_id: u32,
    cnt_threads: u32,
    th32_parent_process_id: u32,
    pc_priority_class: i32,
    dw_flags: u32,
    sz_exe_file: [u16; 260],
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
    fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
    fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
    fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> isize;
    fn CloseHandle(handle: isize) -> i32;
}

#[allow(unsafe_code)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryInformationProcess(
        process: *mut c_void,
        class: i32,
        buffer: *mut c_void,
        length: u32,
        return_length: *mut u32,
    ) -> i32;
}

pub(super) struct Proc {
    pid: u32,
    name: String,
    console: u32,
}

/// Console and subsystem processes that live beside a shell without being a
/// command it waits on.
fn helper(name: &str) -> bool {
    matches!(name, "conhost.exe" | "openconsole.exe" | "wslhost.exe")
}

#[allow(unsafe_code)]
pub(super) fn snapshot() -> Vec<Proc> {
    let mut out = Vec::new();
    // SAFETY: the snapshot handle is checked before use and closed on every
    // path; entries are plain out-params the kernel writes.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE {
            return out;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        let mut more = Process32FirstW(snap, &mut entry);
        while more != 0 {
            out.push(Proc {
                pid: entry.th32_process_id,
                name: lower_utf16(&entry.sz_exe_file),
                console: console_of(entry.th32_process_id),
            });
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            more = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    out
}

fn lower_utf16(raw: &[u16; 260]) -> String {
    let end = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
    String::from_utf16_lossy(&raw[..end]).to_lowercase()
}

/// The process hosting the console `pid` is attached to, or 0.
#[allow(unsafe_code)]
fn console_of(pid: u32) -> u32 {
    // SAFETY: the handle from OpenProcess is closed below; the query writes
    // one machine word into a local it is told the size of.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 || handle == INVALID_HANDLE {
            return 0;
        }
        let mut host: usize = 0;
        let status = NtQueryInformationProcess(
            handle as *mut c_void,
            PROCESS_CONSOLE_HOST_PROCESS,
            &mut host as *mut usize as *mut c_void,
            std::mem::size_of::<usize>() as u32,
            std::ptr::null_mut(),
        );
        CloseHandle(handle);
        if status < 0 {
            return 0;
        }
        (host & !3) as u32
    }
}

pub(super) fn busy_on(root: u32, all: &[Proc]) -> bool {
    let shell = match all.iter().find(|p| p.pid == root) {
        Some(s) => s,
        None => return false,
    };
    if shell.name.is_empty() || shell.console == 0 {
        return false;
    }
    all.iter().any(|p| {
        p.console == shell.console && p.pid != root && p.name != shell.name && !helper(&p.name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pid: u32, name: &str, console: u32) -> Proc {
        Proc {
            pid,
            name: name.into(),
            console,
        }
    }

    #[test]
    fn busy_reads_the_console_not_the_parent_chain() {
        const CONSOLE: u32 = 77;
        let mut tree = vec![
            row(10, "bash.exe", CONSOLE),
            row(11, "bash.exe", CONSOLE),
            row(12, "conhost.exe", 0),
            row(20, "sleep.exe", 99),
        ];
        assert!(
            !busy_on(10, &tree),
            "a bash behind its launcher read busy, or another console counted"
        );
        tree.push(row(21, "sleep.exe", CONSOLE));
        assert!(
            busy_on(10, &tree),
            "a command on the shell's console read idle"
        );
        assert!(!busy_on(99, &tree), "an unknown root reported busy");
    }
}
