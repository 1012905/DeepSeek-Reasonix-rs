//! Session titles (Go serve `titlecache.go` + `titlefill.go`): reads come
//! from sidecars, never transcript decoding (http.md §7).
//!
//! The generated-title cache is a per-directory `.session-titles.json`
//! written by the title model machine, which lives in the frontend that owns
//! the provider (`reasonix-serve`); this module owns the sidecar contract both
//! the machine and a tree read go through. A read that finds nothing falls
//! back to the preview, exactly as a Go tree read does while background
//! generation is still filling the cache. A listing loads one snapshot per
//! directory and titles every row from it — Go's `titleCacheFor(dir).
//! snapshot()` is likewise one read per directory.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use reasonix_state::sessionstore::preview::strip_paste_display_label;
use sha2::{Digest, Sha256};

/// The per-project title cache file (Go `titlecache.go`).
const TITLES_FILE: &str = ".session-titles.json";

/// Go `titleCacheMu`: one process-wide lock over every directory's sidecar, so
/// a reader that reloaded after a writer finished sees that write, and a
/// background result cannot interleave with a rename of the same session.
/// Held outermost, above the metadata lock `write_session_title` takes — the
/// order Go's `storeIf` establishes.
static TITLE_CACHE_LOCK: Mutex<()> = Mutex::new(());

fn title_cache_lock() -> MutexGuard<'static, ()> {
    TITLE_CACHE_LOCK
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

/// One entry of the generated-title sidecar (Go `titleEntry`). The field
/// order and the two omissions are Go's `json.Marshal` shape, so a sidecar a
/// Go tree wrote still reads back and a Rust write still reads there.
#[derive(Debug, Clone, Default, serde::Deserialize, serde::Serialize)]
pub(crate) struct TitleEntry {
    #[serde(default)]
    title: String,
    #[serde(default)]
    r#mod: i64,
    #[serde(
        default,
        rename = "source_hash",
        skip_serializing_if = "String::is_empty"
    )]
    source_hash: String,
    #[serde(default, skip_serializing_if = "is_false")]
    explicit: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// One directory's title sidecar, loaded once per listing (Go
/// `titleSnapshot`).
#[derive(Debug, Clone, Default)]
pub struct TitleSnapshot {
    entries: HashMap<String, TitleEntry>,
}

impl TitleSnapshot {
    /// Go `titleSnapshot.display`: a title the user typed outranks a
    /// generated one; a generated one only answers while its source still
    /// matches what it was generated from.
    pub fn display(&self, name: &str, source: &str, modified_nanos: i64, custom: &str) -> String {
        let custom = custom.trim();
        if !custom.is_empty() {
            return custom.to_string();
        }
        let entry = match self.entries.get(name) {
            Some(entry) => entry,
            None => return String::new(),
        };
        if entry.explicit {
            return entry.title.clone();
        }
        if !entry.source_hash.is_empty() {
            if entry.source_hash == source_hash(source) {
                return entry.title.clone();
            }
        } else if entry.r#mod == modified_nanos {
            return entry.title.clone();
        }
        String::new()
    }
}

/// The title write refused (Go `codeSessionTitleSaveFailed`): the sidecar
/// or the branch meta would not take the title. One caller action, one
/// code — the detail is for the operator.
#[derive(Debug)]
pub struct TitleSaveError(String);

impl std::fmt::Display for TitleSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TitleSaveError {}

impl From<reasonix_state::sessionstore::branch::BranchMetaError> for TitleSaveError {
    fn from(err: reasonix_state::sessionstore::branch::BranchMetaError) -> Self {
        Self(err.to_string())
    }
}

impl From<std::io::Error> for TitleSaveError {
    fn from(err: std::io::Error) -> Self {
        Self(err.to_string())
    }
}

/// Read handle for one project directory's title cache (Go `titleCache`).
#[derive(Debug, Clone)]
pub struct TitleCache {
    dir: PathBuf,
}

