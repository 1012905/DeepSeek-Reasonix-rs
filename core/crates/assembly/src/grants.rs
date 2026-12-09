//! The `-strip-package-grants` machine (docs/contracts/host.md §5.2): which
//! tree the stated application runs from, and what the platform pass changed
//! there. The exit codes and the report line belong to the host binary; the
//! access entries belong to `reasonix_platform::packagegrant`.

use std::path::{Path, PathBuf};

pub use reasonix_platform::packagegrant::{
    Failure as GrantFailure, Report as GrantReport, StripError,
};

/// Why the stated path names no application to work from. Every case is the
/// host's exit-2 answer, with nothing written on stdout.
#[derive(Debug, thiserror::Error)]
pub enum ApplicationError {
    #[error("-studio-app names no application")]
    Unstated,
    #[error("{path} is not an application executable")]
    NotExecutable { path: String },
    #[error("{path} could not be resolved: {reason}")]
    Unresolved { path: String, reason: String },
}

/// The directory the stated application executable runs from, symlinks resolved
/// and the Windows verbatim prefix removed, so the report names the tree the
/// shell would recognise.
pub fn application_dir(app: &Path) -> Result<PathBuf, ApplicationError> {
    let spelled = app.to_string_lossy().into_owned();
    if spelled.trim().is_empty() {
        return Err(ApplicationError::Unstated);
    }
    let resolved = crate::host::physical_path(app).ok_or_else(|| ApplicationError::Unresolved {
        path: spelled,
        reason: "no such file".to_string(),
    })?;
    let shown = resolved.to_string_lossy().into_owned();
    match std::fs::metadata(&resolved) {
        Ok(meta) if meta.is_file() => resolved
            .parent()
            .map(Path::to_path_buf)
            .ok_or(ApplicationError::NotExecutable { path: shown }),
        Ok(_) => Err(ApplicationError::NotExecutable { path: shown }),
        Err(err) => Err(ApplicationError::Unresolved {
            path: shown,
            reason: err.to_string(),
        }),
    }
}

/// Removes the package grants from one directory tree.
pub fn strip(root: &Path) -> Result<GrantReport, StripError> {
    reasonix_platform::packagegrant::strip(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/tmp/assembly-grants")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn nothing_stated_names_no_application() {
        assert!(matches!(
            application_dir(Path::new("")),
            Err(ApplicationError::Unstated)
        ));
        assert!(matches!(
            application_dir(Path::new("   ")),
            Err(ApplicationError::Unstated)
        ));
    }

    #[test]
    fn a_path_that_is_nothing_names_no_application() {
        let dir = scratch("missing");
        let got = application_dir(&dir.join("missing.exe"));
        assert!(
            matches!(got, Err(ApplicationError::Unresolved { .. })),
            "got: {got:?}"
        );
    }

    #[test]
    fn a_directory_is_not_an_application() {
        let dir = scratch("directory");
        let got = application_dir(&dir);
        assert!(
            matches!(got, Err(ApplicationError::NotExecutable { .. })),
            "got: {got:?}"
        );
    }

    #[test]
    fn the_application_directory_is_where_it_runs_from() {
        let dir = scratch("regular");
        let exe = dir.join("Reasonix Studio.exe");
        std::fs::write(&exe, b"x").unwrap();
        assert_eq!(
            application_dir(&exe).unwrap(),
            crate::host::physical_path(&dir).unwrap()
        );
    }
}
