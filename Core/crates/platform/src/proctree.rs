//! The process-tree boundary: arm a child before it runs, end its whole tree,
//! and say what the kill proved (Go `internal/base/proc`: `tracked.go` plus
//! `kill_windows.go` / `kill_other.go`).
//!
//! Two legs, and the difference between them is why this seam exists. A tracked
//! child is created suspended, placed inside an OS boundary, and only then
//! resumed, so nothing it starts is ever outside that boundary and ending the
//! boundary is a kernel statement about the whole tree. The other leg reaches the
//! descendants through the live parent chain: a launcher that exited first leaves
//! no chain to walk, and the grandchild it detached survives. Which leg ran is
//! carried by [`KillOutcome`], never by the wording of a message.

use std::io;
#[cfg(windows)]
use std::process::Stdio;
use std::process::{Child, Command};
#[cfg(windows)]
use std::time::{Duration, Instant};

/// What ending a tree established, as the only layer that can say it says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillOutcome {
    /// An OS boundary held the tree and was ended: the kernel, not a walk, took
    /// responsibility for every process inside it.
    Proved,
    /// The kill ran through the live parent chain, so the descendant set was
    /// never bounded and the scope of the kill is not established.
    Unprovable,
    /// The process was already gone before anything was signalled.
    Absent,
    /// The OS refused to end the process.
    Denied,
    /// This platform has no tree-kill leg; nothing was signalled.
    Unsupported,
}

/// A child spawned inside an OS boundary that outlives the child itself.
#[derive(Debug)]
pub struct Tracked {
    child: Child,
    guard: TreeGuard,
}

impl Tracked {
    /// The OS child, for taking its pipes and reaping it.
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    /// The child's process id.
    pub fn pid(&self) -> u32 {
        self.guard.pid()
    }

    /// Splits the child handle from the boundary: a reaper thread takes the
    /// handle while the owner keeps the means to end the whole tree.
    pub fn into_parts(self) -> (Child, TreeGuard) {
        (self.child, self.guard)
    }
}

/// The OS boundary around one child's whole tree, and the means to end it.
///
/// Off Windows the child's own process group is the boundary and no handle is
/// owned, as in Go's `TrackedJob`, so dropping the guard there is inert and only
/// [`TreeGuard::kill`] ends anything.
#[derive(Debug)]
pub struct TreeGuard {
    pid: u32,
    #[cfg(windows)]
    /// 0 when no boundary could be armed, which is what makes a later kill
    /// unprovable rather than successful.
    handle: isize,
}

impl TreeGuard {
    /// The child this boundary was armed around.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Ends every process the boundary holds. The handle closes on drop, so a
    /// guard killed early and a guard merely dropped reach the same end.
    pub fn kill(&self) -> KillOutcome {
        #[cfg(windows)]
        {
            if self.handle != 0 {
                return end_job(self.handle, self.pid);
            }
        }
        kill(self.pid)
    }
}

impl Drop for TreeGuard {
    #[cfg(windows)]
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.handle != 0 {
            // Closing the last handle to a KILL_ON_JOB_CLOSE job is the
            // abrupt-exit leg: a host that dies without teardown still ends the
            // tree rather than orphaning what it launched.
            unsafe { CloseHandle(self.handle) };
        }
    }

    #[cfg(not(windows))]
    fn drop(&mut self) {
        let _ = self;
    }
}

/// Puts a child's launch inside the boundaries a kill relies on: no console
/// window, and on unix a process group of its own so the negative-pid signal
/// reaches descendants. [`spawn`] does this for a caller it spawns for.
pub fn configure(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = command;
    }
}

/// Spawns `command` inside a boundary that captures everything it starts.
///
/// The child is created suspended precisely so it cannot run before the boundary
/// holds it: a launcher that execs its grandchild and exits first would otherwise
/// orphan a process no later kill can find. It is resumed before returning even
/// when arming fails, so a child is never left wedged mid-air; a child that cannot
/// be resumed is ended and reported as the launch failure it is.
pub fn spawn(command: &mut Command) -> io::Result<Tracked> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        configure(command);
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        let mut child = command.spawn()?;
        let pid = child.id();
        let handle = assign_boundary(child.as_raw_handle() as isize);
        if let Err(err) = resume_primary_thread(pid) {
            end_unresumed(&mut child, handle);
            return Err(err);
        }
        Ok(Tracked {
            child,
            guard: TreeGuard { pid, handle },
        })
    }
    #[cfg(unix)]
    {
        configure(command);
        let child = command.spawn()?;
        let guard = TreeGuard { pid: child.id() };
        Ok(Tracked { child, guard })
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = command;
        Err(io::Error::other(
            "no process-tree boundary on this platform",
        ))
    }
}

