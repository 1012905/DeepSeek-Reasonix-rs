use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use reasonix_core::fileencoding;
use regex::bytes::Regex;

use super::Store;
use super::error::Error;
use super::model::Memory;
use super::paths::{safe_join, slug};
use super::read::load_memory_nofollow;
use super::render::render_index_line;

pub(crate) const INDEX_FILE: &str = "MEMORY.md";
pub(crate) type IndexLines = BTreeMap<Vec<u8>, Vec<u8>>;

fn trim_trailing_carriage_returns(mut line: &[u8]) -> &[u8] {
    while line.last() == Some(&b'\r') {
        line = &line[..line.len() - 1];
    }
    line
}

static MANAGED_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[\t\n\f\r ]*-[\t\n\f\r ]\[.+?\]\(([^)]+)\.md\)[\t\n\f\r ]—[\t\n\f\r ].*$")
        .expect("managed memory index expression")
});

pub(crate) fn read_index(dir: &Path) -> Result<Vec<u8>, Error> {
    let path = dir.join(INDEX_FILE);
    if let Err(source) = super::fault::fault("read-index", &path) {
        return Err(Error::io("read index", path, source));
    }
    match fileencoding::read_file_utf8(&path) {
        Ok(bytes) => Ok(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => {
            if fs::metadata(&path).is_ok_and(|info| !info.is_file()) {
                return Err(Error::IndexNotRegular { path });
            }
            Err(Error::io("read index", path, error))
        }
    }
}

pub(crate) fn index_lines_except(dir: &Path, name: &str) -> Result<(IndexLines, bool), Error> {
    let existing = read_index(dir)?;
    let mut lines = BTreeMap::new();
    let mut contains = false;
    for line in existing.split(|byte| *byte == b'\n') {
        let line = trim_trailing_carriage_returns(line);
        if let Some(captures) = MANAGED_LINE.captures(line) {
            let key = captures[1].to_vec();
            if key == name.as_bytes() {
                contains = true;
            } else {
                lines.insert(key, line.to_vec());
            }
        }
    }
    Ok((lines, contains))
}

pub(crate) fn flush_index(dir: &Path, lines: &IndexLines) -> Result<(), Error> {
    let existing = read_index(dir)?;
    flush_index_from(dir, &existing, lines)
}

pub(crate) fn flush_index_from(
    dir: &Path,
    existing: &[u8],
    lines: &IndexLines,
) -> Result<(), Error> {
    let mut preserved = Vec::new();
    let mut preserved_empty = true;
    let mut processed = BTreeSet::new();
    for line in existing.split(|byte| *byte == b'\n') {
        let line = trim_trailing_carriage_returns(line);
        if let Some(captures) = MANAGED_LINE.captures(line) {
            let name = &captures[1];
            if let Some(fresh) = lines.get(name) {
                preserved.extend_from_slice(fresh);
                preserved.push(b'\n');
                processed.insert(name.to_vec());
                preserved_empty = false;
            }
            continue;
        }
        preserved.extend_from_slice(line);
        preserved.push(b'\n');
        if !String::from_utf8_lossy(line).trim().is_empty() {
            preserved_empty = false;
        }
    }
    let mut output = if preserved_empty && !lines.is_empty() {
        b"# Memory\n\n".to_vec()
    } else {
        preserved
    };
    for (name, line) in lines {
        if !processed.contains(name) {
            output.extend_from_slice(line);
            output.push(b'\n');
        }
    }
    while output.last() == Some(&b'\n') {
        output.pop();
    }
    if !output.is_empty() {
        output.push(b'\n');
    }
    let path = safe_join(dir, INDEX_FILE)?;
    if let Err(source) = super::fault::fault("publish-index", &path) {
        return Err(Error::io("publish index", path, source));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|source| Error::io("create index directory", parent, source))?;
    }
    reasonix_core::fileutil::atomic_write_file(&path, &output, 0o644)
        .map_err(|source| Error::io("publish index", path, source))
}

pub(crate) fn reindex(dir: &Path, name: &str, memory: &Memory) -> Result<(), Error> {
    let (mut lines, _) = index_lines_except(dir, name)?;
    lines.insert(
        name.as_bytes().to_vec(),
        render_index_line(name, memory).into_bytes(),
    );
    flush_index(dir, &lines)
}

pub(crate) fn remove_index_line(dir: &Path, name: &str) -> Result<bool, Error> {
    let (lines, contains) = index_lines_except(dir, name)?;
    if contains {
        flush_index(dir, &lines)?;
    }
    Ok(contains)
}

pub fn repair_index(
    store: &Store,
    dir: &Path,
    entries: &[(String, bool)],
    cause: Error,
) -> Result<(), Error> {
    if !matches!(cause, Error::IndexNotRegular { .. })
        && cause.io_kind() != Some(std::io::ErrorKind::PermissionDenied)
    {
        return Err(cause);
    }
    let mut facts = Vec::new();
    for (name, is_dir) in entries {
        if *is_dir || name == INDEX_FILE || !name.ends_with(".md") {
            continue;
        }
        facts.push(snapshot_fact_path(dir, name)?);
    }
    if move_index_aside(dir).is_err() {
        return Err(cause);
    }
    let mut lines = IndexLines::new();
    for path in facts {
        let Ok(Some(mut memory)) = load_memory_nofollow(&path) else {
            continue;
        };
        memory.name = slug(&memory.name);
        if memory.scope.is_none() {
            memory.scope = Some(store.scope_for_dir(dir));
        }
        lines.insert(
            memory.name.as_bytes().to_vec(),
            render_index_line(&memory.name, &memory).into_bytes(),
        );
    }
    flush_index_from(dir, &[], &lines)
}

fn snapshot_fact_path(dir: &Path, name: &str) -> Result<PathBuf, Error> {
    let relative = Path::new(name);
    let mut components = relative.components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return Err(Error::PathEscapesStore {
            path: relative.to_path_buf(),
        });
    }
    safe_join(dir, name)
}

fn move_index_aside(dir: &Path) -> Result<(), Error> {
    let path = safe_join(dir, INDEX_FILE)?;
    if let Err(source) = super::fault::fault("rename", &path) {
        return Err(Error::io("rename index aside", path, source));
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let aside = safe_join(dir, &format!("{INDEX_FILE}.unreadable-{stamp}"))?;
    let name = aside.file_name().ok_or(Error::ArchiveIdInvalid)?;
    super::root::Root::open(dir)?.rename_within(INDEX_FILE, name)
}
