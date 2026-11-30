//! Where a credential came from, and which other sources hold a different
//! value for the same name.
//!
//! Parity target: `internal/contract/config/credentials.go`
//! (docs/contracts/config.md §10.31).

use std::path::{Path, PathBuf};

use crate::dotenv::read_dot_env_file;

/// Which store a credential came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialSourceKind {
    /// The process environment.
    Environment,
    /// The workspace's own `.env`.
    ProjectEnv,
    /// Reasonix's global credential store.
    Credentials,
    /// The user's home `.env`.
    HomeEnv,
    /// A credential file from an earlier layout.
    LegacyCredentials,
}

impl CredentialSourceKind {
    /// The wire spelling of the kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::ProjectEnv => "project_env",
            Self::Credentials => "credentials",
            Self::HomeEnv => "home_env",
            Self::LegacyCredentials => "legacy_credentials",
        }
    }

    /// The label the settings surface shows for the kind.
    pub fn label(self) -> &'static str {
        match self {
            Self::ProjectEnv => "project .env",
            Self::Credentials => "Reasonix credentials",
            Self::HomeEnv => "home .env",
            Self::LegacyCredentials => "legacy Reasonix credentials",
            Self::Environment => "environment variable",
        }
    }
}

/// One place a credential may come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSource {
    /// Which store the source is.
    pub kind: CredentialSourceKind,
    /// The file the source is, when it is a file.
    pub path: Option<PathBuf>,
}

/// The resolved credential and the sources it shadows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialResolution {
    /// The slot name the resolution is about.
    pub name: String,
    /// Whether a value was found.
    pub set: bool,
    /// The value, when one was found.
    pub value: String,
    /// The source the value came from.
    pub source: Option<CredentialSource>,
    /// The sources holding a different value for the same name.
    pub shadowed: Vec<CredentialSource>,
}

impl CredentialResolution {
    /// The resolution of a name no store holds.
    pub fn unset(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            set: false,
            value: String::new(),
            source: None,
            shadowed: Vec::new(),
        }
    }
}

/// The stores a credential may be read from, in the reference's order.
pub fn credential_source_candidates(
    root: &Path,
    user_credentials_path: &Path,
    home_env_path: Option<&Path>,
) -> Vec<CredentialSource> {
    let mut out = vec![CredentialSource {
        kind: CredentialSourceKind::ProjectEnv,
        path: Some(root.join(".env")),
    }];
    if !user_credentials_path.as_os_str().is_empty() {
        out.push(CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: Some(user_credentials_path.to_path_buf()),
        });
    }
    if let Some(home) = home_env_path {
        out.push(CredentialSource {
            kind: CredentialSourceKind::HomeEnv,
            path: Some(home.join(".env")),
        });
    }
    out
}

/// The value a dotenv file holds for a name.
pub fn env_file_value(path: &Path, key: &str) -> Option<String> {
    let file = read_dot_env_file(path)?;
    file.value(key).map(str::to_owned)
}

/// The source that holds the given value, matched by value rather than by
/// precedence (Go: `inferCredentialSource`).
pub fn infer_credential_source(
    candidates: &[CredentialSource],
    key: &str,
    value: &str,
) -> Option<CredentialSource> {
    candidates
        .iter()
        .find(|candidate| {
            candidate
                .path
                .as_deref()
                .and_then(|path| env_file_value(path, key))
                .is_some_and(|found| found == value)
        })
        .cloned()
}

/// The candidates holding a different value for the name.
pub fn shadowed_credential_sources(
    candidates: &[CredentialSource],
    key: &str,
    active_value: &str,
    active: Option<&CredentialSource>,
) -> Vec<CredentialSource> {
    let mut out = Vec::new();
    for candidate in candidates {
        if active.is_some_and(|held| same_credential_source(held, candidate)) {
            continue;
        }
        let Some(path) = candidate.path.as_deref() else {
            continue;
        };
        let Some(found) = env_file_value(path, key) else {
            continue;
        };
        if found != active_value {
            out.push(candidate.clone());
        }
    }
    out
}

