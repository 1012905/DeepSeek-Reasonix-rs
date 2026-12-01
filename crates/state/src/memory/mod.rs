mod archive;
mod error;
mod fact_stamp;
mod fault;
mod freshness;
mod frontmatter;
mod index;
mod lock;
mod migration;
mod migration_backup;
mod model;
mod neighbors;
mod paths;
mod pinned;
mod prompt;
mod quickadd;
mod read;
mod recall;
mod recall_block;
mod recall_index;
mod recall_types;
mod recall_weights;
mod recovery;
mod remember_policy;
mod render;
mod retention;
pub(crate) mod retrieval;
mod root;
mod save;
mod search;
mod usage;

#[cfg(test)]
mod fact_stamp_tests;
#[cfg(test)]
mod freshness_tests;
#[cfg(test)]
mod index_rebuild_tests;
#[cfg(test)]
mod lock_tests;
#[cfg(test)]
mod migration_tests;
#[cfg(test)]
mod prompt_tests;
#[cfg(test)]
mod quickadd_tests;
#[cfg(test)]
mod recall_tests;
#[cfg(test)]
mod recovery_tests;
#[cfg(test)]
mod remember_policy_tests;
#[cfg(test)]
mod restore_staging_tests;
#[cfg(test)]
mod retrieval_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod usage_tests;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub use error::{DirectoryReadError, Error, FactReadError, MigrationBackupError};
pub use fact_stamp::{FactStamp, fact_at, stamp_of_fact, stamp_of_path};
pub use freshness::{Freshness, freshness_for};
pub use index::repair_index;
pub use migration::MigrationReport;
pub use model::{
    Activation, ArchivedMemory, FactScope, FactType, ListFilter, ListReport, Memory, MemoryBody,
    SaveOptions, SaveResult, Volatility, default_importance, html_escape, legacy_memory_id,
    normalize_activation, normalize_fact_scope, normalize_galaxy, normalize_importance,
    normalize_subject_key, normalize_type, normalize_volatility, one_line, parse_memory_expiry,
    resolve_activation,
};
pub use neighbors::{GALAXY_SEEDS, LINK_WEIGHT_MIN, MAX_NEIGHBORS, NeighborHit, neighbors_of};
pub use paths::{slug, workspace_slug};
pub use pinned::{pinned_guidance, pinned_guidance_for_project};
pub use prompt::{
    MEMORY_PROTOCOL, Options, PrefixCost, Set, compose, instructions_block_for, load,
};
pub use quickadd::append_doc;
pub use read::parse_memory;
pub use recall::{FindOverrides, auto_recall, auto_recall_indexed};
pub use recall_index::{RecallIndex, build_recall_index};
pub use recall_types::{
    Override, RecallHit, RecallOptions, RecallResult, ShadowHit, SuppressReason, SuppressionCode,
    UnknownSuppressionCode,
};
pub use remember_policy::{
    MAX_AUTO_REMEMBER_BODY_RUNES, RememberAssessment, RememberReason, RememberRequest,
    assess_remember_write, parse_remember_request, remember_request_name,
};
pub use render::{previous_release_routing_type, render, render_index_line};
pub use retention::{
    FADED_WEIGHT_FLOOR, NEW_FACT_WINDOW, RETENTION_CLEAR_MIN, RETENTION_FADED_MAX, RetentionState,
    retention_state, retention_weight,
};
pub use search::{
    DEFAULT_SEARCH_LIMIT, MAX_SEARCH_LIMIT, MAX_SEARCH_SNIPPET_RUNES, MemoryHit,
    SEARCH_SCORE_FLOOR, SearchError, SearchOptions, SearchReport, format_memory_hits,
    parse_search_scope, parse_search_type, search_memories,
};
pub use usage::{UsageData, UsageRecord};

pub(crate) static MUTATIONS: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Store {
    pub dir: PathBuf,
    pub global_dir: PathBuf,
    pub pinned_budget_chars: i64,
    lock_dir: PathBuf,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            dir: PathBuf::new(),
            global_dir: PathBuf::new(),
            pinned_budget_chars: 0,
            lock_dir: PathBuf::new(),
        }
    }
}