/// Ends `pid` and everything it started when no boundary was armed before it ran:
/// a process-group signal on unix, where the group is kernel-bounded, and a
/// `taskkill /T` walk on Windows, where it is not.
pub fn kill(pid: u32) -> KillOutcome {
    #[cfg(windows)]
    {
        if !still_running(pid) {
            return KillOutcome::Absent;
        }
        taskkill(pid);
        if !still_running(pid) {
            return KillOutcome::Unprovable;
        }
        terminate(pid)
    }
    #[cfg(unix)]
    {
        signal_group(pid)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        KillOutcome::Unsupported
    }
}

/// Signals the child's whole process group, then the child alone if it turns out
/// not to lead one; the fallback is Go's, and it is the honest `Unprovable`.
#[cfg(unix)]
fn signal_group(pid: u32) -> KillOutcome {
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal};
    let Ok(raw) = i32::try_from(pid) else {
        return KillOutcome::Absent;
    };
    let Some(target) = Pid::from_raw(raw) else {
        return KillOutcome::Absent;
    };
    match rustix::process::kill_process_group(target, Signal::KILL) {
        Ok(()) => KillOutcome::Proved,
        Err(Errno::SRCH) => signal_one(target),
        Err(Errno::PERM) => KillOutcome::Denied,
        Err(_) => KillOutcome::Unprovable,
    }
}

#[cfg(unix)]
fn signal_one(target: rustix::process::Pid) -> KillOutcome {
    use rustix::io::Errno;
    use rustix::process::Signal;
    match rustix::process::kill_process(target, Signal::KILL) {
        Ok(()) => KillOutcome::Unprovable,
        Err(Errno::SRCH) => KillOutcome::Absent,
        Err(Errno::PERM) => KillOutcome::Denied,
        Err(_) => KillOutcome::Unprovable,
    }
}

/// True while `pid` is still executing. A child that exited without being reaped
/// keeps its process object open, so handle existence cannot answer this, and a
/// walk that believed the child alive ends in an access refusal that never happened.
#[cfg(windows)]
#[allow(unsafe_code)]
fn still_running(pid: u32) -> bool {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle == 0 {
        return false;
    }
    let mut code = 0_u32;
    let read = unsafe { GetExitCodeProcess(handle, &mut code) };
    unsafe { CloseHandle(handle) };
    read != 0 && code == STILL_ACTIVE
}

