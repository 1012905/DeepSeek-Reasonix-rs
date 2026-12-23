use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Utc;

use super::Store;
use super::error::{Error, RollbackContext};
use super::index;
use super::model::{
    Activation, FactScope, Memory, SaveOptions, SaveResult, new_memory_id, normalize_fact_scope,
    normalize_galaxy, normalize_importance, normalize_subject_key, one_line, one_line_bytes,
    present_memory_time, resolve_activation,
};
use super::paths::{MemoryReference, parse_memory_reference, safe_join, same_dir, slug};
use super::read::{fact_entries, find_active, find_active_in_dir, load_memory, snapshot_revision};
use super::render::render;

pub(crate) fn save_with_options(
    store: &Store,
    mut memory: Memory,
    options: SaveOptions,
) -> Result<SaveResult, Error> {
    let _mutation = store.lock_mutations()?;
    memory.created_at = memory.created_at.filter(present_memory_time);
    memory.updated_at = memory.updated_at.filter(present_memory_time);
    memory.expires_at = memory.expires_at.filter(present_memory_time);
    memory.last_verified_at = memory.last_verified_at.filter(present_memory_time);
    let input_id = memory.id.trim().to_owned();
    let input_ref = parse_memory_reference(&memory.name);
    if input_id.is_empty()
        && input_ref.qualified
        && memory
            .scope
            .is_some_and(|scope| normalize_fact_scope(scope.as_str()) != input_ref.scope)
    {
        return Err(Error::ScopeConflict {
            reference_scope: input_ref.scope.as_str().to_owned(),
            explicit_scope: memory.scope.unwrap().as_str().to_owned(),
        });
    }
    let reference = if input_id.is_empty() {
        input_ref.raw.as_str()
    } else {
        input_id.as_str()
    };
    let (mut existing, mut existing_path, mut exists) = find_active(store, reference)?;
    if !input_id.is_empty() && !exists {
        (existing, existing_path, exists) = super::recovery::recover(store, &input_id)?;
    }
    if !input_id.is_empty() && !exists {
        return Err(Error::IdNotFound { id: input_id });
    }
    if let Some(conflict) = revision_conflict(&options, exists, existing.revision) {
        return Err(conflict);
    }
    if options.require_create && exists {
        return Err(Error::AlreadyExists {
            name: existing.name,
        });
    }
    memory.name = chosen_name(&input_ref, &existing, exists, &input_id)?;
    memory.name = slug(&memory.name);
    if memory.name.is_empty() {
        return Err(Error::InvalidName);
    }
    let now = Utc::now();
    if exists {
        memory.id = existing.id.clone();
        memory.revision = existing.revision + 1;
        memory.created_at = existing.created_at;
        memory = inherit_on_update(memory, &existing, options.clear_expiry);
    } else {
        memory.id = new_memory_id(&memory.name, now);
        memory.revision = 1;
        memory.created_at = Some(now);
    }
    if memory.created_at.is_none() {
        memory.created_at = Some(now);
    }
    memory.updated_at = Some(now);
    if memory.scope.is_none() {
        memory.scope = Some(if input_ref.qualified {
            input_ref.scope
        } else {
            FactScope::Project
        });
    }
    validate_save(store, &memory)?;
    let scope = memory.resolved_scope();
    let dir = store.dir_for(scope);
    if dir.as_os_str().is_empty() {
        return Err(Error::StoreUnavailable);
    }
    create_directory(&dir)?;
    let (collision, _, collision_exists) = find_active_in_dir(&dir, &memory.name, scope)?;
    if collision_exists && (!exists || collision.id != existing.id) {
        return Err(Error::NameCollision {
            name: memory.name.clone(),
            id: collision.id,
        });
    }
    if input_id.is_empty() && !input_ref.qualified {
        reject_cross_scope_duplicate(store, &memory, &dir, scope)?;
    }
    let path = safe_join(&dir, &format!("{}.md", memory.name))?;
    if exists {
        snapshot_revision(
            existing_path.parent().unwrap_or(&dir),
            &existing_path,
            &existing,
        )?;
    }
    publish(&dir, &path, &existing_path, &existing, &memory, exists)?;
    Ok(SaveResult {
        path,
        memory,
        previous: exists.then(|| Box::new(existing)),
    })
}

/// The name this save writes: an update keeps the stored name, and a reference
/// that carries no name is only a save when the record already exists.
fn chosen_name(
    input_ref: &MemoryReference,
    existing: &Memory,
    exists: bool,
    input_id: &str,
) -> Result<String, Error> {
    if input_ref.raw.is_empty() {
        if !exists {
            return Err(Error::NameMissing);
        }
        return Ok(existing.name.clone());
    }
    if exists && input_id.is_empty() {
        return Ok(existing.name.clone());
    }
    Ok(input_ref.name.clone())
}

