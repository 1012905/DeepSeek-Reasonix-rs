use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::error::{DirectoryReadError, Error, FactReadError};
use super::frontmatter::split_legacy;
use super::index::INDEX_FILE;
use super::model::{
    ArchivedMemory, FactScope, FactType, ListFilter, ListReport, Memory, MemoryBody,
    format_archive_time, legacy_memory_id, normalize_activation, normalize_galaxy,
    normalize_importance, normalize_subject_key, normalize_type, normalize_volatility,
    parse_fact_scope, parse_memory_time, parse_positive_int, trim_go_space_bytes,
};
use super::paths::{absolute, blank_directory, fact_name, parse_memory_reference, safe_join, slug};
use super::root;

pub fn parse_memory(filename: &str, bytes: &[u8]) -> Memory {
    let decoded = reasonix_core::fileencoding::decode_to_utf8(bytes);
    let (fields, body) = split_legacy(decoded.as_ref());
    let name = if fields.get("name").is_some_and(|value| !value.is_empty()) {
        fields["name"].clone()
    } else {
        fact_name(Path::new(filename)).to_owned()
    };
    let fact_type = fields
        .get("fact_type")
        .filter(|value| {
            matches!(
                value.trim().to_lowercase().as_str(),
                "user" | "feedback" | "project" | "reference" | "constraint"
            )
        })
        .map(|value| normalize_type(value))
        .unwrap_or_else(|| normalize_type(fields.get("type").map(String::as_str).unwrap_or("")));
    let scope = fields
        .get("scope")
        .and_then(|value| parse_fact_scope(value));
    let identity_scope = scope.unwrap_or(
        if matches!(fact_type, FactType::User | FactType::Feedback) {
            FactScope::Global
        } else {
            FactScope::Project
        },
    );
    let mut memory = Memory {
        id: fields.get("id").cloned().unwrap_or_default(),
        revision: parse_positive_int(fields.get("revision").map(String::as_str).unwrap_or("")),
        created_at: fields
            .get("created_at")
            .and_then(|value| parse_memory_time(value)),
        updated_at: fields
            .get("updated_at")
            .and_then(|value| parse_memory_time(value)),
        name,
        title: fields.get("title").cloned().unwrap_or_default(),
        description: fields.get("description").cloned().unwrap_or_default(),
        fact_type,
        scope,
        activation: fields
            .get("activation")
            .and_then(|value| normalize_activation(value)),
        volatility: fields
            .get("volatility")
            .and_then(|value| normalize_volatility(value)),
        subject_key: normalize_subject_key(
            fields.get("subject_key").map(String::as_str).unwrap_or(""),
        ),
        expires_at: fields
            .get("expires_at")
            .and_then(|value| parse_memory_time(value)),
        last_verified_at: fields
            .get("last_verified_at")
            .and_then(|value| parse_memory_time(value)),
        keywords: fields.get("keywords").cloned().unwrap_or_default(),
        galaxy: normalize_galaxy(fields.get("galaxy").map(String::as_str).unwrap_or("")),
        importance: normalize_importance(parse_positive_int(
            fields.get("importance").map(String::as_str).unwrap_or(""),
        )),
        body: MemoryBody::from(trim_go_space_bytes(&body)),
        ..Memory::default()
    };
    if memory.id.is_empty() {
        memory.id = legacy_memory_id(&memory.name, identity_scope);
    }
    if memory.revision <= 0 {
        memory.revision = 1;
    }
    memory
}

pub(crate) fn load_memory(path: &Path) -> Result<Option<Memory>, Error> {
    if let Err(source) = super::fault::fault("read-fact", path) {
        if source.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
        return Err(Error::FactRead(FactReadError {
            path: path.to_path_buf(),
            source,
        }));
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(Error::FactRead(FactReadError {
                path: path.to_path_buf(),
                source,
            }));
        }
    };
    let modified = fs::metadata(path)
        .ok()
        .and_then(|info| info.modified().ok());
    Ok(Some(parse_loaded_memory(path, &bytes, modified)))
}

