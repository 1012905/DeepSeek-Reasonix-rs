//! Pre-uninstall data backup with a file-count and size verification gate.
//!
//! Backup runs before anything is uninstalled. Every source tree is copied
//! under `~/.reasonix-rs/backup-<UTC timestamp>/`, and the per-source file
//! count is re-checked after copying; a mismatch stops the run before the old
//! install is touched.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;

use crate::env::BootEnv;

/// One legacy data tree the migration preserves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSpec {
    pub label: &'static str,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceCount {
    pub label: String,
    pub files: usize,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupManifest {
    pub created_at: String,
    pub total_files: usize,
    pub total_bytes: u64,
    pub sources: Vec<SourceCount>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupOutcome {
    pub root: PathBuf,
    pub manifest: BackupManifest,
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("cannot read source {path}: {err}")]
    SourceRead { path: PathBuf, err: String },
    #[error("cannot copy {src} to {dst}: {err}")]
    Copy {
        src: PathBuf,
        dst: PathBuf,
        err: String,
    },
    #[error("backup count mismatch for {source_label}: expected {expected} files, copied {actual}")]
    CountMismatch {
        source_label: String,
        expected: usize,
        actual: usize,
    },
    #[error("cannot create backup root {path}: {err}")]
    CreateRoot { path: PathBuf, err: String },
    #[error("backup manifest missing or unreadable at {path}: {err}")]
    Manifest { path: PathBuf, err: String },
}

/// The legacy data trees this migration preserves, in backup order.
///
/// The 0.3.0 line wrote its record in three possible roots: the v0.x dotdir
/// `~/.reasonix`, the roaming profile `%APPDATA%\reasonix`, and the local
/// profile `%LOCALAPPDATA%\reasonix`. Every existing root is backed up; the
/// importer walks the ones that survived, so a machine that used only one
/// layout still migrates.
pub fn plan_sources(env: &BootEnv) -> Vec<SourceSpec> {
    vec![
        SourceSpec {
            label: "dot-reasonix",
            path: env.home.join(".reasonix"),
        },
        SourceSpec {
            label: "local-reasonix",
            path: env.local_appdata.join("reasonix"),
        },
        SourceSpec {
            label: "roaming-reasonix",
            path: env.appdata.join("reasonix"),
        },
    ]
}

/// Planned backup root for the current UTC stamp, without creating anything.
/// Used by the pre-overwrite confirmation prompt to show the destination
/// before any directory is touched.
pub fn planned_backup_root(env: &BootEnv) -> PathBuf {
    let stamp = Utc::now().format("%Y%m%d-%H%M%S").to_string();
    env.data_root.join(format!("backup-{stamp}"))
}

/// Copies every existing source into a fresh `backup-<UTC>` directory and
/// verifies the copied tree matches the source counts.
pub fn create_backup(env: &BootEnv) -> Result<BackupOutcome, BackupError> {
    let root = planned_backup_root(env);
    fs::create_dir_all(&root).map_err(|err| BackupError::CreateRoot {
        path: root.clone(),
        err: err.to_string(),
    })?;

    let mut sources = Vec::new();
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;

    for source in plan_sources(env) {
        if !source.path.exists() {
            continue;
        }
        let (expected_files, _expected_bytes) = count_tree(&source.path)?;
        if expected_files == 0 {
            continue;
        }
        let target = root.join(source.label);
        fs::create_dir_all(&target).map_err(|err| BackupError::CreateRoot {
            path: target.clone(),
            err: err.to_string(),
        })?;
        let (copied_files, copied_bytes) = copy_tree(&source.path, &target)?;
        if copied_files != expected_files {
            return Err(BackupError::CountMismatch {
                source_label: source.label.to_string(),
                expected: expected_files,
                actual: copied_files,
            });
        }
        sources.push(SourceCount {
            label: source.label.to_string(),
            files: copied_files,
            bytes: copied_bytes,
        });
        total_files += copied_files;
        total_bytes += copied_bytes;
    }

    let manifest = BackupManifest {
        created_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        total_files,
        total_bytes,
        sources,
    };
    write_manifest(&root, &manifest)?;
    Ok(BackupOutcome { root, manifest })
}

