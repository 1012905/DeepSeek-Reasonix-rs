//! Silent removal of legacy installs the bootstrap owns.
//!
//! Only entries selected by the flow reach here. A missing uninstaller, a
//! non-zero exit, or a directory left behind stops the run with a typed
//! failure that carries the manual-step message; the bootstrap never installs
//! over a half-removed old product.

use std::path::PathBuf;

use crate::detect::{InstallEntry, is_msi_uninstall, uninstall_program};

#[derive(Debug, thiserror::Error)]
pub enum UninstallError {
    #[error("uninstaller missing for {name}: {detail}")]
    UninstallerMissing { name: String, detail: String },
    #[error("uninstaller for {name} exited with {code}: {detail}")]
    UninstallFailed {
        name: String,
        code: i32,
        detail: String,
    },
    #[error("uninstaller for {name} finished but install directory remains: {dir}")]
    LeftBehind { name: String, dir: PathBuf },
}

/// Result of one child process invocation.
#[derive(Clone)]
pub struct CommandOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Process boundary so the uninstall logic can be exercised without touching a
/// real machine. `env` carries pinned variables for the child (e.g. the
/// `REASONIX_RS_HOME` data root); an empty slice inherits the parent block.
pub trait CommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<CommandOutput, String>;
}

/// Spawns child processes through `std::process::Command`.
pub struct RealRunner;

impl CommandRunner for RealRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
    ) -> Result<CommandOutput, String> {
        let mut command = std::process::Command::new(program);
        command.args(args);
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().map_err(|err| err.to_string())?;
        Ok(CommandOutput {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Runs one uninstaller unattended and verifies the install directory is gone.
pub fn uninstall_entry(
    entry: &InstallEntry,
    runner: &dyn CommandRunner,
    env: &[(String, String)],
) -> Result<(), UninstallError> {
    let name = entry.row.display_name.clone();
    let uninstall = entry.row.uninstall_string.as_deref().ok_or_else(|| {
        UninstallError::UninstallerMissing {
            name: name.clone(),
            detail: "no UninstallString recorded in the registry".to_string(),
        }
    })?;

    let (program, args) = if is_msi_uninstall(Some(uninstall)) {
        let product_code =
            extract_product_code(uninstall).ok_or_else(|| UninstallError::UninstallerMissing {
                name: name.clone(),
                detail: "msiexec uninstall string carries no product code".to_string(),
            })?;
        (
            "msiexec".to_string(),
            vec![
                "/x".to_string(),
                product_code,
                "/qn".to_string(),
                "/norestart".to_string(),
            ],
        )
    } else {
        let program = uninstall_program(uninstall);
        if program.is_empty() {
            return Err(UninstallError::UninstallerMissing {
                name: name.clone(),
                detail: "uninstaller path could not be parsed".to_string(),
            });
        }
        if !std::path::Path::new(&program).exists() {
            return Err(UninstallError::UninstallerMissing {
                name: name.clone(),
                detail: format!("uninstaller executable not found: {program}"),
            });
        }
        (program, vec!["/S".to_string()])
    };

    let result =
        runner
            .run(&program, &args, env)
            .map_err(|detail| UninstallError::UninstallFailed {
                name: name.clone(),
                code: -1,
                detail,
            })?;

    if result.code != 0 {
        return Err(UninstallError::UninstallFailed {
            name,
            code: result.code,
            detail: tail(&result.stderr),
        });
    }

    if let Some(dir) = &entry.row.install_location
        && dir.exists()
    {
        return Err(UninstallError::LeftBehind {
            name,
            dir: dir.clone(),
        });
    }
    Ok(())
}

/// Pulls the `{...}` product code out of an msiexec uninstall string.
fn extract_product_code(uninstall: &str) -> Option<String> {
    uninstall
        .split_whitespace()
        .find(|token| token.starts_with('{') && token.ends_with('}'))
        .map(str::to_string)
}

fn tail(stderr: &str) -> String {
    let mut lines = stderr.lines().filter(|line| !line.trim().is_empty());
    lines.next_back().unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::RegRow;

    struct ScriptedRunner {
        output: CommandOutput,
        calls: std::sync::Mutex<Vec<(String, Vec<String>)>>,
    }

    impl ScriptedRunner {
        fn new(code: i32) -> Self {
            Self {
                output: CommandOutput {
                    code,
                    stdout: String::new(),
                    stderr: String::new(),
                },
                calls: std::sync::Mutex::new(Vec::new()),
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

    fn entry(uninstall: Option<&str>, location: Option<PathBuf>) -> InstallEntry {
        InstallEntry {
            kind: crate::detect::ProductKind::OursLegacy,
            row: RegRow {
                display_name: "Reasonix Studio".to_string(),
                display_version: "0.9.0".to_string(),
                publisher: String::new(),
                install_location: location,
                uninstall_string: uninstall.map(|s| s.to_string()),
            },
        }
    }

    #[test]
    fn missing_uninstall_string_is_a_typed_missing_failure() {
        let err = uninstall_entry(&entry(None, None), &ScriptedRunner::new(0), &[]).unwrap_err();
        assert!(matches!(err, UninstallError::UninstallerMissing { .. }));
    }

    #[test]
    fn non_zero_exit_is_an_uninstall_failure() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let exe = tmp.path().join("uninstall.exe");
        std::fs::write(&exe, b"dummy").unwrap();
        let uninstall = format!(r#""{}" /S"#, exe.display());
        let runner = ScriptedRunner::new(1603);
        let err = uninstall_entry(&entry(Some(&uninstall), None), &runner, &[]).unwrap_err();
        match err {
            UninstallError::UninstallFailed { code, .. } => assert_eq!(code, 1603),
            other => panic!("expected UninstallFailed, got {other:?}"),
        }
    }

    #[test]
    fn msi_string_extracts_product_code() {
        assert_eq!(
            extract_product_code("msiexec /x {12345678-0000-0000-0000-000000000000} /qn"),
            Some("{12345678-0000-0000-0000-000000000000}".to_string())
        );
        assert_eq!(extract_product_code("msiexec /i setup.msi"), None);
    }
}
