//! The production `Pty` behind the terminal seam: a unix pty via portable-pty,
//! a hand-written ConPTY on Windows.
//!
//! Windows is hand-written because portable-pty's `CreatePseudoConsole` call
//! passes `PSUEDOCONSOLE_INHERIT_CURSOR`, which makes ConPTY withhold all
//! shell output until the client answers a cursor-position query — a headless
//! pump never sees a byte. Go's conpty library passes flags 0; this module
//! does the same, and resolves the ConPTY APIs at run time so an OS without
//! them reports `Unsupported` rather than failing to load the binary.

use std::io;

use super::error::TerminalError;
use super::pty::{Pty, PtyLauncher};
use super::session::Options;

/// Spawns shells into the machine's native pseudo-terminal.
pub struct PortableLauncher;

impl PtyLauncher for PortableLauncher {
    fn spawn(&self, opts: &Options) -> Result<Box<dyn Pty>, TerminalError> {
        #[cfg(windows)]
        {
            win::spawn(opts)
        }
        #[cfg(not(windows))]
        {
            unix::spawn(opts)
        }
    }
}

fn broken_pipe() -> io::Error {
    io::Error::from(io::ErrorKind::BrokenPipe)
}

/// The unix half: a real pty pair, the shell's slave dropped so the master
/// read reaches EOF once the shell is gone.
#[cfg(unix)]
mod unix {
    use std::io::{self, Read, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, PoisonError};

    use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

    use super::{Options, Pty, TerminalError, broken_pipe};

    const SIGKILL: i32 = 9;
    const ESRCH: i32 = 3;

    #[allow(unsafe_code)]
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }

    pub(super) fn spawn(opts: &Options) -> Result<Box<dyn Pty>, TerminalError> {
        let failed = |e: std::io::Error| TerminalError::StartFailed {
            detail: e.to_string(),
        };
        let system = native_pty_system();
        let size = PtySize {
            rows: opts.rows,
            cols: opts.cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = system.openpty(size).map_err(|e| {
            failed(io::Error::other(format!(
                "openpty: {} ({})",
                e,
                io::Error::last_os_error()
            )))
        })?;
        let mut builder = CommandBuilder::new(&opts.shell);
        builder.args(&opts.args);
        if !opts.dir.is_empty() {
            builder.cwd(&opts.dir);
        }
        // Go's pty_unix hands the command cmd.Env only when the person set
        // it; otherwise the shell inherits this process's environment.
        if !opts.env.is_empty() {
            builder.env_clear();
            for entry in &opts.env {
                if let Some((key, value)) = entry.split_once('=') {
                    builder.env(key, value);
                }
            }
        }
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| failed(io::Error::other(e.to_string())))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| failed(io::Error::other(e.to_string())))?;
        let child = pair
            .slave
            .spawn_command(builder)
            .map_err(|e| failed(io::Error::other(e.to_string())))?;
        drop(pair.slave);
        let shell_pid = child.process_id();
        Ok(Box::new(UnixPty {
            master: Mutex::new(Some(pair.master)),
            reader: Mutex::new(Some(reader)),
            writer: Mutex::new(Some(writer)),
            child: Mutex::new(Some(child)),
            shell_pid,
            closing: AtomicBool::new(false),
        }))
    }

    struct UnixPty {
        master: Mutex<Option<Box<dyn MasterPty + Send>>>,
        reader: Mutex<Option<Box<dyn Read + Send>>>,
        writer: Mutex<Option<Box<dyn Write + Send>>>,
        child: Mutex<Option<Box<dyn Child + Send + Sync>>>,
        shell_pid: Option<u32>,
        closing: AtomicBool,
    }

    fn locked<'a, T>(lock: &'a Mutex<T>) -> std::sync::MutexGuard<'a, T> {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    impl Pty for UnixPty {
        fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            if self.closing.load(Ordering::SeqCst) {
                return Err(broken_pipe());
            }
            // Blocking here is the pump's waiting state; `close` ends it by
            // tearing the master down, not by taking this lock.
            match locked(&self.reader).as_mut() {
                Some(reader) => reader.read(buf),
                None => Err(broken_pipe()),
            }
        }

        fn write(&self, data: &[u8]) -> io::Result<()> {
            match locked(&self.writer).as_mut() {
                Some(writer) => {
                    writer.write_all(data)?;
                    writer.flush()
                }
                None => Err(broken_pipe()),
            }
        }

        fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
            let size = PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            };
            match locked(&self.master).as_mut() {
                Some(master) => master
                    .resize(size)
                    .map_err(|e| io::Error::other(e.to_string())),
                None => Err(broken_pipe()),
            }
        }

        fn wait(&self) -> io::Result<i32> {
            match locked(&self.child).as_mut() {
                Some(child) => {
                    let status = child.wait()?;
                    // Go reports a signalled shell as -1; the shell never sees a code.
                    if status.signal().is_some() {
                        Ok(-1)
                    } else {
                        Ok(status.exit_code() as i32)
                    }
                }
                None => Err(broken_pipe()),
            }
        }

        #[allow(unsafe_code)]
        fn kill(&self) -> io::Result<()> {
            // portable-pty's killer sends SIGHUP, which a trapping shell may
            // ignore; Go's teardown is a SIGKILL the pump's bounded wait
            // relies on, so signal the raw pid the same way.
            if let Some(pid) = self.shell_pid {
                // SAFETY: kill(2) takes two plain integers; errno is read
                // right after the call and no memory is shared with the target.
                let rc = unsafe { kill(pid as i32, SIGKILL) };
                if rc != 0 {
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(ESRCH) {
                        return Ok(());
                    }
                    return Err(err);
                }
            }
            Ok(())
        }

        fn busy(&self) -> bool {
            // The terminal's foreground group differs from the shell's own
            // pid: a command the shell waits on holds the console (TIOCGPGRP).
            match (self.shell_pid, locked(&self.master).as_ref()) {
                (Some(pid), Some(master)) => master
                    .process_group_leader()
                    .is_some_and(|leader| leader as u32 != pid),
                _ => false,
            }
        }

        fn close(&self) -> io::Result<()> {
            self.closing.store(true, Ordering::SeqCst);
            // Taking the master closes the pty fd; the killed shell's slave
            // close is then what ends the blocked read.
            drop(locked(&self.master).take());
            drop(locked(&self.writer).take());
            Ok(())
        }
    }
}

