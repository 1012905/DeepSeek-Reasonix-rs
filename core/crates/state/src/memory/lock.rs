use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

use reasonix_core::filelock::{self, FileLockError, FileLockGuard};
use sha2::{Digest, Sha256};

use super::paths::blank_directory;
use super::{Error, Store};

const WAIT: Duration = Duration::from_secs(2);

pub(crate) struct MutationGuard {
    _process: MutexGuard<'static, ()>,
    files: FileMutationGuard,
}

impl Drop for MutationGuard {
    fn drop(&mut self) {
        self.files.release();
    }
}

pub(crate) struct FileMutationGuard {
    files: Vec<FileLockGuard>,
}

impl FileMutationGuard {
    fn release(&mut self) {
        while self.files.pop().is_some() {}
    }
}

impl Drop for FileMutationGuard {
    fn drop(&mut self) {
        self.release();
    }
}

pub(crate) fn lock_mutations(store: &Store) -> Result<MutationGuard, Error> {
    let process = super::MUTATIONS.lock().map_err(|_| {
        Error::io(
            "lock memory mutations",
            &store.dir,
            std::io::Error::other("mutation mutex poisoned"),
        )
    })?;
    let files = lock_files(store)?;
    Ok(MutationGuard {
        _process: process,
        files,
    })
}

pub(crate) fn lock_files(store: &Store) -> Result<FileMutationGuard, Error> {
    let keys = mutation_lock_keys(store);
    if keys.is_empty() {
        return Ok(FileMutationGuard { files: Vec::new() });
    }
    if blank_directory(&store.lock_dir) {
        return Err(Error::StoreLockUnavailable);
    }
    // A default lock directory nests inside the store; creating it must not
    // decide the store directory's own mode, which save publishes at 0755.
    if !store.dir.as_os_str().is_empty() && store.lock_dir.starts_with(&store.dir) {
        reasonix_core::fileutil::mkdir_all_mode(&store.dir, 0o755)
            .map_err(|source| Error::io("create memory directory", &store.dir, source))?;
    }
    reasonix_core::fileutil::mkdir_all_mode(&store.lock_dir, 0o700)
        .map_err(|source| Error::io("create memory lock directory", &store.lock_dir, source))?;
    let deadline = Instant::now() + WAIT;
    let mut files = Vec::with_capacity(keys.len());
    for key in keys {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match filelock::acquire(&memory_lock_path(&store.lock_dir, &key), remaining) {
            Ok(guard) => files.push(guard),
            Err(FileLockError::DeadlineExceeded) => {
                return Err(Error::StoreLocked {
                    dir: key,
                    waited: WAIT,
                });
            }
            Err(source) => return Err(Error::StoreLock { source }),
        }
    }
    Ok(FileMutationGuard { files })
}

pub(crate) fn mutation_lock_keys(store: &Store) -> Vec<String> {
    let mut keys = BTreeSet::new();
    for dir in [&store.dir, &store.global_dir] {
        if blank_directory(dir) {
            continue;
        }
        let key = canonical_lock_dir(dir);
        if !key.is_empty() {
            keys.insert(key);
        }
    }
    keys.into_iter().collect()
}

fn canonical_lock_dir(dir: &Path) -> String {
    let trimmed = dir
        .to_str()
        .map_or_else(|| dir.to_path_buf(), |value| PathBuf::from(value.trim()));
    if trimmed.as_os_str().is_empty() {
        return String::new();
    }
    let absolute = std::path::absolute(&trimmed).unwrap_or(trimmed);
    let absolute = clean(&absolute);
    let resolved = fs::canonicalize(&absolute).or_else(|_| {
        let parent = absolute
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::canonicalize(parent).map(|parent| parent.join(absolute.file_name().unwrap_or_default()))
    });
    let resolved = resolved.unwrap_or(absolute);
    normalized_key(&resolved)
}

fn normalized_key(path: &Path) -> String {
    let value = path.to_string_lossy().into_owned();
    #[cfg(windows)]
    let value = {
        let mut value = value.replace('\\', "/").to_lowercase();
        if let Some(unc) = value.strip_prefix("//?/unc/") {
            value = format!("//{unc}");
        } else if let Some(rest) = value.strip_prefix("//?/") {
            value = rest.to_owned();
        }
        value
    };
    value
}

fn clean(path: &Path) -> PathBuf {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match parts.last() {
                Some(Component::Normal(_)) => {
                    parts.pop();
                }
                Some(Component::ParentDir) | None => parts.push(component),
                _ => {}
            },
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return PathBuf::from(".");
    }
    let mut out = OsString::new();
    for component in parts {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::Normal(name) => {
                push_component(&mut out, name);
            }
            Component::ParentDir => {
                push_component(&mut out, std::ffi::OsStr::new(".."));
            }
            Component::CurDir => {}
        }
    }
    PathBuf::from(out)
}

fn push_component(out: &mut OsString, name: &std::ffi::OsStr) {
    if !out.is_empty()
        && !out
            .as_encoded_bytes()
            .last()
            .is_some_and(|byte| *byte == b'/' || *byte == b'\\')
    {
        out.push(std::path::MAIN_SEPARATOR_STR);
    }
    out.push(name);
}

pub(crate) fn memory_lock_path(root: &Path, key: &str) -> PathBuf {
    let digest = Sha256::digest(key.as_bytes());
    let mut hex = String::with_capacity(digest.len() * 2);
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    for byte in digest {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    root.join(format!("{hex}.lock"))
}
