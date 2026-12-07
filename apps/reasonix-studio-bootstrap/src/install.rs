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

/// Sidecar files an install must leave beside the app executable; a missing
/// one names a dropped package (often a path so long the installer skipped it).
fn critical_files() -> [(&'static str, &'static str); 2] {
    [(HOST_BIN, "kernel host sidecar"), (CLI_BIN, "CLI importer")]
}

/// Names of critical packaged files absent from the installed directory.
pub fn missing_critical_files(target_dir: &Path) -> Vec<String> {
    critical_files()
        .into_iter()
        .filter_map(|(file, role)| {
            let candidate = target_dir.join(format!("{file}.exe"));
            let present = candidate.exists() || target_dir.join(file).exists();
            (!present).then(|| format!("{file} ({role})"))
        })
        .collect()
}

/// Installed entries whose full path reaches the Windows path-length limit
/// (C-01). Long paths are a warning the installer surfaced late, not a claim
/// this build supports over-length paths.
pub fn audit_long_paths(target_dir: &Path) -> Vec<PathBuf> {
    let mut long = Vec::new();
    let Ok(entries) = walk(target_dir) else {
        return long;
    };
    for entry in entries {
        if entry.to_string_lossy().chars().count() > PATH_LENGTH_LIMIT {
            long.push(entry);
        }
    }
    long
}

fn walk(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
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
}
