//! The support-data move that follows a legacy config across (migrate.go
//! migrateSupportData / copyDir / copyFile, paths.md §5.3).
//!
//! An install's history sits beside its config, so a config that moved has to
//! take those directories with it. The contract promises the old files stay
//! untouched, so this is a copy: every item is staged in full, published by
//! rename, and only then recorded in a resume marker under the state root. An
//! interrupted run leaves no half-file at the destination and picks up where it
//! stopped; a file the destination already holds is never overwritten.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths::clean_path;
use crate::roots::{RootEnv, RootId, same_path};

/// What the old directory kept besides its config, in the order the reference
/// walks them (`migrateSupportData` items).
///
/// `settings.json` is in the list because it carries the global hooks: leaving it
/// out silently emptied them for anyone whose home moved (#4652).
pub const SUPPORT_ITEMS: [&str; 6] = [
    "sessions",
    "projects",
    "skills",
    "archive",
    "hooks.json",
    "settings.json",
];

/// The resume marker: one JSON file per importing runtime, beside the state
/// root (the same home the MCP backfill marker uses). Re-running the import
/// replays the recorded outcomes instead of copying everything again.
pub const SUPPORT_MARKER_FILE: &str = "legacy-support-import-v1.json";
const SUPPORT_MARKER_VERSION: i64 = 1;

/// What the marker remembers: the one source it speaks for, and the outcome
/// messages each item already produced. A different source or destination
/// starts a fresh marker — two different old installs never share progress.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct SupportMarker {
    version: i64,
    source: String,
    dest: String,
    #[serde(default)]
    items: BTreeMap<String, Vec<String>>,
}

/// Copies each legacy item into the new directory and says what happened, in the
/// reference's words, because these lines are the boot notice a user reads.
///
/// An item that is not there is not a warning: the old install simply had none.
pub fn migrate_support_data(binding: &RootEnv, legacy_dir: &Path, new_dir: &Path) -> Vec<String> {
    if legacy_dir.as_os_str().is_empty() || new_dir.as_os_str().is_empty() {
        return Vec::new();
    }
    let marker_path = support_marker_path(binding, new_dir);
    let mut marker = load_marker(&marker_path, legacy_dir, new_dir);
    let mut warnings: Vec<String> = Vec::new();
    let staging_root = staging_root(new_dir);
    let mut changed = false;

    for item in SUPPORT_ITEMS {
        let src = legacy_dir.join(item);
        let dst = new_dir.join(item);
        // A resumed run replays the recorded lines when the destination still
        // holds the item; a destination someone deleted since is copied again.
        // This reads before the source lookup, because a marker is the record
        // of what already crossed, whether or not the source still has it.
        if let Some(recorded) = marker.items.get(item)
            && dst.exists()
        {
            warnings.extend(recorded.clone());
            continue;
        }
        let info = match std::fs::metadata(&src) {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // Nothing there this run; a later run may still find it, so the
                // item keeps whatever the marker already said.
                continue;
            }
            Err(error) => {
                let outcome = vec![format!("failed to read legacy item {item}: {error}")];
                changed |= record(&mut marker, item, &outcome);
                warnings.extend(outcome);
                continue;
            }
        };
        let outcome = if info.is_dir() {
            migrate_dir_item(item, &src, &dst, &staging_root)
        } else {
            migrate_file_item(item, &src, &dst, &staging_root)
        };
        changed |= record(&mut marker, item, &outcome);
        warnings.extend(outcome);
    }

    cleanup_staging(&staging_root);
    if changed {
        match write_marker(&marker_path, &marker) {
            Ok(()) => {}
            Err(error) => warnings.push(format!(
                "failed to record support-data progress in {}: {error}",
                marker_path.display()
            )),
        }
    }
    warnings
}

/// Where the resume marker lives: the state root, the same place the MCP
/// backfill marker sits; an unresolvable state root falls back to the new home
/// so a test or sandbox still records what it did.
pub fn support_marker_path(binding: &RootEnv, new_dir: &Path) -> PathBuf {
    let state = binding.dir(RootId::State);
    let base = if state.as_os_str().is_empty() {
        new_dir.to_path_buf()
    } else {
        state
    };
    base.join(SUPPORT_MARKER_FILE)
}

/// The staging area: beside the destination's parent so every publish is a
/// same-filesystem rename, never a cross-device copy that could tear.
fn staging_root(new_dir: &Path) -> PathBuf {
    let parent = new_dir.parent().unwrap_or(new_dir);
    parent.join(format!(".reasonix-support-staging-{}", std::process::id()))
}

