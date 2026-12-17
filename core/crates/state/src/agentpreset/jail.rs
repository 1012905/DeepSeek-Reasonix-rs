//! Confined reads of a declaration file (Go `os.OpenRoot`, `filepath.IsLocal`
//! and `checkProjectDeclaration`). Every hop is opened from its parent handle
//! with `O_NOFOLLOW`, so a hostile name reaches no path outside the base.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use cap_fs_ext::{
    DirExt, FollowSymlinks, MetadataExt as _, OpenOptionsFollowExt, OpenOptionsSyncExt,
};
use cap_std::ambient_authority;
use cap_std::fs::{Dir, OpenOptions};

use super::store::PresetError;

/// Go `maxDefinitionBytes`.
pub(super) const MAX_DEFINITION_BYTES: u64 = 4 << 20;

/// Go `filepath.IsLocal` for one segment: not empty, not `.`/`..`, no
/// separator or volume, no leading dash a flag parser would read, and on
/// Windows no trailing dot, space, or reserved device name.
pub(super) fn is_local(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.starts_with('-') {
        return false;
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    if !cfg!(windows) {
        return true;
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$") {
        return false;
    }
    if let Some(rest) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    {
        return !(rest.len() == 1 && matches!(rest.as_bytes()[0], b'1'..=b'9'));
    }
    true
}

/// One scope's base directory, held as a descriptor-relative root.
pub(super) struct Jail {
    base: PathBuf,
    root: Dir,
}

impl Jail {
    /// Go `os.OpenRoot(base)`: a base that is absent answers with the not-found
    /// arm, which callers read as "nothing stored here".
    pub(super) fn open(base: PathBuf) -> Result<Self, PresetError> {
        let root = Dir::open_ambient_dir(&base, ambient_authority())
            .map_err(|source| io_error("open preset root", &base, source))?;
        Ok(Self { base, root })
    }

    /// Reads `<dirs>/<name>.json` under the handle, refusing a symbolic link in
    /// any hop before its target is opened (Go walks the components with
    /// `Lstat`).
    pub(super) fn read(&self, dirs: &[&str], name: &str) -> Result<Vec<u8>, PresetError> {
        if !is_local(name) {
            return Err(PresetError::declaration_invalid());
        }
        let file = super::store::declaration_file(name);
        let mut dir = self
            .root
            .try_clone()
            .map_err(|source| io_error("open preset root", &self.base, source))?;
        let mut walked = self.base.clone();
        for part in dirs {
            walked.push(part);
            dir = descend(&dir, part, &walked)?;
        }
        walked.push(&file);
        read_declaration(&dir, &file, &walked)
    }
}

fn descend(dir: &Dir, name: &str, path: &Path) -> Result<Dir, PresetError> {
    let before = dir
        .symlink_metadata(name)
        .map_err(|source| io_error("stat preset directory", path, source))?;
    if before.is_symlink() {
        return Err(PresetError::crosses_link());
    }
    let child = dir
        .open_dir_nofollow(name)
        .map_err(|source| io_error("open preset directory", path, source))?;
    let opened = child
        .metadata(".")
        .map_err(|source| io_error("stat preset directory", path, source))?;
    if !same_file(&before, &opened) {
        return Err(PresetError::FileChanged {
            path: path.to_path_buf(),
        });
    }
    Ok(child)
}

/// Go `readDeclarationFile`: a regular file of at most `maxDefinitionBytes`,
/// read through the handle that refused the link.
fn read_declaration(dir: &Dir, name: &str, path: &Path) -> Result<Vec<u8>, PresetError> {
    let before = dir
        .symlink_metadata(name)
        .map_err(|source| io_error("stat preset declaration", path, source))?;
    if before.is_symlink() {
        return Err(PresetError::crosses_link());
    }
    if !before.is_file() || before.len() > MAX_DEFINITION_BYTES {
        return Err(PresetError::declaration_invalid());
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No).nonblock(true);
    let mut file = dir
        .open_with(name, &options)
        .map_err(|source| io_error("read preset declaration", path, source))?;
    let opened = file
        .metadata()
        .map_err(|source| io_error("stat preset declaration", path, source))?;
    if !same_file(&before, &opened) {
        return Err(PresetError::FileChanged {
            path: path.to_path_buf(),
        });
    }
    if !opened.is_file() || opened.len() > MAX_DEFINITION_BYTES {
        return Err(PresetError::declaration_invalid());
    }
    let mut data = Vec::new();
    (&mut file)
        .take(MAX_DEFINITION_BYTES + 1)
        .read_to_end(&mut data)
        .map_err(|source| io_error("read preset declaration", path, source))?;
    if u64::try_from(data.len()).unwrap_or(u64::MAX) > MAX_DEFINITION_BYTES {
        return Err(PresetError::declaration_invalid());
    }
    Ok(data)
}

fn same_file(left: &cap_std::fs::Metadata, right: &cap_std::fs::Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn io_error(op: &'static str, path: &Path, source: io::Error) -> PresetError {
    PresetError::Io {
        op,
        path: path.to_path_buf(),
        source,
    }
}
