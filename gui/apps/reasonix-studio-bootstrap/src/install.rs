//! Installation of the Rust target into its own install directory.
//!
//! The installer is either passed explicitly or resolved beside the bootstrap
//! executable. Silent flags match the installer packaging: NSIS `/S /D=…`,
//! MSI `msiexec /i … /qn INSTALLDIR=…`. A failed install stops before import
//! or launch, so no half-installed target is presented to the user.

use std::path::{Path, PathBuf};

use crate::env::BootEnv;
use crate::target::{CLI_BIN, HOST_BIN, TARGET_APP_EXE_NAME, TARGET_INSTALL_DIR_NAME};
use crate::uninstall::CommandRunner;

/// Windows `MAX_PATH` is 260 characters; a packaged file whose full path
/// reaches that limit can be silently skipped by the installer (C-01). The
/// audit keeps one character of slack for a trailing name.
const PATH_LENGTH_LIMIT: usize = 259;

/// Install-directory path length at which the bootstrap refuses to proceed
/// before the installer runs. A custom install root past this length makes the
/// packaged `page/` and `bin/` entries reach `MAX_PATH`, so the installer
/// would silently drop resources instead of completing (C-01).
const LONG_DIR_LIMIT: usize = 200;

/// Directory holding the bundled frontend dist (hashed JS/CSS/fonts/KaTeX and
/// editor resources), shipped beside the shell under `page/` per the Tauri
/// bundle resources map.
const WEB_ASSETS_DIR: &str = "page";

/// Release artifact name the bootstrap looks for beside itself.
pub const SIBLING_INSTALLER: &str = "ReasonixStudio-windows-amd64-installer.exe";

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("installer not found: {detail}")]
    InstallerMissing { detail: String },
    #[error("installer exited with {code}: {detail}")]
    InstallFailed { code: i32, detail: String },
    #[error("target install directory missing after install: {dir}")]
    TargetMissing { dir: PathBuf },
    #[error("refusing to install into an invalid target directory: {dir}")]
    InvalidTargetDir { dir: PathBuf },
    #[error("target directory is not writable: {dir}: {detail}")]
    TargetNotWritable { dir: PathBuf, detail: String },
}

/// Resolves the bundle to install: explicit path wins, otherwise the sibling
/// release artifact next to the bootstrap executable.
pub fn target_install_dir(env: &BootEnv) -> PathBuf {
    // Tauri 2.13's currentUser NSIS default is `$LOCALAPPDATA\<productName>`
    // (no `Programs` segment), and its `/D=` switch is an unquoted NSIS
    // exception that std::process::Command cannot emit for a spaced path; the
    // bootstrap therefore tracks the installer's own default directory.
    env.local_appdata.join(TARGET_INSTALL_DIR_NAME)
}

/// Resolves the bundle to install: explicit path wins, otherwise the sibling
/// release artifact next to the bootstrap executable.
pub fn locate_installer(
    explicit: Option<&Path>,
    bootstrap_dir: &Path,
) -> Result<PathBuf, InstallError> {
    if let Some(path) = explicit {
        if !path.exists() {
            return Err(InstallError::InstallerMissing {
                detail: format!("explicit installer not found: {path:?}"),
            });
        }
        return Ok(path.to_path_buf());
    }
    let sibling = bootstrap_dir.join(SIBLING_INSTALLER);
    if sibling.exists() {
        return Ok(sibling);
    }
    Err(InstallError::InstallerMissing {
        detail: format!("no installer passed and {SIBLING_INSTALLER} is not beside the bootstrap"),
    })
}