/// A save that promises a revision loses when the stored one differs; a record
/// that does not exist yet is revision zero.
fn revision_conflict(options: &SaveOptions, exists: bool, actual: i64) -> Option<Error> {
    let found = if exists { actual } else { 0 };
    if !options.require_expected_revision || options.expected_revision == found {
        return None;
    }
    Some(Error::RevisionConflict {
        expected: options.expected_revision,
        found,
    })
}

/// One name cannot live in two scopes: an unqualified write would otherwise be
/// resolved by whichever store directory sorts first.
fn reject_cross_scope_duplicate(
    store: &Store,
    memory: &Memory,
    dir: &Path,
    scope: FactScope,
) -> Result<(), Error> {
    for other_dir in store.dirs() {
        if other_dir.as_os_str().is_empty() || same_dir(&other_dir, dir) {
            continue;
        }
        let (duplicate, _, duplicate_exists) =
            find_active_in_dir(&other_dir, &memory.name, store.scope_for_dir(&other_dir))?;
        if duplicate_exists && duplicate.id != memory.id {
            return Err(Error::NameActiveInTwoScopes {
                name: memory.name.clone(),
                first_id: memory.id.clone(),
                first_scope: scope,
                second_scope: duplicate.resolved_scope(),
                second_id: duplicate.id,
                qualified: format!("{}/{}", scope.as_str(), memory.name),
            });
        }
    }
    Ok(())
}

fn inherit_on_update(mut memory: Memory, existing: &Memory, clear_expiry: bool) -> Memory {
    if memory.scope.is_none() {
        memory.scope = existing.scope;
    }
    if memory.activation.is_none() {
        memory.activation = existing.activation;
    }
    if memory.volatility.is_none() {
        memory.volatility = existing.volatility;
    }
    if normalize_subject_key(&memory.subject_key).is_empty() {
        memory.subject_key = existing.subject_key.clone();
    }
    if clear_expiry {
        memory.expires_at = None;
    } else if memory.expires_at.is_none() {
        memory.expires_at = existing.expires_at;
    }
    if memory.last_verified_at.is_none() {
        memory.last_verified_at = existing.last_verified_at;
    }
    if memory.keywords.trim().is_empty() {
        memory.keywords = existing.keywords.clone();
    }
    if normalize_galaxy(&memory.galaxy).is_empty() {
        memory.galaxy = existing.galaxy.clone();
    }
    if normalize_importance(memory.importance) == 0 {
        memory.importance = existing.importance;
    }
    memory
}

pub(crate) fn validate_save(store: &Store, memory: &Memory) -> Result<(), Error> {
    validate_pinned_budget(store, memory)?;
    validate_subject(store, memory)
}

fn validate_pinned_budget(store: &Store, memory: &Memory) -> Result<(), Error> {
    if store.pinned_budget_chars <= 0 || resolve_activation(memory) != Activation::Pinned {
        return Ok(());
    }
    let mut total = memory.body.trimmed_rune_count();
    let now = Utc::now();
    for dir in store.dirs() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for (path, _) in fact_entries(&dir)? {
            let Ok(Some(mut pinned)) = load_memory(&path) else {
                continue;
            };
            if pinned.id == memory.id || (memory.id.is_empty() && pinned.name == memory.name) {
                continue;
            }
            if pinned.scope.is_none() {
                pinned.scope = Some(store.scope_for_dir(&dir));
            }
            if resolve_activation(&pinned) != Activation::Pinned
                || pinned.body.trimmed().is_empty()
                || pinned
                    .expires_at
                    .filter(present_memory_time)
                    .is_some_and(|expiry| expiry <= now)
            {
                continue;
            }
            total += pinned.body.trimmed_rune_count();
        }
    }
    if total > store.pinned_budget_chars as usize {
        return Err(Error::PinnedBudget {
            total,
            budget: store.pinned_budget_chars,
        });
    }
    Ok(())
}

fn validate_subject(store: &Store, memory: &Memory) -> Result<(), Error> {
    let key = normalize_subject_key(&memory.subject_key);
    if key.is_empty() {
        return Ok(());
    }
    let scope = memory.resolved_scope();
    let dir = store.dir_for(scope);
    for (path, _) in fact_entries(&dir)? {
        let Some(holder) = load_memory(&path)? else {
            continue;
        };
        if holder.subject_key != key {
            continue;
        }
        if holder.id != memory.id {
            return Err(Error::SubjectConflict {
                key,
                holder_id: holder.id,
                holder_revision: holder.revision,
                holder_name: holder.name,
                current: if !holder.description.trim().is_empty() {
                    one_line(&holder.description)
                } else {
                    String::from_utf8_lossy(&one_line_bytes(holder.body.as_bytes())).into_owned()
                },
            });
        }
    }
    Ok(())
}

pub(crate) fn create_directory(path: &Path) -> Result<(), Error> {
    reasonix_core::fileutil::mkdir_all_mode(path, 0o755)
        .map_err(|source| Error::io("create memory directory", path, source))
}

