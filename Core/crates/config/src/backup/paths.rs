//! Where an item lands on disk, and the checks that keep it inside that place:
//! Go's `internal/ext/configbackup/paths.go`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::backup::snapshot::BackupError;
use crate::roots::{RootEnv, RootId};
use crate::workspace_roots::USER_SKILLS_DIR_NAME;

/// The named roots a memory file item is relative to (`memoryRootDocs`,
/// `memoryRootFacts`, paths.go:20-21). The snapshot never carries this machine's
/// absolute location for them.
pub const MEMORY_ROOT_DOCS: &str = "docs";
/// Go `memoryRootFacts` (paths.go:21).
pub const MEMORY_ROOT_FACTS: &str = "facts";

/// The roots a restore writes under, resolved once from one root binding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Roots {
    skills: PathBuf,
    docs: PathBuf,
    facts: PathBuf,
}

impl Roots {
    /// The roots this process resolves, as Go's package-level accessors do.
    pub fn process() -> Self {
        Self::from_env(&RootEnv::process())
    }

    /// Go `skillsRoot`/`memoryDocsRoot`/`memoryFactsRoot` (paths.go:27-36). The
    /// skills dirname is `reasonix-ext`'s constant; this crate's own copy of the
    /// name is the same string, and the ext-owned root is what the mount pins.
    pub fn from_env(env: &RootEnv) -> Self {
        let home = env.dir(RootId::Home);
        let docs = env.dir(RootId::State);
        let facts = if docs.as_os_str().is_empty() {
            PathBuf::new()
        } else {
            docs.join("memory").join("global")
        };
        Self {
            skills: home.join(USER_SKILLS_DIR_NAME),
            docs,
            facts,
        }
    }

    /// The root a skill's files are written under.
    pub fn skills(&self) -> &Path {
        &self.skills
    }

    /// Go `memoryRoot` (paths.go:38-46): an unnamed root is the empty path, which
    /// [`safe_join`] refuses like Go's empty string.
    pub fn memory(&self, name: &str) -> &Path {
        match name {
            MEMORY_ROOT_DOCS => &self.docs,
            MEMORY_ROOT_FACTS => &self.facts,
            _ => Path::new(""),
        }
    }
}

/// Go `validSegment` (paths.go:51): one path segment a restore may create. Colons
/// and backslashes are refused on every platform because on Windows they name a
/// drive, a stream or a separator, and a backup written on Linux may be restored
/// there.
pub fn valid_segment(segment: &str) -> bool {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.contains(['/', '\\', ':', '\0'])
    {
        return false;
    }
    segment.trim_end_matches(['.', ' ']) == segment
}

/// Go `safeJoin` (paths.go:60): resolve a slash-separated relative path under
/// `root` and refuse anything that would leave it, including through a link
/// already on disk. A Windows junction is not reported as a link by
/// [`std::fs::symlink_metadata`], which is narrower than Go's `Lstat` mode; the
/// restore that writes through these roots is where that gap has to close.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, BackupError> {
    let unsafe_path = |detail: String| BackupError::UnsafePath(detail);
    if root.as_os_str().is_empty() || rel.is_empty() || rel.starts_with('/') {
        return Err(unsafe_path(format!("{rel:?}")));
    }
    let segments: Vec<&str> = rel.split('/').collect();
    if segments.iter().any(|segment| !valid_segment(segment)) {
        return Err(unsafe_path(format!("{rel:?}")));
    }
    let mut resolved = root.to_path_buf();
    for (index, segment) in segments.iter().enumerate() {
        resolved.push(segment);
        let meta = match std::fs::symlink_metadata(&resolved) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => return Err(BackupError::Io(err.to_string())),
        };
        let last = index + 1 == segments.len();
        if meta.file_type().is_symlink() || (!last && !meta.is_dir()) {
            return Err(unsafe_path(format!("{rel:?} crosses a link or a file")));
        }
    }
    Ok(segments
        .iter()
        .fold(root.to_path_buf(), |acc, segment| acc.join(segment)))
}

/// Go `PathRef` (paths.go:86): an absolute path an item names, and whether it
/// exists here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PathRef {
    pub path: String,
    pub exists: bool,
}

/// Go `commandPaths` (paths.go:94): the absolute paths among a shell command's
/// static words. A command the parser cannot read statically reports nothing:
/// this is a hint shown next to the command, never the gate, and the command
/// itself is shown.
pub fn command_paths(command: &str) -> Vec<PathRef> {
    let leaves = reasonix_core::shellparse_analysis::compound_leaves(command)
        .unwrap_or_default()
        .unwrap_or_default();
    let mut words: Vec<&str> = Vec::new();
    for argv in &leaves {
        words.extend(argv.iter().map(String::as_str));
    }
    abs_paths(&words)
}

/// Go `absPaths` (paths.go:108): the words that are absolute paths on either
/// family of platform, since a backup made on one may be restored on the other.
pub fn abs_paths(words: &[&str]) -> Vec<PathRef> {
    let mut out: Vec<PathRef> = Vec::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for &word in words {
        if !is_abs_anywhere(word) || !seen.insert(word) {
            continue;
        }
        out.push(PathRef {
            path: word.to_owned(),
            exists: statable(word) && exists_here(word),
        });
    }
    out
}

/// Go `statable` (paths.go:124): whether a word out of a backup is worth asking
/// the disk about. The answer is only a hint shown beside the command, so a word
/// that climbs out of where it starts or is not plain text is reported missing
/// without a look.
pub fn statable(path: &str) -> bool {
    path.len() <= 1024 && !path.contains("..") && !path.contains(['\0', '\r', '\n'])
}

