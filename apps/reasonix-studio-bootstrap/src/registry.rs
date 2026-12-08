//! State the NSIS installer persists outside its own uninstaller's reach.
//!
//! Tauri's currentUser installer remembers the chosen install directory under
//! `HKCU\Software\<publisher>\<product>`. After an uninstall that directory is
//! gone but the key can remain, and a later reinstall without an explicit
//! `/D=` revives the deleted custom path (C-05). Once this migration has placed
//! the target on its own default directory, the bootstrap clears that state key
//! so the next install resolves cleanly.

#[cfg(windows)]
use crate::target::TARGET_PRODUCT_NAME;
use std::path::PathBuf;

/// Publisher segment of the persisted state key; matches the Tauri bundle
/// `publisher` in `tauri.conf.json`. Windows registry state only.
#[cfg(windows)]
const TARGET_PUBLISHER: &str = "github";

/// The persisted install-directory state key, native registry spelling.
#[cfg(windows)]
fn state_key() -> String {
    format!(r"HKCU\Software\{TARGET_PUBLISHER}\{TARGET_PRODUCT_NAME}")
}

/// Removes the persisted InstallDir state key after the target install lands.
///
/// Best-effort: a key that was never persisted, or a registry the bootstrap
/// cannot touch, returns the detail for a warning instead of aborting the
/// migration.
pub fn clear_target_install_state() -> Result<(), String> {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("reg")
            .arg("delete")
            .arg(state_key())
            .arg("/f")
            .output()
            .map_err(|err| err.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        // The key was never persisted; clearing an absent key is a no-op.
        if stderr.to_ascii_lowercase().contains("unable to find")
            || stderr.to_ascii_lowercase().contains("cannot find")
        {
            return Ok(());
        }
        Err(stderr.trim().to_owned())
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// The install directory the persisted state key records, if any.
///
/// The installer remembers its chosen directory here so a later reinstall can
/// resume it. When that directory was deleted or left incomplete, the key is
/// stale: the install must not reuse it, and the key should be cleared before
/// the new install resolves its own default (C-05).
pub fn persisted_install_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("reg")
            .arg("query")
            .arg(state_key())
            .arg("/v")
            .arg("InstallDir")
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            let trimmed = line.trim();
            if !trimmed.starts_with("InstallDir") {
                continue;
            }
            let mut parts = trimmed.split_whitespace();
            parts.next(); // name
            parts.next(); // REG_SZ / REG_EXPAND_SZ type marker
            let value = parts.collect::<Vec<_>>().join(" ");
            let value = value.trim_matches('"');
            if value.is_empty() {
                return None;
            }
            return Some(PathBuf::from(value));
        }
        None
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn state_key_uses_publisher_and_product() {
        assert_eq!(
            state_key(),
            format!(r"HKCU\Software\{TARGET_PUBLISHER}\{TARGET_PRODUCT_NAME}")
        );
    }

    #[test]
    fn non_windows_clear_is_a_noop_ok() {
        assert!(clear_target_install_state().is_ok());
    }
}
