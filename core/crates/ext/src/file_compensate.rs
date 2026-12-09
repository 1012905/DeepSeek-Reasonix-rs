//! File priors (contract §18.17): the in-process prior content a compensatable
//! write keeps so recovery can restore what the write replaced.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Prior bytes one owner may retain. They are a recovery aid, not an unbounded
/// file cache, so an over-budget write stays recorded and is reported as
/// truncated rather than silently dropped.
pub const DEFAULT_FILE_PRIOR_MAX_BYTES: usize = 32 << 20;
/// Prior bytes one receipt may retain.
pub const DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES: usize = 8 << 20;

#[derive(Debug)]
struct FilePrior {
    path: PathBuf,
    content: Vec<u8>,
    existed: bool,
}

/// Why a prior could not be restored, kept apart from a store that never held
/// one: a caller repairs a missing file and reports a lost receipt.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PriorError {
    #[error("extension: no prior captured for {0}")]
    NoPrior(String),
    #[error("extension: prior {action} for {id} failed: {reason}")]
    Io {
        id: String,
        action: &'static str,
        reason: String,
    },
}

/// The prior-content store of one runtime owner.
#[derive(Debug, Default)]
pub struct FilePriorStore {
    by_id: HashMap<String, FilePrior>,
    retained_bytes: usize,
    max_bytes: usize,
    max_entry_bytes: usize,
}

impl FilePriorStore {
    /// An empty store with the frozen budgets.
    pub fn new() -> Self {
        Self::with_budgets(
            DEFAULT_FILE_PRIOR_MAX_BYTES,
            DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES,
        )
    }

    /// An empty store with the budgets a caller needs; a zero budget means
    /// unbounded, as in the reference.
    pub fn with_budgets(max_bytes: usize, max_entry_bytes: usize) -> Self {
        Self {
            by_id: HashMap::new(),
            retained_bytes: 0,
            max_bytes,
            max_entry_bytes,
        }
    }

    /// Records the content `path` held before a write. Returns false when
    /// retaining it would pass either budget, which is what makes recovery
    /// report the receipt as truncated instead of claiming a restore.
    pub fn capture(&mut self, id: &str, path: &Path, content: &[u8], existed: bool) -> bool {
        if id.is_empty() || path.as_os_str().is_empty() {
            return false;
        }
        if self.max_entry_bytes > 0 && content.len() > self.max_entry_bytes {
            return false;
        }
        let replaced = self
            .by_id
            .get(id)
            .map(|prior| prior.content.len())
            .unwrap_or(0);
        let available = self.retained_bytes.saturating_sub(replaced);
        if self.max_bytes > 0 && available + content.len() > self.max_bytes {
            return false;
        }
        self.by_id.insert(
            id.to_owned(),
            FilePrior {
                path: path.to_path_buf(),
                content: content.to_vec(),
                existed,
            },
        );
        self.retained_bytes = available + content.len();
        true
    }

    /// Restores what the write replaced: a created file is removed, an
    /// overwritten one is written back with its parent directory recreated.
    pub fn compensate(&mut self, id: &str) -> Result<(), PriorError> {
        let Some(prior) = self.by_id.get(id) else {
            return Err(PriorError::NoPrior(id.to_owned()));
        };
        let path = prior.path.clone();
        let content = prior.content.clone();
        if !prior.existed {
            if let Err(err) = std::fs::remove_file(&path)
                && err.kind() != std::io::ErrorKind::NotFound
            {
                return Err(io_error(id, "remove", err));
            }
            return Ok(());
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            return Err(io_error(id, "mkdir", err));
        }
        std::fs::write(&path, content).map_err(|err| io_error(id, "write", err))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
                .map_err(|err| io_error(id, "chmod", err))?;
        }
        Ok(())
    }

    /// Drops a prior once its compensation succeeded.
    pub fn forget(&mut self, id: &str) {
        if let Some(prior) = self.by_id.remove(id) {
            self.retained_bytes = self.retained_bytes.saturating_sub(prior.content.len());
        }
    }

    /// How many prior bytes are retained.
    pub fn retained_bytes(&self) -> usize {
        self.retained_bytes
    }

    /// Whether nothing is retained.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }
}

