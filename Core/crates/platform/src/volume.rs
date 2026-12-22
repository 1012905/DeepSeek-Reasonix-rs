//! The capacity of the volume a path sits on (Go `internal/state/storage`'s
//! `volume_unix.go` / `volume_windows.go`).
//!
//! One question, asked one way per OS: how much room does the filesystem under
//! this directory still have. Root resolution stays in reasonix-config, which
//! reaches this through the crate edge it already has, so nothing outside this
//! module needs to know that the answer comes from a different syscall per
//! platform.

use std::path::{Path, PathBuf};

/// What a filesystem says about its own room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// The path the question was asked at, so a reader can tell two volumes
    /// apart.
    pub path: PathBuf,
    /// Bytes a write by this user may still land in.
    pub free: i64,
    /// Bytes the volume holds.
    pub total: i64,
}

/// The free and total bytes on the volume holding `dir`, or `None` when the OS
/// gives no answer.
///
/// Only a unix volume is asked today: the locked `windows` crate exposes
/// `GetDiskFreeSpaceExW` as `pub unsafe fn`, and this crate denies
/// `unsafe_code`, so a Windows caller gets no answer rather than a guess.
pub fn read(dir: &Path) -> Option<Volume> {
    #[cfg(unix)]
    {
        let stat = rustix::fs::statvfs(dir).ok()?;
        // Bavail, not Bfree: the blocks a filesystem reserves for its
        // administrator are not room a write can use.
        Some(Volume {
            path: dir.to_path_buf(),
            free: blocks_to_bytes(stat.f_bavail, stat.f_bsize),
            total: blocks_to_bytes(stat.f_blocks, stat.f_bsize),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        None
    }
}

/// Blocks times the block size, saturating where a count cannot fit an `i64`.
#[cfg(unix)]
fn blocks_to_bytes(blocks: u64, block_size: u64) -> i64 {
    i64::try_from(blocks.saturating_mul(block_size)).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A volume answers either not at all or with a free/total pair the caller
    /// can rank, so the shape is asserted and never a live disk number.
    #[cfg(unix)]
    fn check_shape(dir: &Path) {
        let Some(volume) = read(dir) else {
            return;
        };
        assert!(
            volume.total > 0,
            "a volume that answers must report a size: {volume:?}"
        );
        assert!(
            volume.free > 0,
            "a volume that answers must report room: {volume:?}"
        );
        assert!(
            volume.free <= volume.total,
            "free {} exceeds total {}",
            volume.free,
            volume.total
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_temp_volume_reports_a_measured_pair() {
        let dir = crate::test_support::tempdir();
        check_shape(dir.path());
    }

    #[cfg(unix)]
    #[test]
    fn one_volume_is_the_answer_for_two_paths_on_it() {
        let dir = crate::test_support::tempdir();
        let inner = dir.path().join("nested");
        std::fs::create_dir(&inner).expect("create nested dir");
        assert_eq!(read(dir.path()), read(&inner));
    }

    #[cfg(not(unix))]
    #[test]
    fn an_unaskable_volume_answers_none_rather_than_zero() {
        let dir = crate::test_support::tempdir();
        assert_eq!(read(dir.path()), None);
    }

    #[test]
    fn a_path_the_os_cannot_answer_for_is_not_a_zero_volume() {
        assert_eq!(read(Path::new("")), None);
    }
}