/// Go `existsHere` (paths.go:128).
pub fn exists_here(path: &str) -> bool {
    std::fs::metadata(path).is_ok()
}

/// Go `isAbsAnywhere` (paths.go:133): absolute on unix, or drive-rooted on
/// Windows, judged on bytes so either spelling is recognized on either platform.
pub fn is_abs_anywhere(path: &str) -> bool {
    let raw = path.as_bytes();
    if raw.first() == Some(&b'/') && raw.len() > 1 && raw.get(1) != Some(&b'/') {
        return true;
    }
    if raw.len() < 3 || raw[1] != b':' || !matches!(raw[2], b'\\' | b'/') {
        return false;
    }
    raw[0].is_ascii_alphabetic()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_segment_must_be_a_plain_name() {
        for bad in [
            "", ".", "..", "a/b", "a\\b", "C:", "x\0", "readme.", "notes ", "./", "a:b",
        ] {
            assert!(!valid_segment(bad), "{bad:?} was accepted");
        }
        for good in [
            "notes.md", ".hidden", "a b", "SKILL.md", "..config", "v1.2.3",
        ] {
            assert!(valid_segment(good), "{good:?} was refused");
        }
    }

    #[test]
    fn a_relative_path_may_not_leave_its_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        for rel in [
            "",
            "/abs/notes.md",
            "../out.md",
            "a/../../b",
            "C:/x.md",
            "readme.",
            "a/../b.md",
            "sub\\file.md",
            ":x",
        ] {
            assert!(
                matches!(safe_join(root, rel), Err(BackupError::UnsafePath(_))),
                "{rel:?} resolved under the root"
            );
        }
        assert!(matches!(
            safe_join(Path::new(""), "notes.md"),
            Err(BackupError::UnsafePath(_))
        ));
        assert_eq!(
            safe_join(root, "notes.md").expect("join"),
            root.join("notes.md")
        );
        assert_eq!(
            safe_join(root, "sub/deep/file.md").expect("deep"),
            root.join("sub").join("deep").join("file.md"),
            "a missing directory is created, not refused"
        );
    }

    #[test]
    fn a_path_through_an_existing_file_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join("blocked"), b"not a directory").expect("write");
        let detail = match safe_join(root, "blocked/notes.md") {
            Err(BackupError::UnsafePath(detail)) => detail,
            other => panic!("a file was crossed without a refusal: {other:?}"),
        };
        assert!(detail.contains("crosses a link or a file"), "{detail}");
        // Unprivileged Windows cannot create a link, so this is the executed arm;
        // the `is_symlink` half of the same test is reasoned-only.
        fs::create_dir(root.join("folder")).expect("mkdir");
        assert!(safe_join(root, "folder/notes.md").is_ok());
    }

    #[test]
    fn an_unnamed_memory_root_writes_nothing() {
        let roots = Roots::default();
        assert_eq!(roots.memory(MEMORY_ROOT_DOCS), roots.docs);
        assert_eq!(roots.memory("nope"), Path::new(""));
        assert!(matches!(
            safe_join(roots.memory("nope"), "notes.md"),
            Err(BackupError::UnsafePath(_))
        ));
    }

    #[test]
    fn absolute_words_are_the_ones_worth_showing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let here = dir.path().join("status.sh");
        fs::write(&here, b"#!/bin/sh").expect("write");
        let here_text = here.to_string_lossy().into_owned();
        let gone_text = dir.path().join("gone.sh").to_string_lossy().into_owned();
        let rows = abs_paths(&[
            "ls",
            &here_text,
            &here_text,
            &gone_text,
            "..",
            "C:\\..\\x",
            "\0x",
            "./relative",
        ]);
        let shown: Vec<&str> = rows.iter().map(|row| row.path.as_str()).collect();
        assert_eq!(
            shown,
            vec![here_text.as_str(), gone_text.as_str(), "C:\\..\\x"],
            "a word that is absolute on the other family of platform is still shown"
        );
        assert!(rows[0].exists, "{here_text} is on disk");
        assert!(!rows[1].exists, "{gone_text} is not");
        assert!(!rows[2].exists, "a climbing path is not asked about at all");
        assert_eq!(
            serde_json::to_string(&rows[0]).expect("marshal"),
            format!(
                r#"{{"path":"{}","exists":true}}"#,
                here_text.replace('\\', "\\\\")
            )
        );
    }

    #[test]
    fn a_command_reports_only_the_paths_it_names() {
        // Recognition of the other family's spelling is the claim here; its
        // existence is not, because only one family has that file.
        let rows = command_paths("cat C:/Windows/System32/drivers/etc/hosts | wc -l");
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].path, "C:/Windows/System32/drivers/etc/hosts");
        assert!(
            statable(&rows[0].path),
            "a drive-rooted word is asked about"
        );
        assert!(command_paths("echo hi there").is_empty());
        assert!(command_paths("cargo fmt --all").is_empty());
        assert!(!statable("C:/a/../b"));
        assert!(!statable(&"x".repeat(1025)));

        let dir = tempfile::tempdir().expect("tempdir");
        let here = dir.path().join("hosts");
        fs::write(&here, b"127.0.0.1 localhost").expect("write");
        let here_text = here.to_string_lossy().into_owned();
        let gone_text = dir.path().join("gone").to_string_lossy().into_owned();
        let rows = command_paths(&format!("cat '{here_text}' '{gone_text}' | wc -l"));
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].path, here_text, "quotes are not part of the word");
        assert_eq!(rows[1].path, gone_text);
        assert!(rows[0].exists, "{here_text} is on disk");
        assert!(!rows[1].exists, "{gone_text} is not");
    }
}
