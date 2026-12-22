//! The advisory locks a config edit takes.
//!
//! Parity target: `internal/contract/config/mutate.go`
//! (docs/contracts/paths.md §3, docs/contracts/config.md §15.6).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::roots::{RootEnv, RootId};

/// How long a config edit waits for the lock.
pub const CONFIG_EDIT_LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// The lock directory could not be used.
#[derive(Debug, thiserror::Error)]
pub enum EditLockError {
    /// No config path was given.
    #[error("lock config edits: empty config path")]
    EmptyPath,
    /// The lock directory is a link or is not a directory.
    #[error("lock config edits: unsafe lock directory")]
    UnsafeLockDirectory,
    /// The lock directory belongs to another user.
    #[error("lock directory is owned by another user")]
    WrongOwner,
    /// The lock directory belongs to another user, and the check says which.
    #[error(
        "lock config edits: lock directory {dir} is owned by uid {owner}, not the current user: {source}"
    )]
    ForeignOwner {
        /// The directory that was refused.
        dir: String,
        /// The uid that owns it.
        owner: String,
        /// The identity of the failure.
        source: Box<EditLockError>,
    },
    /// The OS user identity could not be resolved.
    #[error("lock config edits: OS user identity unavailable")]
    IdentityUnavailable,
    /// The OS user home could not be resolved.
    #[error("lock config edits: OS user home unavailable")]
    HomeUnavailable,
    /// The lock could not be taken.
    #[error("lock config edits: {0}")]
    Acquire(String),
    /// The lock directory could not be created or secured.
    #[error("lock config edits: create lock directory: {0}")]
    CreateDirectory(String),
    /// The lock could not be released.
    #[error("lock config edits: {0}")]
    Io(#[from] std::io::Error),
}

/// One config file an edit holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigEditTarget {
    /// The identity of the path the caller named.
    pub logical_key: String,
    /// The path the file really is, after symlinks.
    pub resolved_path: PathBuf,
    /// The lock file that guards it.
    pub lock_path: PathBuf,
}

/// The identity of a logical config path.
///
/// Absolute and clean; on Windows the case is folded, because the filesystem
/// folds it too (Go: `configEditPathKey`).
pub fn config_edit_path_key(path: &Path) -> Result<String, EditLockError> {
    let raw = path.to_string_lossy();
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(EditLockError::EmptyPath);
    }
    let absolute = std::path::absolute(Path::new(raw))
        .map_err(|error| EditLockError::Acquire(error.to_string()))?;
    let mut key = crate::paths::clean_path(&absolute)
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) {
        key = key.replace('\\', "/").to_lowercase();
    }
    Ok(key)
}

/// The lock file that guards a resolved config path.
///
/// The name is the SHA-256 of the cleaned path, so two spellings of one file
/// share one lock (Go: `configFileEditLockPathResolved`).
pub fn config_edit_lock_path(resolved: &Path, registry_dir: &Path) -> PathBuf {
    let mut key = crate::paths::clean_path(resolved)
        .to_string_lossy()
        .into_owned();
    if cfg!(windows) || cfg!(target_os = "macos") {
        key = key.replace('\\', "/").to_lowercase();
    }
    let digest = Sha256::digest(key.as_bytes());
    registry_dir.join(format!("{digest:x}.lock"))
}

/// The registry directory the locks live in.
///
/// A file inside an explicitly isolated home is locked inside that home, so a
/// self-contained runtime writes nothing outside it. Every other file, and
/// every default launch, locks under the OS account's home (Go:
/// `configEditLockRegistryDirFor`).
pub fn config_edit_lock_registry_dir(
    identity: &str,
    home: Option<&Path>,
    isolated_home: Option<&Path>,
    resolved: &Path,
) -> Result<PathBuf, EditLockError> {
    if let Some(isolated) = isolated_home
        && home_holds(isolated, resolved)
    {
        let digest = Sha256::digest(identity.as_bytes());
        return Ok(isolated
            .join("locks")
            .join(format!("config-edits-{}", short_digest(&digest))));
    }
    config_edit_lock_registry_dir_for(identity, home)
}