/// Reads the manifest and re-counts the backup tree. Used as the integrity
/// gate before the backup may be deleted: an incomplete backup is kept.
pub fn verify_against_manifest(root: &Path) -> Result<BackupManifest, BackupError> {
    let raw = fs::read_to_string(manifest_path(root)).map_err(|err| BackupError::Manifest {
        path: manifest_path(root),
        err: err.to_string(),
    })?;
    let manifest = parse_manifest(&raw).map_err(|err| BackupError::Manifest {
        path: manifest_path(root),
        err: err.to_string(),
    })?;
    let mut checked_files = 0usize;
    let mut checked_bytes = 0u64;
    for source in &manifest.sources {
        let dir = root.join(&source.label);
        let (files, bytes) = count_tree(&dir)?;
        if files != source.files {
            return Err(BackupError::CountMismatch {
                source_label: source.label.clone(),
                expected: source.files,
                actual: files,
            });
        }
        checked_files += files;
        checked_bytes += bytes;
    }
    if checked_files != manifest.total_files || checked_bytes != manifest.total_bytes {
        return Err(BackupError::CountMismatch {
            source_label: "total".to_string(),
            expected: manifest.total_files,
            actual: checked_files,
        });
    }
    Ok(manifest)
}

fn manifest_path(root: &Path) -> PathBuf {
    root.join("backup-manifest.json")
}

fn count_tree(path: &Path) -> Result<(usize, u64), BackupError> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    count_dir(path, &mut files, &mut bytes)?;
    Ok((files, bytes))
}

