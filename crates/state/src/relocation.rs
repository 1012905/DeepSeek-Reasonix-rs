//! Adoption of the state entries an earlier storage relocation left in the
//! previous root (Go `internal/state/migration/relocated_state.go`,
//! docs/contracts/session-format.md §19.5).
//!
//! Each entry is merged once and then set aside as `<name>.adopted`, so a file
//! the user deletes afterwards is not brought back by the next run. Nothing
//! already in the new root is overwritten.

use std::fs;
use std::io;
use std::path::Path;

use reasonix_core::fileutil;

use crate::workspacelist;

/// What adoption did, as the notice a caller renders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdoptionNotice {
    /// Entries copied or merged, in inventory order.
    Brought(Vec<String>),
    /// One entry could not be brought across; the rest still proceed.
    Failed { name: String, error: String },
}

impl AdoptionNotice {
    /// The Go event text (relocated_state.go `sink.Emit`).
    pub fn text(&self) -> String {
        match self {
            AdoptionNotice::Brought(names) => format!(
                "brought [{}] across from the previous storage location",
                names.join(" ")
            ),
            AdoptionNotice::Failed { name, error } => {
                format!("could not bring {name} across from the previous storage location: {error}")
            }
        }
    }
}

impl std::fmt::Display for AdoptionNotice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text())
    }
}

/// Brings across what an earlier relocation left in `home`, returning the
/// adopted entry names in `entries` order and emitting one notice per failure
/// plus one for the batch.
///
/// `entries` is `StateRootEntriesEarlyMovesLeft` as the caller declares it:
/// the inventory belongs to reasonix-platform, which this crate cannot reach.
/// `redirected_roots` is the caller's report that this run pinned
/// `REASONIX_RS_HOME`/`REASONIX_RS_STATE_HOME`: a scratch run did not ask for the
/// production install to be moved into it.
pub fn adopt_relocated_state_entries(
    home: &Path,
    state: &Path,
    entries: &[&str],
    redirected_roots: bool,
    sink: &mut dyn FnMut(AdoptionNotice),
) -> Vec<String> {
    if redirected_roots || home.as_os_str().is_empty() || state.as_os_str().is_empty() {
        return Vec::new();
    }
    if same_dir(state, home) {
        return Vec::new();
    }
    let mut adopted = Vec::new();
    for name in entries {
        let name: &str = name;
        let src = home.join(name);
        let dst = state.join(name);
        // A link or junction points at data this run does not own, and a
        // socket or device is not data at all; copying nothing and renaming
        // either would disable it.
        let Ok(meta) = fs::symlink_metadata(&src) else {
            continue;
        };
        if meta.file_type().is_symlink() || !(meta.is_file() || meta.is_dir()) {
            continue;
        }
        match adopt_entry(name, &src, &dst) {
            Ok(0) => {}
            Ok(_) => adopted.push(name.to_owned()),
            Err(err) => sink(AdoptionNotice::Failed {
                name: name.to_owned(),
                error: err.to_string(),
            }),
        }
    }
    if !adopted.is_empty() {
        sink(AdoptionNotice::Brought(adopted.clone()));
    }
    adopted
}

fn adopt_entry(name: &str, src: &Path, dst: &Path) -> io::Result<usize> {
    if name == workspacelist::FILE_NAME {
        return workspacelist::merge_once(dst, src).map_err(io::Error::other);
    }
    let copied = copy_missing_tree(src, dst)?;
    // A file the new root already has is that install's own and stays; the old
    // one is left where it is rather than renamed over a decision. A directory
    // is set aside only once its contents are accounted for.
    if copied == 0 && !is_empty_dir(src) {
        return Ok(0);
    }
    fileutil::rename_aside(src, workspacelist::ADOPTED_SUFFIX)?;
    Ok(copied)
}

/// Copies every regular file under `src` that `dst` lacks, answering how many
/// landed. A `src` that is gone copies nothing.
fn copy_missing_tree(src: &Path, dst: &Path) -> io::Result<usize> {
    let meta = match fs::metadata(src) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    if !meta.is_dir() {
        return copy_file_if_missing(src, dst);
    }
    fileutil::mkdir_all_mode(dst, 0o755)?;
    let mut copied = 0usize;
    copy_dir_contents(src, dst, &mut copied)?;
    Ok(copied)
}

fn copy_dir_contents(src: &Path, dst: &Path, copied: &mut usize) -> io::Result<()> {
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            fileutil::mkdir_all_mode(&target, 0o755)?;
            copy_dir_contents(&entry.path(), &target, copied)?;
        } else if file_type.is_file() {
            *copied += copy_file_if_missing(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Publishes `src` at `dst` only when `dst` is absent, answering 1 when it
/// landed. A hard link makes the publication whole-file and refuses to replace
/// a file another writer just created; a volume without hard links falls back
/// to a rename, which is still whole-file for any reader.
fn copy_file_if_missing(src: &Path, dst: &Path) -> io::Result<usize> {
    let mut input = match fs::File::open(src) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };
    let meta = input.metadata()?;
    if !meta.is_file() {
        return Ok(0);
    }
    let dir = dst.parent().unwrap_or_else(|| Path::new("."));
    fileutil::mkdir_all_mode(dir, 0o755)?;
    let base = dst
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (mut temp, temp_path) = fileutil::create_temp_file(dir, &format!("{base}.tmp-"), "")?;
    io::copy(&mut input, &mut temp)?;
    drop(temp);
    fs::set_permissions(&temp_path, meta.permissions())?;
    if fs::hard_link(&temp_path, dst).is_err() {
        if fs::symlink_metadata(dst).is_ok() {
            let _ = fs::remove_file(&temp_path);
            return Ok(0);
        }
        if let Err(err) = fs::rename(&temp_path, dst) {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }
        return Ok(1);
    }
    let _ = fs::remove_file(&temp_path);
    Ok(1)
}

/// Whether two roots name one directory (Go `samePath`: absolute compare).
fn same_dir(a: &Path, b: &Path) -> bool {
    let abs = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    abs(a) == abs(b)
}

fn is_empty_dir(path: &Path) -> bool {
    match fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => false,
    }
}
