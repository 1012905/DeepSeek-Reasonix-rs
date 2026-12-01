//! What the shell stated about itself (docs/contracts/host.md §6.6): none of it
//! is answerable from this process, because the executable here is a resource
//! inside the application and the process holding that application open is the
//! one that spawned this.
//!
//! The guards are the gate: a launch that stated no version owns no install, and
//! a launch that did not state all three owns no update capability, so the
//! routes are not registered for a host that cannot name what it would replace.

use std::path::{Path, PathBuf};

use crate::args;

/// The shell's own account of which build is running and where it lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellIdentity {
    pub version: String,
    pub exe: PathBuf,
    pub pid: i64,
    pub logs_dir: PathBuf,
}

/// Which build is running and where it lives. The update machine resolves its
/// layout from the stated application and never from this process's own file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatedInstall {
    pub version: String,
    pub application_dir: PathBuf,
}

impl ShellIdentity {
    pub fn from_args(parsed: &args::Args) -> Self {
        Self {
            version: parsed.studio_version.clone(),
            exe: parsed.studio_app.clone(),
            pid: parsed.studio_app_pid,
            logs_dir: logs_dir_of(&parsed.crash_dir),
        }
    }

    /// Everything an update would have to name: the build, the application, and
    /// the process holding it open.
    pub fn stated(&self) -> bool {
        !self.version.trim().is_empty() && !self.exe.as_os_str().is_empty() && self.pid > 0
    }

    /// A launch that named no version gets no install, so the version routes
    /// refuse by name rather than answering for a build nobody claimed.
    pub fn install(&self) -> Option<StatedInstall> {
        if self.version.trim().is_empty() {
            return None;
        }
        Some(StatedInstall {
            version: self.version.clone(),
            application_dir: self.exe.parent()?.to_path_buf(),
        })
    }
}

/// The shell's logs directory: the crash directory it passed is the `crash`
/// folder inside it (Go `logsDirOf`).
pub fn logs_dir_of(crash_dir: &Path) -> PathBuf {
    if crash_dir.to_string_lossy().trim().is_empty() {
        return PathBuf::new();
    }
    crash_dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(version: &str, exe: &str, pid: i64) -> ShellIdentity {
        ShellIdentity {
            version: version.to_string(),
            exe: PathBuf::from(exe),
            pid,
            logs_dir: PathBuf::new(),
        }
    }

    #[test]
    fn a_host_that_cannot_name_the_application_states_nothing() {
        let app = if cfg!(windows) {
            "C:\\apps\\studio\\Reasonix.exe"
        } else {
            "/apps/studio/reasonix"
        };
        for (name, shell) in [
            ("everything", identity("", "", 0)),
            ("version only", identity("2.10.0", "", 0)),
            ("exe only", identity("", app, 0)),
            ("pid only", identity("", "", 4242)),
            ("no process", identity("2.10.0", app, 0)),
            ("a blank version", identity("   ", app, 4242)),
        ] {
            assert!(
                !shell.stated(),
                "{name} named a capability it cannot honour"
            );
        }
        assert!(identity("2.10.0", app, 4242).stated());
    }

    #[test]
    fn no_version_no_install() {
        let app = if cfg!(windows) {
            "C:\\apps\\studio\\Reasonix.exe"
        } else {
            "/apps/studio/reasonix"
        };
        assert_eq!(identity("", app, 4242).install(), None);
        assert_eq!(identity("  ", app, 4242).install(), None);
    }

    #[test]
    fn the_install_layout_follows_the_stated_application() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/host-shell");
        let app = dir.join("Reasonix Studio.exe");
        let shell = identity("2.10.0", &app.to_string_lossy(), 4242);
        let install = shell.install().expect("a stated build owns an install");
        assert_eq!(install.version, "2.10.0");
        assert_eq!(install.application_dir, dir);
        // This process is a resource inside the application, not the application:
        // an update applied against its own directory would swap the wrong tree.
        let here = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        assert_ne!(
            here,
            Some(install.application_dir.clone()),
            "the layout was read off this binary, not the shell's"
        );
    }

    #[test]
    fn the_logs_directory_is_where_the_crash_folder_lives() {
        let crash = Path::new(if cfg!(windows) {
            "C:/Users/x/AppData/Roaming/Reasonix/logs/crash"
        } else {
            "/Users/x/Library/Logs/Reasonix/crash"
        });
        assert_eq!(logs_dir_of(crash), crash.parent().unwrap());
        assert_eq!(logs_dir_of(Path::new("")), PathBuf::new());
    }
}
