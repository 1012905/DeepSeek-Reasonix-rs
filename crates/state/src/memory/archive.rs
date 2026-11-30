use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::Store;
use super::error::{Error, RollbackContext};
use super::index;
use super::model::{Memory, SaveResult};
use super::paths::{absolute, blank_directory, parse_memory_reference, safe_join, slug};
use super::read::{
    archive_stem, archive_time_from_name, fact_entries, find_active, find_archived_by_path,
    load_memory, max_known_revision, parse_memory, snapshot_revision,
};
use super::render::render;
use super::root::Root;
use super::save::{create_directory, validate_save, write_create};

pub(crate) fn archive(store: &Store, reference: &str) -> Result<PathBuf, Error> {
    let _mutation = store.lock_mutations()?;
    if store.disabled() {
        return Err(Error::StoreUnavailable);
    }
    let parsed = parse_memory_reference(reference);
    let (active, active_path, found) = find_active(store, reference)?;
    if found && reference.trim() == active.id {
        return archive_in_dir(active_path.parent().unwrap_or(&store.dir), &active.name);
    }
    if found && parsed.qualified {
        return archive_in_dir(active_path.parent().unwrap_or(&store.dir), &active.name);
    }
    if found {
        let mut last = PathBuf::new();
        for dir in store.dirs() {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let path = archive_in_dir(&dir, &active.name)?;
            if !path.as_os_str().is_empty() {
                last = path;
            }
        }
        return Ok(last);
    }
    if parsed.qualified {
        if parsed.name.is_empty() {
            return Err(Error::NameMissing);
        }
        return archive_in_dir(&store.dir_for(parsed.scope), &parsed.name);
    }
    let repaired = repair_archived_reference(store, &parsed.raw)?;
    if let Some(path) = repaired {
        return Ok(path);
    }
    let name = slug(reference);
    if name.is_empty() {
        return Err(Error::NameMissing);
    }
    let mut last = PathBuf::new();
    for dir in store.dirs() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let path = archive_in_dir(&dir, &name)?;
        if !path.as_os_str().is_empty() {
            last = path;
        }
    }
    Ok(last)
}

fn repair_archived_reference(store: &Store, reference: &str) -> Result<Option<PathBuf>, Error> {
    for base in store.dirs() {
        if blank_directory(&base) {
            continue;
        }
        for (path, _) in fact_entries(&base.join(".archive"))? {
            let Ok(Some(memory)) = load_memory(&path) else {
                continue;
            };
            if memory.id != reference {
                continue;
            }
            if index::remove_index_line(&base, &slug(&memory.name))? {
                return Ok(Some(path));
            }
        }
    }
    Ok(None)
}

fn archive_in_dir(dir: &Path, name: &str) -> Result<PathBuf, Error> {
    let (lines, contains) = index::index_lines_except(dir, name)?;
    let root = match super::root::Root::open(dir) {
        Ok(root) => root,
        Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => {
            if contains {
                index::flush_index(dir, &lines)?;
            }
            return Ok(PathBuf::new());
        }
        Err(error) => return Err(error),
    };
    let source = safe_join(dir, &format!("{name}.md"))?;
    match root.stat(&format!("{name}.md"), &source) {
        Ok(_) => {}
        Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => {
            if contains {
                index::flush_index(dir, &lines)?;
            }
            return Ok(PathBuf::new());
        }
        Err(error) => return Err(error),
    }
    create_directory(dir)?;
    let archive_dir = safe_join(dir, ".archive")?;
    if fs::symlink_metadata(&archive_dir).is_ok_and(|info| info.file_type().is_symlink()) {
        return Err(Error::io(
            "open archive root",
            &archive_dir,
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "archive directory is a symlink",
            ),
        ));
    }
    create_directory(&archive_dir)?;
    let archive = root.child_dir(".archive", true)?;
    let destination = unused_archive_path(&archive_dir, name, Utc::now(), &archive)?;
    rename(&source, &destination)?;
    if let Err(cause) = index::flush_index(dir, &lines) {
        if let Err(rollback) = rename(&destination, &source) {
            return Err(Error::rollback(
                cause,
                RollbackContext::ArchiveRollback {
                    name: name.to_owned(),
                },
                rollback,
            ));
        }
        return Err(cause);
    }
    Ok(destination)
}

fn unused_archive_path(
    dir: &Path,
    name: &str,
    now: DateTime<Utc>,
    archive: &cap_std::fs::Dir,
) -> Result<PathBuf, Error> {
    let stem = archive_stem(name, now);
    for suffix in 0_u64.. {
        let relative = if suffix == 0 {
            format!("{stem}.md")
        } else {
            format!("{stem}-{suffix}.md")
        };
        let path = safe_join(dir, &relative)?;
        #[cfg(test)]
        if let Err(source) = super::fault::fault("archive-stat", &path) {
            return Err(Error::io("stat archive path", &path, source));
        }
        match archive.metadata(&relative) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Err(source) => return Err(Error::io("stat archive path", &path, source)),
            Ok(_) => {}
        }
    }
    unreachable!()
}

