//! The skill removal writer (Go `internal/ext/skill/skill.go:1073-1116` and
//! `internal/session/control/skill.go:192-227`): the guards that decide whether
//! a listed skill is the user's own to delete, and the file or folder that goes.
//!
//! The request never names a deletion target. `path` and `scope` are compared
//! against what the store re-reads, and what is removed is the path that record
//! carries — so a stale listing refuses instead of aiming at whatever answers to
//! the name now, and a path outside every root cannot be reached by naming it.
//!
//! The reference validates a mutable path only on the edit writer
//! (`validateMutablePath`, skill.go:1017, called at :1004 and nowhere in
//! `Delete`), so this writer adds no check the reference does not run.

use super::{SKILL_FILE, SkillLookup, SkillScope, SkillStore};
use crate::adapters::SkillRecord;
use reasonix_core::filepath;
use std::path::{Path, PathBuf};

/// What removing one skill takes (Go `Store.RemovalTarget`, skill.go:1100): the
/// folder of a directory-layout skill — its `SKILL.md` and every sibling — or
/// just the file of a flat one and of a `SKILL.md` at the top of a root, whose
/// folder is the root holding every other skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalTarget {
    Folder(PathBuf),
    File(PathBuf),
}

impl RemovalTarget {
    /// The path the removal acts on, whichever shape it is.
    pub fn path(&self) -> &PathBuf {
        match self {
            RemovalTarget::Folder(path) | RemovalTarget::File(path) => path,
        }
    }
}

/// Why a removal did not happen. One variant per answer the caller has to give,
/// so no caller classifies a failure by reading its sentence.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemovalError {
    /// Nothing resolves at that name. Go's `Store.Read` answers the same way for
    /// an identifier it cannot key (skill.go:656-658), so both arrive here.
    #[error("unknown skill: {name}")]
    NotFound { name: String },
    /// A built-in, a package's skill, or one with no file behind it
    /// (Go `control.ErrSkillNotRemovable`).
    #[error("this skill is not the user's own folder to remove")]
    NotRemovable,
    /// The name now resolves elsewhere than the listing drew (Go
    /// `control.ErrSkillChanged`): another scope, or another path.
    #[error("the skill is no longer the one that was shown")]
    Changed,
    /// The file or folder refused to go. `detail` is the OS account, carried for
    /// the reader and never matched on.
    #[error("removing {target} failed: {detail}")]
    Io { target: PathBuf, detail: String },
}

/// The one rule for which skills have a place of the user's own to delete: not a
/// built-in, not a package's, and backed by a file (Go `skillRemovable`).
pub fn removable(sk: &SkillRecord) -> bool {
    sk.scope != SkillScope::Builtin.as_str()
        && sk.plugin.is_empty()
        && !sk.path.is_empty()
        && sk.path != "(builtin)"
}

impl SkillStore {
    /// What `remove` would delete for this record, by Go's folder-or-file rule.
    /// A caller-supplied root can reach the record uncleaned, so the target is
    /// lexical-normalized the way Go's `filepath.Join`ed paths already are.
    pub fn removal_target(&self, sk: &SkillRecord) -> RemovalTarget {
        let path = filepath::clean(&sk.path);
        if filepath::base(&path) == SKILL_FILE && !self.is_root(&filepath::dir(&path)) {
            return RemovalTarget::Folder(PathBuf::from(filepath::dir(&path)));
        }
        RemovalTarget::File(PathBuf::from(path))
    }

    /// Deletes the skill the listing showed. An unknown name is `NotFound`, a
    /// built-in or package's skill `NotRemovable`, and a request whose scope or
    /// path no longer matches the record `Changed` — nothing is deleted in any
    /// of those, because the target comes from the record and not the request.
    pub fn remove(&self, name: &str, scope: &str, path: &str) -> Result<(), RemovalError> {
        let sk = self.read(name).map_err(|err| RemovalError::NotFound {
            name: lookup_name(err),
        })?;
        if !removable(&sk) {
            return Err(RemovalError::NotRemovable);
        }
        if sk.scope != scope || filepath::clean(&sk.path) != filepath::clean(path) {
            return Err(RemovalError::Changed);
        }
        match self.removal_target(&sk) {
            RemovalTarget::Folder(dir) => match std::fs::symlink_metadata(&dir) {
                // Go's `os.RemoveAll` takes the link itself and never what a
                // linked folder holds; a real folder loses its whole tree.
                Ok(meta) if meta.file_type().is_symlink() => {
                    std::fs::remove_dir(&dir).map_err(|err| io_error(&dir, err))
                }
                _ => std::fs::remove_dir_all(&dir).map_err(|err| io_error(&dir, err)),
            },
            RemovalTarget::File(file) => {
                std::fs::remove_file(&file).map_err(|err| io_error(&file, err))
            }
        }
    }