pub(crate) fn load_memory_nofollow(path: &Path) -> Result<Option<Memory>, Error> {
    if let Err(source) = super::fault::fault("read-fact", path) {
        if source.kind() == std::io::ErrorKind::NotFound {
            return Ok(None);
        }
        return Err(Error::FactRead(FactReadError {
            path: path.to_path_buf(),
            source,
        }));
    }
    let bytes = match root::read_nofollow(path) {
        Ok(bytes) => bytes,
        Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(Error::Io { source, .. }) => {
            return Err(Error::FactRead(FactReadError {
                path: path.to_path_buf(),
                source,
            }));
        }
        Err(source) => return Err(source),
    };
    Ok(Some(load_memory_from_raw(path, &bytes)))
}

pub(crate) fn load_memory_from_raw(path: &Path, bytes: &[u8]) -> Memory {
    let modified = fs::symlink_metadata(path)
        .ok()
        .filter(|info| info.is_file())
        .and_then(|info| info.modified().ok());
    parse_loaded_memory(path, bytes, modified)
}

fn parse_loaded_memory(
    path: &Path,
    bytes: &[u8],
    modified: Option<std::time::SystemTime>,
) -> Memory {
    let mut memory = parse_memory(
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(""),
        bytes,
    );
    if (memory.created_at.is_none() || memory.updated_at.is_none())
        && let Some(modified) = modified
    {
        let modified = DateTime::<Utc>::from(modified);
        if memory.created_at.is_none() {
            memory.created_at = Some(modified);
        }
        if memory.updated_at.is_none() {
            memory.updated_at = Some(modified);
        }
    }
    memory
}

pub(crate) fn read_directory(path: &Path) -> Result<Vec<fs::DirEntry>, Error> {
    if path.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    if let Err(source) = super::fault::fault("read-dir", path) {
        return Err(Error::DirectoryRead(DirectoryReadError {
            path: path.to_path_buf(),
            source,
        }));
    }
    match fs::read_dir(path) {
        Ok(entries) => {
            let mut entries = entries.collect::<Result<Vec<_>, _>>().map_err(|source| {
                Error::DirectoryRead(DirectoryReadError {
                    path: path.to_path_buf(),
                    source,
                })
            })?;
            entries.sort_by_key(|entry| entry.file_name());
            Ok(entries)
        }
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => {
            for at in [path, path.parent().unwrap_or(path)] {
                if fs::metadata(at).is_ok_and(|info| !info.is_dir()) {
                    return Err(Error::DirectoryRead(DirectoryReadError {
                        path: at.to_path_buf(),
                        source,
                    }));
                }
            }
            Ok(Vec::new())
        }
        Err(source) => Err(Error::DirectoryRead(DirectoryReadError {
            path: path.to_path_buf(),
            source,
        })),
    }
}

pub(crate) fn fact_entries(dir: &Path) -> Result<Vec<(PathBuf, fs::DirEntry)>, Error> {
    let mut out = Vec::new();
    for entry in read_directory(dir)? {
        let filename = entry.file_name();
        let Some(filename) = filename.to_str() else {
            continue;
        };
        if filename == INDEX_FILE
            || !filename.ends_with(".md")
            || entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        out.push((dir.join(entry.file_name()), entry));
    }
    Ok(out)
}

