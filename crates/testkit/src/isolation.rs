//! User-state isolation for test binaries
//! (reference: internal/base/testenv/home.go).
//!
//! The guard redirects the user-scoped paths to a disposable home and clears
//! the inherited explicit path overrides, so a test never reads or writes the
//! machine's own configuration.
//!
//! The environment is process-wide, so the guard is installed once per test
//! binary, before the test threads start: the standard library's environment
//! mutators are unsafe for exactly that reason.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::testscope::{self, HomeScope};

/// The variables the isolation clears: an inherited explicit root would
/// point the test back at the machine's own state.
const CLEARED: [&str; 3] = [
    "REASONIX_HOME",
    "REASONIX_STATE_HOME",
    "REASONIX_CACHE_HOME",
];

/// The prefix of the disposable home.
const HOME_PREFIX: &str = ".reasonix-test-home-";

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A disposable user-state home, installed for the life of the guard.
#[derive(Debug)]
pub struct Isolation {
    home: PathBuf,
    saved: Vec<(String, Option<OsString>)>,
    scope: Option<HomeScope>,
}

impl Isolation {
    /// The disposable home the guard installed.
    pub fn home(&self) -> &Path {
        &self.home
    }
}

impl Drop for Isolation {
    fn drop(&mut self) {
        drop(self.scope.take());
        for (key, value) in self.saved.drain(..) {
            match value {
                Some(value) => set_env(&key, &value),
                None => remove_env(&key),
            }
        }
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// Redirects the user-scoped paths to a disposable home.
///
/// The home is created under the machine's own home directory, and under the
/// system temporary directory when that is not writable.
pub fn isolate_user_state() -> io::Result<Isolation> {
    let original = user_home_dir();
    let home = match original.as_deref() {
        Some(original) => match create_temp_dir(original, HOME_PREFIX) {
            Ok(home) => home,
            Err(_) => create_temp_dir(std::env::temp_dir().as_path(), HOME_PREFIX)?,
        },
        None => create_temp_dir(std::env::temp_dir().as_path(), HOME_PREFIX)?,
    };

    let mut saved: Vec<(String, Option<OsString>)> = Vec::new();
    for (key, value) in redirects(&home) {
        remember(&mut saved, key);
        set_env(key, value.as_os_str());
    }
    for key in CLEARED {
        remember(&mut saved, key);
        remove_env(key);
    }

    let scope = testscope::install_home(home.to_string_lossy().into_owned());
    Ok(Isolation {
        home,
        saved,
        scope: Some(scope),
    })
}

/// Installs the isolation for the life of the test binary.
///
/// The guard is leaked on purpose: the environment it holds must stay in
/// place while the tests run.
pub fn install_isolated_user_state() -> io::Result<&'static Isolation> {
    let isolation = isolate_user_state()?;
    Ok(Box::leak(Box::new(isolation)))
}

/// The paths the isolation points at the disposable home.
fn redirects(home: &Path) -> Vec<(&'static str, PathBuf)> {
    vec![
        ("HOME", home.to_path_buf()),
        ("USERPROFILE", home.to_path_buf()),
        ("REASONIX_TEST_HOME", home.to_path_buf()),
        ("XDG_CONFIG_HOME", home.join(".config")),
        ("XDG_CACHE_HOME", home.join(".cache")),
        ("XDG_STATE_HOME", home.join(".local").join("state")),
        ("AppData", home.join("AppData").join("Roaming")),
        ("LocalAppData", home.join("AppData").join("Local")),
    ]
}

/// The machine's own home directory.
fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// Creates a directory with a unique name under parent.
fn create_temp_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    let mut last = io::Error::other("no temporary directory candidate was free");
    for _ in 0..64 {
        let candidate = parent.join(format!(
            "{prefix}{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                restrict_to_owner(&candidate);
                return Ok(candidate);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => last = err,
            Err(err) => return Err(err),
        }
    }
    Err(last)
}

/// Narrows a directory to its owner where the platform has such a mode.
fn restrict_to_owner(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Records the current value of a variable before it is changed.
fn remember(saved: &mut Vec<(String, Option<OsString>)>, key: &str) {
    if saved.iter().any(|(name, _)| name == key) {
        return;
    }
    saved.push((key.to_string(), std::env::var_os(key)));
}

#[allow(unsafe_code)]
fn set_env(key: &str, value: &OsStr) {
    // SAFETY: the guard owns the process environment for the whole test
    // binary, and it is installed before the test threads start.
    unsafe { std::env::set_var(key, value) }
}

#[allow(unsafe_code)]
fn remove_env(key: &str) {
    // SAFETY: the guard owns the process environment for the whole test
    // binary, and it is installed before the test threads start.
    unsafe { std::env::remove_var(key) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The environment is process-wide, so the cases take turns.
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn the_isolation_redirects_the_user_scoped_paths() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let isolation = isolate_user_state().unwrap();
        let home = isolation.home().to_path_buf();
        assert!(home.is_dir());
        assert_eq!(std::env::var("HOME").unwrap(), home.to_string_lossy());
        assert_eq!(
            std::env::var("USERPROFILE").unwrap(),
            home.to_string_lossy()
        );
        assert_eq!(
            std::env::var("REASONIX_TEST_HOME").unwrap(),
            home.to_string_lossy()
        );
        assert_eq!(
            std::env::var("XDG_CONFIG_HOME").unwrap(),
            home.join(".config").to_string_lossy()
        );
        assert_eq!(
            std::env::var("XDG_CACHE_HOME").unwrap(),
            home.join(".cache").to_string_lossy()
        );
        assert_eq!(
            std::env::var("XDG_STATE_HOME").unwrap(),
            home.join(".local").join("state").to_string_lossy()
        );
        assert_eq!(
            std::env::var("AppData").unwrap(),
            home.join("AppData").join("Roaming").to_string_lossy()
        );
        assert_eq!(
            std::env::var("LocalAppData").unwrap(),
            home.join("AppData").join("Local").to_string_lossy()
        );
    }

    #[test]
    fn the_isolation_clears_the_inherited_root_overrides() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        set_env("REASONIX_HOME", OsStr::new("/inherited/home"));
        set_env("REASONIX_STATE_HOME", OsStr::new("/inherited/state"));
        set_env("REASONIX_CACHE_HOME", OsStr::new("/inherited/cache"));
        let isolation = isolate_user_state().unwrap();
        assert!(std::env::var_os("REASONIX_HOME").is_none());
        assert!(std::env::var_os("REASONIX_STATE_HOME").is_none());
        assert!(std::env::var_os("REASONIX_CACHE_HOME").is_none());
        drop(isolation);
        assert_eq!(std::env::var("REASONIX_HOME").unwrap(), "/inherited/home");
        assert_eq!(
            std::env::var("REASONIX_STATE_HOME").unwrap(),
            "/inherited/state"
        );
        assert_eq!(
            std::env::var("REASONIX_CACHE_HOME").unwrap(),
            "/inherited/cache"
        );
        for key in CLEARED {
            remove_env(key);
        }
    }

    #[test]
    fn the_isolation_installs_the_test_scope_home() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let isolation = isolate_user_state().unwrap();
        assert_eq!(
            testscope::home(),
            isolation.home().to_string_lossy().into_owned()
        );
    }

    #[test]
    fn releasing_the_isolation_removes_the_home() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let home = {
            let isolation = isolate_user_state().unwrap();
            isolation.home().to_path_buf()
        };
        assert!(!home.exists());
    }
}
