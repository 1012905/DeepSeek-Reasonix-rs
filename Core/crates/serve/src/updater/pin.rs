//! The release this machine is held on: how a hold reads against the build that
//! is running, the config write that sets or releases it, and the write a version
//! move carries with it (Go `OfferFor`, `pinFor` and `ReleaseStalePin`).
//!
//! The hold lives in the user config, not in updater state, so it survives a
//! reinstall and stays editable. The write goes through the same config target
//! and root binding the machine routes use; callers serialize it against the
//! appearance route's own writes.

use std::path::Path;
use std::sync::Arc;

use reasonix_config::{Config, RootEnv, SaveError};

use crate::updater::manifest::{release_name, same_version};
use crate::updater::older_than;

/// Why a move stopped before it touched the install: the hold and the build have
/// to change together, and a hold that cannot be written makes the move unsafe.
pub const CODE_HOLD_REFUSED: &str = "update.hold_refused";

/// The user config's hold, behind the one writer a hold change goes through. The
/// route that sets it and the install that moves it share this, so two
/// load-mutate-save cycles cannot interleave on one file under separate locks.
pub trait VersionHold: Send + Sync {
    /// The release this machine is held on; empty when it follows the channel.
    fn held(&self) -> String;

    /// Holds the machine on `release`, or releases the hold when it is empty.
    fn set_held(&self, release: &str) -> Result<(), SaveError>;
}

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

/// The hold a move leaves behind: going back holds the machine on the release it
/// chose, so nothing offers the build just fled; going forward releases any hold,
/// because the channel is what the machine follows from there. An ordering
/// question, so [`older_than`] and never the identity rule — while the value
/// written is the release's own name, which is.
fn held_after_move(target: &str, running: &str) -> String {
    if older_than(target, running) {
        release_name(target).to_owned()
    } else {
        String::new()
    }
}

/// Writes the hold a move earns (Go `pinFor`) once the move is committed, and
/// hands back the write that undoes it. Whether that is a change at all is an
/// identity question, so an equal value is left exactly as the file holds it.
pub(crate) fn hold_for_move(
    holds: &Arc<dyn VersionHold>,
    target: &str,
    running: &str,
) -> Result<UndoHold, SaveError> {
    let prior = holds.held();
    let next = held_after_move(target, running);
    if same_version(&prior, &next) {
        return Ok(UndoHold {
            holds: holds.clone(),
            prior: None,
        });
    }
    holds.set_held(&next)?;
    Ok(UndoHold {
        holds: holds.clone(),
        prior: Some(prior),
    })
}

/// The hold an unfinished move goes back to, and nothing when the move wrote no
/// value, which is a forward move from a machine that already followed the channel.
pub(crate) struct UndoHold {
    holds: Arc<dyn VersionHold>,
    prior: Option<String>,
}

impl UndoHold {
    /// Returns the machine to the hold it had. A restore that cannot land is not
    /// reported: the stale drop at the next launch is the guard that survives one.
    pub(crate) fn undo(&self) {
        if let Some(prior) = &self.prior {
            let _ = self.holds.set_held(prior);
        }
    }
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

    #[test]
    fn a_rollback_holds_the_machine_on_the_release_it_moved_to() {
        assert_eq!(held_after_move("2.19.0", "2.21.0"), "2.19.0");
        assert_eq!(held_after_move("v2.19.0 ", "2.21.0"), "2.19.0");
    }

    #[test]
    fn a_forward_move_leaves_the_machine_no_hold_at_all() {
        assert_eq!(held_after_move("2.21.0", "2.20.0"), "");
        assert_eq!(held_after_move("2.21.0", "2.21.0"), "");
        assert_eq!(held_after_move("2.21.1", "2.21.0"), "");
        assert_eq!(held_after_move("v2.21.0 ", "2.20.0"), "");
    }

    /// The two rules disagree by design: the retired numbering makes `1.0.1` the
    /// build *after* `1.0.0-alpha.1` while their names differ either way, so a
    /// move between them is judged by order and never by identity.
    #[test]
    fn a_move_judges_the_direction_by_ordering_and_not_by_identity() {
        assert!(!same_version("1.0.1", "1.0.0-alpha.1"));
        assert_eq!(held_after_move("1.0.1", "1.0.0-alpha.1"), "");
        assert_eq!(held_after_move("1.0.0-alpha.1", "1.0.1"), "1.0.0-alpha.1");
    }

    #[test]
    fn a_move_off_a_build_that_is_not_a_release_is_a_forward_move() {
        assert_eq!(held_after_move("2.20.0", "dev"), "");
    }
}