pub(crate) fn find_active_in_dir(
    dir: &Path,
    reference: &str,
    scope: FactScope,
) -> Result<(Memory, PathBuf, bool), Error> {
    if blank_directory(dir) {
        return Ok((Memory::default(), PathBuf::new(), false));
    }
    let parsed = parse_memory_reference(reference);
    for (path, _) in fact_entries(dir)? {
        let memory = match load_memory(&path) {
            Ok(Some(memory)) => memory,
            Ok(None) => continue,
            Err(Error::FactRead(error)) => {
                if slug(fact_name(&path)) == parsed.name {
                    return Err(Error::FactRead(error));
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        if memory.id == parsed.raw || slug(&memory.name) == parsed.name {
            let mut memory = memory;
            if memory.scope.is_none() {
                memory.scope = Some(scope);
            }
            memory.name = slug(&memory.name);
            return Ok((memory, path, true));
        }
    }
    Ok((Memory::default(), PathBuf::new(), false))
}

pub(crate) fn find_active(
    store: &super::Store,
    reference: &str,
) -> Result<(Memory, PathBuf, bool), Error> {
    let parsed = parse_memory_reference(reference);
    if parsed.raw.is_empty() {
        return Ok((Memory::default(), PathBuf::new(), false));
    }
    if parsed.qualified {
        return find_active_in_dir(&store.dir_for(parsed.scope), &parsed.raw, parsed.scope);
    }
    for dir in store.dirs().iter().rev() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let found = find_active_in_dir(dir, &parsed.raw, store.scope_for_dir(dir))?;
        if found.2 {
            return Ok(found);
        }
    }
    Ok((Memory::default(), PathBuf::new(), false))
}

pub(crate) fn list_active(store: &super::Store, filter: &ListFilter) -> Result<ListReport, Error> {
    let mut report = ListReport::default();
    if store.disabled() {
        return Ok(report);
    }
    for dir in store.dirs() {
        if blank_directory(&dir) {
            continue;
        }
        for (path, _) in fact_entries(&dir)? {
            let memory = match load_memory(&path) {
                Ok(Some(mut memory)) => {
                    if memory.scope.is_none() {
                        memory.scope = Some(store.scope_for_dir(&dir));
                    }
                    memory
                }
                Ok(None) => continue,
                Err(Error::FactRead(error)) => {
                    report.unreadable.push(error);
                    continue;
                }
                Err(error) => return Err(error),
            };
            if filter_matches(&memory, filter) {
                report.facts.push(memory);
            }
        }
    }
    report.facts.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| {
                left.resolved_scope()
                    .as_str()
                    .cmp(right.resolved_scope().as_str())
            })
            .then_with(|| left.id.cmp(&right.id))
    });
    report
        .unreadable
        .sort_by(|left, right| left.path.cmp(&right.path));
    Ok(report)
}

fn filter_matches(memory: &Memory, filter: &ListFilter) -> bool {
    filter
        .fact_type
        .is_none_or(|fact_type| memory.fact_type == fact_type)
        && filter
            .scope
            .is_none_or(|scope| memory.resolved_scope() == scope)
        && filter
            .activation
            .is_none_or(|activation| memory.activation == Some(activation))
        && filter
            .volatility
            .is_none_or(|volatility| memory.volatility == Some(volatility))
        && filter
            .subject_key
            .as_ref()
            .is_none_or(|key| memory.subject_key == *key)
}

pub(crate) fn legacy_list(store: &super::Store) -> Result<Vec<Memory>, Error> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for dir in store.dirs() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for (path, _) in fact_entries(&dir)? {
            let Ok(Some(mut memory)) = load_memory(&path) else {
                continue;
            };
            if memory.scope.is_none() {
                memory.scope = Some(store.scope_for_dir(&dir));
            }
            if seen.insert(memory.name.clone()) {
                out.push(memory);
            }
        }
    }
    out.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(out)
}

