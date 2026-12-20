//! Attaching a shell to the pseudoconsole: the command line quoting, the
//! environment block, and the `EXTENDED_STARTUPINFO_PRESENT` process spawn —
//! one shape with Go's conpty library, which passes the console through a
//! `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` entry.

use std::ffi::c_void;
use std::io;

use super::ffi::ConApi;

pub(super) fn escape_arg(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return "\"\"".to_string();
    }
    // Go's syscall.EscapeArg: only these four bytes force escaping at all.
    if !bytes
        .iter()
        .any(|b| matches!(b, b'"' | b'\\' | b' ' | b'\t'))
    {
        return s.to_string();
    }
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len() + 2);
    append_escaped(&mut out, bytes);
    String::from_utf8(out).expect("only verbatim bytes of the input were added")
}

/// Byte-for-byte the quoting of Go's `syscall.appendEscapeArg`: a backslash
/// run before a quote is doubled then escaped (2N+1); a run at the end of a
/// quoted word is doubled (2N).
fn append_escaped(b: &mut Vec<u8>, s: &[u8]) {
    let needs_backslash = s.iter().any(|c| matches!(c, b'"' | b'\\'));
    let has_space = s.iter().any(|c| *c == b' ' || *c == b'\t');
    if !needs_backslash {
        b.push(b'"');
        b.extend_from_slice(s);
        b.push(b'"');
        return;
    }
    if has_space {
        b.push(b'"');
    }
    let mut slashes = 0usize;
    for c in s {
        match c {
            b'\\' => slashes += 1,
            b'"' => {
                for _ in 0..slashes {
                    b.push(b'\\');
                }
                b.push(b'\\');
            }
            _ => slashes = 0,
        }
        b.push(*c);
    }
    if has_space {
        for _ in 0..slashes {
            b.push(b'\\');
        }
        b.push(b'"');
    }
}

pub(super) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// The `CREATE_UNICODE_ENVIRONMENT` block: NUL-joined entries, NUL-terminated.
pub(super) struct EnvBlock(Vec<u16>);

impl EnvBlock {
    pub(super) fn new(entries: &[String]) -> Self {
        let mut block = Vec::new();
        for entry in entries {
            block.extend(entry.encode_utf16());
            block.push(0);
        }
        if !block.is_empty() {
            block.push(0);
        }
        Self(block)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(test)]
    pub(super) fn units(&self) -> &[u16] {
        &self.0
    }

    fn ptr(&self) -> *const u16 {
        if self.is_empty() {
            std::ptr::null()
        } else {
            self.0.as_ptr()
        }
    }
}

#[repr(C)]
pub(super) struct ProcessInformation {
    pub(super) process: isize,
    pub(super) thread: isize,
    pub(super) pid: u32,
    pub(super) tid: u32,
}

#[repr(C)]
struct StartupInfoW {
    cb: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    x: u32,
    y: u32,
    x_size: u32,
    y_size: u32,
    x_count_chars: u32,
    y_count_chars: u32,
    fill_attribute: u32,
    flags: u32,
    show_window: u16,
    reserved1: u16,
    cb_reserved2: u32,
    reserved2: *mut u8,
    std_input: isize,
    std_output: isize,
    std_error: isize,
}

#[repr(C)]
struct StartupInfoExW {
    base: StartupInfoW,
    attribute_list: *mut c_void,
}

const PSEUDOCONSOLE_ATTRIBUTE: usize = 0x20016;
const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;
const STARTF_USESTDHANDLES: u32 = 0x0000_0100;

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn DeleteProcThreadAttributeList(list: *mut c_void);
    fn CreateProcessW(
        app: *const u16,
        command_line: *mut u16,
        process_security: *mut c_void,
        thread_security: *mut c_void,
        inherit_handles: i32,
        flags: u32,
        environment: *const u16,
        current_dir: *const u16,
        startup_info: *const c_void,
        process_info: *mut ProcessInformation,
    ) -> i32;
}

