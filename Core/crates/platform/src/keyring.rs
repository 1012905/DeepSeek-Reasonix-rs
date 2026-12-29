//! Per-OS credential backend behind the legacy-keyring probe seam
//! (PATHS-012, CONFIG-020).
//!
//! Windows reads the Credential Manager through advapi32. Only
//! `ERROR_NOT_FOUND` is a confirmed absence; any other refusal — including
//! `ERROR_NO_SUCH_LOGON_SESSION`, where the store exists but this session
//! cannot open it — answers [`KeyringState::Unavailable`], so a refused lookup
//! never writes a migration marker.
//!
//! The macOS keychain and the Linux Secret Service backends run the platform's
//! own credential tool as a bounded subprocess (`docs/adr/0009-keyring-backends.md`).
//! Every argv, env, and stdin byte of that call is decided by a pure constructor,
//! so a host that cannot run the tool still decides its table. A tool that is
//! missing, refused, or stopped answers [`KeyringState::Unavailable`] rather than
//! [`KeyringState::Absent`], and migration keeps retrying instead of declaring the
//! secret gone. Only a platform with no backend compiled in answers unconditionally.

/// The keyring service the reference stores Reasonix secrets under.
pub const SERVICE: &str = "reasonix";

/// One probe's outcome. Only `Absent` may write a migration-done marker;
/// `Unavailable` leaves the key unmarked so the next launch retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringState {
    /// The secret was present, with its value.
    Found(String),
    /// The store answered and held no entry for the account.
    Absent,
    /// The store could not be reached or refused the lookup.
    Unavailable,
}

/// One credential-tool run, decided before anything spawns.
///
/// Deliberately not `Debug`: `argv` and `stdin` carry secret material for a write.
#[derive(Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The program, as the OS resolves it.
    pub program: &'static str,
    /// The argument vector. A secret is never in it.
    pub argv: Vec<String>,
    /// `NAME=value` pairs, allow-listed: the child inherits nothing ambient.
    pub env: Vec<String>,
    /// The payload for the child's stdin, which is where a secret travels.
    pub stdin: Option<Vec<u8>>,
}

/// What a credential tool answered, as bytes. No verdict is taken here.
///
/// Deliberately not `Debug`: `stdout` is a secret for a successful read.
#[derive(Clone, PartialEq, Eq)]
pub struct ToolReply {
    /// The exit code, or `None` when the OS reported only a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The deadline stopped the child, so its answer says nothing about the store.
    pub stopped: bool,
}

/// The seam every subprocess backend runs through, so a host that cannot start
/// the tool still drives its decision table (the same reason `wsl::list` takes a
/// runner).
pub trait CredentialRunner: Send + Sync {
    /// Runs one call, or answers `None` when the process never started.
    fn run(&self, call: &Invocation) -> Option<ToolReply>;
}

/// One child's bound. `reasonix-config` gives the whole migration batch one
/// second and checks it before each key, so a stuck tool can overrun that budget
/// by at most this much.
const PROBE_BUDGET: std::time::Duration = std::time::Duration::from_millis(900);

/// The production runner.
pub struct SystemRunner;

impl CredentialRunner for SystemRunner {
    fn run(&self, call: &Invocation) -> Option<ToolReply> {
        // The bounded child is the one this crate already has; `env` is explicit,
        // so the spawn clears the environment and re-adds only the locators.
        let spawned = crate::git::spawn(
            call.program,
            "",
            &call.argv,
            &call.env,
            call.stdin.as_deref(),
            Some(std::time::Instant::now() + PROBE_BUDGET),
        )
        .ok()?;
        Some(ToolReply {
            code: spawned.code,
            stdout: spawned.stdout,
            stderr: spawned.stderr,
            stopped: spawned.stopped,
        })
    }
}

/// The only ambient names a credential tool is handed: the session-bus locator
/// `secret-tool` dials, and the home and display `security(1)` resolves a
/// keychain through. A deny-list would let a provider key cross.
const FORWARDED_ENV: [&str; 4] = [
    "DBUS_SESSION_BUS_ADDRESS",
    "DISPLAY",
    "HOME",
    "XDG_RUNTIME_DIR",
];

/// Projects an environment snapshot onto [`FORWARDED_ENV`] and pins the message
/// locale, because the not-found verdict is read from the tool's English prose.
/// Pure, so the drop list is decidable on any host.
pub fn tool_env(ambient: &[String]) -> Vec<String> {
    let mut env: Vec<String> = ambient
        .iter()
        .filter(|entry| {
            FORWARDED_ENV.contains(&entry.split('=').next().unwrap_or_default())
        })
        .cloned()
        .collect();
    env.push("LC_ALL=C".to_owned());
    env
}

/// Probes the shared [`SERVICE`] entry for one legacy env key.
pub fn probe(account: &str) -> KeyringState {
    probe_service(SERVICE, account)
}

