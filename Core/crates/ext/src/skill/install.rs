//! Installing a local skill folder, and the `skills.lock` record that follows
//! (Go `installsource`: `apply.go:22-48` skill branch, `skill.go`'s copy and link
//! apply steps, and `skill_source.go`'s record call).
//!
//! This is the caller that gives the record its first production writer: an
//! installed copy is stamped with the source's content digest at the moment it is
//! written, so `skillupdate` has something to compare a later reading against.
//! The global scope is the one installed here, because it is the only scope the
//! record keeps and the only one the updater reads.
//!
//! A record that will not write is not an install failure (Go says so at
//! `skill_source.go:11-15`): the copy is in place and discoverable either way,
//! and it then reads as `unknown` against its source rather than as in step.

use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::skill::{SKILL_FILE, SKILLS_DIRNAME};
use crate::skilllock::{self, Entry, File};
use crate::skillupdate::materialise;

/// Why a local skill install did not happen. Each is a different thing for the
/// caller to do next (Go `installsource`'s sentinels, `errors.go:31-97`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Error {
    /// Not a name the skills folder can hold (Go `ErrInvalidManifest`'s name arm).
    #[error("install: not a skill name")]
    BadName,
    /// One of the layouts the install would write already exists.
    #[error("install: a skill already occupies {path}")]
    AlreadyExists { path: String },
    /// The source cannot be read, or holds no skill to install.
    #[error("install: the source is not a readable skill: {cause}")]
    SourceUnreadable { cause: String },
    /// A pin that is not a content digest, so nothing can be verified against it.
    #[error("install: that pin is not a content digest")]
    NotPinnable,
    /// The source is no longer the pinned material.
    #[error("install: the source now digests to {now}, the pinned version is {pinned}")]
    DigestMismatch { pinned: String, now: String },
    /// The source resolved elsewhere than the plan read (Go `ErrApprovalDenied`).
    #[error("install: the source resolution changed since the plan; re-plan and re-approve")]
    SourceMoved,
    /// A link whose target sits outside the home, so it would expose anything.
    #[error("install: the link target is outside the Reasonix home")]
    UnsafeLinkTarget,
    /// The write itself failed.
    #[error("install: the skill could not be written: {cause}")]
    Failed { cause: String },
}

/// How the copy arrives: a tree of the source's content, or a link to it
/// (Go `copy_skill` / `link_skill`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Copy,
    Link,
}

impl Mode {
    /// The spelling `skills.lock` stores.
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Copy => "copy",
            Mode::Link => "link",
        }
    }
}

/// What a local install asks for.
#[derive(Debug, Clone)]
pub struct Request {
    pub name: String,
    pub source: PathBuf,
    pub mode: Mode,
    /// `sha256:<64 hex>` of the material the caller agreed to; nothing is pinned
    /// when absent.
    pub expect_digest: Option<String>,
}

/// What the plan read, with nothing written yet (Go's `action` for one skill).
#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    /// The folder the skill lands in: `<home>/skills/<name>`.
    pub target: PathBuf,
    /// `<home>/skills/<name>/SKILL.md`, the canonical layout an install writes.
    pub canonical_path: PathBuf,
    /// The source as given, in the spelling the record keeps.
    pub source: String,
    /// What the source resolved to when the plan read it.
    pub resolved: PathBuf,
    /// The content digest of the material that would be installed.
    pub digest: String,
    /// The files a copy would write; a link installs none.
    pub files: Vec<File>,
    pub mode: Mode,
    /// Whether the source is a folder (Go `skillCandidate.IsDir`).
    pub is_dir: bool,
}

