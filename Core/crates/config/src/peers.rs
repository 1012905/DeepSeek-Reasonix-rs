//! The `[peers]` section: messages between sessions of one user on one machine
//! (peers_config.go:11-34).
//!
//! Every switch here is the user file alone: a repository cannot publish this
//! session, hand a task to another project, or widen the approval bypass.

use serde::Deserialize;

/// Built-in depth ceiling for chained dispatches (default 1: a dispatched
/// session cannot dispatch further).
pub const DEFAULT_MAX_DISPATCH_DEPTH: i64 = 1;
/// Built-in open dispatched-session ceiling.
pub const DEFAULT_MAX_DISPATCHED_SESSIONS: i64 = 8;

/// `[peers]`: the inter-session messaging switches.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PeersSection {
    /// Publish this session to its peers and read its own spool.
    pub enabled: bool,
    /// Give the model a tool that hands a task to a session in another project.
    pub dispatch: bool,
    /// Projects whose sessions take a message without the approval card.
    pub release_projects: Vec<String>,
    /// How many sessions deep a dispatch may chain; 0 removes the ceiling.
    pub max_dispatch_depth: i64,
    /// How many open dispatched sessions one session may have at once; 0 for no
    /// ceiling.
    pub max_dispatched_sessions: i64,
    /// Let open_projects add folders inside the asking session's own workspace
    /// without the card.
    pub open_nested: bool,
}

impl Default for PeersSection {
    fn default() -> Self {
        // defaultPeers() (peers_config.go:36-38): enabled and dispatch on, the
        // two ceilings at their built-in values.
        Self {
            enabled: true,
            dispatch: true,
            release_projects: Vec::new(),
            max_dispatch_depth: DEFAULT_MAX_DISPATCH_DEPTH,
            max_dispatched_sessions: DEFAULT_MAX_DISPATCHED_SESSIONS,
            open_nested: false,
        }
    }
}

/// A partial update to `[peers]` (Go `control.PeersPatch`): a field the patch does
/// not name stays as the file has it, and a given `release_projects` replaces the
/// whole list rather than adding to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeersPatch {
    pub enabled: Option<bool>,
    pub dispatch: Option<bool>,
    pub release_projects: Option<Vec<String>>,
    /// Negative is refused; 0 is how the user removes a ceiling.
    pub max_dispatch_depth: Option<i64>,
    pub max_dispatched_sessions: Option<i64>,
    pub open_nested: Option<bool>,
}

