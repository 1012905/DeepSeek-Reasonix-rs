//! The preset declaration store: one scope's directory per root, one JSON
//! file per identity (Go `internal/state/agentpreset/store.go`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use reasonix_contract::agentcomposition::{
    self as composition, CompositionError, Definition, Version,
};
use reasonix_contract::gojson::escape_html;
use reasonix_core::filelock::{self, FileLockGuard};
use reasonix_core::fileutil::{atomic_write_file_strict, mkdir_all_mode};
use serde::Serialize;

use super::catalog::Catalog;
use super::jail::{Jail, is_local};

/// Go `lock`'s context deadline.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
/// Go `directory("user")`'s layout under the state root.
const USER_DIRECTORY: &str = "agent-presets";
/// Go `declarationPath`'s subdirectory, the same in both scopes.
const DEFINITION_DIR: &[&str] = &["definitions"];

/// A store failure the caller must classify. Go's sentinels are
/// [`PresetError::NotFound`] and [`PresetError::ReadOnly`]; the composition
/// arm carries `agentcomposition.ErrInvalid` and its wrapped causes.
#[derive(Debug, thiserror::Error)]
pub enum PresetError {
    /// Go `ErrNotFound`: nothing answers this identity.
    #[error("agent preset not found")]
    NotFound,
    /// Go `ErrReadOnly`: the `builtin:` scope has no declaration on disk.
    #[error("built-in agent preset is read-only")]
    ReadOnly,
    /// Go `agentcomposition` sentinels, including the jail's link refusal.
    #[error(transparent)]
    Composition(#[from] CompositionError),
    /// A store file could not be read (Go's unwrapped `*fs.PathError`).
    #[error("{op} {}: {source}", path.display())]
    Io {
        op: &'static str,
        path: PathBuf,
        source: io::Error,
    },
    /// A file the store owns changed identity between the check and the read.
    #[error("read {}: entry changed while opening", path.display())]
    FileChanged { path: PathBuf },
    /// A JSON document the store owns did not parse.
    #[error("read {}: {source}", path.display())]
    Malformed {
        path: PathBuf,
        source: serde_json::Error,
    },
    /// A declaration lock another writer held past [`LOCK_TIMEOUT`].
    #[error(transparent)]
    Lock(#[from] filelock::FileLockError),
}

impl PresetError {
    /// Go `agentcomposition.ErrInvalid` with no cause.
    pub(super) fn declaration_invalid() -> Self {
        PresetError::Composition(CompositionError::invalid())
    }

    /// Go `checkProjectDeclaration`'s refusal, generalized to both scopes.
    pub(super) fn crosses_link() -> Self {
        PresetError::Composition(CompositionError::invalid_detail(
            "preset path crosses a symbolic link",
        ))
    }

    /// True for Go's `errors.Is(err, ErrNotFound)` arm.
    pub fn is_not_found(&self) -> bool {
        match self {
            PresetError::NotFound => true,
            PresetError::Io { source, .. } => source.kind() == io::ErrorKind::NotFound,
            _ => false,
        }
    }
}

/// One identity's resolved home: the jail base, the components below it, and
/// the ambient path the lock and the messages are keyed on.
struct Target {
    project: bool,
    base: PathBuf,
    name: String,
    path: PathBuf,
}

/// Reads the declarations two roots hold. Go's `New(home, workspace)` resolves
/// the state root through `config.RootsForHome`; the caller hands the resolved
/// root in, because this crate may not reach the config crate.
#[derive(Debug, Clone)]
pub struct Store {
    state_root: PathBuf,
    workspace: Option<PathBuf>,
}

impl Store {
    /// A store over the state root and, when one is bound, the workspace.
    pub fn new(state_root: impl Into<PathBuf>, workspace: Option<PathBuf>) -> Self {
        Self {
            state_root: state_root.into(),
            workspace,
        }
    }

    /// Go `UserDirectory`: the user scope's directory, which also holds
    /// `settings.json`, `revisions`, and the project locks.
    pub fn user_directory(&self) -> PathBuf {
        self.state_root.join(USER_DIRECTORY)
    }

    /// Go `hasWorkspace`: the project scope has nothing to read without one.
    pub(super) fn has_workspace(&self) -> bool {
        self.workspace.is_some()
    }

    /// Go's `<directory(scope)>/definitions`, the listing the catalog walks.
    pub(super) fn definitions_dir(&self, project: bool) -> PathBuf {
        let mut dir = self.directory(project);
        for part in DEFINITION_DIR {
            dir.push(part);
        }
        dir
    }

    /// Go `directory(scope)`.
    fn directory(&self, project: bool) -> PathBuf {
        match (project, self.workspace.as_deref()) {
            (true, Some(workspace)) => workspace.join(".reasonix").join(USER_DIRECTORY),
            (true, None) => PathBuf::new(),
            (false, _) => self.user_directory(),
        }
    }

    /// Go `Get`: the built-in catalog answers first, then one confined
    /// declaration file, keyed by the identity it must carry.
    pub fn get(&self, id: &str) -> Result<Version, PresetError> {
        for definition in builtins() {
            if definition.id == id {
                return Ok(sealed(definition.clone()));
            }
        }
        if id.starts_with("builtin:") {
            return Err(PresetError::NotFound);
        }
        let target = self.declaration_target(id)?;
        let bytes = self.read_declaration(&target)?;
        let definition = composition::decode(&bytes)?;
        if definition.id != id {
            return Err(PresetError::Composition(CompositionError::invalid_detail(
                "identity mismatch",
            )));
        }
        Ok(sealed(definition))
    }

    /// Go `Default`: the workspace's chosen preset, else the global one.
    pub fn default_id(&self) -> Result<String, PresetError> {
        let preferences = self.preferences()?;
        match preferences.workspaces.get(&self.workspace_key()) {
            Some(id) if !id.is_empty() => Ok(id.clone()),
            _ => Ok(preferences.default),
        }
    }

    /// Go `SetDefault` (catalog.go:104): the identity has to answer before the
    /// choice is recorded, and a project preset is only ever one workspace's
    /// default — never the global one, and never without a workspace bound.
    pub fn set_default(&self, id: &str, workspace: bool) -> Result<(), PresetError> {
        self.get(id)?;
        if (!workspace && id.starts_with("project:")) || (workspace && !self.has_workspace()) {
            return Err(PresetError::declaration_invalid());
        }
        let path = self.user_directory().join("settings.json");
        let _guard = lock_at(&lock_sibling(&path))?;
        let mut preferences = self.preferences()?;
        if workspace {
            preferences
                .workspaces
                .insert(self.workspace_key(), id.to_owned());
        } else {
            preferences.default = id.to_owned();
            preferences.default_chosen = true;
        }
        write_json_file(&path, &preferences.wire())
    }

    /// Go `List` (see [`super::catalog`]).
    pub fn list(&self) -> Result<Catalog, PresetError> {
        super::catalog::list(self)
    }

    /// Go `preferences`: the settings file, or the shipped default when none
    /// was ever written. Absent keys keep the shipped value, as Go's unmarshal
    /// into a seeded struct does.
    fn preferences(&self) -> Result<Preferences, PresetError> {
        let path = self.user_directory().join("settings.json");
        let body = match std::fs::read(&path) {
            Ok(body) => Ok(Some(body)),
            Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(PresetError::Io {
                op: "read preset settings",
                path: path.clone(),
                source,
            }),
        }?;
        let mut out = Preferences {
            default: FALLBACK_DEFAULT.to_owned(),
            workspaces: BTreeMap::new(),
            default_chosen: false,
        };
        let Some(body) = body else {
            return Ok(out);
        };
        let file = serde_json::from_slice::<PreferencesFile>(&body)
            .map_err(|source| PresetError::Malformed { path, source })?;
        if let Some(default) = file.default {
            out.default = default;
        }
        if let Some(workspaces) = file.workspaces {
            out.workspaces = workspaces;
        }
        if let Some(chosen) = file.default_chosen {
            out.default_chosen = chosen;
        }
        Ok(out)
    }

    /// Go's `s.Workspace` as the preferences key: empty when none is bound, so
    /// an unbound store finds no workspace entry and answers the global one.
    fn workspace_key(&self) -> String {
        self.workspace
            .as_deref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Go `declarationPath`: the identity decides the scope, and a name that is
    /// not one local file segment answers before anything is read.
    fn declaration_target(&self, id: &str) -> Result<Target, PresetError> {
        let mut template = builtins()
            .first()
            .cloned()
            .ok_or_else(PresetError::declaration_invalid)?;
        template.id = id.to_owned();
        template.validate()?;
        let (scope, name) = id.split_once(':').unwrap_or((id, ""));
        if !is_local(name) {
            return Err(PresetError::declaration_invalid());
        }
        if scope == "builtin" {
            return Err(PresetError::ReadOnly);
        }
        let project = scope == "project";
        if project && self.workspace.is_none() {
            return Err(PresetError::declaration_invalid());
        }
        let base = self.directory(project);
        if base.as_os_str().is_empty() {
            return Err(PresetError::declaration_invalid());
        }
        let mut relative = PathBuf::new();
        for part in DEFINITION_DIR {
            relative.push(part);
        }
        relative.push(declaration_file(name));
        Ok(Target {
            project,
            path: base.join(relative),
            base,
            name: name.to_owned(),
        })
    }

    /// Go `readDeclaration`: the file is reached through the base's handle, so
    /// no spelling of the identity names a path outside it.
    fn read_declaration(&self, target: &Target) -> Result<Vec<u8>, PresetError> {
        Jail::open(target.base.clone())
            .and_then(|jail| jail.read(DEFINITION_DIR, &target.name))
            .map_err(|error| {
                if error.is_not_found() {
                    return PresetError::NotFound;
                }
                error
            })
    }

    /// Go `lockDeclaration` and `lock`: a user declaration takes a sibling
    /// `.lock`, and a project declaration takes a digest-keyed lock inside the
    /// user directory so a workspace cannot plant one of its own.
    pub fn lock_declaration(&self, id: &str) -> Result<FileLockGuard, PresetError> {
        let target = self.declaration_target(id)?;
        let lock = if target.project {
            let digest = composition::digest(&target.path.to_string_lossy().into_owned());
            self.user_directory()
                .join("project-locks")
                .join(format!("{digest}.lock"))
        } else {
            lock_sibling(&target.path)
        };
        lock_at(&lock)
    }
}

/// Go `lock`'s file for one path: the sibling `<name>.lock`, so a reader of the
/// directory sees which file each lock guards.
fn lock_sibling(target: &Path) -> PathBuf {
    PathBuf::from(format!("{}.lock", target.display()))
}

/// Go `lock`: the directory is made owner-only before the acquire, so a scope
/// that was never written can still be written under a lock.
fn lock_at(lock: &Path) -> Result<FileLockGuard, PresetError> {
    let parent = lock
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    mkdir_all_mode(parent, 0o700).map_err(|source| PresetError::Io {
        op: "create preset lock directory",
        path: parent.to_path_buf(),
        source,
    })?;
    Ok(filelock::acquire(lock, LOCK_TIMEOUT)?)
}

/// Go `writeJSON`: the two-space, newline-terminated, owner-only layout every
/// file in this store carries, published by atomic rename.
pub fn write_json_file(path: &Path, value: &impl Serialize) -> Result<(), PresetError> {
    let body = serde_json::to_string_pretty(value).map_err(|source| PresetError::Malformed {
        path: path.to_path_buf(),
        source,
    })?;
    let body = escape_html(&body);
    atomic_write_file_strict(path, format!("{body}\n").as_bytes(), 0o600).map_err(|source| {
        PresetError::Io {
            op: "write preset declaration",
            path: path.to_path_buf(),
            source,
        }
    })
}

/// Go `declarationPath`'s file name for one local identity segment.
pub(super) fn declaration_file(name: &str) -> String {
    format!("{name}.json")
}

/// Go `Version{Definition, Revision(Definition)}`: the revision is the
/// contract's digest of the definition, never a stored copy of it.
pub(super) fn sealed(definition: Definition) -> Version {
    let revision = composition::revision(&definition);
    Version {
        definition,
        revision,
    }
}

/// `builtins()` re-parses the embedded catalog on every call; `get` reads it
/// once per identity.
pub(super) fn builtins() -> &'static [Definition] {
    static CACHE: OnceLock<Vec<Definition>> = OnceLock::new();
    CACHE.get_or_init(composition::builtins)
}

/// Go `preferences()` seeds this identity before the settings file is read.
const FALLBACK_DEFAULT: &str = "builtin:general";

/// The choice the settings file records, with the seed Go starts from.
struct Preferences {
    default: String,
    workspaces: BTreeMap<String, String>,
    default_chosen: bool,
}

impl Preferences {
    /// Go marshals the `preferences` struct itself, and every key is `omitempty`:
    /// an empty value is absent from the file rather than null, so a write
    /// preserves the keys it did not touch.
    fn wire(&self) -> PreferencesFile {
        PreferencesFile {
            default: (!self.default.is_empty()).then(|| self.default.clone()),
            workspaces: (!self.workspaces.is_empty()).then_some(self.workspaces.clone()),
            default_chosen: self.default_chosen.then_some(true),
        }
    }
}

reasonix_contract::go_struct! {
    /// Go `preferences`' JSON shape; a null or absent key leaves the seed
    /// standing.
    pub struct PreferencesFile : PreferencesFileWire {
        #[serde(
            rename = "default",
            default,
            deserialize_with = "reasonix_contract::gojson::null_default",
            skip_serializing_if = "Option::is_none"
        )]
        pub default: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none"
        )]
        pub workspaces: Option<BTreeMap<String, String>>,
        #[serde(
            rename = "defaultChosen",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        pub default_chosen: Option<bool>,
    }
}