fn publish(
    dir: &Path,
    path: &Path,
    existing_path: &Path,
    existing: &Memory,
    memory: &Memory,
    exists: bool,
) -> Result<(), Error> {
    let bytes = render(memory, &memory.name);
    if !exists || same_dir(existing_path, path) {
        let preimage = if exists {
            Some(super::root::read_nofollow(path)?)
        } else {
            None
        };
        let mode = preimage
            .as_ref()
            .and_then(|_| fact_mode(path))
            .unwrap_or(0o644);
        write_atomic(path, &bytes, 0o644)?;
        if let Err(cause) = index::reindex(dir, &memory.name, memory) {
            let rollback = undo_plain_write(path, preimage.as_deref(), mode, exists);
            if let Err(rollback) = rollback {
                return Err(Error::rollback(
                    cause,
                    RollbackContext::SavedWithdrawal {
                        name: memory.name.clone(),
                    },
                    rollback,
                ));
            }
            return Err(cause);
        }
        return Ok(());
    }
    publish_rename(dir, path, existing_path, existing, memory, &bytes)
}

fn publish_rename(
    dir: &Path,
    path: &Path,
    existing_path: &Path,
    existing: &Memory,
    memory: &Memory,
    bytes: &[u8],
) -> Result<(), Error> {
    let stamp = unique_stamp();
    let stash = safe_join(
        existing_path.parent().unwrap_or(dir),
        &format!(".retired-{}-{stamp}", existing.name),
    )?;
    let staged = safe_join(dir, &format!(".staged-{}-{stamp}", memory.name))?;
    write_atomic(&staged, bytes, 0o644)?;
    let old_name = existing_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if let Err(cause) = rename(existing_path, &stash) {
        let _ = remove(&staged);
        return Err(cause);
    }
    let undo = |cause: Error| -> Result<(), Error> {
        if let Err(rollback) = rename(&stash, existing_path) {
            return Err(Error::rollback(
                cause,
                RollbackContext::RetiredRestore {
                    name: existing.name.clone(),
                },
                rollback,
            ));
        }
        if let Err(rollback) =
            index::reindex(existing_path.parent().unwrap_or(dir), old_name, existing)
        {
            return Err(Error::rollback(
                cause,
                RollbackContext::IndexRestore {
                    name: existing.name.clone(),
                },
                rollback,
            ));
        }
        let _ = remove(&staged);
        Err(cause)
    };
    let (lines, _) =
        match index::index_lines_except(existing_path.parent().unwrap_or(dir), &existing.name) {
            Ok(lines) => lines,
            Err(cause) => return undo(cause),
        };
    if let Err(cause) = index::flush_index(existing_path.parent().unwrap_or(dir), &lines) {
        return undo(cause);
    }
    if let Err(cause) = rename(&staged, path) {
        return undo(cause);
    }
    if let Err(cause) = index::reindex(dir, &memory.name, memory) {
        if let Err(remove) = remove(path) {
            if let Err(retry) = index::reindex(dir, &memory.name, memory) {
                return Err(Error::RollbackRetry {
                    operation: Box::new(cause),
                    name: memory.name.clone(),
                    rollback: Box::new(remove),
                    retry: Box::new(retry),
                });
            }
            return Ok(());
        }
        return undo(cause);
    }
    let _ = remove(&stash);
    Ok(())
}

fn undo_plain_write(
    path: &Path,
    preimage: Option<&[u8]>,
    mode: u32,
    exists: bool,
) -> Result<(), Error> {
    if exists {
        write_atomic(path, preimage.unwrap_or_default(), mode)
    } else {
        match remove(path) {
            Ok(()) => Ok(()),
            Err(error) if error.io_kind() == Some(std::io::ErrorKind::NotFound) => Ok(()),
            Err(source) => Err(source),
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        reasonix_core::fileutil::mkdir_all_mode(parent, 0o755)
            .map_err(|source| Error::io("create fact directory", parent, source))?;
    }
    reasonix_core::fileutil::atomic_write_file(path, bytes, mode)
        .map_err(|source| Error::io("write fact", path, source))
}

pub(crate) fn write_create(path: &Path, bytes: &[u8], mode: u32) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|source| Error::io("create fact directory", parent, source))?;
    }
    let (mut file, temporary) = reasonix_core::fileutil::create_temp_file(
        path.parent().unwrap_or(Path::new(".")),
        ".atomic-create-",
        ".tmp",
    )
    .map_err(|source| Error::io("stage new fact", path, source))?;
    use std::io::Write;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        drop(file);
        #[cfg(not(unix))]
        reasonix_core::fileutil::set_file_mode(&temporary, mode)?;
        super::root::link(path.parent().unwrap_or(Path::new("")), &temporary, path)
    })();
    let _ = fs::remove_file(&temporary);
    result.map_err(|source| Error::io("publish new fact", path, source))
}

pub(crate) fn rename(from: &Path, to: &Path) -> Result<(), Error> {
    if from == to {
        return Ok(());
    }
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

fn fact_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .ok()
            .map(|info| info.permissions().mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn unique_stamp() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}