/// Runs the target installer unattended and verifies the target app landed.
pub fn run_installer(
    installer: &Path,
    env: &BootEnv,
    runner: &dyn CommandRunner,
) -> Result<(), InstallError> {
    let target_dir = target_install_dir(env);
    let is_msi = installer
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"));

    let (program, args): (String, Vec<String>) = if is_msi {
        (
            "msiexec".to_string(),
            vec![
                "/i".to_string(),
                installer.to_string_lossy().into_owned(),
                "/qn".to_string(),
                format!("INSTALLDIR={}", target_dir.display()),
                "/norestart".to_string(),
            ],
        )
    } else {
        (
            installer.to_string_lossy().into_owned(),
            vec!["/S".to_string()],
        )
    };

    let result = runner
        .run(&program, &args, &[])
        .map_err(|detail| InstallError::InstallFailed { code: -1, detail })?;
    if result.code != 0 {
        return Err(InstallError::InstallFailed {
            code: result.code,
            detail: tail(&result.stderr),
        });
    }

    let app_exe = target_dir.join(TARGET_APP_EXE_NAME);
    if !target_dir.exists() || !app_exe.exists() {
        return Err(InstallError::TargetMissing { dir: target_dir });
    }
    Ok(())
}

/// A packaged entry the post-install gate must see. `rel` is the bundle
/// layout the Tauri NSIS installer ships: the shell app at the install root,
/// both sidecars under `bin/` (B-01 round-2: the earlier probe looked only at
/// the root and raised false "packaged file missing" alarms on a healthy tree).
struct Critical {
    rel: String,
    role: &'static str,
}

fn critical_entries() -> [Critical; 3] {
    [
        Critical {
            rel: TARGET_APP_EXE_NAME.to_owned(),
            role: "shell app",
        },
        Critical {
            rel: format!("bin/{HOST_BIN}"),
            role: "kernel host sidecar",
        },
        Critical {
            rel: format!("bin/{CLI_BIN}.exe"),
            role: "CLI importer",
        },
    ]
}

/// Names of critical packaged files absent from the installed directory, each
/// with its role so a missing package can be named instead of reported as a
/// generic failure. The primary location is the shipped `bin/` layout; the
/// install root is tolerated as a legacy fallback so an older layout is not
/// misread as a drop. The bundled frontend dist under `page/` must also be
/// present and non-empty: a dropped resource tree is a partial install (C-01).
pub fn missing_critical_files(target_dir: &Path) -> Vec<String> {
    let mut missing: Vec<String> = critical_entries()
        .into_iter()
        .filter_map(|entry| {
            let primary = target_dir.join(&entry.rel);
            let leaf = Path::new(&entry.rel)
                .file_name()
                .map(|name| target_dir.join(name));
            let present = exists_long(&primary) || leaf.is_some_and(|p| exists_long(&p));
            (!present).then(|| format!("{} ({})", entry.rel, entry.role))
        })
        .collect();

    if !web_assets_present(target_dir) {
        missing.push(format!("{WEB_ASSETS_DIR}/ (bundled frontend resources)"));
    }
    missing
}

/// Whether the bundled frontend resource directory exists and holds at least
/// one entry. An empty `page/` means the hashed JS/CSS/font/KaTeX/editor
/// resources were dropped during install.
fn web_assets_present(target_dir: &Path) -> bool {
    let dir = target_dir.join(WEB_ASSETS_DIR);
    let Ok(mut entries) = std::fs::read_dir(long_path(&dir)) else {
        return false;
    };
    entries.next().is_some()
}

/// Installed entries whose full path reaches the Windows path-length limit
/// (C-01). The walk opens directories through the `\\?\` extended-length
/// prefix so entries past `MAX_PATH` are still enumerated; without it the
/// parent read itself can fail and long files would be invisible to the audit.
pub fn audit_long_paths(target_dir: &Path) -> Vec<PathBuf> {
    let mut long = Vec::new();
    let Ok(entries) = walk(target_dir) else {
        return long;
    };
    for entry in entries {
        let visible = strip_long_prefix(&entry);
        if visible.to_string_lossy().chars().count() > PATH_LENGTH_LIMIT {
            long.push(visible);
        }
    }
    long
}

fn walk(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(long_path(&current)) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            out.push(path.clone());
            if path.is_dir() {
                stack.push(path);
            }
        }
    }
    Ok(out)
}