impl Store {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let lock_dir = default_lock_dir(&dir);
        Self {
            dir,
            lock_dir,
            ..Self::default()
        }
    }

    pub fn with_lock_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.lock_dir = dir.into();
        self
    }

    pub fn store_for(user_dir: impl AsRef<Path>, cwd: impl AsRef<Path>) -> Self {
        let user_dir = user_dir.as_ref();
        if user_dir.as_os_str().is_empty() {
            return Self::default();
        }
        let cwd = std::path::absolute(cwd.as_ref()).unwrap_or_else(|_| cwd.as_ref().to_path_buf());
        let dir = user_dir
            .join("projects")
            .join(workspace_slug(&cwd.to_string_lossy()))
            .join("memory");
        let lock_dir = default_lock_dir(&dir);
        Self {
            dir,
            global_dir: user_dir.join("memory/global"),
            pinned_budget_chars: 0,
            lock_dir,
        }
    }

    pub fn dir_for(&self, scope: FactScope) -> PathBuf {
        if !self.global_dir.as_os_str().is_empty()
            && normalize_fact_scope(scope.as_str()) == FactScope::Global
        {
            self.global_dir.clone()
        } else {
            self.dir.clone()
        }
    }

    pub fn path(&self, reference: &str) -> Result<PathBuf, Error> {
        let (_, active, found) = read::find_active(self, reference)?;
        if found {
            return Ok(active);
        }
        let parsed = paths::parse_memory_reference(reference);
        let stem = format!("{}.md", parsed.name);
        if parsed.qualified {
            return paths::safe_join(&self.dir_for(parsed.scope), &stem);
        }
        for dir in self.dirs() {
            if dir.as_os_str().is_empty() {
                continue;
            }
            if let Ok(path) = paths::safe_join(&dir, &stem)
                && path.exists()
            {
                return Ok(path);
            }
        }
        paths::safe_join(&self.dir, &stem)
    }

    pub fn read(&self, reference: &str) -> Result<Option<Memory>, Error> {
        let (memory, _, found) = read::find_active(self, reference)?;
        Ok(found.then_some(memory))
    }

    pub fn read_and_record_use(
        &self,
        reference: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<Memory>, Error> {
        let Some(mut memory) = self.read(reference)? else {
            return Ok(None);
        };
        usage::with_usage(self, std::slice::from_mut(&mut memory));
        let _ = self.record_use(std::slice::from_ref(&memory), false, now);
        Ok(Some(memory))
    }

    pub fn record_use(
        &self,
        facts: &[Memory],
        weak: bool,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), Error> {
        usage::record_use(self, facts, weak, now)
    }

    pub fn mark_reviewed(
        &self,
        fact: &Memory,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), Error> {
        usage::mark_reviewed(self, fact, now)
    }

    pub fn co_use_links(&self) -> std::collections::BTreeMap<String, f64> {
        usage::links(self)
    }

    pub fn auto_recall(&self, query: &str, options: RecallOptions) -> RecallResult {
        recall::auto_recall(self, query, options)
    }

    pub fn list(&self) -> Result<Vec<Memory>, Error> {
        if self.disabled() {
            return Ok(Vec::new());
        }
        read::legacy_list(self)
    }

    pub fn list_all(&self) -> Result<Vec<Memory>, Error> {
        Ok(self.list_active()?.facts)
    }

    pub fn list_active(&self) -> Result<ListReport, Error> {
        self.list_filtered(&ListFilter::default())
    }

    pub fn list_filtered(&self, filter: &ListFilter) -> Result<ListReport, Error> {
        read::list_active(self, filter)
    }

    pub fn revisions(&self, reference: &str) -> Result<Vec<Memory>, Error> {
        read::revisions(self, reference)
    }

    pub fn list_archived(&self) -> Result<Vec<ArchivedMemory>, Error> {
        read::list_archived(self)
    }

    pub fn save(&self, memory: Memory) -> Result<SaveResult, Error> {
        self.save_with_options(memory, SaveOptions::default())
    }

    pub fn save_with_options(
        &self,
        memory: Memory,
        options: SaveOptions,
    ) -> Result<SaveResult, Error> {
        save::save_with_options(self, memory, options)
    }

    pub fn migrate_v2(&self) -> Result<MigrationReport, Error> {
        migration::migrate_v2(self)
    }

    pub fn migrate_v2_with_version(&self, version: &str) -> Result<MigrationReport, Error> {
        migration::migrate_v2_with_version(self, version)
    }

    pub fn restore(&self, reference: &str, revision: i64) -> Result<SaveResult, Error> {
        let (active, path, found) = read::find_active(self, reference)?;
        if !found {
            return Err(Error::NotFound {
                reference: reference.to_owned(),
            });
        }
        if revision == active.revision {
            return Ok(SaveResult {
                path,
                memory: active,
                previous: None,
            });
        }
        let target = read::revisions(self, &active.id)?
            .into_iter()
            .find(|memory| memory.revision == revision)
            .ok_or_else(|| Error::RevisionNotFound {
                id: active.id.clone(),
                revision,
            })?;
        let revision = active.revision;
        self.save_with_options(
            target,
            SaveOptions {
                expected_revision: revision,
                require_expected_revision: true,
                ..SaveOptions::default()
            },
        )
    }

    pub fn archive(&self, reference: &str) -> Result<PathBuf, Error> {
        archive::archive(self, reference)
    }

    pub fn delete(&self, reference: &str) -> Result<(), Error> {
        self.archive(reference).map(|_| ())
    }

    pub fn restore_archived(&self, archive_path: &Path) -> Result<SaveResult, Error> {
        archive::restore_archived(self, archive_path)
    }

    pub(crate) fn disabled(&self) -> bool {
        self.dir.as_os_str().is_empty() && self.global_dir.as_os_str().is_empty()
    }

    pub(crate) fn dirs(&self) -> Vec<PathBuf> {
        if !self.global_dir.as_os_str().is_empty()
            && self.global_dir.as_os_str() != self.dir.as_os_str()
        {
            vec![self.global_dir.clone(), self.dir.clone()]
        } else {
            vec![self.dir.clone()]
        }
    }

    pub fn scope_for_path(&self, path: &Path) -> FactScope {
        path.parent()
            .map_or(FactScope::Project, |parent| self.scope_for_dir(parent))
    }

    pub(crate) fn scope_for_dir(&self, dir: &Path) -> FactScope {
        if !self.global_dir.as_os_str().is_empty() && paths::same_dir(dir, &self.global_dir) {
            FactScope::Global
        } else {
            FactScope::Project
        }
    }

    pub(crate) fn lock_mutations(&self) -> Result<lock::MutationGuard, Error> {
        lock::lock_mutations(self)
    }
}

fn default_lock_dir(dir: &Path) -> PathBuf {
    if dir.as_os_str().is_empty() {
        PathBuf::new()
    } else {
        dir.join(".locks")
    }
}
