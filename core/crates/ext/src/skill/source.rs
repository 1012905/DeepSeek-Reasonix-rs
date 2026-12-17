//! Where an installed skill came from (Go `serve/skill_source.go`, mounted by
//! `serve.skills`): the `skills.lock` rows a listing may cite.
//!
//! Only a global skill in the canonical `<name>/SKILL.md` layout has a recorded
//! folder to compare against, so only one is ever answered for. An unreadable
//! record yields nothing at all: a row that cannot compare says nothing rather
//! than claiming a state it did not read.

use crate::adapters::SkillRecord;
use crate::skill::{SKILL_FILE, SkillScope};
use crate::skilllock::{self, Entry};
use reasonix_core::filepath;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;

/// One installed skill's origin and whether the copy still matches it
/// (Go `skillSource`); `state` is a `skilllock::State` code, which the window
/// words without re-deriving it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkillSource {
    pub path: String,
    pub mode: String,
    pub state: &'static str,
}

/// The lock's global rows, keyed by skill name, read once per listing.
#[derive(Debug, Default)]
pub struct SkillSources {
    by_name: BTreeMap<String, Entry>,
}

impl SkillSources {
    /// Reads what the installer recorded under a Reasonix home. The home is an
    /// argument because this crate may not reach the path roots
    /// (`xtask/src/deps.rs:96-102`), which live in `reasonix-config`.
    pub fn load(reasonix_home: &Path) -> Self {
        let by_name = skilllock::entries(reasonix_home)
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.scope == SkillScope::Global.as_str())
            .map(|entry| (entry.name.clone(), entry))
            .collect();
        Self { by_name }
    }

    /// The recorded origin of one discovered skill, or nothing when the
    /// installer never recorded that shape (Go `skillSources.of`).
    pub fn of(&self, rec: &SkillRecord) -> Option<SkillSource> {
        let entry = self.by_name.get(&rec.name)?;
        if rec.scope != SkillScope::Global.as_str() || filepath::base(&rec.path) != SKILL_FILE {
            return None;
        }
        let folder = filepath::dir(&rec.path);
        Some(SkillSource {
            path: entry.source.clone(),
            mode: entry.mode.clone(),
            state: skilllock::assess(entry, Path::new(&folder)).as_str(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill::{
        Activation, MAX_DEPTH_CEILING, SkillRoot, SkillStore, SkillStoreOptions, static_disabled,
    };
    use std::path::PathBuf;
    use std::sync::Arc;

    /// The workspace scratch convention: a repo-local target directory, so a test
    /// that walks real roots writes nowhere inside a source tree.
    fn scratch(tag: &str) -> tempfile::TempDir {
        let base =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(&format!(".tmpsrc-{tag}"))
            .tempdir_in(&base)
            .expect("create test temp dir")
    }

    fn put(dir: &Path, rel: &str, body: &str) -> PathBuf {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        std::fs::write(&path, body).expect("write file");
        path
    }

    /// Discovers one root the way the store does, so the answered record carries
    /// the scope and path a listing really holds.
    fn discover(dir: &Path, scope: SkillScope) -> Vec<SkillRecord> {
        let store = SkillStore::new(SkillStoreOptions {
            roots: vec![SkillRoot {
                dir: dir.to_path_buf(),
                scope,
                plugins: Vec::new(),
                flat_marker_required: false,
                force_subagent: false,
            }],
            max_depth: MAX_DEPTH_CEILING,
            disabled: static_disabled(&[]),
            activations: Arc::new(|_| Activation {
                enabled: true,
                switch_scope: String::new(),
            }),
        });
        store.list()
    }

    fn named(rows: &[SkillRecord], name: &str) -> SkillRecord {
        rows.iter()
            .find(|r| r.name == name)
            .expect("discovered")
            .clone()
    }

    const BODY: &str = "---\ndescription: x\n---\nv1\n";

    /// The lock's timestamp is not what a listing reads, so any instant works.
    fn installed_at() -> chrono::DateTime<chrono::FixedOffset> {
        chrono::Utc::now().fixed_offset()
    }

    /// An installed copy says where it came from and whether the folder has
    /// moved on (Go `skill_source_test.go`).
    #[test]
    fn a_recorded_global_copy_reports_its_folder_and_state() {
        let home = scratch("source-home");
        let installed = home.path().join("skills");
        let src = scratch("source-origin");
        put(&installed, "mine/SKILL.md", BODY);
        put(src.path(), "SKILL.md", BODY);
        let digest = skilllock::digest(src.path()).expect("digest");
        skilllock::record(
            home.path(),
            Entry {
                name: "mine".to_owned(),
                scope: "global".to_owned(),
                source: src.path().to_string_lossy().into_owned(),
                mode: "copy".to_owned(),
                digest,
                installed_at: installed_at(),
            },
        )
        .expect("record");
        let sources = SkillSources::load(home.path());
        let rec = named(&discover(&installed, SkillScope::Global), "mine");
        let got = sources.of(&rec).expect("a recorded copy answers");
        assert_eq!(got.path, src.path().to_string_lossy());
        assert_eq!(got.mode, "copy");
        assert_eq!(got.state, "synced");

        put(src.path(), "SKILL.md", "---\ndescription: x\n---\nv2\n");
        let moved = SkillSources::load(home.path());
        assert_eq!(
            moved.of(&rec).expect("still recorded").state,
            "source_changed"
        );
    }

    /// Go `skillSources.of` answers only for a global skill in the canonical
    /// layout: a project copy and a flat file were never recorded as installs.
    #[test]
    fn a_project_copy_and_a_flat_file_report_no_source() {
        let home = scratch("source-shape");
        let installed = home.path().join("skills");
        let src = scratch("source-shape-origin");
        put(&installed, "mine/SKILL.md", BODY);
        put(&installed, "flat.md", "---\ndescription: x\n---\n");
        put(src.path(), "SKILL.md", BODY);
        let digest = skilllock::digest(src.path()).expect("digest");
        for name in ["mine", "flat"] {
            skilllock::record(
                home.path(),
                Entry {
                    name: name.to_owned(),
                    scope: "global".to_owned(),
                    source: src.path().to_string_lossy().into_owned(),
                    mode: "copy".to_owned(),
                    digest: digest.clone(),
                    installed_at: installed_at(),
                },
            )
            .expect("record");
        }
        let sources = SkillSources::load(home.path());
        let rec = named(&discover(&installed, SkillScope::Global), "flat");
        assert!(
            sources.of(&rec).is_none(),
            "a flat <name>.md has no folder of its own to compare"
        );
        let under_project = discover(&installed, SkillScope::Project);
        assert!(
            sources.of(&named(&under_project, "mine")).is_none(),
            "the same path under a project scope is not the installed copy"
        );
    }

    #[test]
    fn a_skill_the_installer_never_recorded_reports_no_source() {
        let home = scratch("source-unrecorded");
        let installed = home.path().join("skills");
        put(&installed, "stranger/SKILL.md", BODY);
        let sources = SkillSources::load(home.path());
        let rec = named(&discover(&installed, SkillScope::Global), "stranger");
        assert!(sources.of(&rec).is_none());
    }

    /// A lock that does not parse is not read as an empty one that happens to
    /// match nothing: no row claims a state the record could not support.
    #[test]
    fn a_damaged_record_reports_no_source_rows_at_all() {
        let home = scratch("source-damaged");
        let installed = home.path().join("skills");
        let src = scratch("source-damaged-origin");
        put(&installed, "mine/SKILL.md", BODY);
        put(src.path(), "SKILL.md", BODY);
        let digest = skilllock::digest(src.path()).expect("digest");
        skilllock::record(
            home.path(),
            Entry {
                name: "mine".to_owned(),
                scope: "global".to_owned(),
                source: src.path().to_string_lossy().into_owned(),
                mode: "copy".to_owned(),
                digest,
                installed_at: installed_at(),
            },
        )
        .expect("record");
        std::fs::write(skilllock::path(home.path()), "{damaged").expect("damage the lock");
        let sources = SkillSources::load(home.path());
        let rec = named(&discover(&installed, SkillScope::Global), "mine");
        assert!(sources.of(&rec).is_none());
    }
}
