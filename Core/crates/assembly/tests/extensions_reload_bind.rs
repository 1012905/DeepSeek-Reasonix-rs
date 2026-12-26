//! The `/extensions/reload` seam at its final boundary: the composition root
//! binds a live reloader into the boot a frontend inherits, rather than leaving
//! the slot `None` and answering every reload with "restart the app". Nothing
//! here assigns the seam by hand — both tests read it off the real `prepare`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The home root is process-wide, so one launch at a time: a parallel test would
/// point this boot at the other's scratch home.
static HOME_ROOT: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The home root is process-wide, so the fixture points it at a scratch directory
/// for as long as the boot is under test and puts back what it found.
struct Home {
    dir: tempfile::TempDir,
    previous: Option<OsString>,
}

impl Home {
    /// A scratch home and the workspace a launch boots inside it.
    fn scratch() -> Self {
        let dir = tempfile::tempdir().expect("scratch");
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(dir.path().join("cwd")).expect("cwd");
        let previous = std::env::var_os("REASONIX_RS_HOME");
        unsafe { std::env::set_var("REASONIX_RS_HOME", &home) };
        Self { dir, previous }
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn cwd(&self) -> PathBuf {
        self.dir.path().join("cwd")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var("REASONIX_RS_HOME", value) },
            None => unsafe { std::env::remove_var("REASONIX_RS_HOME") },
        }
    }
}

/// The real composition root, with nothing handed to it but the two directories.
async fn launch(cwd: &Path) -> reasonix_assembly::host::HostBoot {
    reasonix_assembly::host::prepare(reasonix_assembly::host::HostBootOptions {
        page: None,
        token: String::new(),
        token_mode: false,
        listen_addr: None,
        app_exe: PathBuf::new(),
        on_phase: Arc::new(|_phase| {}),
        on_log: Arc::new(|_line| {}),
        cwd: cwd.to_path_buf(),
        supervised: false,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        install: None,
        studio_crash_dir: None,
        grants: reasonix_assembly::host::HostGrants::NONE,
    })
    .await
    .expect("the host boots")
}

#[tokio::test]
async fn the_launch_binds_a_live_extension_reload_seam() {
    let _home_root = HOME_ROOT.lock().await;
    let home = Home::scratch();
    std::fs::write(home.home().join("config.toml"), "").expect("config");
    let boot = launch(&home.cwd()).await;
    let seam = boot
        .extensions_reload
        .as_ref()
        .expect("the boot binds a reload seam, not the untyped None");
    seam.reload()
        .expect("an idle launch over no installed runtime reloads");
}

#[tokio::test]
async fn the_bound_seam_reads_the_installed_state_it_reloads() {
    let _home_root = HOME_ROOT.lock().await;
    let home = Home::scratch();
    std::fs::write(home.home().join("config.toml"), "").expect("config");
    // A state file that does not parse: the reload cannot answer what is
    // installed, so it says so with a code instead of reporting an empty catalog
    // as a success.
    std::fs::write(home.home().join("plugin-packages.json"), b"{ not json").expect("state");
    let boot = launch(&home.cwd()).await;
    let seam = boot.extensions_reload.as_ref().expect("a bound seam");
    let error = seam
        .reload()
        .expect_err("the installed state is unreadable");
    assert_eq!(
        error,
        reasonix_serve::plugin_store::ExtensionsReloadError::Unreadable
    );
}