    /// Whether `dir` is one of the store's own discovery directories — the case
    /// where a `SKILL.md` sits at the top of a root and only the file goes
    /// (Go `Store.isRoot`, skill.go:1107).
    fn is_root(&self, dir: &str) -> bool {
        let Ok(asked) = filepath::abs_path(dir) else {
            return false;
        };
        self.roots
            .iter()
            .filter_map(|root| filepath::abs_path(&root.dir.to_string_lossy()).ok())
            .any(|root| root == asked)
    }
}

fn io_error(target: &Path, err: std::io::Error) -> RemovalError {
    RemovalError::Io {
        target: target.to_path_buf(),
        detail: err.to_string(),
    }
}

/// The name Go's refusal carries. `Store.Read` builds `NotFoundError` with the
/// field left empty, so the removal path names the ask, not the record.
fn lookup_name(err: SkillLookup) -> String {
    match err {
        SkillLookup::InvalidName { name } | SkillLookup::NotFound { name } => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skill::{Activation, Activations, SkillRoot, SkillScope, SkillStoreOptions};
    use std::path::Path;
    use std::sync::Arc;

    fn scratch(tag: &str) -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(&format!(".tmpskill-remove-{tag}"))
            .tempdir_in(&base)
            .expect("create removal temp dir")
    }

    fn root(dir: &Path, scope: SkillScope, plugins: &[&str]) -> SkillRoot {
        SkillRoot {
            dir: dir.to_path_buf(),
            scope,
            plugins: plugins.iter().map(|p| (*p).to_owned()).collect(),
            flat_marker_required: false,
            force_subagent: false,
        }
    }

    fn store(roots: Vec<SkillRoot>) -> SkillStore {
        let activations: Activations = Arc::new(|_| Activation {
            enabled: true,
            switch_scope: String::new(),
        });
        SkillStore::new(SkillStoreOptions {
            roots,
            max_depth: 5,
            disabled: super::super::static_disabled(&[]),
            activations,
        })
    }

    fn write(dir: &Path, rel: &str, body: &str) -> PathBuf {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    const PDF: &str = "---\nname: pdf\ndescription: Reads a PDF\n---\nBody\n";
    const NO_NAME: &str = "---\ndescription: Reads a PDF\n---\nBody\n";

    /// `tempdir_in` keeps the manifest-relative spelling of its base, so an
    /// expectation built from it is spelled differently from a cleaned target.
    fn norm(path: &Path) -> PathBuf {
        PathBuf::from(filepath::clean(&path.display().to_string()))
    }

    /// Go `RemovalTarget`: the folder of a directory-layout skill goes whole,
    /// with every sibling in it; a flat file goes alone.
    #[test]
    fn a_directory_skill_loses_its_whole_folder() {
        let tmp = scratch("folder");
        let file = write(tmp.path(), "pdf/SKILL.md", PDF);
        let sibling = write(tmp.path(), "pdf/assets/reference.txt", "sibling\n");
        let st = store(vec![root(tmp.path(), SkillScope::Project, &[])]);
        let sk = st.read("pdf").expect("discovered");
        assert_eq!(
            st.removal_target(&sk),
            RemovalTarget::Folder(norm(&tmp.path().join("pdf")))
        );
        assert_eq!(st.remove("pdf", "project", &file.to_string_lossy()), Ok(()));
        assert!(
            !tmp.path().join("pdf").exists(),
            "the folder and its sibling went"
        );
        assert!(!sibling.exists());
        assert!(
            st.list().is_empty(),
            "the re-list no longer answers the name"
        );
    }

    /// A `SKILL.md` sitting at the top of a root is the root's own skill: its
    /// folder holds every other skill, so only the file goes (Go :1101).
    #[test]
    fn a_skill_file_at_the_top_of_a_root_loses_only_the_file() {
        let tmp = scratch("top");
        let other = write(tmp.path(), "notes.md", "---\ndescription: d\n---\nBody\n");
        let top = write(tmp.path(), SKILL_FILE, "---\ndescription: d\n---\nBody\n");
        let st = store(vec![root(tmp.path(), SkillScope::Project, &[])]);
        let sk = st.read("SKILL").expect("the top file is a skill");
        assert_eq!(st.removal_target(&sk), RemovalTarget::File(norm(&top)));
        assert_eq!(
            st.remove("SKILL", "project", &top.to_string_lossy()),
            Ok(())
        );
        assert!(!top.exists());
        assert!(other.is_file(), "the root that holds the rest survives");
    }

    /// A flat `<name>.md` is only the file, even though a folder could share it.
    #[test]
    fn a_flat_skill_loses_only_its_file() {
        let tmp = scratch("flat");
        let file = write(tmp.path(), "solo.md", "---\ndescription: d\n---\nBody\n");
        let st = store(vec![root(tmp.path(), SkillScope::Project, &[])]);
        let sk = st.read("solo").expect("discovered");
        assert_eq!(st.removal_target(&sk), RemovalTarget::File(norm(&file)));
        assert_eq!(
            st.remove("solo", "project", &file.to_string_lossy()),
            Ok(())
        );
        assert!(!file.exists());
    }

    /// The three guards, each with its own identity, and the file behind each
    /// refusal still on disk.
    #[test]
    fn a_builtin_or_package_skill_is_not_the_users_to_remove() {
        let tmp = scratch("guards");
        let builtin_dir = tmp.path().join("builtin-root");
        let builtin = write(&builtin_dir, "shipped/SKILL.md", NO_NAME);
        let plugin_dir = tmp.path().join("package-root");
        let owned = write(&plugin_dir, "packed/SKILL.md", NO_NAME);
        let st = store(vec![
            root(&builtin_dir, SkillScope::Builtin, &[]),
            root(&plugin_dir, SkillScope::Custom, &["alpha"]),
        ]);
        assert_eq!(
            st.remove("shipped", "builtin", &builtin.to_string_lossy()),
            Err(RemovalError::NotRemovable),
            "a built-in has no folder of the user's own"
        );
        assert!(builtin.is_file());
        // The listing drew the package-qualified record, whose bare scope is the
        // root's; the plugin owner is what refuses it.
        let packed = st
            .scan()
            .skills
            .into_iter()
            .find(|sk| sk.name == "packed")
            .expect("the package skill is listed");
        assert_eq!(packed.plugin, "alpha");
        assert_eq!(
            st.remove("packed", "custom", &owned.to_string_lossy()),
            Err(RemovalError::NotRemovable)
        );
        assert!(
            owned.is_file(),
            "a package's skill goes when the package does"
        );
    }

    /// A record with no file of its own — the `(builtin)` path spelling the
    /// activation surface writes — is refused by the same identity.
    #[test]
    fn a_record_with_no_path_is_not_removable() {
        let mut sk = blank();
        sk.path = "(builtin)".to_owned();
        assert!(!removable(&sk));
        sk.path = String::new();
        assert!(!removable(&sk));
        sk.path = "/tmp/x/SKILL.md".to_owned();
        sk.scope = SkillScope::Builtin.as_str().to_owned();
        assert!(!removable(&sk));
        sk.scope = SkillScope::Project.as_str().to_owned();
        assert!(removable(&sk));
    }

    fn blank() -> SkillRecord {
        SkillRecord {
            name: "pdf".to_owned(),
            plugin: String::new(),
            slash_prefix: String::new(),
            scope: SkillScope::Project.as_str().to_owned(),
            path: "/tmp/pdf/SKILL.md".to_owned(),
            description: String::new(),
            body: String::new(),
            subagent: false,
            model: String::new(),
            effort: String::new(),
            allowed_tools: Vec::new(),
            read_only: false,
            invocation: String::new(),
            disable_model_invocation: false,
            disable_user_invocation: false,
            license: String::new(),
            compatibility: String::new(),
            metadata: Default::default(),
            enabled: true,
            switch_scope: String::new(),
        }
    }

    /// A stale listing is `Changed`, never a removal aimed at the new holder of
    /// the name: neither the recorded file nor the path the request named goes.
    #[test]
    fn a_stale_scope_or_path_refuses_and_deletes_nothing() {
        let tmp = scratch("stale");
        let outside = scratch("outside");
        let recorded = write(tmp.path(), "pdf/SKILL.md", PDF);
        // A real file at a path no root can produce, standing in for what an
        // attacker-supplied `path` would reach if the request named the target.
        let victim = write(outside.path(), "pdf/SKILL.md", PDF);
        let st = store(vec![root(tmp.path(), SkillScope::Project, &[])]);
        let lost = st.remove("pdf", "global", &recorded.to_string_lossy());
        assert_eq!(lost, Err(RemovalError::Changed), "another scope's answer");
        let moved = st.remove("pdf", "project", &victim.to_string_lossy());
        assert_eq!(moved, Err(RemovalError::Changed), "another path's answer");
        assert!(recorded.is_file(), "the listed file is where it was");
        assert!(victim.is_file(), "the named path was never a target");
        // A separator spelling alone is not a change: Go cleans both sides.
        let slashed = recorded.to_string_lossy().replace('\\', "/");
        assert_eq!(st.remove("pdf", "project", &slashed), Ok(()));
        assert!(!tmp.path().join("pdf").exists());
    }

    /// An unknown name and an unkeyable one are the same answer, as Go's
    /// `Store.Read` collapses them (skill.go:656-658).
    #[test]
    fn a_name_that_resolves_to_nothing_is_not_found() {
        let tmp = scratch("absent");
        let st = store(vec![root(tmp.path(), SkillScope::Project, &[])]);
        assert_eq!(
            st.remove("ghost", "project", "/nowhere/ghost.md"),
            Err(RemovalError::NotFound {
                name: "ghost".to_owned()
            })
        );
        assert_eq!(
            st.remove("not a name", "project", "/nowhere/it.md"),
            Err(RemovalError::NotFound {
                name: "not a name".to_owned()
            })
        );
    }
}