/// Reads a local skill install without writing anything (Go `planLocal`'s local
/// path, which "does not touch the disk").
pub fn plan(home: &Path, req: &Request) -> Result<Plan, Error> {
    if !reasonix_contract::skill_name::is_valid_skill_name(&req.name) {
        return Err(Error::BadName);
    }
    let source = req.source.clone();
    let resolved = canonical_path(&source).map_err(|err| Error::SourceUnreadable {
        cause: err.to_string(),
    })?;
    let (files, digest, is_dir) = if resolved.is_dir() {
        let files = skilllock::tree(&resolved).map_err(unreadable)?;
        if !files.iter().any(|f| f.rel.eq_ignore_ascii_case(SKILL_FILE)) {
            return Err(Error::SourceUnreadable {
                cause: format!("{} holds no {SKILL_FILE}", source.display()),
            });
        }
        let digest = skilllock::digest(&resolved).map_err(unreadable)?;
        (files, digest, true)
    } else if source_is_markdown(&source) {
        let digest = skilllock::file_digest(&source).map_err(unreadable)?;
        (Vec::new(), digest, false)
    } else {
        return Err(Error::SourceUnreadable {
            cause: format!(
                "{} is neither a skill folder nor a Markdown file",
                source.display()
            ),
        });
    };
    let skills_dir = home.join(SKILLS_DIRNAME);
    let target = skills_dir.join(&req.name);
    let canonical_path = target.join(SKILL_FILE);
    // Go checks all three layouts at once, so a new canonical install cannot
    // silently shadow a legacy flat file of the same name.
    for conflict in [
        target.clone(),
        canonical_path.clone(),
        skills_dir.join(format!("{}.md", req.name)),
    ] {
        if std::fs::symlink_metadata(&conflict).is_ok() {
            return Err(Error::AlreadyExists {
                path: conflict.display().to_string(),
            });
        }
    }
    if req.mode == Mode::Link && !link_target_safe(&resolved, home) {
        return Err(Error::UnsafeLinkTarget);
    }
    Ok(Plan {
        name: req.name.clone(),
        target,
        canonical_path,
        source: source.display().to_string(),
        resolved,
        digest,
        files,
        mode: req.mode,
        is_dir,
    })
}

/// Carries the plan out and records where the content came from.
pub fn install(home: &Path, req: &Request) -> Result<Plan, Error> {
    install_with(home, req, skilllock::record)
}

/// The record writer is a parameter so a test can show a record that will not
/// write still leaving the install a success (Go's `_ =` at `skill_source.go:42`).
fn install_with(
    home: &Path,
    req: &Request,
    record: fn(&Path, Entry) -> Result<(), skilllock::Error>,
) -> Result<Plan, Error> {
    let plan = plan(home, req)?;
    check_pinned_digest(req.expect_digest.as_deref(), &plan.digest)?;
    if canonical_path(&plan.resolved).map_err(|_| Error::SourceMoved)? != plan.resolved {
        return Err(Error::SourceMoved);
    }
    let written = match plan.mode {
        Mode::Link => link(&plan),
        Mode::Copy => copy(&plan),
    };
    written?;
    record_source(home, &plan, record);
    Ok(plan)
}

fn copy(plan: &Plan) -> Result<(), Error> {
    if plan.is_dir {
        for file in &plan.files {
            let dst = plan.target.join(Path::new(&file.rel));
            materialise(file, &dst).map_err(|err| Error::Failed {
                cause: err.to_string(),
            })?;
        }
        return Ok(());
    }
    reasonix_core::fileutil::mkdir_all_mode(&plan.target, 0o755).map_err(failed)?;
    let bytes = std::fs::read(&plan.resolved).map_err(failed)?;
    std::fs::write(&plan.canonical_path, bytes).map_err(failed)?;
    Ok(())
}

fn link(plan: &Plan) -> Result<(), Error> {
    reasonix_core::fileutil::mkdir_all_mode(plan.target.parent().expect("skills dir"), 0o755)
        .map_err(failed)?;
    let dst = if plan.is_dir {
        &plan.target
    } else {
        &plan.canonical_path
    };
    symlink(&plan.resolved, dst, plan.is_dir).map_err(|err| Error::Failed {
        cause: err.to_string(),
    })
}

/// Remembers where a global skill's content came from, so the installed copy can
/// later be told apart from its source (Go `recordSkillSource`). A failed write
/// is not an install failure; it is swallowed here exactly as Go swallows it.
fn record_source(
    home: &Path,
    plan: &Plan,
    record: fn(&Path, Entry) -> Result<(), skilllock::Error>,
) {
    let (source, installed) = match plan.mode {
        Mode::Link => (plan.resolved.display().to_string(), plan.resolved.clone()),
        Mode::Copy if plan.is_dir => (plan.source.clone(), plan.target.clone()),
        Mode::Copy => (plan.source.clone(), plan.canonical_path.clone()),
    };
    let Ok(digest) = skilllock::digest(&installed) else {
        return;
    };
    if std::fs::metadata(&installed).is_err() {
        return;
    }
    let _ = record(
        home,
        Entry {
            name: plan.name.clone(),
            scope: "global".to_owned(),
            source,
            mode: plan.mode.as_str().to_owned(),
            digest,
            installed_at: chrono::Utc::now().fixed_offset(),
        },
    );
}

