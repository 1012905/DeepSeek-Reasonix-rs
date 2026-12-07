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