pub(crate) fn restore_archived(store: &Store, archive_path: &Path) -> Result<SaveResult, Error> {
    let _mutation = store.lock_mutations()?;
    if store.disabled() {
        return Err(Error::StoreUnavailable);
    }
    sweep_restore_staging(store)?;
    let archive_path = archive_path.to_str().map_or_else(
        || archive_path.to_path_buf(),
        |path| PathBuf::from(path.trim()),
    );
    let archive_path = absolute(&archive_path);
    let (mut restored, base, found) = find_archived_by_path(store, &archive_path)?;
    if !found {
        return Err(Error::ArchiveNotFound);
    }
    let (active, _, active_exists) = find_active(store, &restored.id)?;
    if active_exists {
        return Err(Error::ActiveId {
            id: restored.id,
            name: active.name,
        });
    }
    let (active, _, active_exists) = find_active(store, &restored.name)?;
    if active_exists {
        return Err(Error::ActiveName {
            name: restored.name,
            id: active.id,
        });
    }
    restored.scope = Some(store.scope_for_dir(&base));
    validate_save(store, &restored)?;
    index::read_index(&base)?;
    let maximum = max_known_revision(store, &restored.id)?;
    snapshot_revision(&base, &archive_path, &restored)?;
    let now = Utc::now();
    restored.revision = maximum.max(restored.revision) + 1;
    if restored.created_at.is_none() {
        restored.created_at = Some(now);
    }
    restored.updated_at = Some(now);
    let path = safe_join(&base, &format!("{}.md", restored.name))?;
    let staging = stage_archive(&base, &archive_path, &restored.id)?;
    publish_restored(&base, &archive_path, &path, &staging, &restored)?;
    Ok(SaveResult {
        path,
        memory: restored,
        previous: None,
    })
}