/// `taskkill /F /T`: the walk a Job Object makes unnecessary. Its exit number is
/// not an identity, so nothing here is concluded from it. The walk is bounded
/// because teardown paths wait on it, and a stalled `taskkill` would stall them.
#[cfg(windows)]
fn taskkill(pid: u32) {
    let mut command = Command::new("taskkill");
    command.args(["/F", "/T", "/PID", &pid.to_string()]);
    configure(&mut command);
    let Ok(mut child) = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let started = Instant::now();
    while started.elapsed() < KILL_TREE_TIMEOUT {
        if child.try_wait().is_ok_and(|done| done.is_some()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Ends the Job Object, reading a refusal from the kernel rather than from text.
#[cfg(windows)]
#[allow(unsafe_code)]
fn end_job(handle: isize, pid: u32) -> KillOutcome {
    if unsafe { TerminateJobObject(handle, EXIT_KILLED) } != 0 {
        return KillOutcome::Proved;
    }
    if unsafe { GetLastError() } == ERROR_ACCESS_DENIED {
        return KillOutcome::Denied;
    }
    taskkill(pid);
    terminate(pid)
}

/// Terminates one process by id so an absence and a refusal stay distinguishable
/// after the walk: the codes are the kernel's, not a taskkill sentence's.
#[cfg(windows)]
#[allow(unsafe_code)]
fn terminate(pid: u32) -> KillOutcome {
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle == 0 {
        return match unsafe { GetLastError() } {
            ERROR_ACCESS_DENIED => KillOutcome::Denied,
            ERROR_FILE_NOT_FOUND | ERROR_INVALID_PARAMETER => KillOutcome::Absent,
            _ => KillOutcome::Unprovable,
        };
    }
    let ended = unsafe { TerminateProcess(handle, EXIT_KILLED) };
    unsafe { CloseHandle(handle) };
    if ended == 0 {
        return match unsafe { GetLastError() } {
            ERROR_ACCESS_DENIED => KillOutcome::Denied,
            _ => KillOutcome::Unprovable,
        };
    }
    KillOutcome::Unprovable
}

/// Creates a kill-on-close Job Object and puts `process` inside it, or 0 when any
/// step refuses. 0 costs a caller its proof, never its child.
#[cfg(windows)]
#[allow(unsafe_code)]
fn assign_boundary(process: isize) -> isize {
    let job = unsafe { CreateJobObjectW(core::ptr::null(), core::ptr::null()) };
    if job == 0 {
        return 0;
    }
    let limits = ExtendedLimits {
        basic: BasicLimits {
            limit_flags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            ..Default::default()
        },
        ..Default::default()
    };
    let armed = unsafe {
        SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &limits as *const ExtendedLimits as *const core::ffi::c_void,
            core::mem::size_of::<ExtendedLimits>() as u32,
        )
    };
    if armed == 0 || unsafe { AssignProcessToJobObject(job, process) } == 0 {
        unsafe { CloseHandle(job) };
        return 0;
    }
    job
}

/// Resumes the one thread a suspended process owns. A process created suspended
/// cannot start another thread before its primary one runs, so anything but
/// exactly one thread means the boundary claim is not ours to make.
#[cfg(windows)]
#[allow(unsafe_code)]
fn resume_primary_thread(pid: u32) -> io::Result<()> {
    let thread = match sole_thread(pid)? {
        Some(thread) => thread,
        None => return resume_by_snapshot(pid),
    };
    let result = resume(thread);
    unsafe { CloseHandle(thread) };
    result
}

/// Opens the sole thread of `pid` by walking that process's threads alone;
/// `Ok(None)` says the walk is unavailable and the system snapshot answers.
#[cfg(windows)]
#[allow(unsafe_code)]
fn sole_thread(pid: u32) -> io::Result<Option<isize>> {
    let process = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid) };
    if process == 0 {
        return Ok(None);
    }
    let mut first = 0_isize;
    if unsafe { NtGetNextThread(process, 0, THREAD_SUSPEND_RESUME, 0, 0, &mut first) } != 0 {
        unsafe { CloseHandle(process) };
        return Ok(None);
    }
    let mut second = 0_isize;
    let more = unsafe { NtGetNextThread(process, first, THREAD_SUSPEND_RESUME, 0, 0, &mut second) };
    unsafe { CloseHandle(process) };
    match more {
        STATUS_NO_MORE_ENTRIES => Ok(Some(first)),
        0 => {
            unsafe {
                CloseHandle(second);
                CloseHandle(first)
            };
            Err(io::Error::other(SEVERAL_THREADS))
        }
        _ => {
            unsafe { CloseHandle(first) };
            Ok(None)
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn resume_by_snapshot(pid: u32) -> io::Result<()> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let mut entry = ThreadEntry32 {
        size: core::mem::size_of::<ThreadEntry32>() as u32,
        ..Default::default()
    };
    let mut threads = [0_isize; 2];
    let mut found = 0_usize;
    let mut step = unsafe { Thread32First(snapshot, &mut entry) };
    while step != 0 {
        if entry.owner_process_id == pid {
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.thread_id) };
            if thread != 0 {
                threads[found] = thread;
                found += 1;
            }
            if found == threads.len() {
                break;
            }
        }
        step = unsafe { Thread32Next(snapshot, &mut entry) };
    }
    unsafe { CloseHandle(snapshot) };
    let result = match found {
        1 => resume(threads[0]),
        0 => Err(io::Error::other(
            "suspended process has no thread to resume",
        )),
        _ => Err(io::Error::other(SEVERAL_THREADS)),
    };
    for thread in threads.iter().take(found) {
        unsafe { CloseHandle(*thread) };
    }
    result
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn resume(thread: isize) -> io::Result<()> {
    let previous = unsafe { ResumeThread(thread) };
    if previous == u32::MAX {
        return Err(io::Error::last_os_error());
    }
    if previous > 1 {
        return Err(io::Error::other(
            "suspended process thread is still suspended",
        ));
    }
    Ok(())
}

/// Ends a child that was created but never resumed, so a launch that failed cannot
/// leave a suspended process inside a job handle nobody will close.
#[cfg(windows)]
#[allow(unsafe_code)]
fn end_unresumed(child: &mut Child, handle: isize) {
    let _ = child.kill();
    if handle != 0 {
        unsafe { CloseHandle(handle) };
    }
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_SUSPENDED: u32 = 0x0000_0004;
#[cfg(windows)]
const INVALID_HANDLE_VALUE: isize = -1;
#[cfg(windows)]
const ERROR_FILE_NOT_FOUND: u32 = 2;
#[cfg(windows)]
const ERROR_ACCESS_DENIED: u32 = 5;
#[cfg(windows)]
const ERROR_INVALID_PARAMETER: u32 = 87;
#[cfg(windows)]
const PROCESS_TERMINATE: u32 = 0x0001;
#[cfg(windows)]
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
/// `STILL_ACTIVE`, the value `GetExitCodeProcess` reports for a running process.
#[cfg(windows)]
const STILL_ACTIVE: u32 = 259;
#[cfg(windows)]
const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
#[cfg(windows)]
const THREAD_SUSPEND_RESUME: u32 = 0x0002;
#[cfg(windows)]
const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
#[cfg(windows)]
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
#[cfg(windows)]
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
#[cfg(windows)]
const EXIT_KILLED: u32 = 1;
/// How long the descendant walk may run, as Go's `killTreeTimeout` bounds it.
#[cfg(windows)]
const KILL_TREE_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(windows)]
const SEVERAL_THREADS: &str = "suspended process has several threads";
/// `STATUS_NO_MORE_ENTRIES`, how `NtGetNextThread` ends a walk rather than failing it.
#[cfg(windows)]
const STATUS_NO_MORE_ENTRIES: i32 = 0x8000_001Au32 as i32;

/// `THREADENTRY32`, to the width Go's mirror of the same header reads. The snapshot
/// refuses a shorter buffer, so this size is what makes the enumeration run.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct ThreadEntry32 {
    size: u32,
    usage: u32,
    thread_id: u32,
    owner_process_id: u32,
    priority: i32,
    delta_priority: i32,
    flags: u32,
}

