//! The Studio tray answers (host.md §6.4), read from the user file on every
//! ask: what is set is what is up, so a window that turns the icon back on
//! starts being seen without a restart. The fold and the prefs endpoint belong
//! to the serve surface, not to this host.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Go `studioTray.IconLive`: off is the only setting that hides the kernel.
pub fn icon_live(desktop_tray: &str) -> bool {
    !desktop_tray.eq_ignore_ascii_case("off")
}

/// The setting as the user file states it right now. Go's `LoadForEdit` is the
/// tolerant read: a file that cannot be parsed leaves the documented default
/// standing rather than answering "off" for a setting nobody turned off.
pub fn tray_setting(user_path: &Path) -> String {
    serve_config(user_path)
        .map(|config| config.desktop_tray().to_owned())
        .unwrap_or_default()
}

/// The live source the schedule gate asks on every tick.
pub fn tray_setting_source(user_path: PathBuf) -> Arc<dyn Fn() -> String + Send + Sync> {
    Arc::new(move || tray_setting(&user_path))
}

fn serve_config(user_path: &Path) -> Option<reasonix_serve::boot::Config> {
    reasonix_serve::boot::reasonix_config::Config::load(std::slice::from_ref(&user_path)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/assembly-host");
        let dir = base.join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_off_tray_is_the_only_setting_that_hides_the_kernel() {
        for setting in ["auto", "on", "always", "", " Off "] {
            assert!(icon_live(setting), "{setting} keeps the icon live");
        }
        assert!(!icon_live("off"));
        assert!(!icon_live("OFF"));
    }

    #[test]
    fn the_answer_follows_the_user_file_as_it_is_now() {
        let dir = temp_dir("tray-setting");
        let path = dir.join("config.toml");
        // Absent: the documented default, which shows an icon.
        assert!(icon_live(&tray_setting(&path)));
        std::fs::write(&path, "[desktop]\ntray = \"off\"\n").unwrap();
        assert!(!icon_live(&tray_setting(&path)));
        std::fs::write(&path, "[desktop]\ntray = \"auto\"\n").unwrap();
        assert!(icon_live(&tray_setting(&path)));
    }

    #[test]
    fn a_file_that_does_not_parse_is_not_an_off_switch() {
        let dir = temp_dir("tray-corrupt");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[desktop\ntray = broken\n").unwrap();
        assert!(icon_live(&tray_setting(&path)));
    }

    #[test]
    fn a_project_file_cannot_set_the_tray() {
        // The source is handed the user path alone; a workspace file beside it
        // is never one of the layers it reads.
        let dir = temp_dir("tray-project");
        let user = dir.join("config.toml");
        std::fs::write(&user, "[desktop]\ntray = \"off\"\n").unwrap();
        std::fs::write(dir.join("reasonix.toml"), "[desktop]\ntray = \"auto\"\n").unwrap();
        let source = tray_setting_source(user);
        assert!(!icon_live(&source()));
    }
}