/// The Windows half: ConPTY with flags 0 (Go-parity), process attached via
/// `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`. Handles sit in atomics swapped to
/// zero so `close` is idempotent and never contends with a blocked `read`.
#[cfg(windows)]
mod win {
    use std::io;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};

    use super::{Options, Pty, TerminalError, broken_pipe};

    mod busy_probe;
    mod ffi;
    mod startup;

    use ffi::{CloseHandle, Coord, CreatePipe, con_api};
    use startup::{EnvBlock, attach_shell};

    const INVALID_HANDLE: isize = -1;

    struct ConHandles {
        input: isize,
        output: isize,
        con_in: isize,
        con_out: isize,
    }

    #[allow(unsafe_code)]
    pub(super) fn spawn(opts: &Options) -> Result<Box<dyn Pty>, TerminalError> {
        let api = con_api().ok_or_else(|| TerminalError::Unsupported {
            detail: "this Windows has no ConPTY API".to_string(),
        })?;
        let mut pipes = ConHandles {
            input: 0,
            output: 0,
            con_in: 0,
            con_out: 0,
        };
        // SAFETY: CreatePipe writes one machine word per out handle; the
        // pointers are valid for the call and nothing is shared afterwards.
        let input_ok =
            unsafe { CreatePipe(&mut pipes.con_in, &mut pipes.input, std::ptr::null_mut(), 0) };
        if input_ok == 0 {
            return Err(start_failed("CreatePipe(input)"));
        }
        let output_ok = unsafe {
            CreatePipe(
                &mut pipes.output,
                &mut pipes.con_out,
                std::ptr::null_mut(),
                0,
            )
        };
        if output_ok == 0 {
            close_pipe(&mut pipes.input);
            close_pipe(&mut pipes.con_in);
            return Err(start_failed("CreatePipe(output)"));
        }
        let size = Coord {
            x: opts.cols as i16,
            y: opts.rows as i16,
        };
        let mut con: isize = 0;
        // SAFETY: the out pointer is live for the call; the pipe ends are
        // kernel handles CreatePseudoConsole only reads. flags 0 keeps Go's
        // behavior — no cursor-query handshake on the output stream.
        let hr = unsafe { (api.create)(size, pipes.con_in, pipes.con_out, 0, &mut con) };
        if hr != 0 {
            close_pipes(&mut pipes);
            return Err(start_failed(format!(
                "CreatePseudoConsole HRESULT {hr:#010x}"
            )));
        }
        let env = EnvBlock::new(&opts.env);
        let pi = match attach_shell(api, con, &opts.shell, &opts.args, &opts.dir, &env) {
            Ok(pi) => pi,
            Err(detail) => {
                // SAFETY: con is the handle CreatePseudoConsole returned.
                unsafe { (api.close_con)(con) };
                close_pipes(&mut pipes);
                return Err(start_failed(detail));
            }
        };
        Ok(Box::new(WinPty {
            con: AtomicIsize::new(con),
            input: AtomicIsize::new(pipes.input),
            output: AtomicIsize::new(pipes.output),
            con_in: AtomicIsize::new(pipes.con_in),
            con_out: AtomicIsize::new(pipes.con_out),
            thread: AtomicIsize::new(pi.thread),
            proc: AtomicIsize::new(pi.process),
            pid: AtomicU32::new(pi.pid),
            closing: AtomicBool::new(false),
        }))
    }

    fn start_failed(detail: impl Into<String>) -> TerminalError {
        TerminalError::StartFailed {
            detail: detail.into(),
        }
    }

    #[allow(unsafe_code)]
    fn close_pipe(handle: &mut isize) {
        if *handle != 0 {
            // SAFETY: the value is a pipe handle this module created.
            unsafe { CloseHandle(*handle) };
            *handle = 0;
        }
    }

    fn close_pipes(pipes: &mut ConHandles) {
        close_pipe(&mut pipes.input);
        close_pipe(&mut pipes.output);
        close_pipe(&mut pipes.con_in);
        close_pipe(&mut pipes.con_out);
    }

    struct WinPty {
        con: AtomicIsize,
        input: AtomicIsize,
        output: AtomicIsize,
        con_in: AtomicIsize,
        con_out: AtomicIsize,
        thread: AtomicIsize,
        // Owned by `wait`: closing it elsewhere would race a blocked
        // WaitForSingleObject into handle reuse.
        proc: AtomicIsize,
        pid: AtomicU32,
        closing: AtomicBool,
    }

    impl WinPty {
        fn handle(slot: &AtomicIsize) -> Result<isize, io::Error> {
            match slot.load(Ordering::SeqCst) {
                0 | INVALID_HANDLE => Err(broken_pipe()),
                h => Ok(h),
            }
        }
    }

    impl Pty for WinPty {
        #[allow(unsafe_code)]
        fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            if self.closing.load(Ordering::SeqCst) {
                return Err(broken_pipe());
            }
            let output = Self::handle(&self.output)?;
            let mut got = 0u32;
            // SAFETY: the pipe handle is one this module created and has not
            // closed (the swap in `close` is what makes `handle` fail after);
            // the buffer is a valid slice ReadFile is told the length of.
            let ok = unsafe {
                ffi::ReadFile(
                    output,
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                // ERROR_BROKEN_PIPE surfaces as BrokenPipe through the
                // raw os code; the pump reads either an error or Ok(0).
                return Err(io::Error::last_os_error());
            }
            Ok(got as usize)
        }

        #[allow(unsafe_code)]
        fn write(&self, data: &[u8]) -> io::Result<()> {
            if self.closing.load(Ordering::SeqCst) {
                return Err(broken_pipe());
            }
            let input = Self::handle(&self.input)?;
            let mut off = 0usize;
            while off < data.len() {
                let mut put = 0u32;
                // SAFETY: same handle discipline as `read`; WriteFile only
                // reads the slice it is handed.
                let ok = unsafe {
                    ffi::WriteFile(
                        input,
                        data[off..].as_ptr(),
                        (data.len() - off).min(u32::MAX as usize) as u32,
                        &mut put,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || put == 0 {
                    return Err(io::Error::last_os_error());
                }
                off += put as usize;
            }
            Ok(())
        }

        #[allow(unsafe_code)]
        fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
            let con = Self::handle(&self.con)?;
            let size = Coord {
                x: cols as i16,
                y: rows as i16,
            };
            // SAFETY: con is the live pseudoconsole handle.
            let hr = unsafe { (con_api().expect("api resolved before spawn").resize)(con, size) };
            if hr != 0 {
                return Err(io::Error::other(format!(
                    "ResizePseudoConsole HRESULT {hr:#010x}"
                )));
            }
            Ok(())
        }

        #[allow(unsafe_code)]
        fn wait(&self) -> io::Result<i32> {
            // Taking the slot is what claims the close on success: any other
            // teardown path must not release the handle mid-wait.
            let proc = self.proc.swap(0, Ordering::SeqCst);
            if proc == 0 {
                return Err(broken_pipe());
            }
            loop {
                // SAFETY: proc is held by this thread alone after the swap.
                let state = unsafe { ffi::WaitForSingleObject(proc, 500) };
                if state == ffi::WAIT_OBJECT_0 {
                    break;
                }
                if state != ffi::WAIT_TIMEOUT {
                    unsafe { CloseHandle(proc) };
                    return Err(io::Error::last_os_error());
                }
                if self.closing.load(Ordering::SeqCst) {
                    // A shell that outlived its console reports the same
                    // -1 Go's canceled wait leaves the caller with.
                    unsafe { CloseHandle(proc) };
                    return Err(broken_pipe());
                }
            }
            let mut code = 0u32;
            let ok = unsafe { ffi::GetExitCodeProcess(proc, &mut code) };
            unsafe { CloseHandle(proc) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(code as i32)
        }

        #[allow(unsafe_code)]
        fn kill(&self) -> io::Result<()> {
            // Go's Kill is Close, relying on ClosePseudoConsole taking the
            // attached process down; TerminateProcess first makes the kill
            // land even if the console teardown is what fails.
            let pid = self.pid.load(Ordering::SeqCst);
            if pid != 0 {
                let proc = unsafe { ffi::OpenProcess(ffi::PROCESS_TERMINATE, 0, pid) };
                if proc != 0 && proc != INVALID_HANDLE {
                    unsafe {
                        ffi::TerminateProcess(proc, 1);
                        CloseHandle(proc);
                    }
                }
            }
            self.close()
        }

        fn busy(&self) -> bool {
            // The console hosts the truth, not the parent chain: an MSYS
            // child is not parented by the bash that forked it.
            match self.pid.load(Ordering::SeqCst) {
                0 => false,
                pid => busy_probe::busy_on(pid, &busy_probe::snapshot()),
            }
        }

        #[allow(unsafe_code)]
        fn close(&self) -> io::Result<()> {
            self.closing.store(true, Ordering::SeqCst);
            // ClosePseudoConsole tears the console down and takes the shell
            // with it; closing our copy of the output writer is what lets a
            // blocked ReadFile return.
            match self.con.swap(0, Ordering::SeqCst) {
                0 => {}
                con => {
                    // SAFETY: con is the live pseudoconsole handle.
                    unsafe { (con_api().expect("api resolved before spawn").close_con)(con) }
                }
            }
            for slot in [
                &self.input,
                &self.output,
                &self.con_in,
                &self.con_out,
                &self.thread,
            ] {
                match slot.swap(0, Ordering::SeqCst) {
                    0 | INVALID_HANDLE => {}
                    // SAFETY: the swap gives this thread sole ownership of a
                    // handle this module created.
                    h => unsafe {
                        CloseHandle(h);
                    },
                }
            }
            Ok(())
        }
    }

    impl Drop for WinPty {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            // Teardown is explicit in the session pump; this only backstops
            // a launcher that never reached it.
            let _ = self.close();
            match self.proc.swap(0, Ordering::SeqCst) {
                0 => {}
                proc => {
                    // SAFETY: only `wait` and here touch the slot, both via
                    // swap, so the handle is closed at most once.
                    unsafe { CloseHandle(proc) };
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn escaped(parts: &[&str]) -> String {
            parts
                .iter()
                .map(|p| startup::escape_arg(p))
                .collect::<Vec<_>>()
                .join(" ")
        }

        #[test]
        fn quoting_follows_go_escape_arg() {
            assert_eq!(startup::escape_arg("plain"), "plain");
            assert_eq!(startup::escape_arg("a b"), "\"a b\"");
            assert_eq!(startup::escape_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
            // Backslash without a space is escaped in place, never wrapped.
            assert_eq!(startup::escape_arg("C:\\dir\\"), "C:\\dir\\");
            assert_eq!(startup::escape_arg("a b\\"), "\"a b\\\\\"");
            assert_eq!(startup::escape_arg("a\"b"), "a\\\"b");
            assert_eq!(startup::escape_arg(""), "\"\"");
            assert_eq!(
                escaped(&["cmd.exe", "/C", "echo hi"]),
                "cmd.exe /C \"echo hi\""
            );
        }

        #[test]
        fn env_block_is_double_terminated_utf16() {
            let opts = Options {
                shell: String::new(),
                args: Vec::new(),
                dir: String::new(),
                env: vec!["A=1".into(), "B=2".into()],
                cols: 0,
                rows: 0,
                name: String::new(),
            };
            let block = EnvBlock::new(&opts.env);
            let text = String::from_utf16(block.units()).expect("built from utf16");
            assert_eq!(text, "A=1\0B=2\0\0");
            assert!(EnvBlock::new(&[]).is_empty());
        }

        #[test]
        fn wide_strings_are_nul_terminated() {
            let w = startup::wide("ab");
            assert_eq!(w, vec![b'a' as u16, b'b' as u16, 0]);
        }
    }
}
