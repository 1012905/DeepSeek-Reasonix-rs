//! The release this machine is held on: how a hold reads against the build that
//! is running, and the config write that sets or releases it (Go `OfferFor` and
//! `ReleaseStalePin`).
//!
//! The hold lives in the user config, not in updater state, so it survives a
//! reinstall and stays editable. The write goes through the same config target
//! and root binding the machine routes use; callers serialize it against the
//! appearance route's own writes.

use std::path::Path;

use reasonix_config::{Config, RootEnv, SaveError};

use crate::updater::manifest::{release_name, same_version};

/// What a held release means for the build that is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verdict {
    /// The hold names this build, so nothing newer is offered for it.
    pub honoured: bool,
    /// The hold names another build: it describes nothing, and it must not
    /// suppress updates for good.
    pub stale: bool,
}

/// Reads a hold against the running build. An empty hold follows the channel; a
/// hold naming another build is stale, and a stale hold resumes updates rather
/// than suppressing them, because a hold left by a move that never landed is not
/// a choice anybody is still making.
pub(crate) fn verdict(current: &str, pinned: &str) -> Verdict {
    if pinned.trim().is_empty() {
        return Verdict {
            honoured: false,
            stale: false,
        };
    }
    if same_version(pinned, current) {
        return Verdict {
            honoured: true,
            stale: false,
        };
    }
    Verdict {
        honoured: false,
        stale: true,
    }
}

/// The release this machine is held on, or empty when it follows the channel. A
/// config the kernel cannot read holds nothing, which is a different answer from
/// a config that holds a release.
pub(crate) fn held(path: &Path) -> String {
    Config::load_for_edit(path)
        .desktop
        .pinned_version
        .trim()
        .to_owned()
}

/// Holds this machine on `release`, or releases the hold when it is empty: an
/// empty version is a value, and the only way back to following the channel. No
/// check that the named release exists runs here — a hold is a request about a
/// future build, not a claim about the catalog.
pub(crate) fn hold(path: &Path, binding: &RootEnv, release: &str) -> Result<(), SaveError> {
    let mut config = Config::load_for_edit(path);
    config.set_desktop_pinned_version(release);
    config.save_to_in(binding, path)
}

/// Drops a hold that names a build other than the one running, answering whether
/// the launch wrote it. A build that is not a release proves nothing about its
/// own hold, so a source build keeps it.
pub fn release_stale(path: &Path, binding: &RootEnv, running: &str) -> Result<bool, SaveError> {
    let pinned = held(path);
    if pinned.is_empty() || same_version(&pinned, running) || !names_a_release(running) {
        return Ok(false);
    }
    hold(path, binding, "")?;
    Ok(true)
}

/// Whether this build names a published release: its version begins with a
/// digit once the leading `v` is gone.
fn names_a_release(version: &str) -> bool {
    matches!(release_name(version).as_bytes().first(), Some(b'0'..=b'9'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::tempdir;
    use std::fs;

    /// A home whose config a route can patch, as the machine routes bind it.
    fn config_home(body: &str) -> tempfile::TempDir {
        let dir = tempdir();
        let binding = RootEnv::for_home(&dir.path().to_string_lossy());
        let path = binding.user_config_path();
        fs::create_dir_all(path.parent().expect("a home has a parent")).expect("temp home");
        fs::write(&path, body).expect("fixture config");
        dir
    }

    fn target(dir: &std::path::Path) -> (std::path::PathBuf, RootEnv) {
        let binding = RootEnv::for_home(&dir.to_string_lossy());
        (binding.user_config_load_path(), binding)
    }

    #[test]
    fn an_empty_hold_follows_the_channel() {
        let judged = verdict("2.0.0", "");
        assert!(!judged.honoured && !judged.stale);
        assert!(!verdict("2.0.0", "   ").stale);
    }

    #[test]
    fn a_hold_naming_the_running_build_is_honoured() {
        let judged = verdict("1.25.1", "1.25.1");
        assert!(judged.honoured, "held on the build it runs: {judged:?}");
        assert!(!judged.stale);
    }

    #[test]
    fn a_hold_naming_another_build_is_stale_and_resumes() {
        let judged = verdict("2.0.0", "1.25.1");
        assert!(judged.stale, "the hold names a build nobody runs");
        assert!(!judged.honoured, "a stale hold is not an honoured one");
    }

    #[test]
    fn a_leading_v_on_either_side_is_the_same_release() {
        assert!(verdict("v2.0.0", "2.0.0").honoured);
        assert!(verdict("2.0.0", "v2.0.0").honoured);
        assert!(!verdict("2.0.0", "v2.0.1").honoured);
        assert!(verdict("2.0.0", "v2.0.1").stale);
    }

    #[test]
    fn a_source_build_reads_a_numeric_hold_as_stale() {
        let judged = verdict("dev", "2.20.0");
        assert!(judged.stale, "\"dev\" is not the pinned build");
        assert!(!judged.honoured);
    }

    #[test]
    fn a_hold_written_by_the_store_reads_back_as_the_same_release() {
        let dir = config_home("");
        let (path, binding) = target(dir.path());
        hold(&path, &binding, "2.9.0").expect("hold lands");
        assert_eq!(held(&path), "2.9.0");
        assert!(
            fs::read_to_string(&path)
                .expect("config")
                .contains("pinned_version = \"2.9.0\""),
            "the hold must survive into the file the next launch reads"
        );

        hold(&path, &binding, "").expect("release lands");
        assert_eq!(held(&path), "", "an empty version releases the hold");
    }

    #[test]
    fn a_hold_surrounding_space_is_not_part_of_the_release() {
        let dir = config_home("");
        let (path, binding) = target(dir.path());
        hold(&path, &binding, "  2.9.0  ").expect("hold lands");
        assert_eq!(held(&path), "2.9.0");
    }

    #[test]
    fn a_launch_holding_nothing_writes_nothing() {
        let dir = config_home("[desktop]\n");
        let (path, binding) = target(dir.path());
        let before = fs::read_to_string(&path).expect("config");
        assert!(
            !release_stale(&path, &binding, "2.20.0").expect("no hold to drop"),
            "an empty hold is no work"
        );
        assert_eq!(fs::read_to_string(&path).expect("config"), before);
    }

    #[test]
    fn a_launch_running_its_held_release_keeps_the_hold() {
        let dir = config_home("[desktop]\npinned_version = \"2.20.0\"\n");
        let (path, binding) = target(dir.path());
        assert!(!release_stale(&path, &binding, "v2.20.0").expect("the hold is honoured"));
        assert_eq!(held(&path), "2.20.0");
    }

    #[test]
    fn a_build_that_is_not_a_release_keeps_the_hold_it_was_given() {
        for running in ["dev", "", "source", "nightly-2026-12-14"] {
            let dir = config_home("[desktop]\npinned_version = \"2.20.0\"\n");
            let (path, binding) = target(dir.path());
            assert!(
                !release_stale(&path, &binding, running).expect("a source build proves nothing"),
                "running {running:?} must not drop a hold"
            );
            assert_eq!(held(&path), "2.20.0", "running {running:?}");
        }
    }

    #[test]
    fn a_stale_hold_is_dropped_and_the_drop_reaches_the_file() {
        let dir = config_home("[desktop]\npinned_version = \"2.21.0\"\n");
        let (path, binding) = target(dir.path());
        assert!(release_stale(&path, &binding, "2.20.0").expect("the drop lands"));
        assert_eq!(held(&path), "");
        let written = fs::read_to_string(&path).expect("config");
        assert!(
            !written.contains("2.21.0"),
            "the dropped hold still names the stale release: {written}"
        );
    }
}