fn count_dir(path: &Path, files: &mut usize, bytes: &mut u64) -> Result<(), BackupError> {
    for entry in fs::read_dir(path).map_err(|err| BackupError::SourceRead {
        path: path.to_path_buf(),
        err: err.to_string(),
    })? {
        let entry = entry.map_err(|err| BackupError::SourceRead {
            path: path.to_path_buf(),
            err: err.to_string(),
        })?;
        let file_type = entry.file_type().map_err(|err| BackupError::SourceRead {
            path: path.to_path_buf(),
            err: err.to_string(),
        })?;
        if file_type.is_symlink() {
            continue;
        }
        let next = entry.path();
        if file_type.is_dir() {
            count_dir(&next, files, bytes)?;
        } else if file_type.is_file() {
            let meta = entry.metadata().map_err(|err| BackupError::SourceRead {
                path: next,
                err: err.to_string(),
            })?;
            *files += 1;
            *bytes += meta.len();
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(usize, u64), BackupError> {
    let mut files = 0usize;
    let mut bytes = 0u64;
    copy_dir(src, dst, &mut files, &mut bytes)?;
    Ok((files, bytes))
}

fn copy_dir(src: &Path, dst: &Path, files: &mut usize, bytes: &mut u64) -> Result<(), BackupError> {
    for entry in fs::read_dir(src).map_err(|err| BackupError::SourceRead {
        path: src.to_path_buf(),
        err: err.to_string(),
    })? {
        let entry = entry.map_err(|err| BackupError::SourceRead {
            path: src.to_path_buf(),
            err: err.to_string(),
        })?;
        let file_type = entry.file_type().map_err(|err| BackupError::SourceRead {
            path: src.to_path_buf(),
            err: err.to_string(),
        })?;
        if file_type.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            fs::create_dir_all(&target).map_err(|err| BackupError::Copy {
                src: entry.path(),
                dst: target.clone(),
                err: err.to_string(),
            })?;
            copy_dir(&entry.path(), &target, files, bytes)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target).map_err(|err| BackupError::Copy {
                src: entry.path(),
                dst: target.clone(),
                err: err.to_string(),
            })?;
            let meta = entry.metadata().map_err(|err| BackupError::SourceRead {
                path: entry.path(),
                err: err.to_string(),
            })?;
            *files += 1;
            *bytes += meta.len();
        }
    }
    Ok(())
}

fn write_manifest(root: &Path, manifest: &BackupManifest) -> Result<(), BackupError> {
    let mut out = String::from("{\n");
    out.push_str(&format!("  \"created_at\": \"{}\",\n", manifest.created_at));
    out.push_str(&format!("  \"total_files\": {},\n", manifest.total_files));
    out.push_str(&format!("  \"total_bytes\": {},\n", manifest.total_bytes));
    out.push_str("  \"sources\": [\n");
    for (i, source) in manifest.sources.iter().enumerate() {
        out.push_str(&format!(
            "    {{ \"label\": \"{}\", \"files\": {}, \"bytes\": {} }}{}\n",
            source.label,
            source.files,
            source.bytes,
            if i + 1 == manifest.sources.len() {
                ""
            } else {
                ","
            }
        ));
    }
    out.push_str("  ]\n}\n");
    fs::write(manifest_path(root), out).map_err(|err| BackupError::CreateRoot {
        path: manifest_path(root),
        err: err.to_string(),
    })?;
    Ok(())
}

fn parse_manifest(raw: &str) -> Result<BackupManifest, String> {
    let created_at = parse_string(raw, "\"created_at\"").unwrap_or_default();
    let total_files = parse_usize(raw, "\"total_files\"").ok_or("total_files")?;
    let total_bytes = parse_u64(raw, "\"total_bytes\"").ok_or("total_bytes")?;

    let mut sources = Vec::new();
    let mut rest = raw;
    while let Some(label_idx) = rest.find("\"label\"") {
        let open = rest[..label_idx].rfind('{').unwrap_or(0);
        let close = rest[label_idx..]
            .find('}')
            .map(|i| label_idx + i)
            .unwrap_or(rest.len());
        let chunk = &rest[open..close];
        let label = parse_string(chunk, "\"label\"").unwrap_or_default();
        let files = parse_usize(chunk, "\"files\"").ok_or("files")?;
        let bytes = parse_u64(chunk, "\"bytes\"").ok_or("bytes")?;
        sources.push(SourceCount {
            label,
            files,
            bytes,
        });
        rest = &rest[close..];
    }
    Ok(BackupManifest {
        created_at,
        total_files,
        total_bytes,
        sources,
    })
}

fn parse_string(text: &str, key: &str) -> Option<String> {
    let idx = text.find(key)?;
    let after = &text[idx + key.len()..];
    let colon = after.find(':')?;
    let quoted = after[colon + 1..].trim_start();
    let start = quoted.find('"')? + 1;
    let end = quoted[start..].find('"')?;
    Some(quoted[start..start + end].to_string())
}

fn parse_usize(text: &str, key: &str) -> Option<usize> {
    parse_u64(text, key).and_then(|v| usize::try_from(v).ok())
}

fn parse_u64(text: &str, key: &str) -> Option<u64> {
    let idx = text.find(key)?;
    let after = &text[idx + key.len()..];
    let colon = after.find(':')?;
    let digits: String = after[colon + 1..]
        .chars()
        .skip_while(|c| c.is_whitespace())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_for(home: &Path) -> BootEnv {
        BootEnv::new(
            home.to_path_buf(),
            home.join("AppData").join("Roaming"),
            home.join("AppData").join("Local"),
        )
    }

    #[test]
    fn backup_copies_sources_and_verifies_counts() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".reasonix").join("sessions")).unwrap();
        fs::write(home.join(".reasonix").join("config.json"), b"{}").unwrap();
        fs::write(
            home.join(".reasonix").join("sessions").join("s1.json"),
            b"session",
        )
        .unwrap();
        fs::create_dir_all(home.join("AppData").join("Roaming").join("reasonix")).unwrap();
        fs::write(
            home.join("AppData")
                .join("Roaming")
                .join("reasonix")
                .join("state.bin"),
            b"state",
        )
        .unwrap();

        let env = env_for(&home);
        let outcome = create_backup(&env).expect("backup succeeds");
        assert!(outcome.root.exists());
        assert_eq!(outcome.manifest.total_files, 3);

        let checked = verify_against_manifest(&outcome.root).expect("integrity holds");
        assert_eq!(checked.total_files, 3);
    }

    #[test]
    fn integrity_fails_when_a_backup_file_is_missing() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".reasonix")).unwrap();
        fs::write(home.join(".reasonix").join("a.json"), b"a").unwrap();
        fs::write(home.join(".reasonix").join("b.json"), b"b").unwrap();

        let env = env_for(&home);
        let outcome = create_backup(&env).expect("backup succeeds");
        let copied = outcome.root.join("dot-reasonix");
        fs::remove_file(copied.join("a.json")).unwrap();

        assert!(verify_against_manifest(&outcome.root).is_err());
    }

    #[test]
    fn empty_sources_are_skipped() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let env = env_for(tmp.path());
        let outcome = create_backup(&env).expect("backup of an empty machine");
        assert_eq!(outcome.manifest.total_files, 0);
    }
}