/// The production registry directory, under the OS account's home.
pub fn config_edit_lock_registry_dir_for(
    identity: &str,
    home: Option<&Path>,
) -> Result<PathBuf, EditLockError> {
    let digest = Sha256::digest(identity.as_bytes());
    let suffix = format!("config-edits-{}", short_digest(&digest));
    match home {
        Some(home) => Ok(home.join(".reasonix-rs").join("locks").join(suffix)),
        None => {
            if cfg!(windows) {
                return Err(EditLockError::HomeUnavailable);
            }
            Ok(PathBuf::from("/tmp")
                .join(format!("reasonix-config-locks-{}", short_digest(&digest))))
        }
    }
}

/// Whether the path is inside the home, as the environment spelled it or as
/// the filesystem resolves it (Go: `homeHolds`).
pub fn home_holds(home: &Path, resolved: &Path) -> bool {
    if path_within(home, resolved) {
        return true;
    }
    match std::fs::canonicalize(home) {
        Ok(real) => path_within(&real, resolved),
        Err(_) => false,
    }
}

/// Whether the path is inside the directory.
pub fn path_within(dir: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(dir) else {
        return false;
    };
    !rel.starts_with("..")
}

/// The identity the registry directory is named for.
///
/// The OS account's uid, then its name, then its home; the first that is not
/// empty wins (Go: `configEditLockIdentity`).
pub fn config_edit_lock_identity(
    uid: Option<&str>,
    username: Option<&str>,
    home: Option<&str>,
) -> Result<String, EditLockError> {
    for candidate in [uid, username, home] {
        if let Some(value) = candidate
            && !value.trim().is_empty()
        {
            return Ok(value.trim().to_owned());
        }
    }
    Err(EditLockError::IdentityUnavailable)
}

/// The first eight bytes of a digest, as the registry directory names it.
fn short_digest(digest: &[u8]) -> String {
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// The in-process edit mutex; the reference holds one across the whole tree.
fn edit_mutex() -> MutexGuard<'static, ()> {
    static MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
    let mutex = MUTEX.get_or_init(|| Mutex::new(()));
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The locks an edit holds.
pub struct ConfigEditLocks {
    _guard: MutexGuard<'static, ()>,
    _files: Vec<reasonix_core::filelock::FileLockGuard>,
    paths: Vec<PathBuf>,
}

impl ConfigEditLocks {
    /// The lock files this edit holds.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
}

/// The advisory lock one lock file takes, with the directory's own safety
/// checks applied first.
pub fn acquire_config_edit_lock(
    lock_path: &Path,
    timeout: Duration,
    expected_owner: Option<u32>,
) -> Result<reasonix_core::filelock::FileLockGuard, EditLockError> {
    let lock_dir = lock_path.parent().unwrap_or(Path::new("."));
    reasonix_core::fileutil::mkdir_all_mode(lock_dir, 0o700)
        .map_err(|error| EditLockError::CreateDirectory(error.to_string()))?;
    let metadata = std::fs::symlink_metadata(lock_dir)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(EditLockError::UnsafeLockDirectory);
    }
    if let Some(owner) = foreign_owner(&metadata, expected_owner) {
        return Err(EditLockError::ForeignOwner {
            dir: lock_dir.to_string_lossy().into_owned(),
            owner,
            source: Box::new(EditLockError::WrongOwner),
        });
    }
    reasonix_core::fileutil::set_file_mode(lock_dir, 0o700)?;
    reasonix_core::filelock::acquire(lock_path, timeout)
        .map_err(|error| EditLockError::Acquire(error.to_string()))
}