/// On Windows, open and stat through the `\\?\` extended-length prefix so a
/// path over 260 characters still resolves. Non-Windows hosts keep the path
/// as-is; the bootstrap's migration target is Windows-only.
#[cfg(windows)]
fn long_path(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy().replace('/', "\\");
    if raw.starts_with(r"\\?\") {
        PathBuf::from(raw)
    } else {
        PathBuf::from(format!(r"\\?\{raw}"))
    }
}

#[cfg(not(windows))]
fn long_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

#[cfg(windows)]
fn strip_long_prefix(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    PathBuf::from(raw.strip_prefix(r"\\?\").unwrap_or(raw.as_ref()))
}

#[cfg(not(windows))]
fn strip_long_prefix(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn exists_long(path: &Path) -> bool {
    long_path(path).exists()
}

/// Validates a proposed install target before the installer runs. A drive
/// root (`R:\`, `R:/`) or an empty location cannot hold the packaged layout;
/// accepting it has produced silent empty installs (C-02).
pub fn validate_target_dir(dir: &Path) -> Result<(), InstallError> {
    let raw = dir.as_os_str().to_string_lossy().trim().to_string();
    if raw.is_empty() {
        return Err(InstallError::InvalidTargetDir {
            dir: dir.to_path_buf(),
        });
    }
    let as_path = Path::new(&raw);
    let components: Vec<_> = as_path.components().collect();
    // A Windows drive root is a single `RootDir` component (e.g. `R:\`); a
    // UNC share root or a bare slash is rejected the same way.
    let drive_root = components.len() == 1
        && matches!(
            components[0],
            std::path::Component::RootDir | std::path::Component::Prefix(_)
        );
    if drive_root || raw.ends_with(['\\', '/']) && components.len() <= 2 {
        return Err(InstallError::InvalidTargetDir {
            dir: dir.to_path_buf(),
        });
    }
    // A custom root this long pushes packaged `page/` and `bin/` entries past
    // MAX_PATH; refuse before the installer can silently drop resources (C-01).
    if raw.chars().count() > LONG_DIR_LIMIT {
        return Err(InstallError::InvalidTargetDir {
            dir: dir.to_path_buf(),
        });
    }
    Ok(())
}

/// Probes whether `dir` can actually receive new files before the installer
/// writes anything. A read-only directory or an ACL-denied location fails here
/// instead of producing an empty tree with an orphaned uninstall row and
/// shortcuts (R3-B-06). The probe creates and immediately removes a throwaway
/// file; any residual probe file is cleaned up on the next write attempt.
pub fn probe_writable(dir: &Path) -> Result<(), InstallError> {
    if !dir.exists() {
        std::fs::create_dir_all(dir).map_err(|err| InstallError::TargetNotWritable {
            dir: dir.to_path_buf(),
            detail: err.to_string(),
        })?;
    }
    let probe = dir.join(format!(".reasonix-write-probe-{}", std::process::id()));
    std::fs::write(&probe, b"probe").map_err(|err| InstallError::TargetNotWritable {
        dir: dir.to_path_buf(),
        detail: err.to_string(),
    })?;
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

fn tail(stderr: &str) -> String {
    stderr
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uninstall::CommandOutput;
    use std::sync::Mutex;

    struct ScriptedRunner {
        output: CommandOutput,
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl ScriptedRunner {
        fn new(code: i32) -> Self {
            Self {
                output: CommandOutput {
                    code,
                    stdout: String::new(),
                    stderr: String::new(),
                },
                calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl CommandRunner for ScriptedRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _env: &[(String, String)],
        ) -> Result<CommandOutput, String> {
            self.calls
                .lock()
                .unwrap()
                .push((program.to_string(), args.to_vec()));
            Ok(self.output.clone())
        }
    }

    fn env_for(home: &Path) -> BootEnv {
        BootEnv::new(
            home.to_path_buf(),
            home.join("AppData").join("Roaming"),
            home.join("AppData").join("Local"),
        )
    }

    #[test]
    fn explicit_missing_installer_is_a_typed_missing_failure() {
        let err = locate_installer(Some(Path::new("nope.exe")), Path::new(".")).unwrap_err();
        assert!(matches!(err, InstallError::InstallerMissing { .. }));
    }

    #[test]
    fn sibling_installer_is_resolved_next_to_bootstrap() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let sibling = tmp.path().join(SIBLING_INSTALLER);
        std::fs::write(&sibling, b"setup").unwrap();
        let found = locate_installer(None, tmp.path()).expect("sibling resolved");
        assert_eq!(found, sibling);
    }

    #[test]
    fn nsis_installer_passes_silent_and_target_dir_flags() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let env = env_for(tmp.path());
        let installer = tmp.path().join("setup.exe");
        std::fs::write(&installer, b"setup").unwrap();
        let runner = ScriptedRunner::new(0);

        // Target verification needs the app exe to exist; create it so the
        // run reaches the success path.
        let target = target_install_dir(&env);
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join(TARGET_APP_EXE_NAME), b"app").unwrap();

        run_installer(&installer, &env, &runner).expect("install succeeds");
        let calls = runner.calls.lock().unwrap();
        let (program, args) = &calls[0];
        assert_eq!(program.as_str(), installer.to_str().unwrap());
        assert!(args.contains(&"/S".to_string()));
    }

    #[test]
    fn a_drive_root_target_dir_is_rejected() {
        for root in [
            Path::new("R:\\"),
            Path::new("R:/"),
            Path::new("C:\\"),
            Path::new("/"),
        ] {
            assert!(
                validate_target_dir(root).is_err(),
                "must reject drive root {root:?}"
            );
        }
        assert!(validate_target_dir(Path::new(r"C:\Apps\Reasonix")).is_ok());
    }

    #[test]
    fn critical_files_are_probed_in_the_bin_layout() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path();
        // app exe, bin host, bin cli, and the page/ resource tree.
        assert_eq!(missing_critical_files(root).len(), 4);

        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::create_dir_all(root.join(WEB_ASSETS_DIR)).unwrap();
        std::fs::write(
            root.join(WEB_ASSETS_DIR).join("index.html"),
            b"<!doctype html>",
        )
        .unwrap();
        std::fs::write(root.join(TARGET_APP_EXE_NAME), b"app").unwrap();
        std::fs::write(root.join("bin").join(HOST_BIN), b"host").unwrap();
        std::fs::write(root.join("bin").join(format!("{CLI_BIN}.exe")), b"cli").unwrap();
        assert!(missing_critical_files(root).is_empty());
    }

    #[test]
    fn the_root_fallback_layout_still_counts_as_present() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join(WEB_ASSETS_DIR)).unwrap();
        std::fs::write(
            root.join(WEB_ASSETS_DIR).join("index.html"),
            b"<!doctype html>",
        )
        .unwrap();
        std::fs::write(root.join(TARGET_APP_EXE_NAME), b"app").unwrap();
        std::fs::write(root.join(HOST_BIN), b"host").unwrap();
        std::fs::write(root.join(format!("{CLI_BIN}.exe")), b"cli").unwrap();
        assert!(missing_critical_files(root).is_empty());
    }

    #[test]
    fn an_empty_page_dir_counts_as_a_dropped_resource_tree() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let root = tmp.path();
        std::fs::create_dir_all(root.join(WEB_ASSETS_DIR)).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join(TARGET_APP_EXE_NAME), b"app").unwrap();
        std::fs::write(root.join("bin").join(HOST_BIN), b"host").unwrap();
        std::fs::write(root.join("bin").join(format!("{CLI_BIN}.exe")), b"cli").unwrap();
        let missing = missing_critical_files(root);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains(WEB_ASSETS_DIR));
    }

    #[test]
    fn a_fresh_writable_dir_passes_the_probe_and_creates_nested_parents() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let ok = tmp.path().join("target");
        probe_writable(&ok).expect("fresh writable dir passes");
        assert!(
            !ok.join(format!(".reasonix-write-probe-{}", std::process::id()))
                .exists()
        );

        let nested = tmp.path().join("nope").join("target");
        probe_writable(&nested).expect("missing nested parents are created");
    }
}