/// Probes an explicit service/account pair. Kept for tests and a future
/// per-provider service split.
pub fn probe_service(service: &str, account: &str) -> KeyringState {
    let account = account.trim();
    if account.is_empty() {
        return KeyringState::Absent;
    }
    #[cfg(windows)]
    {
        windows::read(service, account)
    }
    #[cfg(target_os = "macos")]
    {
        macos::probe(&SystemRunner, service, account)
    }
    #[cfg(target_os = "linux")]
    {
        linux::probe(&SystemRunner, service, account)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = service;
        KeyringState::Unavailable
    }
}

/// Seeds one real credential for a migration test. Hidden: production code
/// writes secrets through the credential store, never through the probe helper.
/// Gated to tests (`cfg(test)`) and the `keyring-test` feature.
#[cfg(any(test, feature = "keyring-test"))]
#[doc(hidden)]
pub fn store_for_test(account: &str, secret: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        windows::store(SERVICE, account, secret)
    }
    #[cfg(target_os = "macos")]
    {
        macos::store(&SystemRunner, SERVICE, account, secret)
    }
    #[cfg(target_os = "linux")]
    {
        linux::store(&SystemRunner, SERVICE, account, secret)
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = (account, secret);
        Err("no credential store backend is compiled into this build".to_owned())
    }
}

/// Removes a credential seeded by [`store_for_test`]. A missing entry is benign.
#[cfg(any(test, feature = "keyring-test"))]
#[doc(hidden)]
pub fn erase_for_test(account: &str) {
    #[cfg(windows)]
    {
        windows::erase(SERVICE, account);
    }
    #[cfg(target_os = "macos")]
    {
        let _ = macos::erase(&SystemRunner, SERVICE, account);
    }
    #[cfg(target_os = "linux")]
    {
        let _ = linux::erase(&SystemRunner, SERVICE, account);
    }
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = account;
    }
}

/// The macOS keychain backend. Public and built on every host so its argv,
/// decoding, and verdict table stay testable where no keychain exists.
pub mod macos;
/// The Linux Secret Service backend, with the same reason for being public.
pub mod linux;

#[cfg(windows)]
mod windows {
    use super::KeyringState;

    const CRED_TYPE_GENERIC: u32 = 1;
    #[allow(dead_code)] // read by store(), which is test or keyring-test only
    const CRED_PERSIST_ENTERPRISE: u32 = 3;
    const ERROR_NOT_FOUND: u32 = 1168;

    #[repr(C)]
    struct FileTime {
        dw_low: u32,
        dw_high: u32,
    }

    #[repr(C)]
    struct CredentialW {
        flags: u32,
        kind: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: FileTime,
        blob_size: u32,
        blob: *mut u8,
        persist: u32,
        attr_count: u32,
        attributes: *mut core::ffi::c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }

