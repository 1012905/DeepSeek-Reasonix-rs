//! The path translation a distribution performs for itself (Go `wslconn/paths.go`).

use reasonix_platform::wsl::is_windows_path;

use super::conn::WslConn;

/// Why a path has no spelling on the other side, such as a drive that is not
/// mounted or another distribution's share (Go `ErrUntranslatable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Untranslatable {
    /// Asked for the Linux form of something that is not an absolute Windows path.
    NotWindowsPath,
    /// Asked for the Windows form of something that is not an absolute Linux path.
    NotLinuxPath,
    /// The distribution's `wslpath` refused it: no such drive, or no such share.
    Refused,
    /// `wslpath` answered, but not with an absolute Linux path.
    NoLinuxForm,
    /// `wslpath` answered, but not with a path Windows spells absolutely.
    NoWindowsForm,
}

/// Why a translation did not happen: the path's own shape, the distribution's
/// answer, or the call that asked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("wslconn: {path:?} is not translatable ({reason:?})")]
    Untranslatable {
        path: String,
        reason: Untranslatable,
    },
    #[error(transparent)]
    Wsl(#[from] reasonix_platform::wsl::WslError),
}

impl WslConn {
    /// Turns an absolute Windows path, a drive path, or this distribution's own
    /// `\\wsl.localhost` share into the path the distribution sees.
    // Go: paths.go:19 ToLinux.
    pub fn to_linux(&self, path: &str) -> Result<String, PathError> {
        if !is_windows_path(path) {
            return Err(refused(path, Untranslatable::NotWindowsPath));
        }
        let out = self.wslpath("-u", path)?;
        if !out.starts_with('/') {
            return Err(refused(path, Untranslatable::NoLinuxForm));
        }
        Ok(out)
    }

    /// The reverse: an absolute Linux path as Windows spells it, a drive path where
    /// it is under a mount and this distribution's share otherwise.
    // Go: paths.go:35 ToWindows.
    pub fn to_windows(&self, path: &str) -> Result<String, PathError> {
        if !path.starts_with('/') {
            return Err(refused(path, Untranslatable::NotLinuxPath));
        }
        let out = self.wslpath("-w", path)?;
        if !is_windows_path(&out) {
            return Err(refused(path, Untranslatable::NoWindowsForm));
        }
        Ok(out)
    }

    /// One `wslpath` call. Its exit status is the answer; the text it printed is
    /// trimmed of the line ending and nothing else.
    fn wslpath(&self, flag: &str, path: &str) -> Result<String, PathError> {
        let res = self.run(None, &["wslpath", flag, path])?;
        if res.exit_code != 0 {
            return Err(refused(path, Untranslatable::Refused));
        }
        let text = String::from_utf8_lossy(&res.stdout);
        Ok(text.trim_end_matches(['\r', '\n']).to_string())
    }
}

fn refused(path: &str, reason: Untranslatable) -> PathError {
    PathError::Untranslatable {
        path: path.to_string(),
        reason,
    }
}
