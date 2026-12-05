//! The support-data move that follows a legacy config across (migrate.go
//! migrateSupportData / copyDir / copyFile, paths.md §5.3).
//!
//! An install's history sits beside its config, so a config that moved has to
//! take those directories with it — and a move must never destroy what the new
//! location already holds.

use std::io;
use std::path::{Path, PathBuf};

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

/// Copies each legacy item into the new directory and says what happened, in the
/// reference's words, because these lines are the boot notice a user reads.
///
/// An item that is not there is not a warning: the old install simply had none.
pub fn migrate_support_data(legacy_dir: &Path, new_dir: &Path) -> Vec<String> {
    let mut warnings: Vec<String> = Vec::new();
    for item in SUPPORT_ITEMS {
        let src = legacy_dir.join(item);
        let info = match std::fs::metadata(&src) {
            Ok(info) => info,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                warnings.push(format!("failed to read legacy item {item}: {error}"));
                continue;
            }
        };
        let dst = new_dir.join(item);
        if info.is_dir() {
            warnings.push(match copy_dir(&src, &dst) {
                Ok(()) => format!("successfully migrated directory {item}"),
                Err(error) => format!("failed to migrate directory {item}: {error}"),
            });
            continue;
        }
        if std::fs::metadata(&dst).is_ok() {
            // A file already written at the destination is newer than the legacy
            // copy; never overwrite user state during a migration.
            warnings.push(format!("kept existing file {item}"));
            continue;
        }
        warnings.push(match copy_file(&src, &dst) {
            Ok(()) => format!("successfully migrated file {item}"),
            Err(error) => format!("failed to migrate file {item}: {error}"),
        });
    }
    warnings
}

/// Copies one file, keeping the mode it had. A file that read as mode 0 gets the
/// owner-only default rather than an unreadable copy.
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

    fn pair(name: &str) -> (PathBuf, PathBuf) {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp/support")
            .join(name);
        let _ = std::fs::remove_dir_all(&base);
        let legacy = base.join("old");
        let new = base.join("new");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        (legacy, new)
    }

    #[test]
    fn an_empty_legacy_directory_warns_about_nothing() {
        let (legacy, new) = pair("empty");
        assert_eq!(migrate_support_data(&legacy, &new), Vec::<String>::new());
    }

    #[test]
    fn every_item_lands_and_says_that_it_did() {
        let (legacy, new) = pair("items");
        for item in SUPPORT_ITEMS {
            let path = legacy.join(item);
            if item.ends_with(".json") {
                std::fs::write(&path, format!(r#"{{"{item}":1}}"#)).unwrap();
            } else {
                std::fs::create_dir_all(&path).unwrap();
                std::fs::write(path.join("entry.json"), "one").unwrap();
            }
        }
        let warnings = migrate_support_data(&legacy, &new);
        assert_eq!(warnings.len(), SUPPORT_ITEMS.len());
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
    }

    #[test]
    fn a_file_already_at_the_destination_is_kept_not_replaced() {
        let (legacy, new) = pair("keep");
        std::fs::write(legacy.join("settings.json"), b"legacy").unwrap();
        std::fs::write(new.join("settings.json"), b"written since").unwrap();
        let warnings = migrate_support_data(&legacy, &new);
        assert_eq!(
            warnings,
            vec!["kept existing file settings.json".to_owned()]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("settings.json")).unwrap(),
            "written since"
        );
    }

    #[test]
    fn an_absent_item_is_not_a_warning() {
        let (legacy, new) = pair("absent");
        std::fs::write(legacy.join("hooks.json"), b"{}").unwrap();
        assert_eq!(
            migrate_support_data(&legacy, &new),
            vec!["successfully migrated file hooks.json".to_owned()]
        );
    }

    #[test]
    fn a_tree_copies_its_nested_layout() {
        let (legacy, new) = pair("nested");
        let deep = legacy.join("sessions").join("2026").join("01");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("s.json"), b"body").unwrap();
        std::fs::write(legacy.join("sessions").join("top.json"), b"top").unwrap();
        let warnings = migrate_support_data(&legacy, &new);
        assert_eq!(
            warnings,
            vec!["successfully migrated directory sessions".to_owned()]
        );
        assert_eq!(
            std::fs::read_to_string(new.join("sessions/2026/01/s.json")).unwrap(),
            "body"
        );
        assert!(new.join("sessions/top.json").exists());
    }

    #[test]
    fn a_directory_named_like_a_file_still_moves_as_a_directory() {
        // The reference branches on what the source is, not on the item's name.
        let (legacy, new) = pair("dirnamed");
        std::fs::create_dir_all(legacy.join("settings.json")).unwrap();
        std::fs::write(legacy.join("settings.json/inner"), b"x").unwrap();
        let warnings = migrate_support_data(&legacy, &new);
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
        let (legacy, new) = pair("perm");
        let src = legacy.join("settings.json");
        std::fs::write(&src, b"secret").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o600)).unwrap();
        migrate_support_data(&legacy, &new);
        let copied = std::fs::metadata(new.join("settings.json")).unwrap();
        assert_eq!(copied.permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_reading_as_mode_zero_is_not_copied_unreadable() {
        use std::os::unix::fs::PermissionsExt;

        let (legacy, new) = pair("zeromode");
        let src = legacy.join("hooks.json");
        std::fs::write(&src, b"{}").unwrap();
        std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o000)).unwrap();
        let notices = migrate_support_data(&legacy, &new);
        // The read fails, so nothing lands at the destination: publishing an
        // empty copy of a file this run could not read would be worse.
        assert!(
            !new.join("hooks.json").exists(),
            "an unreadable source was copied anyway"
        );
        assert!(
            notices.iter().any(|n| n.contains("hooks.json")),
            "the unreadable item is reported: {notices:?}"
        );
    }
}