/// Go `checkExpectedDigest`: a well-formed pin over the material the plan read.
fn check_pinned_digest(expected: Option<&str>, digest: &str) -> Result<(), Error> {
    let Some(expected) = expected else {
        return Ok(());
    };
    if !is_content_digest(expected) {
        return Err(Error::NotPinnable);
    }
    if expected != format!("sha256:{digest}") {
        return Err(Error::DigestMismatch {
            pinned: expected.to_owned(),
            now: format!("sha256:{digest}"),
        });
    }
    Ok(())
}

/// The only spelling a content digest takes (Go `installsource/digest.go:17`).
/// A market entry's `pinned` is read from the same predicate, not a second one.
pub fn is_content_digest(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("sha256:") else {
        return false;
    };
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Go `isLinkTargetSafe`, over the two roots this kernel owns: the copy a link
/// installs must not reach outside the Reasonix home.
fn link_target_safe(resolved: &Path, home: &Path) -> bool {
    if !resolved.is_absolute() {
        return true;
    }
    let base = canonical_path(home).unwrap_or_else(|_| home.to_path_buf());
    resolved == base || resolved.starts_with(&base)
}

#[cfg(unix)]
fn symlink(src: &Path, dst: &Path, _dir: bool) -> io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

#[cfg(windows)]
fn symlink(src: &Path, dst: &Path, dir: bool) -> io::Result<()> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    if dir {
        symlink_dir(src, dst)
    } else {
        symlink_file(src, dst)
    }
}

/// Go `filepath.EvalSymlinks`, whose Windows spelling carries a verbatim `\\?\`
/// prefix that has no place in a record a person reads.
fn canonical_path(path: &Path) -> io::Result<PathBuf> {
    let resolved = std::fs::canonicalize(path)?;
    Ok(strip_verbatim(&resolved))
}