fn load_marker(path: &Path, legacy_dir: &Path, new_dir: &Path) -> SupportMarker {
    let source = clean_path(legacy_dir).to_string_lossy().into_owned();
    let dest = clean_path(new_dir).to_string_lossy().into_owned();
    let Ok(body) = std::fs::read(path) else {
        return SupportMarker {
            version: SUPPORT_MARKER_VERSION,
            source,
            dest,
            items: BTreeMap::new(),
        };
    };
    let mut marker: SupportMarker = serde_json::from_slice(&body).unwrap_or_default();
    if marker.version != SUPPORT_MARKER_VERSION
        || !same_path_text(&marker.source, legacy_dir)
        || !same_path_text(&marker.dest, new_dir)
    {
        return SupportMarker {
            version: SUPPORT_MARKER_VERSION,
            source,
            dest,
            items: BTreeMap::new(),
        };
    }
    marker.source = source;
    marker.dest = dest;
    marker
}

fn same_path_text(text: &str, path: &Path) -> bool {
    !text.is_empty() && same_path(Path::new(text), path)
}

fn record(marker: &mut SupportMarker, item: &str, outcome: &[String]) -> bool {
    // A failed item is not progress: recording it would make the next run skip
    // the retry. Success lines are "successfully …" or "kept existing …".
    if outcome.is_empty() || outcome.iter().any(|line| line.starts_with("failed")) {
        return marker.items.remove(item).is_some();
    }
    let previous = marker.items.get(item).cloned();
    marker.items.insert(item.to_owned(), outcome.to_vec());
    previous.as_deref() != Some(outcome)
}

fn write_marker(path: &Path, marker: &SupportMarker) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let body = serde_json::to_vec_pretty(marker)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    reasonix_core::fileutil::atomic_write_file(path, &body, 0o600)
}

/// A single file item: staged under the destination's parent, then published by
/// rename. The destination's edit lock makes the exists-then-rename pair safe
/// inside Reasonix, and an existing file is never replaced.
fn migrate_file_item(item: &str, src: &Path, dst: &Path, staging_root: &Path) -> Vec<String> {
    if dst.exists() {
        return vec![format!("kept existing file {item}")];
    }
    let staged = staging_root.join(format!("{item}.staged"));
    if let Err(error) = stage_file(src, &staged) {
        let _ = std::fs::remove_file(&staged);
        return vec![format!("failed to migrate file {item}: {error}")];
    }
    if dst.exists() {
        let _ = std::fs::remove_file(&staged);
        return vec![format!("kept existing file {item}")];
    }
    match publish_file(&staged, dst) {
        Ok(()) => vec![format!("successfully migrated file {item}")],
        Err(error) => {
            let _ = std::fs::remove_file(&staged);
            vec![format!("failed to migrate file {item}: {error}")]
        }
    }
}

fn publish_file(staged: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(staged, dst)
}

/// One directory item: the whole tree is staged first, so a failed read never
/// publishes a partial directory. A destination that does not exist yet commits
/// in one rename; one that already exists is merged file by file, and every
/// file it already holds is kept.
fn migrate_dir_item(item: &str, src: &Path, dst: &Path, staging_root: &Path) -> Vec<String> {
    let staged = staging_root.join(format!("{item}.staged"));
    let _ = std::fs::remove_dir_all(&staged);
    if let Err(error) = stage_dir(src, &staged) {
        let _ = std::fs::remove_dir_all(&staged);
        return vec![format!("failed to migrate directory {item}: {error}")];
    }
    if !dst.exists() {
        if let Some(parent) = dst.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            let _ = std::fs::remove_dir_all(&staged);
            return vec![format!("failed to migrate directory {item}: {error}")];
        }
        return match std::fs::rename(&staged, dst) {
            Ok(()) => vec![format!("successfully migrated directory {item}")],
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staged);
                vec![format!("failed to migrate directory {item}: {error}")]
            }
        };
    }
    let mut notes = Vec::new();
    let mut failure = None;
    if let Err(error) = merge_staged_dir(&staged, dst, item, &mut notes) {
        failure = Some(error);
    }
    let _ = std::fs::remove_dir_all(&staged);
    match failure {
        Some(error) => {
            notes.push(format!("failed to migrate directory {item}: {error}"));
            notes
        }
        None => {
            notes.insert(0, format!("successfully migrated directory {item}"));
            notes
        }
    }
}