    #[allow(unsafe_code)]
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredReadW(target: *const u16, kind: u32, flags: u32, out: *mut *mut CredentialW) -> i32;
        #[allow(dead_code)] // store() roundtrip, test or keyring-test only
        fn CredWriteW(cred: *const CredentialW, flags: u32) -> i32;
        #[allow(dead_code)] // erase() cleanup, test or keyring-test only
        fn CredDeleteW(target: *const u16, kind: u32, flags: u32) -> i32;
        fn CredFree(buf: *const core::ffi::c_void);
    }

    #[allow(unsafe_code)]
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLastError() -> u32;
    }

    fn wide(value: &str) -> Vec<u16> {
        let mut wide: Vec<u16> = value.encode_utf16().collect();
        wide.push(0);
        wide
    }

    fn target(service: &str, account: &str) -> String {
        format!("{service}:{account}")
    }

    #[allow(unsafe_code)]
    pub fn read(service: &str, account: &str) -> KeyringState {
        let target = wide(&target(service, account));
        let mut cred: *mut CredentialW = core::ptr::null_mut();
        // SAFETY: `target` outlives the call; `cred` receives an owned pointer
        // that must be released with `CredFree`.
        let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) };
        if ok == 0 {
            // SAFETY: the thread-local last error is readable after a failed call.
            let err = unsafe { GetLastError() };
            return classify_read_error(err);
        }
        // SAFETY: `cred` is non-null and owned until `CredFree`; the blob slice
        // points into it and is copied before release.
        let blob = unsafe { core::slice::from_raw_parts((*cred).blob, (*cred).blob_size as usize) };
        let value = String::from_utf8_lossy(blob).into_owned();
        // SAFETY: releases the credential owned by the successful read.
        unsafe { CredFree(cred as *const core::ffi::c_void) };
        if value.trim().is_empty() {
            KeyringState::Absent
        } else {
            KeyringState::Found(value)
        }
    }

    /// Only `ERROR_NOT_FOUND` is a confirmed absence. A logon-session failure
    /// means the store is there but this session cannot read it: retry, never
    /// mark the key absent.
    pub(super) fn classify_read_error(code: u32) -> KeyringState {
        if code == ERROR_NOT_FOUND {
            KeyringState::Absent
        } else {
            KeyringState::Unavailable
        }
    }

    #[cfg(any(test, feature = "keyring-test"))]
    #[allow(unsafe_code)]
    pub(crate) fn store(service: &str, account: &str, secret: &str) -> Result<(), String> {
        let mut target = wide(&target(service, account));
        let mut user = wide(account);
        let mut blob = secret.as_bytes().to_vec();
        let cred = CredentialW {
            flags: 0,
            kind: CRED_TYPE_GENERIC,
            target_name: target.as_mut_ptr(),
            comment: core::ptr::null_mut(),
            last_written: FileTime {
                dw_low: 0,
                dw_high: 0,
            },
            blob_size: blob.len() as u32,
            blob: blob.as_mut_ptr(),
            persist: CRED_PERSIST_ENTERPRISE,
            attr_count: 0,
            attributes: core::ptr::null_mut(),
            target_alias: core::ptr::null_mut(),
            user_name: user.as_mut_ptr(),
        };
        // SAFETY: `target`, `user`, and `blob` outlive the call; the credential
        // copies what it needs.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok == 0 {
            // SAFETY: readable after a failed write.
            Err(format!("credential write failed: {}", unsafe {
                GetLastError()
            }))
        } else {
            Ok(())
        }
    }

    #[cfg(any(test, feature = "keyring-test"))]
    #[allow(unsafe_code)]
    pub(crate) fn erase(service: &str, account: &str) {
        let target = wide(&target(service, account));
        // SAFETY: `target` outlives the call; deletion of a missing entry is a
        // benign failure the caller ignores.
        unsafe { CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_not_found_is_an_absent_verdict() {
        assert_eq!(windows::classify_read_error(1168), KeyringState::Absent);
        // ERROR_NO_SUCH_LOGON_SESSION (1312): the store exists but this
        // session cannot open it. Reporting Absent here would write a false
        // marker and lose the legacy secret.
        assert_eq!(
            windows::classify_read_error(1312),
            KeyringState::Unavailable
        );
        assert_eq!(windows::classify_read_error(5), KeyringState::Unavailable);
    }

    #[cfg(windows)]
    #[test]
    fn windows_credential_roundtrip_skips_when_the_store_refuses() {
        let account = format!("reasonix-probe-test-{}", std::process::id());
        windows::erase(SERVICE, &account);
        match windows::store(SERVICE, &account, "probe-secret") {
            Ok(()) => {
                assert_eq!(
                    probe(&account),
                    KeyringState::Found("probe-secret".to_owned())
                );
                windows::erase(SERVICE, &account);
                assert_eq!(probe(&account), KeyringState::Absent);
            }
            Err(error) => {
                // No reachable Credential Manager on this machine (headless or
                // denied): skip rather than fake a pass.
                eprintln!("skipping Windows keyring roundtrip: {error}");
            }
        }
    }

    /// The arm a build with no backend compiled in takes. Re-scoped from
    /// `cfg(not(windows))` when the macOS and Linux backends landed, so this says
    /// what is still true: an unported OS answers `Unavailable`, never `Absent`.
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    #[test]
    fn an_unported_platform_probe_reports_the_store_unavailable() {
        assert_eq!(probe("ANY_KEY"), KeyringState::Unavailable);
    }

    /// A credential tool that is not on the box is the case every OS can reach:
    /// the process never started, so nothing was answered.
    #[test]
    fn a_tool_that_never_started_is_never_an_absence() {
        struct Absent;
        impl CredentialRunner for Absent {
            fn run(&self, _call: &Invocation) -> Option<ToolReply> {
                None
            }
        }
        assert_eq!(
            macos::probe(&Absent, SERVICE, "RELAY_KEY"),
            KeyringState::Unavailable
        );
        assert_eq!(
            linux::probe(&Absent, SERVICE, "RELAY_KEY"),
            KeyringState::Unavailable
        );
        assert_eq!(
            macos::erase(&Absent, SERVICE, "RELAY_KEY"),
            KeyringState::Unavailable
        );
        assert_eq!(
            linux::erase(&Absent, SERVICE, "RELAY_KEY"),
            KeyringState::Unavailable
        );
        assert!(macos::store(&Absent, SERVICE, "RELAY_KEY", "sk").is_err());
        assert!(linux::store(&Absent, SERVICE, "RELAY_KEY", "sk").is_err());
    }

    /// The blank-account rule is taken before a backend runs, on every OS.
    #[test]
    fn a_blank_account_is_absent_before_any_backend_runs() {
        assert_eq!(probe("   "), KeyringState::Absent);
        assert_eq!(probe_service(SERVICE, ""), KeyringState::Absent);
    }
}
