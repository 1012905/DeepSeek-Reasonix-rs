//! What the shell stated about itself (docs/contracts/host.md §6.6): none of it
//! is answerable from this process, because the executable here is a resource
//! inside the application and the process holding that application open is the
//! one that spawned this.
//!
//! The guard is the gate: a launch that did not state all three of its build,
//! its application, and that process owns no update capability, so the hub
//! registers no install routes for a host that cannot name what it would
//! replace.

use std::path::PathBuf;

use reasonix_assembly::host::HostInstall;

use crate::args;

/// The shell's own account of which build is running and where it lives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellIdentity {
    pub version: String,
    pub exe: PathBuf,
    pub pid: i64,
}

impl ShellIdentity {
    pub fn from_args(parsed: &args::Args) -> Self {
        Self {
            version: parsed.studio_version.clone(),
            exe: parsed.studio_app.clone(),
            pid: parsed.studio_app_pid,
        }
    }

    /// The install/update capability this launch owns. Go `studioUpdateHost`:
    /// nil unless version, executable, and pid are all stated, and its layout
    /// is the stated application's, never this process's own file.
    pub fn update_host(&self) -> Option<HostInstall> {
        HostInstall::stated(&self.version, &self.exe, self.pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn identity(version: &str, exe: &str, pid: i64) -> ShellIdentity {
        ShellIdentity {
            version: version.to_string(),
            exe: PathBuf::from(exe),
            pid,
        }
    }

    fn stated_app() -> &'static str {
        if cfg!(windows) {
            "C:\\apps\\studio\\Reasonix Studio.exe"
        } else {
            "/apps/studio/reasonix-studio"
        }
    }

    #[test]
    fn a_host_that_cannot_name_the_application_owns_no_update_host() {
        for (name, shell) in [
            ("nothing", identity("", "", 0)),
            ("version only", identity("2.10.0", "", 0)),
            ("exe only", identity("", stated_app(), 0)),
            ("pid only", identity("", "", 4242)),
            ("no process", identity("2.10.0", stated_app(), 0)),
            ("a blank version", identity("   ", stated_app(), 4242)),
        ] {
            assert!(
                shell.update_host().is_none(),
                "{name} named a capability it cannot honour"
            );
        }
        assert!(
            identity("2.10.0", stated_app(), 4242)
                .update_host()
                .is_some()
        );
    }

    #[test]
    fn the_install_layout_follows_the_stated_application() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/tmp/host-shell");
        let app = dir.join("Reasonix Studio.exe");
        let shell = identity("2.10.0", &app.to_string_lossy(), 4242);
        let install = shell
            .update_host()
            .expect("a stated launch owns an install");
        assert_eq!(install.version(), "2.10.0");
        assert_eq!(install.application_dir(), dir);
        assert_eq!(install.root(), dir.join("updates"));
        // This process is a resource inside the application, not the application:
        // an update applied against its own directory would swap the wrong tree.
        let here = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("updates")));
        assert_ne!(
            Some(install.root()),
            here,
            "the layout was read off this binary, not the shell's"
        );
    }
}
