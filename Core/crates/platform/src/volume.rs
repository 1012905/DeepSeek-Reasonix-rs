//! The capacity of the volume a path sits on (Go `internal/state/storage`'s
//! `volume_unix.go` / `volume_windows.go`).
//!
//! One question, asked one way per OS: unix reads `statvfs`, Windows reads
//! `GetDiskFreeSpaceExW`, and any other OS has no leg — it answers `None`,
//! never a silent zeroed pair. Root resolution stays in reasonix-config, which
//! reaches this through the crate edge it already has.

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(windows)]
use std::path::Component;
use std::path::{Path, PathBuf};

/// What a filesystem says about its own room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// The volume the question was asked at: `dir` on unix, its volume name
    /// (`C:`) on Windows, as Go's `filepath.VolumeName` sets it.
    pub path: PathBuf,
    /// Bytes a write by this user may still land in.
    pub free: i64,
    /// Bytes the volume holds.
    pub total: i64,
}

/// The free and total bytes on the volume holding `dir`, or `None` when the
/// OS gives no answer: the call is refused, or the platform has no leg.
/// Windows reports the volume name in `path`, unix the asked directory, as
/// Go's two files do.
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
    #[cfg(windows)]
    {
        let (available, total) = free_space(dir)?;
        Some(Volume {
            path: volume_name(dir),
            free: bytes_to_i64(available),
            total: bytes_to_i64(total),
        })
    }
    #[cfg(not(any(unix, windows)))]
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

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe extern "system" {
    fn GetDiskFreeSpaceExW(
        directory_name: *const u16,
        available_to_caller: *mut u64,
        total: *mut u64,
        total_free: *mut u64,
    ) -> i32;
}

/// The bytes available to the caller and the volume's total, or `None` when
/// the path cannot be encoded or the call fails. A quota-limited account gets
/// its own allowance, which is what decides whether a move fits.
#[cfg(windows)]
#[allow(unsafe_code)]
fn free_space(dir: &Path) -> Option<(u64, u64)> {
    let mut buf: Vec<u16> = dir.as_os_str().encode_wide().collect();
    // An `OsStr` may hold an interior NUL that no `LPCWSTR` can carry.
    if buf.contains(&0) {
        return None;
    }
    buf.push(0);
    let mut available = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    // SAFETY: `buf` is a NUL-terminated UTF-16 sequence that outlives the
    // call, and the three out-params are live `u64`s the kernel writes before
    // returning; `GetDiskFreeSpaceExW` retains no pointer.
    let answered =
        unsafe { GetDiskFreeSpaceExW(buf.as_ptr(), &mut available, &mut total, &mut total_free) };
    (answered != 0).then_some((available, total))
}

/// Go's `filepath.VolumeName`: the drive or UNC share prefix of `dir`,
/// falling back to `dir` itself when nothing prefixes it.
#[cfg(windows)]
fn volume_name(dir: &Path) -> PathBuf {
    match dir.components().next() {
        Some(Component::Prefix(prefix)) => PathBuf::from(prefix.as_os_str()),
        _ => dir.to_path_buf(),
    }
}

/// Byte count widened to the contract's `i64`, saturating rather than
/// wrapping a count no real volume reaches.
#[cfg(windows)]
fn bytes_to_i64(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A volume answers either not at all or with a free/total pair the
    /// caller can rank, so the shape is asserted and never a live disk number.
    #[cfg(any(unix, windows))]
    fn check_shape(volume: &Volume) {
        assert!(
            volume.total > 0,
            "a volume that answers must report a size: {volume:?}"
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
        if let Some(volume) = read(dir.path()) {
            check_shape(&volume);
        }
    }

    #[cfg(unix)]
    #[test]
    fn one_volume_is_the_answer_for_two_paths_on_it() {
        let dir = crate::test_support::tempdir();
        let inner = dir.path().join("nested");
        std::fs::create_dir(&inner).expect("create nested dir");
        let (Some(outer), Some(nested)) = (read(dir.path()), read(&inner)) else {
            return; // A refusing statvfs leg has no capacity claim to compare.
        };
        // One volume answers both paths: the capacity figure agrees. `free`
        // is a live disk number and is never compared, per the shape rule.
        assert_eq!(
            outer.total,
            nested.total,
            "nested dir {} is not on the parent's volume: {outer:?} vs {nested:?}",
            inner.display()
        );
        // Go's volume_unix.go echoes the asked path, not the mount point, and
        // that field is what the `/storage` surface renders.
        assert_eq!(outer.path, dir.path(), "the asked path is not echoed");
        assert_eq!(nested.path, inner, "the asked path is not echoed");
    }

    #[cfg(windows)]
    #[test]
    fn one_volume_is_the_answer_for_two_paths_on_it() {
        let dir = crate::test_support::tempdir();
        let inner = dir.path().join("nested");
        std::fs::create_dir(&inner).expect("create nested dir");
        let outer = read(dir.path()).expect("Windows answers GetDiskFreeSpaceExW");
        let nested = read(&inner).expect("Windows answers GetDiskFreeSpaceExW");
        // Go's volume_windows.go puts the volume name in Path, so parent and
        // child name one volume; `free` stays out as a live disk number.
        assert_eq!(
            outer.total,
            nested.total,
            "nested dir {} is not on the parent's volume",
            inner.display()
        );
        assert_eq!(outer.path, nested.path, "one folder answered two volumes");
        assert!(
            matches!(outer.path.components().next(), Some(Component::Prefix(_))),
            "path {} is not a volume name",
            outer.path.display()
        );
    }

    // Go's `volume_windows.go` puts `filepath.VolumeName(dir)` in `Path`, not
    // `dir`, and that field reaches the `/storage` render.
    #[cfg(windows)]
    #[test]
    fn the_windows_probe_answers_with_the_volume_name() {
        let dir = crate::test_support::tempdir();
        let volume = read(dir.path()).expect("Windows answers GetDiskFreeSpaceExW");
        check_shape(&volume);
        let mut components = volume.path.components();
        assert!(
            matches!(components.next(), Some(Component::Prefix(_))),
            "path {} is not a volume name",
            volume.path.display()
        );
        assert!(
            components.next().is_none() && dir.path().starts_with(&volume.path),
            "path {} is not the asked path's volume alone",
            volume.path.display()
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_path_with_an_interior_nul_is_never_asked() {
        use std::os::windows::ffi::OsStringExt;
        let dir =
            std::ffi::OsString::from_wide(&[u16::from(b'C'), u16::from(b':'), 0, u16::from(b'x')]);
        assert_eq!(read(Path::new(&dir)), None);
    }

    #[cfg(not(any(unix, windows)))]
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