/// `JOBOBJECT_BASIC_LIMIT_INFORMATION`. The two reserved words stand where the
/// 8-byte `affinity` forces alignment on the fields before it.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct BasicLimits {
    per_process_user_time: i64,
    per_job_user_time: i64,
    limit_flags: u32,
    _reserved_flags: u32,
    minimum_working_set: usize,
    maximum_working_set: usize,
    active_process_limit: u32,
    _reserved_processes: u32,
    affinity: i64,
    priority_class: u32,
    scheduling_class: u32,
}

/// `IO_COUNTERS`.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operations: u64,
    write_operations: u64,
    other_operations: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

/// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`, the class carrying
/// `KILL_ON_JOB_CLOSE` that Go's arm sets.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct ExtendedLimits {
    basic: BasicLimits,
    io: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory: usize,
    peak_job_memory: usize,
}

#[cfg(windows)]
#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CloseHandle(handle: isize) -> i32;
    fn GetLastError() -> u32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> isize;
    fn GetExitCodeProcess(process: isize, code: *mut u32) -> i32;
    fn TerminateProcess(process: isize, exit_code: u32) -> i32;
    fn OpenThread(access: u32, inherit: i32, thread_id: u32) -> isize;
    fn ResumeThread(thread: isize) -> u32;
    fn CreateJobObjectW(security: *const core::ffi::c_void, name: *const u16) -> isize;
    fn SetInformationJobObject(
        job: isize,
        information_class: i32,
        information: *const core::ffi::c_void,
        length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: isize, process: isize) -> i32;
    fn TerminateJobObject(job: isize, exit_code: u32) -> i32;
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> isize;
    fn Thread32First(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
    fn Thread32Next(snapshot: isize, entry: *mut ThreadEntry32) -> i32;
}

// `NtGetNextThread` walks one process's threads; the equivalent system-wide
// snapshot costs tens of milliseconds per launch, which a spawn path pays.
#[cfg(windows)]
#[allow(unsafe_code)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtGetNextThread(
        process: isize,
        thread: isize,
        access: u32,
        attributes: u32,
        flags: u32,
        out: *mut isize,
    ) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unarmed_guard_falls_back_instead_of_claiming_a_boundary() {
        let guard = TreeGuard {
            pid: 4_194_303,
            #[cfg(windows)]
            handle: 0,
        };
        assert_eq!(guard.kill(), KillOutcome::Absent);
    }

    #[cfg(windows)]
    #[test]
    fn the_job_structs_match_the_win32_abi() {
        assert_eq!(core::mem::size_of::<BasicLimits>(), 64);
        assert_eq!(core::mem::size_of::<IoCounters>(), 48);
        assert_eq!(core::mem::size_of::<ExtendedLimits>(), 144);
        assert_eq!(core::mem::offset_of!(ExtendedLimits, io), 64);
        assert_eq!(core::mem::size_of::<ThreadEntry32>(), 28);
    }
}
