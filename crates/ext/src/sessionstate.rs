//! Per-session extension state (contract §18.7): the sidecar file a plugin
//! persists its state to, kept deliberately apart from the session transcript.

use reasonix_core::fileutil::atomic_write_file;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The on-disk version of the sidecar state file.
pub const SESSION_EXTENSIONS_VERSION: u64 = 1;
/// The suffix appended to the session JSONL path to name the state file.
pub const SESSION_EXTENSIONS_SUFFIX: &str = ".extensions.json";
/// The cap on one plugin's state blob. Writes beyond it fail: truncating would
/// silently corrupt the extension's state.
pub const MAX_PLUGIN_STATE_BYTES: usize = 1 << 20;

/// The JSON shape at `<session>.extensions.json`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SessionExtensionsFile<'a> {
    version: u64,
    #[serde(borrow)]
    plugins: BTreeMap<String, &'a RawValue>,
}

/// A reason the state store refused an operation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionStateError {
    #[error("extension: plugin session state exceeds 1 MiB (plugin {plugin_id:?}: {bytes} bytes)")]
    TooLarge { plugin_id: String, bytes: usize },
    #[error("extension: plugin {0:?} session state must be valid JSON")]
    NotJson(String),
    #[error("extension: plugin ID is required for session state")]
    PluginIdRequired,
    #[error("extension: session extensions store has no path")]
    NoPath,
    #[error("extension: load session extensions: {0}")]
    Load(String),
    #[error("extension: save session extensions: {0}")]
    Save(String),
}

/// The state file's path for one session file, or `None` when the session has
/// no path yet.
pub fn session_extensions_path(session_path: &str) -> Option<PathBuf> {
    let trimmed = session_path.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(PathBuf::from(format!(
        "{trimmed}{SESSION_EXTENSIONS_SUFFIX}"
    )))
}

/// The per-session blobs extension sidecars persist. It never reads or writes
/// the session JSONL, so the transcript keeps its exact byte stability and a
/// reader that predates extensions simply ignores this additive file.
#[derive(Debug, Clone, Default)]
pub struct SessionExtensions {
    path: Option<PathBuf>,
    plugins: BTreeMap<String, String>,
}