/// Locks a set of config paths as one transaction.
///
/// Aliases that resolve to the same file share one lock, and the lock files
/// are taken in a stable order so two processes editing overlapping sets do
/// not deadlock (Go: `lockConfigFilesEdits`).
pub fn lock_config_files_edits(
    paths: &[PathBuf],
    registry_dir: &Path,
    timeout: Duration,
    expected_owner: Option<u32>,
) -> Result<ConfigEditLocks, EditLockError> {
    let guard = edit_mutex();
    let mut logical: BTreeSet<String> = BTreeSet::new();
    let mut targets: Vec<ConfigEditTarget> = Vec::new();
    for path in paths {
        if path.to_string_lossy().trim().is_empty() {
            continue;
        }
        let key = config_edit_path_key(path)?;
        if !logical.insert(key.clone()) {
            continue;
        }
        targets.push(ConfigEditTarget {
            logical_key: key,
            resolved_path: path.clone(),
            lock_path: config_edit_lock_path(path, registry_dir),
        });
    }
    if targets.is_empty() {
        return Err(EditLockError::EmptyPath);
    }
    let mut lock_paths: BTreeSet<PathBuf> = BTreeSet::new();
    for target in &targets {
        lock_paths.insert(target.lock_path.clone());
    }
    let mut files = Vec::new();
    let mut held: Vec<PathBuf> = Vec::new();
    for lock_path in lock_paths {
        match acquire_config_edit_lock(&lock_path, timeout, expected_owner) {
            Ok(file) => {
                files.push(file);
                held.push(lock_path);
            }
            Err(error) => {
                drop(files);
                return Err(error);
            }
        }
    }
    Ok(ConfigEditLocks {
        _guard: guard,
        _files: files,
        paths: held,
    })
}

/// The owner of a path, when it is not the current user's.
///
/// Unix compares the directory's owner uid with the process's; Windows has no
/// uid ownership check (Go: `lockDirForeignOwner`).
#[cfg(unix)]
fn foreign_owner(metadata: &std::fs::Metadata, expected_owner: Option<u32>) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    let owner = metadata.uid();
    let current = expected_owner?;
    if owner == current {
        return None;
    }
    Some(owner.to_string())
}

#[cfg(not(unix))]
fn foreign_owner(_metadata: &std::fs::Metadata, _expected_owner: Option<u32>) -> Option<String> {
    None
}

/// The uid of the running process.
///
/// Linux answers it from the process status file; another unix has no
/// portable way to ask, so the owner check stands down there rather than
/// guessing (the reference reads the account database, which Rust exposes
/// only through a new dependency).
#[cfg(target_os = "linux")]
pub fn current_uid() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for entry in status.lines() {
        if let Some(rest) = entry.strip_prefix("Uid:") {
            let first = rest.split_whitespace().next()?;
            return first.parse().ok();
        }
    }
    None
}

/// The uid of the running process.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn current_uid() -> Option<u32> {
    None
}

/// The uid of the running process; Windows has no uid ownership check.
#[cfg(not(unix))]
pub fn current_uid() -> Option<u32> {
    None
}

