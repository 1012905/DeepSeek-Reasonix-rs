use std::path::{Path, PathBuf};
use std::time::Duration;

use reasonix_core::fileencoding::read_file_utf8;
use reasonix_core::fileutil::mkdir_all_mode;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::model::Config;
use crate::mutator::normalize_memory_proactive;
use crate::write::{WriteError, resolve_config_write_path, write_config_file_resolved};

#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct MemorySection {
    pub pinned_budget_chars: i64,
    pub recall_limit: i64,
    pub recall_max_chars: i64,
    pub proactive: String,
}

#[derive(Debug, thiserror::Error)]
pub enum MemoryConfigError {
    #[error(transparent)]
    Resolve(#[from] WriteError),
    #[error("read memory config {path:?}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("parse memory config {path:?}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },
    #[error("lock memory config: {0}")]
    Lock(#[source] reasonix_core::filelock::FileLockError),
    #[error(transparent)]
    Write(WriteError),
    #[error(transparent)]
    Invalid(#[from] crate::MutatorError),
}

struct MemoryConfigFile {
    path: PathBuf,
    source: Option<String>,
    proactive: String,
}

fn read_memory_config(path: &Path) -> Result<MemoryConfigFile, MemoryConfigError> {
    let resolved = resolve_config_write_path(path, true)?;
    read_memory_config_resolved(&resolved)
}

fn read_memory_config_resolved(path: &Path) -> Result<MemoryConfigFile, MemoryConfigError> {
    let resolved = path.to_path_buf();
    let bytes = match read_file_utf8(&resolved) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MemoryConfigFile {
                path: resolved,
                source: None,
                proactive: String::new(),
            });
        }
        Err(source) => {
            return Err(MemoryConfigError::Read {
                path: resolved,
                source,
            });
        }
    };
    let text = String::from_utf8(bytes).map_err(|source| MemoryConfigError::Read {
        path: resolved.clone(),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, source),
    })?;
    let config = toml::from_str::<Config>(&text).map_err(|source| MemoryConfigError::Parse {
        path: resolved.clone(),
        source: Box::new(source),
    })?;
    Ok(MemoryConfigFile {
        path: resolved,
        source: Some(text),
        proactive: config.memory.proactive,
    })
}

pub fn load_memory_proactive(path: &Path) -> Result<Option<String>, MemoryConfigError> {
    let file = match read_memory_config(path) {
        Ok(file) => file,
        Err(MemoryConfigError::Resolve(error)) => return Err(MemoryConfigError::Resolve(error)),
        Err(_) => {
            return Ok(Some("ask".to_owned()));
        }
    };
    Ok(Some(
        match file.proactive.trim().to_ascii_lowercase().as_str() {
            "auto" => "auto",
            "off" => "off",
            _ => "ask",
        }
        .to_owned(),
    ))
}

pub fn save_memory_proactive(path: &Path, mode: &str) -> Result<String, MemoryConfigError> {
    let mode = normalize_memory_proactive(mode)?.to_owned();
    let resolved = read_memory_config(path)?.path;
    let key = resolved.to_string_lossy();
    let key = if cfg!(windows) || cfg!(target_os = "macos") {
        key.replace('\\', "/").to_lowercase()
    } else {
        key.into_owned()
    };
    let digest = Sha256::digest(key.as_bytes());
    let lock_dir = crate::paths::locks_dir().join("config-memory-proactive");
    mkdir_all_mode(&lock_dir, 0o700).map_err(|source| MemoryConfigError::Read {
        path: lock_dir.clone(),
        source,
    })?;
    let metadata =
        std::fs::symlink_metadata(&lock_dir).map_err(|source| MemoryConfigError::Read {
            path: lock_dir.clone(),
            source,
        })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(MemoryConfigError::Read {
            path: lock_dir,
            source: std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "memory config lock directory is not a real directory",
            ),
        });
    }
    let lock_path = lock_dir.join(format!("{digest:x}.lock"));
    let _lock = reasonix_core::filelock::acquire(&lock_path, Duration::from_secs(5))
        .map_err(MemoryConfigError::Lock)?;
    let file = read_memory_config_resolved(&resolved)?;
    let updated = crate::surgery::upsert_toml_section_key(
        file.source.as_deref().unwrap_or(""),
        "memory",
        "proactive",
        &format!("proactive = {mode:?}"),
    );
    write_config_file_resolved(&file.path, updated.as_bytes(), true)
        .map_err(MemoryConfigError::Write)?;
    Ok(mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn fixture() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        fs::create_dir_all(&base).unwrap();
        tempfile::Builder::new()
            .prefix(".tmpmemoryconfig")
            .tempdir_in(base)
            .unwrap()
    }

    #[test]
    fn proactive_save_preserves_unrelated_source_and_normalizes_mode() {
        let tmp = fixture();
        let path = tmp.path().join("config.toml");
        fs::write(
            &path,
            "# keep\ndefault_model = \"m\"\n\n[memory]\nrecall_limit = 7 # keep too\n",
        )
        .unwrap();
        assert_eq!(save_memory_proactive(&path, " AUTO ").unwrap(), "auto");
        let body = fs::read_to_string(&path).unwrap();
        assert!(
            body.starts_with("# keep\ndefault_model = \"m\"\n"),
            "body = {body:?}"
        );
        assert!(body.contains("recall_limit = 7 # keep too"));
        assert!(body.contains("proactive = \"auto\""));
        assert_eq!(
            load_memory_proactive(&path).unwrap().as_deref(),
            Some("auto")
        );
    }

    #[test]
    fn proactive_save_creates_a_missing_memory_table() {
        let tmp = fixture();
        let path = tmp.path().join("config.toml");
        fs::write(&path, "default_model = \"m\"\n").unwrap();
        assert_eq!(save_memory_proactive(&path, "off").unwrap(), "off");
        assert_eq!(
            load_memory_proactive(&path).unwrap().as_deref(),
            Some("off")
        );
    }

    #[test]
    fn proactive_load_defaults_missing_file_and_unknown_mode_to_ask() {
        let tmp = fixture();
        let path = tmp.path().join("config.toml");
        assert_eq!(
            load_memory_proactive(&path).unwrap().as_deref(),
            Some("ask")
        );
        fs::write(&path, "[memory]\nproactive = \"future\"\n").unwrap();
        assert_eq!(
            load_memory_proactive(&path).unwrap().as_deref(),
            Some("ask")
        );
    }

    #[test]
    fn proactive_load_recovers_malformed_existing_toml_without_rewriting() {
        let tmp = fixture();
        let path = tmp.path().join("config.toml");
        let original = "[memory\nproactive = \"auto\"\n";
        fs::write(&path, original).unwrap();
        assert_eq!(
            load_memory_proactive(&path).unwrap().as_deref(),
            Some("ask")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn proactive_save_rejects_invalid_mode_and_malformed_existing_toml() {
        let tmp = fixture();
        let path = tmp.path().join("config.toml");
        let original = "[memory\nproactive = \"ask\"\n";
        fs::write(&path, original).unwrap();
        assert!(matches!(
            save_memory_proactive(&path, "later"),
            Err(MemoryConfigError::Invalid(_))
        ));
        assert!(matches!(
            save_memory_proactive(&path, "auto"),
            Err(MemoryConfigError::Parse { .. })
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}
