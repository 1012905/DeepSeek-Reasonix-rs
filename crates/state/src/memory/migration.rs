use std::path::Path;

use super::Store;
use super::error::Error;
use super::frontmatter::split_legacy;
use super::index::{INDEX_FILE, read_index, reindex, repair_index};
use super::migration_backup::backup_legacy_memory;
use super::model::parse_positive_int;
use super::paths::{safe_join, slug};
use super::read::{load_memory_nofollow, read_directory};
use super::render::render;
use super::root;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MigrationReport {
    pub migrated: usize,
    pub unreadable: Vec<String>,
}

pub(crate) fn migrate_v2(store: &Store) -> Result<MigrationReport, Error> {
    migrate_v2_with_version(store, "dev")
}

pub(crate) fn migrate_v2_with_version(
    store: &Store,
    version: &str,
) -> Result<MigrationReport, Error> {
    let mut report = MigrationReport::default();
    let outcome = (|| -> Result<(), Error> {
        let _mutations = store.lock_mutations()?;
        for dir in store.dirs() {
            if dir.to_str().is_some_and(|value| value.trim().is_empty()) {
                continue;
            }
            migrate_directory(store, &dir, version, &mut report)?;
        }
        Ok(())
    })();
    report.unreadable.sort();
    match outcome {
        Ok(()) => Ok(report),
        Err(source) => Err(Error::migration(report, source)),
    }
}

fn migrate_directory(
    store: &Store,
    dir: &Path,
    version: &str,
    report: &mut MigrationReport,
) -> Result<(), Error> {
    let entries = read_directory(dir)?;
    let snapshot = entries
        .iter()
        .filter_map(|entry| {
            entry
                .file_name()
                .into_string()
                .ok()
                .map(|name| (name, entry.file_type().is_ok_and(|kind| kind.is_dir())))
        })
        .collect::<Vec<_>>();
    if let Err(cause) = read_index(dir) {
        repair_index(store, dir, &snapshot, cause)?;
    }
    for entry in entries {
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            || name == INDEX_FILE
            || !name.ends_with(".md")
        {
            continue;
        }
        let path = safe_join(dir, &name)?;
        let raw = match read_raw(&path) {
            Ok(raw) => raw,
            Err(_) => {
                report.unreadable.push(name);
                continue;
            }
        };
        let (fields, _) = split_legacy(&raw);
        let already_migrated = fields
            .get("id")
            .is_some_and(|value| !value.trim().is_empty())
            && parse_positive_int(fields.get("revision").map(String::as_str).unwrap_or("")) > 0;
        if already_migrated {
            if let Ok(Some(mut migrated)) = load_memory_nofollow(&path) {
                migrated.name = slug(&migrated.name);
                reindex(dir, &migrated.name, &migrated)?;
            }
            continue;
        }
        let Ok(Some(mut memory)) = load_memory_nofollow(&path) else {
            continue;
        };
        memory.name = slug(&memory.name);
        if memory.scope.is_none() {
            memory.scope = Some(store.scope_for_dir(dir));
        }
        backup_legacy_memory(dir, &name, &raw, version)?;
        rewrite_fact(&path, &render(&memory, &memory.name))?;
        reindex(dir, &memory.name, &memory)?;
        report.migrated += 1;
    }
    Ok(())
}

fn read_raw(path: &Path) -> Result<Vec<u8>, Error> {
    if let Err(source) = super::fault::fault("read-fact", path) {
        return Err(Error::io("read migration fact", path, source));
    }
    root::read_nofollow(path)
}

fn rewrite_fact(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    if let Err(source) = super::fault::fault("rewrite-fact", path) {
        return Err(Error::io("rewrite migrated fact", path, source));
    }
    reasonix_core::fileutil::atomic_write_file(path, bytes, 0o644)
        .map_err(|source| Error::io("rewrite migrated fact", path, source))
}