/// Walks the staged tree and publishes each file whose destination is absent.
/// A destination file with the same bytes is already the copy a crash finished;
/// anything else is user state and is kept.
fn merge_staged_dir(
    staged: &Path,
    dst: &Path,
    item: &str,
    notes: &mut Vec<String>,
) -> io::Result<()> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(staged)?
        .filter_map(|entry| entry.ok().map(|found| found.path()))
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "entry without a name"))?;
        let name = name.to_string_lossy().into_owned();
        let target = dst.join(&name);
        if std::fs::metadata(&path)?.is_dir() {
            if target.exists() && !target.is_dir() {
                notes.push(format!("kept existing file {item}/{name}"));
                continue;
            }
            std::fs::create_dir_all(&target)?;
            merge_staged_dir(&path, &target, &format!("{item}/{name}"), notes)?;
            continue;
        }
        if target.exists() {
            if same_content(&path, &target)? {
                continue;
            }
            notes.push(format!("kept existing file {item}/{name}"));
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::rename(&path, &target)?;
    }
    Ok(())
}

fn same_content(left: &Path, right: &Path) -> io::Result<bool> {
    let left = std::fs::read(left)?;
    let right = std::fs::read(right)?;
    Ok(left == right)
}

/// Copies one file into the staging area, keeping the mode it had.
fn stage_file(src: &Path, dst: &Path) -> io::Result<()> {
    let info = std::fs::metadata(src)?;
    let body = std::fs::read(src)?;
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(dst, &body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = info.permissions().mode() & 0o777;
        std::fs::set_permissions(
            dst,
            std::fs::Permissions::from_mode(if mode == 0 { 0o600 } else { mode }),
        )?;
    }
    #[cfg(not(unix))]
    let _ = info;
    Ok(())
}

/// Copies a tree into the staging area, creating each directory before its
/// entries so a deeply nested layout keeps its shape.
fn stage_dir(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_variables))]
    let info = std::fs::metadata(src)?;
    std::fs::create_dir_all(dst)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = info.permissions().mode() & 0o777;
        let _ = std::fs::set_permissions(
            dst,
            std::fs::Permissions::from_mode(if mode == 0 { 0o700 } else { mode }),
        );
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(src)?
        .filter_map(|entry| entry.ok().map(|found| found.path()))
        .collect();
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "entry without a name"))?;
        let target = dst.join(name);
        if std::fs::metadata(&path)?.is_dir() {
            stage_dir(&path, &target)?;
        } else {
            stage_file(&path, &target)?;
        }
    }
    Ok(())
}

fn cleanup_staging(staging_root: &Path) {
    let _ = std::fs::remove_dir_all(staging_root);
}

/// Copies one file, keeping the mode it had. A file that read as mode 0 gets the
/// owner-only default rather than an unreadable copy. Shared with the config
/// backup and the `/migrate` rescue, which copy user data with the same policy.
pub(crate) fn copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    let info = std::fs::metadata(src)?;
    let body = std::fs::read(src)?;
    if let Some(parent) = dst.parent() {
        // MkdirAll gives a mode only to the directories it creates, so an
        // existing destination directory keeps the mode its owner chose.
        #[cfg_attr(not(unix), allow(unused_variables))]
        let created = parent.exists();
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        if !created {
            use std::os::unix::fs::PermissionsExt;
            let parent_mode = if info.permissions().mode() & 0o077 == 0 {
                0o700
            } else {
                0o755
            };
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(parent_mode));
        }
    }
    std::fs::write(dst, &body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut mode = info.permissions().mode() & 0o777;
        if mode == 0 {
            mode = 0o600;
        }
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode))?;
    }
    #[cfg(not(unix))]
    {
        let _ = info;
    }
    Ok(())
}