#[cfg(windows)]
fn strip_verbatim(path: &Path) -> PathBuf {
    let spelled = path.display().to_string();
    match spelled.strip_prefix(r"\\?\") {
        Some(trimmed) if trimmed.len() > 3 && trimmed.as_bytes()[1] == b':' => {
            PathBuf::from(trimmed)
        }
        _ => path.to_path_buf(),
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn source_is_markdown(source: &Path) -> bool {
    source
        .extension()
        .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("md"))
}

fn unreadable(err: skilllock::Error) -> Error {
    Error::SourceUnreadable {
        cause: err.to_string(),
    }
}

fn failed(err: io::Error) -> Error {
    Error::Failed {
        cause: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::SkillRecord;
    use crate::skill::{
        Activation, MAX_DEPTH_CEILING, SkillRoot, SkillScope, SkillSources, SkillStore,
        SkillStoreOptions, static_disabled,
    };
    use std::sync::Arc;

    fn scratch(tag: &str) -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        std::fs::create_dir_all(&base).expect("create test-tmp base");
        tempfile::Builder::new()
            .prefix(&format!(".tmpinst-{tag}"))
            .tempdir_in(&base)
            .expect("create temp dir")
    }

    fn put(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create folder");
        std::fs::write(&path, body).expect("write file");
    }

    const BODY: &str = "---\nname: mine\ndescription: d\n---\nv1\n";

    /// A folder source in the canonical layout, with a script beside it.
    fn source(tag: &str) -> tempfile::TempDir {
        let src = scratch(tag);
        put(src.path(), SKILL_FILE, BODY);
        put(src.path(), "scripts/run.sh", "echo one\n");
        src
    }

    fn request(src: &Path, mode: Mode) -> Request {
        Request {
            name: "mine".to_owned(),
            source: src.to_path_buf(),
            mode,
            expect_digest: None,
        }
    }

    fn record_fails(_home: &Path, _entry: Entry) -> Result<(), skilllock::Error> {
        Err(skilllock::Error::Io(io::Error::other("the volume is gone")))
    }

    fn rows(home: &Path) -> Vec<Entry> {
        skilllock::entries(home).expect("readable lock")
    }

    /// Go `skill_source.go:11-15`: the copy is installed and discoverable even
    /// when nothing could be written to the record.
    #[test]
    fn a_record_write_that_fails_still_installs_the_skill() {
        let home = scratch("record-fails");
        let src = source("record-fails-src");
        let plan = install_with(home.path(), &request(src.path(), Mode::Copy), record_fails)
            .expect("a failed record write must not fail the install");
        assert_eq!(
            std::fs::read_to_string(&plan.canonical_path).expect("installed"),
            BODY
        );
        assert!(
            !skilllock::path(home.path()).exists(),
            "a writer that failed left a record nobody made"
        );
    }

    /// The acceptance criterion for this slice: an install is what fills
    /// `skills.lock`, in the schema Go wrote.
    #[test]
    fn a_copied_folder_installs_and_writes_the_lock_go_schema() {
        let home = scratch("copy-home");
        let src = source("copy-src");
        install(home.path(), &request(src.path(), Mode::Copy)).expect("install");
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(skilllock::path(home.path())).expect("lock"))
                .expect("the lock parses");
        assert_eq!(raw["version"], serde_json::json!(1));
        let entry = raw["entries"].as_array().expect("entries")[0].clone();
        let mut keys: Vec<String> = entry.as_object().expect("object").keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["digest", "installedAt", "mode", "name", "scope", "source"],
            "a lock row is Go's field set"
        );
        assert_eq!(entry["name"], "mine");
        assert_eq!(entry["scope"], "global");
        assert_eq!(entry["mode"], "copy");
        assert_eq!(entry["source"], src.path().display().to_string());
        assert_eq!(
            rows(home.path()).len(),
            1,
            "the lock has a production writer"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(skilllock::path(home.path()))
                .expect("lock")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "the lock stays owner-only");
        }
    }

    /// `.git` is not part of a skill, so a checked-out source's object store
    /// neither lands in the copy nor moves its digest.
    #[test]
    fn a_git_folder_inside_the_source_is_not_installed_or_digested() {
        let home = scratch("git-home");
        let src = source("git-src");
        put(src.path(), ".git/HEAD", "ref: refs/heads/main\n");
        install(home.path(), &request(src.path(), Mode::Copy)).expect("install");
        let installed = home.path().join("skills").join("mine");
        assert!(
            std::fs::symlink_metadata(installed.join(".git")).is_err(),
            ".git was copied into the installed skill"
        );
        let entry = &rows(home.path())[0];
        assert_eq!(
            entry.digest,
            skilllock::digest(src.path()).expect("source digest"),
            "the record digested the source including its .git"
        );
        assert_eq!(
            skilllock::assess(entry, &installed),
            skilllock::State::Synced
        );
    }

    #[test]
    fn a_linked_folder_records_the_link_mode() {
        let home = scratch("link-home");
        let probe = home.path().join("probe-link");
        let src = home.path().join("origin");
        std::fs::create_dir_all(&src).expect("create origin");
        put(&src, SKILL_FILE, BODY);
        put(&src, "scripts/run.sh", "echo one\n");
        if symlink(&src, &probe, true).is_err() {
            eprintln!("symlinks are not available on this machine; the link arm is untested");
            return;
        }
        let _ = std::fs::remove_file(&probe);
        install(home.path(), &request(&src, Mode::Link)).expect("link install");
        let entries = rows(home.path());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].mode, "link");
        assert!(
            entries[0].source.ends_with("origin"),
            "a link records the folder it points at: {}",
            entries[0].source
        );
        let link = home.path().join("skills").join("mine");
        assert_eq!(
            std::fs::read_to_string(link.join(SKILL_FILE)).expect("through the link"),
            BODY
        );
    }

    #[test]
    fn a_pin_that_moved_is_refused_before_anything_is_written() {
        let home = scratch("pin-home");
        let src = source("pin-src");
        let digest = skilllock::digest(src.path()).expect("digest");
        let stale_pin = Request {
            expect_digest: Some(format!("sha256:{}", "0".repeat(64))),
            ..request(src.path(), Mode::Copy)
        };
        assert!(matches!(
            install(home.path(), &stale_pin),
            Err(Error::DigestMismatch { .. })
        ));
        assert_eq!(skilllock::digest(src.path()).expect("source moved"), digest);
        assert!(
            !home.path().join("skills").join("mine").exists(),
            "a refused pin installed something anyway"
        );
        assert!(!skilllock::path(home.path()).exists());

        // A pin that is not the one spelling is no pin at all.
        let loose = Request {
            expect_digest: Some(digest.clone()),
            ..request(src.path(), Mode::Copy)
        };
        assert!(matches!(
            install(home.path(), &loose),
            Err(Error::NotPinnable)
        ));

        let exact = Request {
            expect_digest: Some(format!("sha256:{digest}")),
            ..request(src.path(), Mode::Copy)
        };
        install(home.path(), &exact).expect("the pinned material installs");
    }

    /// Go `plan.go:23`: planning "does not touch the disk".
    #[test]
    fn planning_an_install_writes_neither_copy_nor_record() {
        let home = scratch("plan-home");
        let src = source("plan-src");
        let before = std::fs::read_dir(home.path())
            .expect("home")
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect::<Vec<_>>();
        let plan = plan(home.path(), &request(src.path(), Mode::Copy)).expect("plan");
        assert_eq!(plan.mode, Mode::Copy);
        assert_eq!(plan.files.len(), 2, "the plan lists what it would write");
        assert!(!plan.digest.is_empty());
        let after = std::fs::read_dir(home.path())
            .expect("home")
            .filter_map(|e| e.ok().map(|e| e.file_name()))
            .collect::<Vec<_>>();
        assert_eq!(after, before, "planning wrote into the home");
        assert!(!skilllock::path(home.path()).exists());
    }

    #[test]
    fn an_occupied_layout_and_a_sourceless_folder_are_both_refused() {
        let home = scratch("conflict-home");
        let src = source("conflict-src");
        install(home.path(), &request(src.path(), Mode::Copy)).expect("first install");
        std::fs::write(home.path().join("skills").join("other.md"), BODY)
            .expect("legacy flat file");
        let taken = Request {
            name: "other".to_owned(),
            ..request(src.path(), Mode::Copy)
        };
        assert!(
            matches!(plan(home.path(), &taken), Err(Error::AlreadyExists { .. })),
            "a canonical install would silently shadow the legacy flat file"
        );
        let bare = scratch("conflict-bare");
        put(bare.path(), "README.md", "not a skill\n");
        assert!(matches!(
            plan(home.path(), &request(bare.path(), Mode::Copy)),
            Err(Error::SourceUnreadable { .. })
        ));
        assert!(matches!(
            plan(
                home.path(),
                &request(&home.path().join("nowhere"), Mode::Copy)
            ),
            Err(Error::SourceUnreadable { .. })
        ));
        assert!(matches!(
            plan(
                home.path(),
                &Request {
                    name: "../escape".to_owned(),
                    ..request(src.path(), Mode::Copy)
                }
            ),
            Err(Error::BadName)
        ));
    }

    #[test]
    fn a_link_target_outside_the_home_is_refused() {
        let home = scratch("unsafe-home");
        let outside = source("outside-src");
        assert!(matches!(
            plan(home.path(), &request(outside.path(), Mode::Link)),
            Err(Error::UnsafeLinkTarget)
        ));
    }

    /// The listing's other half: `GET /skills` had no `source` to show until an
    /// install wrote one, because nothing recorded.
    #[test]
    fn an_installed_skill_gives_the_listing_a_source_it_could_not_show_before() {
        let home = scratch("listing-home");
        let src = source("listing-src");
        let installed = home.path().join("skills");
        put(
            &installed,
            "handwritten/SKILL.md",
            "---
description: d
---
v1
",
        );
        let before = discover(&installed, "handwritten");
        assert!(
            SkillSources::load(home.path()).of(&before).is_none(),
            "a folder nobody installed has nothing to compare against"
        );
        install(home.path(), &request(src.path(), Mode::Copy)).expect("install");
        let rec = discover(&installed, "mine");
        let shown = SkillSources::load(home.path())
            .of(&rec)
            .expect("an installed skill shows its source");
        assert_eq!(shown.mode, "copy");
        assert_eq!(shown.state, "synced");
        assert_eq!(shown.path, src.path().display().to_string());

        // A source folder that vanishes answers `source_missing`, not an error
        // and not `synced`.
        std::fs::remove_dir_all(src.path()).expect("remove the source");
        let gone = SkillSources::load(home.path())
            .of(&rec)
            .expect("still recorded");
        assert_eq!(gone.state, "source_missing");
    }

    fn discover(dir: &Path, name: &str) -> SkillRecord {
        let store = SkillStore::new(SkillStoreOptions {
            roots: vec![SkillRoot {
                dir: dir.to_path_buf(),
                scope: SkillScope::Global,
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
        store
            .list()
            .into_iter()
            .find(|r| r.name == name)
            .expect("discovered")
            .clone()
    }
}