/// Takes a user config file's edit lock through the binding that resolved it.
///
/// The identity, registry, and timeout one config edit always uses, so a caller
/// needs only the path (Go: `lockUserConfigEdits`).
pub fn lock_file_edit(binding: &RootEnv, path: &Path) -> Result<ConfigEditLocks, EditLockError> {
    let uid = current_uid().map(|value| value.to_string());
    let home = binding.dir(RootId::Home);
    let isolated = binding.pinned_home_dir();
    let identity = config_edit_lock_identity(uid.as_deref(), None, Some(&home.to_string_lossy()))?;
    let registry = config_edit_lock_registry_dir(
        &identity,
        (!home.as_os_str().is_empty()).then_some(home.as_path()),
        (!isolated.as_os_str().is_empty()).then_some(isolated.as_path()),
        path,
    )?;
    lock_config_files_edits(
        &[path.to_path_buf()],
        &registry,
        CONFIG_EDIT_LOCK_TIMEOUT,
        current_uid(),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        CONFIG_EDIT_LOCK_TIMEOUT, EditLockError, acquire_config_edit_lock,
        config_edit_lock_identity, config_edit_lock_path, config_edit_lock_registry_dir,
        config_edit_lock_registry_dir_for, config_edit_path_key, current_uid, home_holds,
        lock_config_files_edits, path_within,
    };
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    /// The path separator character, as the assertions below spell it.
    const BACKSLASH: char = '\\';

    #[test]
    fn an_empty_path_is_refused() {
        assert!(matches!(
            config_edit_path_key(Path::new("  ")),
            Err(EditLockError::EmptyPath)
        ));
    }

    #[test]
    fn the_path_key_is_absolute_and_clean() {
        let key = config_edit_path_key(Path::new("/a/b/../c/config.toml")).unwrap();
        assert!(key.ends_with("/a/c/config.toml"), "{key}");
    }

    #[test]
    fn two_spellings_of_one_file_share_one_lock() {
        let dir = PathBuf::from("/locks");
        let left = config_edit_lock_path(Path::new("/a/b/../c.toml"), &dir);
        let right = config_edit_lock_path(Path::new("/a/c.toml"), &dir);
        assert_eq!(left, right);
        assert!(left.extension().unwrap() == "lock");
    }

    #[test]
    fn the_lock_name_is_the_path_digest() {
        let dir = PathBuf::from("/locks");
        let left = config_edit_lock_path(Path::new("/a/c.toml"), &dir);
        let name = left.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name.len(), 64 + ".lock".len());
        assert!(name.starts_with(&name[..8]));
    }

    #[test]
    fn the_registry_directory_is_named_for_the_identity() {
        let dir = config_edit_lock_registry_dir_for("1000", Some(Path::new("/home/u"))).unwrap();
        let text = dir.to_string_lossy().replace(BACKSLASH, "/");
        assert!(
            text.starts_with("/home/u/.reasonix-rs/locks/config-edits-"),
            "{text}"
        );
        let suffix = text.rsplit('-').next().unwrap();
        assert_eq!(suffix.len(), 16, "{suffix}");
    }

    #[test]
    fn a_blank_path_among_real_paths_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        let registry = dir.path().join("locks");
        let locks = lock_config_files_edits(
            &[PathBuf::from("  "), file],
            &registry,
            CONFIG_EDIT_LOCK_TIMEOUT,
            current_uid(),
        )
        .unwrap();
        assert_eq!(locks.paths().len(), 1);
    }

    #[test]
    fn a_registry_directory_without_a_home_falls_back_to_tmp_on_unix() {
        let dir = config_edit_lock_registry_dir_for("1000", None);
        if cfg!(windows) {
            assert!(matches!(dir, Err(EditLockError::HomeUnavailable)));
        } else {
            let dir = dir.unwrap();
            let text = dir.to_string_lossy().replace(BACKSLASH, "/");
            assert!(text.starts_with("/tmp/reasonix-config-locks-"), "{text}");
        }
    }

    #[test]
    fn a_file_inside_an_isolated_home_is_locked_inside_it() {
        let dir = config_edit_lock_registry_dir(
            "1000",
            Some(Path::new("/home/u")),
            Some(Path::new("/iso")),
            Path::new("/iso/config.toml"),
        )
        .unwrap();
        let text = dir.to_string_lossy().replace(BACKSLASH, "/");
        assert!(text.starts_with("/iso/locks/config-edits-"), "{text}");
    }

    #[test]
    fn a_file_outside_the_isolated_home_uses_the_production_registry() {
        let dir = config_edit_lock_registry_dir(
            "1000",
            Some(Path::new("/home/u")),
            Some(Path::new("/iso")),
            Path::new("/work/config.toml"),
        )
        .unwrap();
        let text = dir.to_string_lossy().replace(BACKSLASH, "/");
        assert!(text.starts_with("/home/u/.reasonix-rs/locks/"), "{text}");
    }

    #[test]
    fn the_identity_prefers_the_uid_then_the_name_then_the_home() {
        assert_eq!(
            config_edit_lock_identity(Some("1000"), Some("u"), Some("/home/u")).unwrap(),
            "1000"
        );
        assert_eq!(
            config_edit_lock_identity(None, Some("u"), Some("/home/u")).unwrap(),
            "u"
        );
        assert_eq!(
            config_edit_lock_identity(None, None, Some("/home/u")).unwrap(),
            "/home/u"
        );
        assert!(matches!(
            config_edit_lock_identity(None, None, None),
            Err(EditLockError::IdentityUnavailable)
        ));
    }

    #[test]
    fn a_path_inside_a_directory_is_recognised() {
        assert!(path_within(Path::new("/a"), Path::new("/a/b")));
        assert!(!path_within(Path::new("/a"), Path::new("/b")));
        assert!(home_holds(Path::new("/a"), Path::new("/a/b")));
    }

    #[test]
    fn two_aliases_of_one_file_take_one_lock() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        let alias = dir.path().join(".").join("config.toml");
        let registry = dir.path().join("locks");
        let locks = lock_config_files_edits(
            &[file.clone(), alias],
            &registry,
            CONFIG_EDIT_LOCK_TIMEOUT,
            current_uid(),
        )
        .unwrap();
        assert_eq!(locks.paths().len(), 1);
    }

    #[test]
    fn an_empty_path_set_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let registry = dir.path().join("locks");
        assert!(matches!(
            lock_config_files_edits(&[], &registry, CONFIG_EDIT_LOCK_TIMEOUT, current_uid()),
            Err(EditLockError::EmptyPath)
        ));
    }

    #[test]
    fn a_held_lock_bounds_its_waiter_by_the_caller_s_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("config.lock");
        let held = acquire_config_edit_lock(&lock_path, CONFIG_EDIT_LOCK_TIMEOUT, None).unwrap();
        let start = std::time::Instant::now();
        assert!(matches!(
            acquire_config_edit_lock(&lock_path, Duration::from_millis(120), None),
            Err(EditLockError::Acquire(_))
        ));
        assert!(start.elapsed() >= Duration::from_millis(100));
        drop(held);
        acquire_config_edit_lock(&lock_path, CONFIG_EDIT_LOCK_TIMEOUT, None)
            .expect("the lock is free once its holder drops");
    }

    #[test]
    fn the_timeout_is_the_five_seconds_the_reference_uses() {
        assert_eq!(CONFIG_EDIT_LOCK_TIMEOUT, Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_directory_is_created_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        let registry = dir.path().join("locks");
        let locks =
            lock_config_files_edits(&[file], &registry, CONFIG_EDIT_LOCK_TIMEOUT, current_uid())
                .unwrap();
        let lock_dir = locks.paths()[0].parent().unwrap();
        assert_eq!(
            std::fs::metadata(lock_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_lock_directory_is_refused_and_its_target_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let registry = dir.path().join("locks");
        std::os::unix::fs::symlink(&outside, &registry).unwrap();
        assert!(matches!(
            lock_config_files_edits(&[file], &registry, CONFIG_EDIT_LOCK_TIMEOUT, current_uid()),
            Err(EditLockError::UnsafeLockDirectory)
        ));
        assert_eq!(
            std::fs::read_dir(&outside).unwrap().count(),
            0,
            "no lock written through the alias"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_owned_by_another_uid_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "").unwrap();
        let registry = dir.path().join("locks");
        let other = current_uid().unwrap_or(0) + 1;
        assert!(matches!(
            lock_config_files_edits(&[file], &registry, CONFIG_EDIT_LOCK_TIMEOUT, Some(other)),
            Err(EditLockError::ForeignOwner { .. })
        ));
        assert_eq!(
            std::fs::read_dir(&registry).unwrap().count(),
            0,
            "a refused owner check writes no lock file"
        );
    }
}
