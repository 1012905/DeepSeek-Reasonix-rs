use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cap_fs_ext::OpenOptionsFollowExt;
use cap_std::fs::OpenOptions;
use chrono::{SecondsFormat, Utc};
use serde::Serialize;

use super::error::{Error, MigrationBackupError};
use super::root::Root;

pub(crate) const BACKUP_DIR: &str = ".migration-backup";
const MANIFEST: &str = "manifest.json";

#[derive(Serialize)]
struct Manifest {
    migrated_at: String,
    app_version: String,
}

pub(crate) fn valid_backup_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.contains('\0')
}

pub(crate) fn backup_legacy_memory(
    dir: &Path,
    name: &str,
    raw: &[u8],
    version: &str,
) -> Result<(), Error> {
    let path = PathBuf::from(name);
    if !valid_backup_name(name) {
        return Err(backup_error(
            &path,
            io::Error::from(io::ErrorKind::InvalidInput),
        ));
    }
    let parent = Root::open(dir).map_err(|source| backup_error(&path, source.into_io()))?;
    let backup = parent
        .private_child_root(BACKUP_DIR)
        .map_err(|source| backup_error(&path, source.into_io()))?;
    let version = version.trim();
    let version = if version.is_empty() { "dev" } else { version };
    let manifest = Manifest {
        migrated_at: Utc::now().to_rfc3339_opts(SecondsFormat::AutoSi, true),
        app_version: version.to_owned(),
    };
    let mut json = serde_json::to_string_pretty(&manifest)
        .map_err(|source| backup_error(&path, io::Error::other(source)))?;
    json = reasonix_contract::gojson::escape_html(&json);
    json.push('\n');
    create_migration_backup(&backup, MANIFEST, json.as_bytes(), &path)?;
    create_migration_backup(&backup, name, raw, &path)
}

fn backup_error(path: &Path, source: io::Error) -> Error {
    Error::MigrationBackup(MigrationBackupError {
        path: path.to_path_buf(),
        source,
    })
}

fn create_migration_backup(root: &Root, name: &str, data: &[u8], path: &Path) -> Result<(), Error> {
    if !valid_backup_name(name) {
        return Err(backup_error(
            path,
            io::Error::from(io::ErrorKind::InvalidInput),
        ));
    }
    match root.as_dir().symlink_metadata(name) {
        Ok(info) if info.file_type().is_symlink() || !info.is_file() => {
            return Err(backup_error(
                path,
                io::Error::from(io::ErrorKind::InvalidInput),
            ));
        }
        Ok(_) => return Ok(()),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {}
        Err(source) => return Err(backup_error(path, source)),
    }
    let temporary = format!(".atomic-{}.tmp", base36(unix_nanos()));
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(cap_fs_ext::FollowSymlinks::No);
    #[cfg(unix)]
    {
        use cap_std::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = root
        .as_dir()
        .open_with(&temporary, &options)
        .map_err(|source| backup_error(path, source))?;
    let result = (|| -> io::Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(source) = result {
        let _ = root.as_dir().remove_file(&temporary);
        return Err(backup_error(path, source));
    }
    if let Err(source) = super::fault::fault("backup-link", Path::new(name)) {
        let _ = root.as_dir().remove_file(&temporary);
        return Err(backup_error(path, source));
    }
    let linked = root.as_dir().hard_link(&temporary, root.as_dir(), name);
    let _ = root.as_dir().remove_file(&temporary);
    match linked {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(source) => Err(backup_error(path, source)),
    }
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

fn base36(mut value: u128) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value != 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).expect("base36 digits are ASCII")
}