/// Whether two sources name the same store.
pub fn same_credential_source(left: &CredentialSource, right: &CredentialSource) -> bool {
    if left.kind != right.kind {
        return false;
    }
    match (left.path.as_deref(), right.path.as_deref()) {
        (None, None) => true,
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CredentialResolution, CredentialSource, CredentialSourceKind, credential_source_candidates,
        env_file_value, infer_credential_source, same_credential_source,
        shadowed_credential_sources,
    };
    use std::path::Path;

    fn write(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn the_kind_spelling_is_the_wire_spelling() {
        assert_eq!(CredentialSourceKind::ProjectEnv.as_str(), "project_env");
        assert_eq!(CredentialSourceKind::Credentials.as_str(), "credentials");
        assert_eq!(
            CredentialSourceKind::Environment.label(),
            "environment variable"
        );
    }

    #[test]
    fn the_candidates_run_project_store_home() {
        let candidates = credential_source_candidates(
            Path::new("/work"),
            Path::new("/home/u/.env"),
            Some(Path::new("/home/u")),
        );
        let kinds: Vec<_> = candidates.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            vec![
                CredentialSourceKind::ProjectEnv,
                CredentialSourceKind::Credentials,
                CredentialSourceKind::HomeEnv,
            ]
        );
    }

    #[test]
    fn the_source_is_inferred_by_value_not_by_precedence() {
        let dir = tempfile::tempdir().unwrap();
        let project = write(dir.path(), "project.env", "KEY=from-project\n");
        let store = write(dir.path(), "store.env", "KEY=from-store\n");
        let candidates = vec![
            CredentialSource {
                kind: CredentialSourceKind::ProjectEnv,
                path: Some(project),
            },
            CredentialSource {
                kind: CredentialSourceKind::Credentials,
                path: Some(store),
            },
        ];
        let source = infer_credential_source(&candidates, "KEY", "from-store").unwrap();
        assert_eq!(source.kind, CredentialSourceKind::Credentials);
        assert!(infer_credential_source(&candidates, "KEY", "absent").is_none());
    }

    #[test]
    fn a_source_holding_another_value_is_shadowed() {
        let dir = tempfile::tempdir().unwrap();
        let project = write(dir.path(), "project.env", "KEY=from-project\n");
        let store = write(dir.path(), "store.env", "KEY=from-store\n");
        let candidates = vec![
            CredentialSource {
                kind: CredentialSourceKind::ProjectEnv,
                path: Some(project),
            },
            CredentialSource {
                kind: CredentialSourceKind::Credentials,
                path: Some(store),
            },
        ];
        let active = CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: candidates[1].path.clone(),
        };
        let shadowed = shadowed_credential_sources(&candidates, "KEY", "from-store", Some(&active));
        assert_eq!(shadowed.len(), 1);
        assert_eq!(shadowed[0].kind, CredentialSourceKind::ProjectEnv);
    }

    #[test]
    fn two_sources_of_one_kind_at_one_path_are_the_same() {
        let left = CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: Some("/a/.env".into()),
        };
        let right = left.clone();
        assert!(same_credential_source(&left, &right));
        let other = CredentialSource {
            kind: CredentialSourceKind::Credentials,
            path: Some("/b/.env".into()),
        };
        assert!(!same_credential_source(&left, &other));
    }

    #[test]
    fn an_unset_resolution_carries_no_value() {
        let resolution = CredentialResolution::unset("KEY");
        assert!(!resolution.set);
        assert!(resolution.value.is_empty());
        assert!(resolution.source.is_none());
    }

    #[test]
    fn a_dotenv_value_is_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), ".env", "KEY=value\n");
        assert_eq!(env_file_value(&path, "KEY").as_deref(), Some("value"));
        assert_eq!(env_file_value(&path, "OTHER"), None);
    }
}