pub(crate) fn revisions(store: &super::Store, reference: &str) -> Result<Vec<Memory>, Error> {
    let (active, _, found) = find_active(store, reference)?;
    if !found {
        return Ok(Vec::new());
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for base in store.dirs() {
        if base.as_os_str().is_empty() {
            continue;
        }
        let dir = safe_join(&base, &format!(".revisions/{}", active.id))?;
        for (path, _) in fact_entries(&dir)? {
            let Some(memory) = load_memory(&path)? else {
                continue;
            };
            if memory.id == active.id && seen.insert(memory.revision) {
                out.push(memory);
            }
        }
    }
    out.sort_by_key(|left| std::cmp::Reverse(left.revision));
    Ok(out)
}

pub(crate) fn list_archived(store: &super::Store) -> Result<Vec<ArchivedMemory>, Error> {
    if store.disabled() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for base in store.dirs() {
        if base.as_os_str().is_empty() {
            continue;
        }
        let dir = base.join(".archive");
        for (path, _) in fact_entries(&dir)? {
            let Ok(Some(mut memory)) = load_memory(&path) else {
                continue;
            };
            if memory.scope.is_none() {
                memory.scope = Some(store.scope_for_dir(&base));
            }
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("");
            let mut archived_at = archive_time_from_name(name);
            if archived_at.is_none() {
                archived_at = fs::symlink_metadata(&path)
                    .ok()
                    .and_then(|info| info.modified().ok())
                    .map(DateTime::<Utc>::from);
            }
            out.push(ArchivedMemory {
                memory,
                path,
                archived_at,
            });
        }
    }
    out.sort_by(|left, right| {
        right
            .archived_at
            .cmp(&left.archived_at)
            .then_with(|| left.memory.name.cmp(&right.memory.name))
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(out)
}

pub(crate) fn archive_time_from_name(name: &str) -> Option<DateTime<Utc>> {
    let stamp = name.get(..19)?;
    if name.as_bytes().get(19) != Some(&b'-') {
        return None;
    }
    chrono::NaiveDateTime::parse_from_str(stamp, "%Y%m%d-%H%M%S%.3f")
        .ok()
        .map(|time| time.and_utc())
}

pub(crate) fn find_archived_by_path(
    store: &super::Store,
    wanted: &Path,
) -> Result<(Memory, PathBuf, bool), Error> {
    let wanted = absolute(wanted);
    for base in store.dirs() {
        if blank_directory(&base) {
            continue;
        }
        let dir = base.join(".archive");
        match fs::symlink_metadata(&dir) {
            Ok(info) if info.file_type().is_symlink() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if fs::metadata(&base).is_ok_and(|info| !info.is_dir()) {
                    return Err(Error::DirectoryRead(DirectoryReadError {
                        path: base,
                        source: error,
                    }));
                }
                continue;
            }
            Err(source) => {
                return Err(Error::DirectoryRead(DirectoryReadError {
                    path: dir,
                    source,
                }));
            }
        }
        for (path, _) in fact_entries(&dir)? {
            if absolute(&path) != wanted {
                continue;
            }
            let Ok(info) = fs::symlink_metadata(&path) else {
                return Ok((Memory::default(), PathBuf::new(), false));
            };
            if info.file_type().is_symlink() || !info.is_file() {
                return Ok((Memory::default(), PathBuf::new(), false));
            }
            let Some(memory) = load_memory(&path)? else {
                continue;
            };
            let mut memory = memory;
            if memory.scope.is_none() {
                memory.scope = Some(store.scope_for_dir(&base));
            }
            memory.name = slug(&memory.name);
            return Ok((memory, base, true));
        }
    }
    Ok((Memory::default(), PathBuf::new(), false))
}

pub(crate) fn max_known_revision(store: &super::Store, id: &str) -> Result<i64, Error> {
    let mut maximum = 0;
    for base in store.dirs() {
        if blank_directory(&base) {
            continue;
        }
        for dir in [
            base.join(".archive"),
            safe_join(&base, &format!(".revisions/{id}"))?,
        ] {
            for (path, _) in fact_entries(&dir)? {
                if !fs::symlink_metadata(&path)
                    .is_ok_and(|info| !info.file_type().is_symlink() && info.is_file())
                {
                    continue;
                }
                let Some(memory) = load_memory(&path)? else {
                    continue;
                };
                if memory.id == id {
                    maximum = maximum.max(memory.revision);
                }
            }
        }
    }
    Ok(maximum)
}

pub(crate) fn snapshot_revision(base: &Path, path: &Path, memory: &Memory) -> Result<(), Error> {
    if memory.id.is_empty() || memory.revision < 1 {
        return Ok(());
    }
    if let Err(source) = super::fault::fault("read-file", path) {
        return Err(Error::io("read revision source", path, source));
    }
    let bytes = root::read_nofollow(path).map_err(|source| match source {
        Error::Io { source, .. } => Error::io("read revision source", path, source),
        other => other,
    })?;
    let found = parse_memory(
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(""),
        &bytes,
    );
    if found.id != memory.id || found.revision != memory.revision {
        return Err(Error::RevisionConflict {
            expected: memory.revision,
            found: found.revision,
        });
    }
    let dir = safe_join(base, &format!(".revisions/{}", memory.id))?;
    super::save::create_directory(&dir)?;
    let destination = safe_join(&dir, &format!("{:09}.md", memory.revision))?;
    reasonix_core::fileutil::atomic_write_file(&destination, &bytes, 0o644)
        .map_err(|source| Error::io("snapshot revision", destination, source))
}

pub(crate) fn archive_stem(name: &str, now: DateTime<Utc>) -> String {
    format!("{}-{name}", format_archive_time(now))
}