/// Copies a tree, creating the destination with the source's own mode.
pub(crate) fn copy_dir(src: &Path, dst: &Path) -> io::Result<()> {
    #[cfg_attr(not(unix), allow(unused_variables))]
    let info = std::fs::metadata(src)?;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(src)?
        .filter_map(|entry| entry.ok().map(|found| found.path()))
        .collect();
    entries.sort();
    std::fs::create_dir_all(dst)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut mode = info.permissions().mode() & 0o777;
        if mode == 0 {
            mode = 0o700;
        }
        let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode));
    }
    for path in entries {
        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "entry without a name"))?;
        let target = dst.join(name);
        if std::fs::metadata(&path)?.is_dir() {
            copy_dir(&path, &target)?;
        } else {
            copy_file(&path, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DirEnv;
    use tempfile::TempDir;

    /// A non-pinned binding with every root inside one temporary tree, so the
    /// state marker never touches the real profile.
    fn setup(name: &str) -> (RootEnv, TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let config = tmp.path().join("config");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert("APPDATA".to_owned(), config.to_string_lossy().into_owned());
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
            vars.insert(
                "REASONIX_RS_STATE_HOME".to_owned(),
                tmp.path().join("state").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                config.to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
            vars.insert(
                "REASONIX_RS_STATE_HOME".to_owned(),
                tmp.path().join("state").to_string_lossy().into_owned(),
            );
        }
        let binding = RootEnv {
            env: DirEnv::with_vars(vars, home.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        };
        let legacy = tmp
            .path()
            .join(format!("legacy-{name}-{}", std::process::id()));
        let new = tmp
            .path()
            .join(format!("new-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        (binding, tmp, legacy, new)
    }

    #[test]
    fn an_empty_legacy_directory_warns_about_nothing() {
        let (binding, _tmp, legacy, new) = setup("empty");
        assert_eq!(
            migrate_support_data(&binding, &legacy, &new),
            Vec::<String>::new()
        );
        assert!(!support_marker_path(&binding, &new).exists());
    }

    #[test]
    fn every_item_lands_and_says_that_it_did() {
        let (binding, _tmp, legacy, new) = setup("items");
        for item in SUPPORT_ITEMS {
            let path = legacy.join(item);
            if item.ends_with(".json") {
                std::fs::write(&path, format!(r#"{{"{item}":1}}"#)).unwrap();
            } else {
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("entry.json"), "one").unwrap();
            }
        }
        let warnings = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(warnings.len(), SUPPORT_ITEMS.len(), "{warnings:?}");
        for item in SUPPORT_ITEMS {
            let moved = new.join(item);
            assert!(
                warnings.iter().any(|line| line.ends_with(item)),
                "{item} reported: {warnings:?}"
            );
            assert!(moved.exists(), "{item} did not arrive");
        }
        assert_eq!(
            std::fs::read_to_string(new.join("sessions/entry.json")).unwrap(),
            "one"
        );
        assert!(support_marker_path(&binding, &new).exists());
        // The contract's promise: the old install is still there.
        for item in SUPPORT_ITEMS {
            assert!(
                legacy.join(item).exists(),
                "{item} vanished from the source"
            );
        }
    }

    #[test]
    fn the_second_run_replays_the_recorded_outcomes_and_copies_nothing() {
        let (binding, _tmp, legacy, new) = setup("resume");
        std::fs::create_dir_all(legacy.join("sessions")).unwrap();
        std::fs::write(legacy.join("sessions/one.json"), "one").unwrap();

        let first = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            first,
            vec!["successfully migrated directory sessions".to_owned()]
        );

        // Remove the source to prove a recorded run does not need it, then
        // rerun: the marker answers with the same lines and touches nothing.
        std::fs::remove_dir_all(legacy.join("sessions")).unwrap();
        let second = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(second, first);
        assert_eq!(
            std::fs::read_to_string(new.join("sessions/one.json")).unwrap(),
            "one"
        );
    }

    #[test]
    fn a_file_already_at_the_destination_is_kept_not_replaced() {
        let (binding, _tmp, legacy, new) = setup("keep");
        std::fs::write(legacy.join("settings.json"), b"legacy").unwrap();
        std::fs::write(new.join("settings.json"), b"written since").unwrap();
        let warnings = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            warnings,
            vec!["kept existing file settings.json".to_owned()]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "written since"
        );
        assert_eq!(
            std::fs::read_to_string(legacy.join("settings.json")).unwrap(),
            "legacy",
            "the source is never consumed"
        );
    }

    #[test]
    fn an_absent_item_is_not_a_warning() {
        let (binding, _tmp, legacy, new) = setup("absent");
        std::fs::write(legacy.join("hooks.json"), b"{}").unwrap();
        assert_eq!(
            migrate_support_data(&binding, &legacy, &new),
            vec!["successfully migrated file hooks.json".to_owned()]
        );
    }

    #[test]
    fn a_tree_keeps_its_nested_layout_and_staging_leaves_nothing_behind() {
        let (binding, _tmp, legacy, new) = setup("nested");
        let deep = legacy.join("sessions").join("2026").join("01");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("s.json"), b"body").unwrap();
        std::fs::write(legacy.join("sessions").join("top.json"), b"top").unwrap();
        let warnings = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            warnings,
            vec!["successfully migrated directory sessions".to_owned()]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("sessions/2026/01/s.json")).unwrap(),
            "body"
        );
        assert!(!staging_root(&new).exists(), "staging was cleaned up");
    }

    #[test]
    fn an_identical_file_from_a_resumed_merge_is_not_a_collision() {
        let (binding, _tmp, legacy, new) = setup("identical");
        std::fs::create_dir_all(legacy.join("projects")).unwrap();
        std::fs::write(legacy.join("projects/p.json"), b"same").unwrap();
        std::fs::create_dir_all(new.join("projects")).unwrap();
        std::fs::write(new.join("projects/p.json"), b"same").unwrap();

        let warnings = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            warnings,
            vec!["successfully migrated directory projects".to_owned()],
            "an identical file is the copy a crash already finished"
        );
    }

    #[test]
    fn a_different_file_inside_a_merged_directory_is_kept_and_named() {
        let (binding, _tmp, legacy, new) = setup("mergekeep");
        std::fs::create_dir_all(legacy.join("projects")).unwrap();
        std::fs::write(legacy.join("projects/p.json"), b"legacy").unwrap();
        std::fs::write(legacy.join("projects/new.json"), b"new").unwrap();
        std::fs::create_dir_all(new.join("projects")).unwrap();
        std::fs::write(new.join("projects/p.json"), b"user").unwrap();

        let warnings = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            warnings,
            vec![
                "successfully migrated directory projects".to_owned(),
                "kept existing file projects/p.json".to_owned()
            ]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("projects/p.json")).unwrap(),
            "user"
        );
        assert_eq!(
            std::fs::read_to_string(new.join("projects/new.json")).unwrap(),
            "new"
        );
    }

    #[test]
    fn a_blocked_item_is_not_recorded_and_a_later_run_finishes_it() {
        let (binding, _tmp, legacy, new) = setup("blocked");
        std::fs::create_dir_all(legacy.join("sessions")).unwrap();
        std::fs::write(legacy.join("sessions/one.json"), "one").unwrap();
        // A regular file where the directory should go makes the commit fail.
        std::fs::write(new.join("sessions"), "in the way").unwrap();

        let first = migrate_support_data(&binding, &legacy, &new);
        assert!(
            first
                .iter()
                .any(|line| line.starts_with("failed to migrate directory sessions")),
            "{first:?}"
        );
        let marker = std::fs::read(support_marker_path(&binding, &new)).unwrap_or_default();
        let marker: SupportMarker = serde_json::from_slice(&marker).unwrap_or_default();
        assert!(
            !marker.items.contains_key("sessions"),
            "a failed item is not recorded as done: {marker:?}"
        );

        // Clear the obstacle: the resumed run finishes the item, and the old
        // copy is still at the source.
        std::fs::remove_file(new.join("sessions")).unwrap();
        let second = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            second,
            vec!["successfully migrated directory sessions".to_owned()]
        );
        assert!(new.join("sessions/one.json").exists());
        assert!(legacy.join("sessions/one.json").exists());
    }

    #[test]
    fn a_directory_named_like_a_file_still_moves_as_a_directory() {
        let (binding, _tmp, legacy, new) = setup("dirnamed");
        std::fs::create_dir_all(legacy.join("settings.json")).unwrap();
        std::fs::write(legacy.join("settings.json/inner"), b"x").unwrap();
        let warnings = migrate_support_data(&binding, &legacy, &new);
        assert_eq!(
            warnings,
            vec!["successfully migrated directory settings.json".to_owned()]
        );
        assert!(new.join("settings.json/inner").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_source_file_stays_private_in_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let (binding, _tmp, legacy, new) = setup("perm");
        let src = legacy.join("settings.json");
        std::fs::write(&src, b"secret").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o600)).unwrap();
        migrate_support_data(&binding, &legacy, &new);
        let copied = std::fs::metadata(new.join("settings.json")).unwrap();
        assert_eq!(copied.permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_reading_as_mode_zero_is_not_copied_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let (binding, _tmp, legacy, new) = setup("zeromode");
        let src = legacy.join("hooks.json");
        std::fs::write(&src, b"{}").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o000)).unwrap();
        let notices = migrate_support_data(&binding, &legacy, &new);
        assert!(
            !new.join("hooks.json").exists(),
            "an unreadable source was published anyway"
        );
        assert!(
            notices.iter().any(|n| n.contains("hooks.json")),
            "the unreadable item is reported: {notices:?}"
        );
    }
}