impl TitleCache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// Go `titleCache.snapshot`: reload the sidecar. A missing or
    /// unparsable file reads as an empty cache — a damaged sidecar must
    /// not blank a sidebar that has previews to show. The reload is under
    /// the cache lock so a snapshot never reads half of a write.
    pub fn snapshot(&self) -> TitleSnapshot {
        let _guard = title_cache_lock();
        TitleSnapshot {
            entries: self.load(),
        }
    }

    fn load(&self) -> HashMap<String, TitleEntry> {
        let Ok(data) = fs::read(self.dir.join(TITLES_FILE)) else {
            return HashMap::new();
        };
        // Go reads through ReadFileUTF8 and answers an empty map on any
        // decode failure.
        let text = String::from_utf8_lossy(&data);
        serde_json::from_str::<HashMap<String, TitleEntry>>(&text).unwrap_or_default()
    }

    /// One-shot display for callers titling a single row.
    pub fn display(&self, name: &str, source: &str, modified_nanos: i64, custom: &str) -> String {
        self.snapshot()
            .display(name, source, modified_nanos, custom)
    }

    /// Go `titlecache.putExplicit`: the title a person typed outranks every
    /// generated one until cleared. The sidecar entry and the branch meta's
    /// custom title move together, under the metadata lock.
    pub fn put_explicit(&self, name: &str, title: &str) -> Result<(), TitleSaveError> {
        let _guard = title_cache_lock();
        let mut entries = self.load();
        entries.insert(
            name.to_owned(),
            TitleEntry {
                title: title.to_owned(),
                explicit: true,
                ..TitleEntry::default()
            },
        );
        self.write_entries(entries, name, title)
    }

    /// Go `titlecache.clearExplicit`: the sidecar entry goes only when it
    /// was explicit, and the branch meta's custom title clears either way —
    /// the preview answers again on the next read.
    pub fn clear_explicit(&self, name: &str) -> Result<(), TitleSaveError> {
        let _guard = title_cache_lock();
        let mut entries = self.load();
        if entries.get(name).is_some_and(|entry| entry.explicit) {
            entries.remove(name);
        }
        self.write_entries(entries, name, "")
    }

    /// Go `titlecache.putIf`: store one generated title only while `keep`
    /// still wants it. Both the question and the write sit under the cache
    /// lock, so a title generated against a superseded first message cannot
    /// land between them, and a title a person typed is never overwritten —
    /// Go's `storeIf` refuses that write before it asks anything else.
    /// A generated entry touches the sidecar alone; the branch meta's custom
    /// title belongs to an explicit rename.
    pub fn put_generated(
        &self,
        name: &str,
        title: &str,
        source: &str,
        modified_nanos: i64,
        keep: &dyn Fn() -> bool,
    ) -> bool {
        let _guard = title_cache_lock();
        let mut entries = self.load();
        if entries.get(name).is_some_and(|entry| entry.explicit) || !keep() {
            return false;
        }
        entries.insert(
            name.to_owned(),
            TitleEntry {
                title: title.to_owned(),
                r#mod: modified_nanos,
                source_hash: source_hash(source),
                explicit: false,
            },
        );
        self.write_sidecar(entries).is_ok()
    }

    /// The sidecar alone, in Go's map order. This is the `writeCache` half of
    /// `storeIf` without the metadata write an explicit title drags with it.
    fn write_sidecar(&self, entries: HashMap<String, TitleEntry>) -> Result<(), TitleSaveError> {
        let sorted: std::collections::BTreeMap<&String, &TitleEntry> = entries.iter().collect();
        let data = serde_json::to_vec(&sorted).map_err(|err| TitleSaveError(err.to_string()))?;
        reasonix_core::fileutil::atomic_write_file(&self.dir.join(TITLES_FILE), &data, 0o644)
            .map_err(|err| TitleSaveError(err.to_string()))
    }

    /// Go `titlecache.store` beside `writeSessionTitle`: the map is
    /// rewritten whole — keys sorted the way Go's `json.Marshal` sorts a
    /// map — then the meta and the sidecar move under one metadata lock.
    fn write_entries(
        &self,
        entries: HashMap<String, TitleEntry>,
        name: &str,
        title: &str,
    ) -> Result<(), TitleSaveError> {
        let sorted: std::collections::BTreeMap<&String, &TitleEntry> = entries.iter().collect();
        let data = serde_json::to_vec(&sorted).map_err(|err| TitleSaveError(err.to_string()))?;
        self.write_session_title(name, title, data)
    }

    /// Go `writeSessionTitle` (titlecache.go:167): hold the metadata lock
    /// through both writes and rollback, so a failed cache write cannot undo
    /// metadata another writer saved.
    fn write_session_title(
        &self,
        name: &str,
        title: &str,
        data: Vec<u8>,
    ) -> Result<(), TitleSaveError> {
        use reasonix_state::sessionstore::branch::{
            load_branch_meta, lock_session_meta_path, save_branch_meta_preserve_updated_locked,
        };
        let session_path = self.dir.join(name);
        let _lock = lock_session_meta_path(&session_path)?;
        let meta_path = reasonix_state::store::naming::session_meta(&session_path);
        let original = std::fs::read(&meta_path).ok();
        let mut meta = load_branch_meta(&session_path)?.unwrap_or_default();
        meta.custom_title = title.to_owned();
        save_branch_meta_preserve_updated_locked(&session_path, &mut meta)?;
        if let Err(err) =
            reasonix_core::fileutil::atomic_write_file(&self.dir.join(TITLES_FILE), &data, 0o644)
        {
            let rollback = match original {
                Some(bytes) => {
                    reasonix_core::fileutil::atomic_write_file(&meta_path, &bytes, 0o600)
                }
                None => std::fs::remove_file(&meta_path).or_else(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        Ok(())
                    } else {
                        Err(e)
                    }
                }),
            };
            return Err(TitleSaveError(match rollback {
                Ok(()) => err.to_string(),
                Err(rollback_err) => format!("{err}; meta rollback also failed: {rollback_err}"),
            }));
        }
        Ok(())
    }
}