/// Why a `[peers]` save refused. Which class it is decides what the user is told
/// next, so each carries its own arm rather than one sentence.
#[derive(Debug, thiserror::Error)]
pub enum PeersEditError {
    /// Go `ErrPeerProjectInvalid`: a released project that is not a folder path.
    #[error("a released project must be an absolute folder path: {0:?}")]
    InvalidProject(String),
    /// Go `ErrPeerCeilingInvalid`: 0 removes a ceiling, nothing below it means.
    #[error("a dispatch ceiling is a count of 0 or more: {0}")]
    InvalidCeiling(i64),
    /// The user file could not be read, beyond it not existing yet.
    #[error("read user config {path:?}: {source}")]
    Read {
        path: std::path::PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// A file the user will have to repair: it is not overwritten.
    #[error("parse user config {path:?}: {source}")]
    Parse {
        path: std::path::PathBuf,
        #[source]
        source: Box<toml::de::Error>,
    },
    /// The write itself, carried with the path and reason `write_config_file` gave.
    #[error(transparent)]
    Write(#[from] crate::write::WriteError),
}

/// Applies `patch` to the `[peers]` table of the user file and saves it (Go
/// `config.UpdateUserPeers` under `control.SavePeersSettings`). Nothing here
/// reaches a project file: the table is user-file only, so a repository cannot
/// publish this session or widen its bypass.
pub fn update_user_peers(
    path: &std::path::Path,
    patch: &PeersPatch,
) -> Result<PeersSection, PeersEditError> {
    let resolved = crate::write::resolve_config_write_path(path, true)?;
    let text = read_user_text(&resolved)?;
    let file: crate::model::Config =
        toml::from_str(&text).map_err(|source| PeersEditError::Parse {
            path: resolved.clone(),
            source: Box::new(source),
        })?;
    // The whole patch is refused before one byte moves: a save that half-applied
    // a rejected list would leave the user's file stating a permission it has.
    validate(patch)?;
    let section = apply(patch, &file.peers);
    let mut body = text;
    for (key, line) in written_keys(patch) {
        body = crate::surgery::upsert_toml_section_key(&body, "peers", key, &line);
    }
    crate::write::write_config_file_resolved(&resolved, body.as_bytes(), true)?;
    Ok(section)
}

fn read_user_text(path: &std::path::Path) -> Result<String, PeersEditError> {
    let unread = |source: std::io::Error| PeersEditError::Read {
        path: path.to_path_buf(),
        source,
    };
    match reasonix_core::fileencoding::read_file_utf8(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map_err(|source| unread(std::io::Error::new(std::io::ErrorKind::InvalidData, source))),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(source) => Err(unread(source)),
    }
}

fn validate(patch: &PeersPatch) -> Result<(), PeersEditError> {
    // Go's order: the released list is checked first, so a patch that names both a
    // bad path and a bad ceiling reports the path.
    if let Some(projects) = &patch.release_projects {
        for project in projects {
            if !std::path::Path::new(project).is_absolute() {
                return Err(PeersEditError::InvalidProject(project.clone()));
            }
        }
    }
    for ceiling in [patch.max_dispatch_depth, patch.max_dispatched_sessions]
        .into_iter()
        .flatten()
    {
        if ceiling < 0 {
            return Err(PeersEditError::InvalidCeiling(ceiling));
        }
    }
    Ok(())
}

fn apply(patch: &PeersPatch, current: &PeersSection) -> PeersSection {
    let mut next = current.clone();
    if let Some(enabled) = patch.enabled {
        next.enabled = enabled;
    }
    if let Some(dispatch) = patch.dispatch {
        next.dispatch = dispatch;
    }
    if let Some(projects) = &patch.release_projects {
        next.release_projects = projects.clone();
    }
    if let Some(depth) = patch.max_dispatch_depth {
        next.max_dispatch_depth = depth;
    }
    if let Some(sessions) = patch.max_dispatched_sessions {
        next.max_dispatched_sessions = sessions;
    }
    if let Some(open_nested) = patch.open_nested {
        next.open_nested = open_nested;
    }
    next
}

/// The table lines the patch owes, in the order the section declares them. A key
/// the patch does not name is left exactly where the user's file has it.
fn written_keys(patch: &PeersPatch) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    if let Some(enabled) = patch.enabled {
        out.push(("enabled", format!("enabled = {enabled}")));
    }
    if let Some(dispatch) = patch.dispatch {
        out.push(("dispatch", format!("dispatch = {dispatch}")));
    }
    if let Some(projects) = &patch.release_projects {
        let items: Vec<String> = projects
            .iter()
            .map(|project| format!("{project:?}"))
            .collect();
        out.push((
            "release_projects",
            format!("release_projects = [{}]", items.join(", ")),
        ));
    }
    if let Some(depth) = patch.max_dispatch_depth {
        out.push((
            "max_dispatch_depth",
            format!("max_dispatch_depth = {depth}"),
        ));
    }
    if let Some(sessions) = patch.max_dispatched_sessions {
        out.push((
            "max_dispatched_sessions",
            format!("max_dispatched_sessions = {sessions}"),
        ));
    }
    if let Some(open_nested) = patch.open_nested {
        out.push(("open_nested", format!("open_nested = {open_nested}")));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{
        DEFAULT_MAX_DISPATCH_DEPTH, DEFAULT_MAX_DISPATCHED_SESSIONS, PeersEditError, PeersPatch,
        PeersSection, update_user_peers,
    };

    #[test]
    fn built_in_defaults_match_default_peers() {
        let peers = PeersSection::default();
        assert!(peers.enabled);
        assert!(peers.dispatch);
        assert!(peers.release_projects.is_empty());
        assert_eq!(peers.max_dispatch_depth, DEFAULT_MAX_DISPATCH_DEPTH);
        assert_eq!(
            peers.max_dispatched_sessions,
            DEFAULT_MAX_DISPATCHED_SESSIONS
        );
        assert!(!peers.open_nested);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let peers: PeersSection = toml::from_str(
            r#"
enabled = false
dispatch = false
release_projects = ["svc-a"]
max_dispatch_depth = 0
max_dispatched_sessions = 4
open_nested = true
"#,
        )
        .expect("peers document decodes");
        assert!(!peers.enabled);
        assert!(!peers.dispatch);
        assert_eq!(peers.release_projects, vec!["svc-a".to_owned()]);
        assert_eq!(peers.max_dispatch_depth, 0);
        assert_eq!(peers.max_dispatched_sessions, 4);
        assert!(peers.open_nested);
    }

    fn scratch(name: &str) -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
        std::fs::create_dir_all(&base).unwrap();
        tempfile::Builder::new()
            .prefix(name)
            .tempdir_in(base)
            .unwrap()
    }

    fn patch() -> PeersPatch {
        PeersPatch::default()
    }

    /// Go `UpdateUserPeers`: the closure's change is all that moves, so an
    /// unmentioned key keeps whatever the file said.
    #[test]
    fn the_save_moves_only_the_fields_the_patch_names() {
        let tmp = scratch(".tmppairstoml");
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            "# keep\nlanguage = \"en\"\n\n[peers]\ndispatch = false\n",
        )
        .unwrap();
        let saved = update_user_peers(
            &path,
            &PeersPatch {
                open_nested: Some(true),
                ..patch()
            },
        )
        .expect("the save lands");
        assert!(!saved.dispatch, "the untouched key stays off");
        assert!(saved.enabled, "an absent switch keeps its built-in");
        assert!(saved.open_nested);
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.starts_with("# keep\nlanguage = \"en\"\n"), "{body:?}");
        assert!(body.contains("dispatch = false"), "{body:?}");
        assert!(body.contains("open_nested = true"), "{body:?}");
    }

    #[test]
    fn a_released_project_must_be_an_absolute_folder() {
        let tmp = scratch(".tmppeerproj");
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[peers]\nenabled = true\n").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        for relative in ["svc-a", "", "./secrets"] {
            let err = update_user_peers(
                &path,
                &PeersPatch {
                    release_projects: Some(vec![relative.to_owned()]),
                    ..patch()
                },
            )
            .expect_err("a relative release is refused");
            assert!(
                matches!(err, PeersEditError::InvalidProject(ref project) if project == relative),
                "the refusal carries the path: {err:?}"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                before,
                "nothing was written"
            );
        }
    }

    #[test]
    fn a_ceiling_is_a_count_and_zero_removes_it() {
        let tmp = scratch(".tmppeerceil");
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[peers]\nmax_dispatch_depth = 3\n").unwrap();
        let err = update_user_peers(
            &path,
            &PeersPatch {
                max_dispatched_sessions: Some(-1),
                ..patch()
            },
        )
        .expect_err("a negative ceiling is refused");
        assert!(
            matches!(err, PeersEditError::InvalidCeiling(-1)),
            "the refusal carries the value: {err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[peers]\nmax_dispatch_depth = 3\n"
        );
        let saved = update_user_peers(
            &path,
            &PeersPatch {
                max_dispatch_depth: Some(0),
                max_dispatched_sessions: Some(0),
                ..patch()
            },
        )
        .expect("zero removes a ceiling");
        assert_eq!(saved.max_dispatch_depth, 0);
        assert_eq!(saved.max_dispatched_sessions, 0);
    }

    #[test]
    fn a_released_list_replaces_the_whole_table_entry() {
        let tmp = scratch(".tmppeerlist");
        let path = tmp.path().join("config.toml");
        std::fs::write(&path, "[peers]\nrelease_projects = [\"/old\"]\n").unwrap();
        // Absolute is what the platform calls absolute: a leading separator names a
        // drive-relative path on Windows, and the refusal is the file's promise.
        let first = tmp.path().join("srv-a").to_string_lossy().into_owned();
        let second = tmp.path().join("srv b").to_string_lossy().into_owned();
        let saved = update_user_peers(
            &path,
            &PeersPatch {
                release_projects: Some(vec![first.clone(), second.clone()]),
                ..patch()
            },
        )
        .expect("both are absolute");
        assert_eq!(saved.release_projects, vec![first.clone(), second.clone()]);
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(!body.contains("/old"), "the old entry is gone: {body:?}");
        let reread: crate::model::Config = toml::from_str(&body).expect("the file parses");
        assert_eq!(reread.peers.release_projects, vec![first, second]);

        let saved = update_user_peers(
            &path,
            &PeersPatch {
                release_projects: Some(Vec::new()),
                ..patch()
            },
        )
        .expect("an empty list is a choice, not the absence of one");
        assert!(saved.release_projects.is_empty());
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("release_projects = []")
        );
    }

    /// Go `SavePeersSettings` answers with the settings it wrote, so the view the
    /// window reads is the file's state and not the request's.
    #[test]
    fn the_save_creates_the_table_and_survives_a_user_file_that_will_not_parse() {
        let tmp = scratch(".tmppeernew");
        let path = tmp.path().join("config.toml");
        let saved = update_user_peers(
            &path,
            &PeersPatch {
                enabled: Some(false),
                ..patch()
            },
        )
        .expect("a missing file gains the table");
        assert!(!saved.enabled);
        assert!(saved.dispatch, "the patch named only the master switch");
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("[peers]\nenabled = false"), "{body:?}");

        let broken = tmp.path().join("broken.toml");
        std::fs::write(&broken, "[peers\nenabled = ").unwrap();
        let err = update_user_peers(
            &broken,
            &PeersPatch {
                enabled: Some(true),
                ..patch()
            },
        )
        .expect_err("a file that will not parse is not overwritten");
        assert!(
            matches!(err, PeersEditError::Parse { .. }),
            "the parse keeps its own identity: {err:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&broken).unwrap(),
            "[peers\nenabled = "
        );
    }
}