fn sweep_restore_staging(store: &Store) -> Result<(), Error> {
    for base in store.dirs() {
        if base.as_os_str().is_empty() || base.to_str().is_some_and(|value| value.trim().is_empty())
        {
            continue;
        }
        let base_root = match Root::open(&base) {
            Ok(root) => root,
            Err(error) if error.io_kind() == Some(io::ErrorKind::NotFound) => continue,
            Err(error) => return Err(error),
        };
        let archive_dir = base.join(".archive");
        // Go lists through the link and finds nothing staging; refusing it here
        // must read as "no staging entries", not as an unreadable store.
        if fs::symlink_metadata(&archive_dir).is_ok_and(|info| info.file_type().is_symlink()) {
            continue;
        }
        let archive_root = match base_root.child_root(".archive", false) {
            Ok(root) => root,
            Err(error) if error.io_kind() == Some(io::ErrorKind::NotFound) => continue,
            Err(error) => return Err(error),
        };
        for entry in archive_root.entries()? {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(staging) = entry.file_name().into_string().ok() else {
                continue;
            };
            let Some((id, when)) = parse_restore_staging_name(&staging) else {
                continue;
            };
            let held = archive_dir.join(&staging);
            if find_active(store, &id)?.2 {
                if let Err(source) = super::fault::fault("remove", &held) {
                    return Err(Error::io("remove restore staging", &held, source));
                }
                match archive_root.remove(&staging, &held) {
                    Ok(()) => {}
                    Err(error) if error.io_kind() == Some(io::ErrorKind::NotFound) => {}
                    Err(error) => return Err(error),
                }
                continue;
            }
            ensure_regular_leaf(&entry, &held)?;
            if let Err(source) = super::fault::fault("read-fact", &held) {
                return Err(Error::RestoreStagingUnreadable {
                    path: held.clone(),
                    source: Box::new(Error::io("read restore staging", &held, source)),
                });
            }
            let bytes = match archive_root.read_regular(&staging, &held) {
                Ok(bytes) => bytes,
                Err(Error::ArtifactNotRegular { .. }) => {
                    return Err(Error::ArtifactNotRegular { path: held });
                }
                Err(source) => {
                    return Err(Error::RestoreStagingUnreadable {
                        path: held,
                        source: Box::new(source),
                    });
                }
            };
            let memory = parse_memory(&staging, &bytes);
            let destination = unused_archive_path(
                &archive_dir,
                &slug(&memory.name),
                when,
                archive_root.as_dir(),
            )?;
            let destination_name = destination.file_name().ok_or(Error::ArchiveIdInvalid)?;
            if let Err(source) = super::fault::fault("rename", &held) {
                return Err(Error::io("rename restore staging", &held, source));
            }
            if let Err(error) = archive_root.rename_within(&staging, destination_name) {
                if error.io_kind() == Some(io::ErrorKind::NotFound) {
                    return Err(Error::RestoreStagingUnreadable {
                        path: held,
                        source: Box::new(error),
                    });
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

fn ensure_regular_leaf(entry: &cap_std::fs::DirEntry, path: &Path) -> Result<(), Error> {
    match entry.file_type() {
        Ok(kind) if kind.is_file() => Ok(()),
        Ok(_) => Err(Error::ArtifactNotRegular {
            path: path.to_path_buf(),
        }),
        Err(source) => Err(Error::io("stat memory artifact", path, source)),
    }
}

pub(crate) fn parse_restore_staging_name(name: &str) -> Option<(String, chrono::DateTime<Utc>)> {
    let rest = name.strip_prefix(".restoring-")?;
    if rest.ends_with(".md") || rest.len() < 21 {
        return None;
    }
    let cut = rest.len() - 20;
    if rest.as_bytes().get(cut) != Some(&b'-') {
        return None;
    }
    let id = rest.get(..cut)?;
    if id.is_empty() {
        return None;
    }
    let when = chrono::NaiveDateTime::parse_from_str(&rest[cut + 1..], "%Y%m%d-%H%M%S%.3f")
        .ok()?
        .and_utc();
    Some((id.to_owned(), when))
}

fn stage_archive(base: &Path, archive_path: &Path, id: &str) -> Result<PathBuf, Error> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\']) {
        return Err(Error::ArchiveIdInvalid);
    }
    let archive_name = archive_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let when = archive_time_from_name(archive_name).unwrap_or_else(Utc::now);
    let name = format!(
        ".restoring-{id}-{}",
        super::model::format_archive_time(when)
    );
    let staging = safe_join(base, &format!(".archive/{name}"))?;
    let info = fs::symlink_metadata(archive_path)
        .map_err(|source| Error::io("stat archive source", archive_path, source))?;
    if info.file_type().is_symlink() || !info.is_file() {
        return Err(Error::ArtifactNotRegular {
            path: archive_path.to_path_buf(),
        });
    }
    rename_strict(archive_path, &staging)?;
    Ok(staging)
}

fn publish_restored(
    base: &Path,
    archive_path: &Path,
    path: &Path,
    staging: &Path,
    memory: &Memory,
) -> Result<(), Error> {
    let bytes = render(memory, &memory.name);
    if let Err(cause) = write_create(path, &bytes, 0o644) {
        if let Err(rollback) = rename(staging, archive_path) {
            return Err(Error::rollback(
                cause,
                RollbackContext::ArchivePutBack,
                rollback,
            ));
        }
        if cause.io_kind() == Some(std::io::ErrorKind::AlreadyExists) {
            return Err(Error::ActiveNameRace {
                name: memory.name.clone(),
            });
        }
        return Err(cause);
    }
    let undo = |cause: Error| -> Result<(), Error> {
        if let Err(rollback) = remove(path)
            && rollback.io_kind() != Some(std::io::ErrorKind::NotFound)
        {
            return Err(Error::rollback(
                cause,
                RollbackContext::RestoredWithdrawal {
                    name: memory.name.clone(),
                },
                rollback,
            ));
        }
        if let Err(rollback) = rename(staging, archive_path) {
            return Err(Error::rollback(
                cause,
                RollbackContext::ArchivePutBack,
                rollback,
            ));
        }
        let (lines, _) = match index::index_lines_except(base, &memory.name) {
            Ok(lines) => lines,
            Err(rollback) => {
                return Err(Error::rollback(
                    cause,
                    RollbackContext::IndexCleanup,
                    rollback,
                ));
            }
        };
        if let Err(rollback) = index::flush_index(base, &lines) {
            return Err(Error::rollback(
                cause,
                RollbackContext::IndexCleanup,
                rollback,
            ));
        }
        Err(cause)
    };
    if let Err(cause) = index::reindex(base, &memory.name, memory) {
        return undo(cause);
    }
    if let Err(cause) = remove(staging) {
        if cause.io_kind() == Some(std::io::ErrorKind::NotFound) {
            return Ok(());
        }
        return undo(cause);
    }
    Ok(())
}

fn rename_strict(from: &Path, to: &Path) -> Result<(), Error> {
    if let Err(source) = super::fault::fault("rename", from) {
        return Err(Error::io("rename memory file", from, source));
    }
    super::root::rename_nofollow(from, to)
}

fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    if let Err(source) = super::fault::fault("rename", from) {
        return Err(Error::io("rename memory file", from, source));
    }
    match super::root::rename_nofollow(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => Ok(()),
        Err(source) => Err(source),
    }
}

fn remove(path: &Path) -> Result<(), Error> {
    if let Err(source) = super::fault::fault("remove", path) {
        return Err(Error::io("remove memory file", path, source));
    }
    super::root::remove_nofollow(path)
}

#[cfg(all(test, unix))]
#[test]
fn archive_path_uses_stat_semantics_for_dangling_symlinks() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let archive =
        cap_std::fs::Dir::open_ambient_dir(tmp.path(), cap_std::ambient_authority()).unwrap();
    let candidate = "19700101-000000.000-alpha.md";
    symlink("missing.md", tmp.path().join(candidate)).unwrap();

    let path = unused_archive_path(
        tmp.path(),
        "alpha",
        DateTime::from_timestamp(0, 0).unwrap(),
        &archive,
    )
    .unwrap();
    assert_eq!(path, tmp.path().join(candidate));
}