/// Builds the command line the way Go's pty_windows does — every part
/// escaped, joined with spaces — and spawns the shell attached to `con`.
#[allow(unsafe_code)]
pub(super) fn attach_shell(
    api: &ConApi,
    con: isize,
    shell: &str,
    args: &[String],
    dir: &str,
    env: &EnvBlock,
) -> Result<ProcessInformation, String> {
    let mut parts: Vec<&str> = Vec::with_capacity(args.len() + 1);
    parts.push(shell);
    parts.extend(args.iter().map(String::as_str));
    let line = parts
        .iter()
        .map(|p| escape_arg(p))
        .collect::<Vec<_>>()
        .join(" ");
    let mut command_line = wide(&line);
    let dir_wide = wide(dir);
    let mut list = AttributeList::new(api)?;
    list.attach(api, con)?;
    let ex = StartupInfoExW {
        base: StartupInfoW {
            // Go's cb: sizeof(STARTUPINFOW) + sizeof(attribute-list pointer).
            cb: (std::mem::size_of::<StartupInfoW>() + std::mem::size_of::<*mut c_void>()) as u32,
            reserved: std::ptr::null_mut(),
            desktop: std::ptr::null_mut(),
            title: std::ptr::null_mut(),
            x: 0,
            y: 0,
            x_size: 0,
            y_size: 0,
            x_count_chars: 0,
            y_count_chars: 0,
            fill_attribute: 0,
            flags: STARTF_USESTDHANDLES,
            show_window: 0,
            reserved1: 0,
            cb_reserved2: 0,
            reserved2: std::ptr::null_mut(),
            // Explicitly invalid: zero-valued fields would inherit whatever
            // stdio the host process was started with.
            std_input: -1,
            std_output: -1,
            std_error: -1,
        },
        attribute_list: list.ptr(),
    };
    let mut flags = EXTENDED_STARTUPINFO_PRESENT;
    if !env.is_empty() {
        flags |= CREATE_UNICODE_ENVIRONMENT;
    }
    let mut pi = ProcessInformation {
        process: 0,
        thread: 0,
        pid: 0,
        tid: 0,
    };
    // SAFETY: every pointer outlives the call; `command_line` is writable
    // because CreateProcess rewrites it; the structs are the documented
    // layouts, sized by `cb`.
    let ok = unsafe {
        CreateProcessW(
            std::ptr::null(),
            command_line.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
            flags,
            env.ptr(),
            if dir.is_empty() {
                std::ptr::null()
            } else {
                dir_wide.as_ptr()
            },
            std::ptr::addr_of!(ex).cast::<c_void>(),
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!("CreateProcessW: {}", io::Error::last_os_error()));
    }
    Ok(pi)
}

struct AttributeList {
    buffer: Vec<usize>,
}

impl AttributeList {
    #[allow(unsafe_code)]
    fn new(api: &ConApi) -> Result<Self, String> {
        let mut size = 0usize;
        // SAFETY: the sizing call writes only `size`; a null list is the
        // documented way to ask for the buffer length.
        let _sizing = unsafe { (api.init_list)(std::ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err("InitializeProcThreadAttributeList sizing".to_string());
        }
        // usize units keep the list aligned; one spare word covers rounding.
        let mut buffer: Vec<usize> = vec![0usize; size / std::mem::size_of::<usize>() + 2];
        // SAFETY: the buffer outlives every use of this list and is larger
        // than the size the kernel asked for.
        let ok = unsafe { (api.init_list)(buffer.as_mut_ptr().cast::<c_void>(), 1, 0, &mut size) };
        if ok == 0 {
            return Err(format!(
                "InitializeProcThreadAttributeList: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(Self { buffer })
    }

    fn ptr(&mut self) -> *mut c_void {
        self.buffer.as_mut_ptr().cast::<c_void>()
    }

    #[allow(unsafe_code)]
    fn attach(&mut self, api: &ConApi, con: isize) -> Result<(), String> {
        // SAFETY: the list was initialized at this pointer; the value is the
        // HPCON by its documented encoding (pointer-sized, size given).
        let ok = unsafe {
            (api.update_attr)(
                self.ptr(),
                0,
                PSEUDOCONSOLE_ATTRIBUTE,
                con as *mut c_void,
                std::mem::size_of::<isize>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(format!(
                "UpdateProcThreadAttribute: {}",
                io::Error::last_os_error()
            ));
        }
        Ok(())
    }
}

impl Drop for AttributeList {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the buffer backs a list initialized in `new`, and the
        // owning spawn call is done with it.
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_leaves_plain_words_alone() {
        assert_eq!(escape_arg("/C"), "/C");
        assert_eq!(escape_arg("echo\\path"), "echo\\path");
    }
}