fn io_error(id: &str, action: &'static str, err: std::io::Error) -> PriorError {
    PriorError::Io {
        id: id.to_owned(),
        action,
        reason: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_prior_is_named_as_one_instead_of_an_io_failure() {
        let mut store = FilePriorStore::new();
        assert_eq!(
            store.compensate("never-captured"),
            Err(PriorError::NoPrior("never-captured".into()))
        );
    }

    #[test]
    fn capture_refuses_an_id_or_a_path_it_cannot_key() {
        let mut store = FilePriorStore::new();
        assert!(!store.capture("", Path::new("f"), b"x", true));
        assert!(!store.capture("id", Path::new(""), b"x", true));
        assert!(store.capture("id", Path::new("f"), b"", true));
    }

    #[test]
    fn an_over_entry_prior_is_refused_and_costs_nothing() {
        let mut store = FilePriorStore::with_budgets(0, 2);
        assert!(!store.capture("big", Path::new("a"), b"12345", true));
        assert!(store.capture("kept", Path::new("b"), b"12", true));
        assert_eq!(store.retained_bytes(), 2);
        store.forget("kept");
        assert!(store.is_empty());
        assert_eq!(store.retained_bytes(), 0);
        assert!(
            !store.capture("again", Path::new("b"), b"12345", true),
            "an entry cap refuses whatever the store holds"
        );
        assert!(store.capture("again", Path::new("b"), b"12", true));
    }

    #[test]
    fn an_over_owner_prior_is_refused_and_the_budget_untouched() {
        let mut store = FilePriorStore::with_budgets(4, 0);
        assert!(store.capture("first", Path::new("a"), b"1234", true));
        assert_eq!(store.retained_bytes(), 4);
        assert!(
            !store.capture("second", Path::new("b"), b"1", true),
            "the owner budget is already spent"
        );
        assert_eq!(store.retained_bytes(), 4, "a refusal retains nothing");
        store.forget("first");
        assert!(store.capture("second", Path::new("b"), b"1", true));
    }

    #[test]
    fn the_frozen_budgets_are_thirty_two_mib_per_owner_and_eight_per_entry() {
        assert_eq!(DEFAULT_FILE_PRIOR_MAX_BYTES, 32 << 20);
        assert_eq!(DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES, 8 << 20);
    }

    #[test]
    fn compensating_an_existing_file_writes_the_prior_content_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.txt");
        std::fs::write(&path, b"old").unwrap();
        let mut store = FilePriorStore::new();
        assert!(store.capture("r1", &path, b"old", true));
        std::fs::write(&path, b"new").unwrap();

        store.compensate("r1").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o644);
        }
        store.forget("r1");
    }

    #[test]
    fn compensating_a_created_file_removes_it_and_tolerates_a_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.txt");
        std::fs::write(&path, b"created").unwrap();
        let mut store = FilePriorStore::new();
        assert!(store.capture("c1", &path, b"", false));

        store.compensate("c1").unwrap();
        assert!(!path.exists(), "the created file was removed");
        // A second pass over an already-gone target is not an error.
        store.compensate("c1").unwrap();
        store.forget("c1");
    }

    #[test]
    fn restoring_a_prior_recreates_the_missing_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("deep").join("f.txt");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"old").unwrap();
        let mut store = FilePriorStore::new();
        assert!(store.capture("d1", &path, b"old", true));
        std::fs::remove_dir_all(dir.path().join("nested")).unwrap();

        store.compensate("d1").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        store.forget("d1");
    }

    #[test]
    fn recapturing_one_id_replaces_its_charge_rather_than_adding_to_it() {
        let mut store = FilePriorStore::with_budgets(6, 0);
        assert!(store.capture("w", Path::new("a"), b"1234", true));
        assert!(store.capture("w", Path::new("a"), b"123456", true));
        assert_eq!(store.retained_bytes(), 6);
        assert!(!store.capture("x", Path::new("b"), b"1", true));
    }
}