/// The title a row shows plus what the row still owes: the cached title when
/// one answers, else the preview stands in and `Some(source)` marks the miss —
/// Go `sessionTitleFrom`'s `scheduleTitle` arm, which the caller owning the
/// title machine queues. The read side dials no model, so the decision and
/// the reporting stay in this one path.
pub fn session_title(
    titles: &TitleSnapshot,
    name: &str,
    preview: &str,
    modified_nanos: i64,
    custom: &str,
) -> (String, Option<String>) {
    let source = title_source(preview);
    let cached = titles.display(name, &source, modified_nanos, custom);
    if !cached.is_empty() {
        return (cached, None);
    }
    let owed = (!source.is_empty()).then(|| source.clone());
    (preview_title(&source), owed)
}

/// Go `titleSource`: the first message, minus paste display chrome.
pub fn title_source(first: &str) -> String {
    strip_paste_display_label(first).trim().to_string()
}

/// Go `previewTitle`: the first 50 runes of the source, cut at 47 with an
/// ellipsis.
pub fn preview_title(source: &str) -> String {
    let runes: Vec<char> = source.chars().collect();
    if runes.len() > 50 {
        let head: String = runes[..47].iter().collect();
        return format!("{head}...");
    }
    source.to_string()
}

/// Go `titleSourceHash`: what ties a cached title to the message it was
/// generated from.
pub fn source_hash(source: &str) -> String {
    let sum = Sha256::digest(source.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in sum {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn custom_title_outranks_everything() {
        let tmp = crate::test_support::tempdir();
        let cache = TitleCache::new(tmp.path());
        assert_eq!(cache.display("s.jsonl", "src", 5, "  mine  "), "mine");
    }

    #[test]
    fn explicit_entry_outranks_source_match() {
        let tmp = crate::test_support::tempdir();
        fs::write(
            tmp.path().join(TITLES_FILE),
            r#"{"s.jsonl":{"title":"kept","explicit":true,"source_hash":"deadbeef"}}"#,
        )
        .unwrap();
        let cache = TitleCache::new(tmp.path());
        assert_eq!(cache.display("s.jsonl", "src", 0, ""), "kept");
    }

    #[test]
    fn generated_title_answers_only_while_the_source_matches() {
        let tmp = crate::test_support::tempdir();
        let hash = source_hash("find me");
        fs::write(
            tmp.path().join(TITLES_FILE),
            format!(r#"{{"s.jsonl":{{"title":"Find me","source_hash":"{hash}"}}}}"#),
        )
        .unwrap();
        let cache = TitleCache::new(tmp.path());
        assert_eq!(cache.display("s.jsonl", "find me", 0, ""), "Find me");
        assert_eq!(cache.display("s.jsonl", "other", 0, ""), "");
    }

    #[test]
    fn mod_match_answers_when_no_hash_was_recorded() {
        let tmp = crate::test_support::tempdir();
        fs::write(
            tmp.path().join(TITLES_FILE),
            r#"{"s.jsonl":{"title":"Old","mod":42}}"#,
        )
        .unwrap();
        let cache = TitleCache::new(tmp.path());
        assert_eq!(cache.display("s.jsonl", "src", 42, ""), "Old");
        assert_eq!(cache.display("s.jsonl", "src", 43, ""), "");
    }

    #[test]
    fn damaged_sidecar_reads_as_empty() {
        let tmp = crate::test_support::tempdir();
        fs::write(tmp.path().join(TITLES_FILE), "{broken").unwrap();
        let cache = TitleCache::new(tmp.path());
        assert_eq!(cache.display("s.jsonl", "src", 0, ""), "");
    }

    #[test]
    fn preview_title_cuts_at_forty_seven_runes() {
        assert_eq!(preview_title("short"), "short");
        let long = "字".repeat(60);
        assert_eq!(preview_title(&long), format!("{}...", "字".repeat(47)));
    }

    #[test]
    fn a_generated_title_stores_against_its_source_and_answers_the_next_read() {
        let tmp = crate::test_support::tempdir();
        let cache = TitleCache::new(tmp.path());
        assert!(cache.put_generated("s.jsonl", "Debug login", "find me", 7, &|| true));
        let stored = fs::read_to_string(tmp.path().join(TITLES_FILE)).unwrap();
        assert!(
            stored.contains(&source_hash("find me")),
            "the entry is keyed to the message it was generated from: {stored}"
        );
        assert_eq!(cache.display("s.jsonl", "find me", 7, ""), "Debug login");
        assert_eq!(cache.display("s.jsonl", "changed", 7, ""), "");
    }

    // Go `storeIf` answers the write before it asks `keep`: a generated title
    // must never come back over one a person typed.
    #[test]
    fn a_generated_title_never_overwrites_an_explicit_rename() {
        let tmp = crate::test_support::tempdir();
        let cache = TitleCache::new(tmp.path());
        cache.put_explicit("s.jsonl", "My own name").unwrap();
        assert!(!cache.put_generated("s.jsonl", "Generated", "src", 1, &|| true));
        assert_eq!(cache.display("s.jsonl", "src", 1, ""), "My own name");
    }

    // The filler's latest-wins rule is decided inside the cache lock, so a
    // superseded result cannot land between the question and the write.
    #[test]
    fn a_stale_result_is_not_stored() {
        let tmp = crate::test_support::tempdir();
        let cache = TitleCache::new(tmp.path());
        assert!(!cache.put_generated("s.jsonl", "Stale", "src", 1, &|| false));
        assert_eq!(cache.display("s.jsonl", "src", 1, ""), "");
        assert!(!tmp.path().join(TITLES_FILE).exists());
    }

    #[test]
    fn a_generated_write_leaves_the_branch_meta_alone() {
        let tmp = crate::test_support::tempdir();
        let transcript = tmp.path().join("s.jsonl");
        fs::write(&transcript, "{\"role\":\"user\",\"content\":\"hi\"}\n").unwrap();
        let cache = TitleCache::new(tmp.path());
        assert!(cache.put_generated("s.jsonl", "Hi there", "hi", 3, &|| true));
        let meta = reasonix_state::store::naming::session_meta(&transcript);
        assert!(!meta.exists(), "only an explicit rename writes branch meta");
    }
}