impl SessionExtensions {
    /// Reads the store for `session_path`. A missing or corrupt file yields an
    /// empty store and no error: extension state must never crash a session
    /// load, and the next save atomically replaces the bad file.
    pub fn load(session_path: &str) -> Result<Self, SessionStateError> {
        let path = session_extensions_path(session_path);
        let mut store = Self {
            path: path.clone(),
            plugins: BTreeMap::new(),
        };
        let Some(path) = path else {
            return Ok(store);
        };
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(store),
            Err(err) => return Err(SessionStateError::Load(err.to_string())),
        };
        let text = String::from_utf8_lossy(&data).into_owned();
        let Ok(file) = serde_json::from_str::<SessionExtensionsFile>(&text) else {
            return Ok(store);
        };
        for (plugin_id, blob) in file.plugins {
            let text = blob.get().to_owned();
            if text.len() > MAX_PLUGIN_STATE_BYTES {
                // An over-cap blob is dropped, not truncated: partial JSON is
                // worse than none.
                continue;
            }
            store.plugins.insert(plugin_id, text);
        }
        Ok(store)
    }

    /// The store's file path, if the session has one.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The stored blob for one plugin.
    pub fn get(&self, plugin_id: &str) -> Option<&str> {
        self.plugins.get(plugin_id).map(String::as_str)
    }

    /// Stages one plugin's blob for the next save. The blob must be valid JSON
    /// within the cap; an over-cap write fails instead of truncating.
    pub fn set(&mut self, plugin_id: &str, blob: &str) -> Result<(), SessionStateError> {
        if plugin_id.trim().is_empty() {
            return Err(SessionStateError::PluginIdRequired);
        }
        if blob.len() > MAX_PLUGIN_STATE_BYTES {
            return Err(SessionStateError::TooLarge {
                plugin_id: plugin_id.to_owned(),
                bytes: blob.len(),
            });
        }
        let trimmed = blob.trim();
        if trimmed.is_empty() || serde_json::from_str::<&RawValue>(trimmed).is_err() {
            return Err(SessionStateError::NotJson(plugin_id.to_owned()));
        }
        self.plugins
            .insert(plugin_id.to_owned(), trimmed.to_owned());
        Ok(())
    }

    /// Removes one plugin's blob. A missing ID is a no-op.
    pub fn delete(&mut self, plugin_id: &str) {
        self.plugins.remove(plugin_id);
    }

    /// The plugin IDs holding staged state, sorted for determinism.
    pub fn plugins(&self) -> Vec<String> {
        self.plugins.keys().cloned().collect()
    }

    /// Persists the staged blobs atomically, so a crash mid-save never leaves a
    /// half-written store. Only the sibling file is written.
    pub fn save(&self) -> Result<(), SessionStateError> {
        let Some(path) = self.path.as_ref() else {
            return Err(SessionStateError::NoPath);
        };
        let mut blobs: BTreeMap<String, Box<RawValue>> = BTreeMap::new();
        for (plugin_id, blob) in &self.plugins {
            let raw = RawValue::from_string(blob.clone())
                .map_err(|err| SessionStateError::Save(err.to_string()))?;
            blobs.insert(plugin_id.clone(), raw);
        }
        let file = SessionExtensionsFile {
            version: SESSION_EXTENSIONS_VERSION,
            plugins: blobs
                .iter()
                .map(|(plugin_id, raw)| (plugin_id.clone(), raw.as_ref()))
                .collect(),
        };
        let mut rendered =
            serde_json::to_string(&file).map_err(|err| SessionStateError::Save(err.to_string()))?;
        rendered.push('\n');
        atomic_write_file(path, rendered.as_bytes(), 0o644)
            .map_err(|err| SessionStateError::Save(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "reasonix-sessionstate-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn session_file(dir: &Path, name: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, "{\"id\":\"s1\"}\n").unwrap();
        path.to_string_lossy().into_owned()
    }

    #[test]
    fn the_store_path_is_the_sibling_of_the_transcript() {
        assert_eq!(
            session_extensions_path("/state/sessions/s1.jsonl").unwrap(),
            PathBuf::from("/state/sessions/s1.jsonl.extensions.json")
        );
        assert_eq!(session_extensions_path("   "), None);
        assert_eq!(session_extensions_path(""), None);
    }

    #[test]
    fn a_missing_store_loads_empty_and_the_next_save_creates_it() {
        let base = dir();
        let session = session_file(&base, "absent.jsonl");
        let mut store = SessionExtensions::load(&session).unwrap();
        assert!(store.plugins().is_empty());
        assert_eq!(store.get("acme"), None);
        store.set("acme", "{\"turns\":2}").unwrap();
        store.save().unwrap();
        let reopened = SessionExtensions::load(&session).unwrap();
        assert_eq!(reopened.get("acme"), Some("{\"turns\":2}"));
        assert_eq!(
            std::fs::read_to_string(&session).unwrap(),
            "{\"id\":\"s1\"}\n",
            "the transcript is never written"
        );
        let raw = std::fs::read_to_string(reopened.path().unwrap()).unwrap();
        assert!(raw.ends_with('\n'), "{raw}");
        assert!(
            raw.starts_with("{\"version\":1,\"plugins\":{\"acme\":{\"turns\":2}}}"),
            "{raw}"
        );
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn a_corrupt_store_starts_empty_instead_of_failing_the_load() {
        let base = dir();
        let session = session_file(&base, "broken.jsonl");
        let store_path = session_extensions_path(&session).unwrap();
        std::fs::write(&store_path, b"{not json").unwrap();
        let loaded = SessionExtensions::load(&session).unwrap();
        assert!(loaded.plugins().is_empty());
        let mut repaired = loaded;
        repaired.set("acme", "{}").unwrap();
        repaired.save().unwrap();
        assert_eq!(
            SessionExtensions::load(&session).unwrap().get("acme"),
            Some("{}")
        );
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn an_unknown_field_is_not_extension_state_and_loads_empty() {
        let base = dir();
        let session = session_file(&base, "extra.jsonl");
        std::fs::write(
            session_extensions_path(&session).unwrap(),
            b"{\"version\":1,\"plugins\":{},\"future\":\"thing\"}",
        )
        .unwrap();
        assert!(
            SessionExtensions::load(&session)
                .unwrap()
                .plugins()
                .is_empty()
        );
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn an_over_cap_blob_on_disk_is_dropped_not_truncated() {
        let base = dir();
        let session = session_file(&base, "oversize.jsonl");
        let big = format!("\"{}\"", "x".repeat(MAX_PLUGIN_STATE_BYTES + 1));
        std::fs::write(
            session_extensions_path(&session).unwrap(),
            format!("{{\"version\":1,\"plugins\":{{\"acme\":{big},\"kept\":{{\"a\":1}}}}}}")
                .as_bytes(),
        )
        .unwrap();
        let loaded = SessionExtensions::load(&session).unwrap();
        assert_eq!(loaded.plugins(), vec!["kept".to_owned()]);
        assert_eq!(loaded.get("acme"), None);
        std::fs::remove_dir_all(&base).ok();
    }

    #[test]
    fn a_write_beyond_the_cap_fails_with_the_size_that_was_asked_for() {
        let mut store = SessionExtensions::default();
        let big = "y".repeat(MAX_PLUGIN_STATE_BYTES + 8);
        let err = store.set("acme", &big).unwrap_err();
        assert_eq!(
            err,
            SessionStateError::TooLarge {
                plugin_id: "acme".into(),
                bytes: big.len(),
            }
        );
        assert_eq!(
            err.to_string(),
            format!(
                "extension: plugin session state exceeds 1 MiB (plugin \"acme\": {} bytes)",
                big.len()
            )
        );
        assert!(store.plugins().is_empty(), "the blob was never staged");
    }

    #[test]
    fn a_blob_must_be_json_and_a_plugin_must_be_named() {
        let mut store = SessionExtensions::default();
        assert_eq!(
            store.set("", "{}"),
            Err(SessionStateError::PluginIdRequired)
        );
        assert_eq!(
            store.set("  ", "{}"),
            Err(SessionStateError::PluginIdRequired)
        );
        assert_eq!(
            store.set("acme", "   "),
            Err(SessionStateError::NotJson("acme".into()))
        );
        assert_eq!(
            store.set("acme", "{turns:2}"),
            Err(SessionStateError::NotJson("acme".into()))
        );
        store.set("acme", " {\"turns\":2} ").unwrap();
        assert_eq!(store.get("acme"), Some("{\"turns\":2}"), "stored trimmed");
        store.delete("acme");
        store.delete("never-there");
        assert!(store.plugins().is_empty());
    }

    #[test]
    fn the_plugin_list_is_sorted_and_saves_without_a_path_fail() {
        let mut store = SessionExtensions::default();
        store.set("zeta", "{}").unwrap();
        store.set("alpha", "{}").unwrap();
        assert_eq!(store.plugins(), vec!["alpha".to_owned(), "zeta".to_owned()]);
        assert_eq!(store.path(), None);
        assert_eq!(store.save(), Err(SessionStateError::NoPath));
    }
}
