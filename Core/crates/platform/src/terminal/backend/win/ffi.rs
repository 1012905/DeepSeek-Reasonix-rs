//! The kernel32 surface the ConPTY backend needs. The pseudoconsole entry
//! points resolve through `GetProcAddress` so an OS without them yields
//! `Unsupported` instead of a binary that will not load.

use std::ffi::c_void;
use std::sync::OnceLock;

pub(super) const WAIT_OBJECT_0: u32 = 0;
pub(super) const WAIT_TIMEOUT: u32 = 258;
pub(super) const PROCESS_TERMINATE: u32 = 0x0001;

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Coord {
    pub(super) x: i16,
    pub(super) y: i16,
}

pub(super) type FnCreatePseudoConsole =
    unsafe extern "system" fn(Coord, isize, isize, u32, *mut isize) -> i32;
pub(super) type FnResizePseudoConsole = unsafe extern "system" fn(isize, Coord) -> i32;
pub(super) type FnClosePseudoConsole = unsafe extern "system" fn(isize);
pub(super) type FnInitAttrList =
    unsafe extern "system" fn(*mut c_void, u32, u32, *mut usize) -> i32;
pub(super) type FnUpdateAttr = unsafe extern "system" fn(
    *mut c_void,
    u32,
    usize,
    *mut c_void,
    usize,
    *mut usize,
    *mut usize,
) -> i32;

pub(super) struct ConApi {
    pub(super) create: FnCreatePseudoConsole,
    pub(super) resize: FnResizePseudoConsole,
    pub(super) close_con: FnClosePseudoConsole,
    pub(super) init_list: FnInitAttrList,
    pub(super) update_attr: FnUpdateAttr,
}

#[allow(unsafe_code)]
#[link(name = "kernel32")]
unsafe extern "system" {
    pub(super) fn CreatePipe(
        read: *mut isize,
        write: *mut isize,
        security: *mut c_void,
        size: u32,
    ) -> i32;
    pub(super) fn CloseHandle(handle: isize) -> i32;
    pub(super) fn ReadFile(
        handle: isize,
        buffer: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    pub(super) fn WriteFile(
        handle: isize,
        buffer: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    pub(super) fn WaitForSingleObject(handle: isize, ms: u32) -> u32;
    pub(super) fn GetExitCodeProcess(handle: isize, code: *mut u32) -> i32;
    pub(super) fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> isize;
    pub(super) fn TerminateProcess(process: isize, exit_code: u32) -> i32;
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetProcAddress(module: isize, name: *const i8) -> Option<unsafe extern "system" fn()>;
}

/// The five entry points Go's lazy procs check before a start is attempted.
pub(super) fn con_api() -> Option<&'static ConApi> {
    static API: OnceLock<Option<ConApi>> = OnceLock::new();
    API.get_or_init(load).as_ref()
}

#[allow(unsafe_code)]
fn load() -> Option<ConApi> {
    let module_name: Vec<u16> = "kernel32"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: the pointer is a nul-terminated wide literal; a null module is
    // checked before anything is looked up in it.
    let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
    if module == 0 {
        return None;
    }
    Some(ConApi {
        create: resolve(module, b"CreatePseudoConsole\0")?,
        resize: resolve(module, b"ResizePseudoConsole\0")?,
        close_con: resolve(module, b"ClosePseudoConsole\0")?,
        init_list: resolve(module, b"InitializeProcThreadAttributeList\0")?,
        update_attr: resolve(module, b"UpdateProcThreadAttribute\0")?,
    })
}

#[allow(unsafe_code)]
fn resolve<T: Copy>(module: isize, name: &[u8]) -> Option<T> {
    // SAFETY: GetProcAddress returns null or the export named; every call
    // site asks for a `unsafe extern "system" fn` alias of its real
    // signature, and fn pointers are all one machine word.
    let found = unsafe { GetProcAddress(module, name.as_ptr().cast::<i8>()) }?;
    let address = found as *const c_void;
    if std::mem::size_of::<T>() != std::mem::size_of::<*const c_void>() {
        return None;
    }
    // SAFETY: size equality was just checked and T is a fn-pointer alias of
    // the export's signature.
    Some(unsafe { std::mem::transmute_copy(&address) })
}
