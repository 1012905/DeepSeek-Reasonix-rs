//! The durable capability activation record (Go `internal/contract/config/
//! capability_activation.go` + `activation_skill.go`).
//!
//! Installation authorizes a capability; this file records only what is
//! switched on and how far that decision reaches. Skill rows carry no
//! source/owner disambiguator: a skill is switched by the name the user
//! invokes, so the decision follows whichever file answers to that name here.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use reasonix_core::{filelock, fileutil};

use reasonix_contract::skill_name::skill_name_key;

use crate::paths::{clean_path, expand_vars_lookup, reasonix_home_dir};
use crate::plugin::{PluginEntry, PluginSource};
use crate::project_grants::path_fingerprint;

/// The record under the Reasonix home.
pub const FILE_NAME: &str = "capability-activation.json";
/// The cross-process lock beside it.
pub const LOCK_FILE: &str = ".capability-activation.lock";
/// The schema this build writes.
pub const VERSION: i64 = 2;
/// How long a writer queues for the lock (Go's 5s update bound).
pub const LOCK_WAIT: Duration = Duration::from_secs(5);
/// Tags a project key carried over from the pre-rename MCP file.
pub const LEGACY_PREFIX: &str = "legacy:";
/// The MCP-only v1 file, read once and never written.
pub const LEGACY_MCP_FILE: &str = "mcp-activation.json";
/// Prefixes a key derived from a repository's shared git directory.
pub const REPO_PREFIX: &str = "repo:";
/// Prefixes a key derived from a folder path outside any repository.
pub const PATH_PREFIX: &str = "path:";

/// What one row switches (Go `config.CapabilityKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityKind {
    #[default]
    Mcp,
    Skill,
}

impl CapabilityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            CapabilityKind::Mcp => "mcp",
            CapabilityKind::Skill => "skill",
        }
    }

    /// Anything unrecognized is an MCP row, as in Go's normalizer.
    pub fn parse(raw: &str) -> Self {
        match raw.trim() {
            "skill" => CapabilityKind::Skill,
            _ => CapabilityKind::Mcp,
        }
    }
}

/// How far one override reaches (Go `config.ActivationScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActivationScope {
    #[default]
    Global,
    Project,
}

impl ActivationScope {
    pub fn as_str(self) -> &'static str {
        match self {
            ActivationScope::Global => "global",
            ActivationScope::Project => "project",
        }
    }

    /// Only an explicit `project` is one; the settings surface defaults there.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "project" => ActivationScope::Project,
            _ => ActivationScope::Global,
        }
    }
}

/// What the store holds about one capability. Absence of a row is not a
/// verdict, so the read side distinguishes it from an explicit `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationDecision {
    Undecided,
    Enabled,
    Disabled,
    /// An enable recorded for a declaration the project no longer holds (Go
    /// `ActivationChanged`): off, waiting like undecided, never started.
    Changed,
}

impl ActivationDecision {
    /// Falls back to what the capability declares when nothing overrides it.
    /// A `Changed` enable reads off: the agreement was for other bytes.
    pub fn decide(self, declared: bool) -> bool {
        match self {
            ActivationDecision::Enabled => true,
            ActivationDecision::Disabled | ActivationDecision::Changed => false,
            ActivationDecision::Undecided => declared,
        }
    }
}

/// One durable enable/disable decision (Go `config.ActivationOverride`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ActivationOverride {
    pub kind: CapabilityKind,
    pub scope: ActivationScope,
    /// The workspace identity for a project row; empty for a global one.
    pub key: String,
    pub source: String,
    pub owner: String,
    pub name: String,
    pub enabled: bool,
    pub identity: String,
    pub identities: Vec<String>,
}

/// The on-disk shape of the activation file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ActivationFile {
    pub version: i64,
    pub overrides: Vec<ActivationOverride>,
}

/// A record that could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ActivationError {
    /// The file could not be reached or written.
    #[error("the activation store could not be reached")]
    Unavailable,
    /// The file could not be reached, for a stated reason.
    #[error("the activation store could not be reached: {reason}")]
    UnavailableBecause { reason: String },
    /// The file opened and parsed as nothing the schema allows; the user can
    /// fix it, which is not the same answer as a disk that would not read it.
    #[error("{path} is not a readable activation file (line {line})")]
    Unparsed { path: String, line: usize },
}

impl ActivationError {
    /// Whether the record is unreachable rather merely broken on disk.
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            ActivationError::Unavailable | ActivationError::UnavailableBecause { .. }
        )
    }

    fn because(reason: impl Into<String>) -> Self {
        ActivationError::UnavailableBecause {
            reason: reason.into(),
        }
    }
}

/// Loads and persists capability switches from
/// `<Reasonix home>/capability-activation.json`. A store built from a blank
/// home holds no path and answers a write as unavailable.
#[derive(Debug, Clone)]
pub struct ActivationStore {
    path: PathBuf,
    legacy_path: PathBuf,
}

impl ActivationStore {
    /// Opens the record under `home`.
    pub fn new(home: &Path) -> Self {
        let home = clean_path(home);
        if home.as_os_str().is_empty() {
            return Self {
                path: PathBuf::new(),
                legacy_path: PathBuf::new(),
            };
        }
        Self {
            path: home.join(FILE_NAME),
            legacy_path: home.join(LEGACY_MCP_FILE),
        }
    }

    /// The store for the process home.
    pub fn process() -> Self {
        Self::new(&reasonix_home_dir())
    }

    /// The file the switches are written to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the file, folding in the legacy MCP record when this home has not
    /// been written since the rename. A missing file yields an empty store; a
    /// broken one fails the read rather than answering from nothing.
    pub fn load(&self) -> Result<ActivationFile, ActivationError> {
        if self.path.as_os_str().is_empty() {
            return Ok(ActivationFile {
                version: VERSION,
                overrides: Vec::new(),
            });
        }
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(self.load_legacy()),
            Err(err) => return Err(ActivationError::because(err.to_string())),
        };
        let file: WireFile =
            serde_json::from_slice(&data).map_err(|err| ActivationError::Unparsed {
                path: self.path.display().to_string(),
                line: json_error_line(&data, &err),
            })?;
        Ok(ActivationFile {
            // An unknown version — higher or lower — is read as this one: the
            // rows survive and the next write restamps the file (Go loadLocked).
            version: VERSION,
            overrides: compact_overrides(file.overrides),
        })
    }

    /// Records one durable decision.
    pub fn set_override(&self, override_: ActivationOverride) -> Result<(), ActivationError> {
        let next = normalize_override(override_);
        if next.name.is_empty() {
            return Ok(());
        }
        self.update(|file| upsert_override(&mut file.overrides, next))
    }

    /// Removes one identity's decision, restoring what it inherits.
    pub fn clear_override(&self, override_: ActivationOverride) -> Result<(), ActivationError> {
        let next = normalize_override(override_);
        if next.name.is_empty() {
            return Ok(());
        }
        let key = override_key(&next);
        self.update(|file| drop_override(&mut file.overrides, &key))
    }

    /// The effective state for one identity in `root`, project layer first,
    /// falling back to what the capability itself declares.
    pub fn resolve(
        &self,
        want: ActivationOverride,
        root: &str,
        declared: bool,
    ) -> Result<bool, ActivationError> {
        let file = self.load()?;
        Ok(resolve_in(&file.overrides, want, root, declared))
    }

    /// The stored row for one identity, project layer first. Absence answers
    /// `Undecided`, which is not `Disabled`: one nobody ruled on still asks.
    pub fn decide(
        &self,
        want: ActivationOverride,
        root: &str,
    ) -> Result<ActivationDecision, ActivationError> {
        let file = self.load()?;
        Ok(match deciding_row(&file.overrides, &want, root, false) {
            Some(row) => {
                if row.enabled {
                    ActivationDecision::Enabled
                } else {
                    ActivationDecision::Disabled
                }
            }
            None => ActivationDecision::Undecided,
        })
    }

    /// The rows that apply to `root` alone — what the settings surface counts
    /// as the exceptions one project holds.
    pub fn project_overrides(
        &self,
        root: &str,
    ) -> Result<Vec<ActivationOverride>, ActivationError> {
        let file = self.load()?;
        let keys = project_keys(root);
        Ok(file
            .overrides
            .into_iter()
            .filter(|row| row.scope == ActivationScope::Project && keys.contains(&row.key))
            .collect())
    }

    /// Snapshots the store for `root`, so listing every skill costs one read
    /// and one path probe rather than one of each per name.
    pub fn skill_resolver_for(&self, root: &str) -> Result<SkillResolver, ActivationError> {
        Ok(SkillResolver {
            overrides: self.load()?.overrides,
            keys: project_keys(root),
        })
    }

    /// Whether `name` is on in `root`; `declared` is what the skill itself
    /// asks for when nothing overrides it.
    pub fn skill_enabled(
        &self,
        name: &str,
        root: &str,
        declared: bool,
    ) -> Result<bool, ActivationError> {
        Ok(self.skill_resolver_for(root)?.enabled(name, declared))
    }

    /// Records a durable decision for `name` at `scope`.
    pub fn set_skill_enabled(
        &self,
        name: &str,
        root: &str,
        scope: ActivationScope,
        enabled: bool,
    ) -> Result<(), ActivationError> {
        let mut override_ = skill_override_for(name, root, scope);
        override_.enabled = enabled;
        self.set_override(override_)
    }

    /// Removes `name`'s decision at `scope`, restoring what it inherits.
    pub fn clear_skill(
        &self,
        name: &str,
        root: &str,
        scope: ActivationScope,
    ) -> Result<(), ActivationError> {
        self.clear_override(skill_override_for(name, root, scope))
    }

    /// Where the decision currently governing `name` in `root` lives, so the
    /// settings surface can say whether it is a local exception.
    pub fn skill_override_scope(
        &self,
        name: &str,
        root: &str,
    ) -> Result<Option<ActivationScope>, ActivationError> {
        Ok(self.skill_resolver_for(root)?.scope(name))
    }

    /// The verdict governing `entry` in `root`, and whether it may start while
    /// undecided (Go `ServerDecision`). A repository-declared server answers
    /// `false` there: a clone chose its command, so nobody has agreed to it yet.
    /// An enable recorded for other bytes of that declaration reads `Changed`.
    pub fn mcp_decision(
        &self,
        entry: &PluginEntry,
        root: &str,
    ) -> Result<(ActivationDecision, bool), ActivationError> {
        let file = self.load()?;
        Ok(mcp_decision_from(&file, entry, root))
    }

    /// Whether one MCP server is on in `root`, resolving its declaration only
    /// when no durable row answers for it (Go `IsEnabled`).
    pub fn mcp_enabled(&self, entry: &PluginEntry, root: &str) -> Result<bool, ActivationError> {
        let file = self.load()?;
        Ok(mcp_enabled_from(&file, entry, root))
    }

    /// A server that is off without the user having turned it off (Go
    /// `AwaitingDecision`): a surface that cannot tell those apart reports a
    /// project's MCP as simply missing. A changed agreement waits like one.
    pub fn mcp_awaiting_decision(&self, entry: &PluginEntry, root: &str) -> bool {
        match self.mcp_decision(entry, root) {
            Ok((ActivationDecision::Changed, _)) => true,
            Ok((ActivationDecision::Undecided, default_on)) => !default_on,
            Err(_) => !declared_default_on(entry),
            Ok(_) => false,
        }
    }

    /// Records a durable MCP decision for `entry` at `scope`. Enabling a
    /// repository-declared server records the declaration it was given for, as
    /// it reads now (Go `SetServerEnabled`).
    pub fn set_mcp_enabled(
        &self,
        entry: &PluginEntry,
        root: &str,
        scope: ActivationScope,
        enabled: bool,
    ) -> Result<(), ActivationError> {
        let mut override_ = mcp_override_for(entry, root, scope);
        override_.enabled = enabled;
        if mcp_identity(entry).0 && enabled {
            return self.confirm_declaration(override_, &mcp_declaration_digest(entry, root));
        }
        self.set_override(override_)
    }

    /// Records an enable for `digest` on the slot `override_` names (Go
    /// `confirmDeclaration`). A project of the same repository that declares the
    /// same name shares the slot, so the enable adds to what the user already
    /// confirmed there instead of replacing it; disabling replaces the row and
    /// clears the list.
    fn confirm_declaration(
        &self,
        override_: ActivationOverride,
        digest: &str,
    ) -> Result<(), ActivationError> {
        let override_ = normalize_override(override_);
        if override_.name.is_empty() {
            return Ok(());
        }
        self.update(|file| {
            let mut confirmed: Vec<String> = Vec::new();
            let key = override_key(&override_);
            if let Some(prior) = file
                .overrides
                .iter()
                .find(|row| override_key(row) == key)
                .filter(|prior| prior.enabled)
            {
                confirmed = confirmed_declarations(prior);
                confirmed.retain(|known| known != digest);
            }
            confirmed.push(digest.to_owned());
            if confirmed.len() > MAX_CONFIRMED_DECLARATIONS {
                confirmed.drain(0..confirmed.len() - MAX_CONFIRMED_DECLARATIONS);
            }
            let mut next = override_;
            next.identity = digest.to_owned();
            next.identities = confirmed;
            upsert_override(&mut file.overrides, next);
        })
    }

    /// Removes `entry`'s MCP decision at `scope`, restoring what it inherits.
    pub fn clear_mcp(
        &self,
        entry: &PluginEntry,
        root: &str,
        scope: ActivationScope,
    ) -> Result<(), ActivationError> {
        let override_ = mcp_override_for(entry, root, scope);
        self.clear_override(override_)
    }

    /// Drops `entry`'s rows at both layers. Uninstall uses this: a row left
    /// behind would silently govern a same-named server installed later.
    pub fn clear_mcp_everywhere(
        &self,
        entry: &PluginEntry,
        root: &str,
    ) -> Result<(), ActivationError> {
        self.clear_mcp(entry, root, ActivationScope::Global)?;
        self.clear_mcp(entry, root, ActivationScope::Project)
    }

    /// Where the MCP decision currently governing `entry` in `root` lives.
    pub fn mcp_override_scope(
        &self,
        entry: &PluginEntry,
        root: &str,
    ) -> Result<Option<ActivationScope>, ActivationError> {
        let pinned = mcp_identity(entry).0;
        let file = self.load()?;
        Ok(deciding_row(
            &file.overrides,
            &mcp_override_for(entry, root, ActivationScope::Global),
            root,
            pinned,
        )
        .map(|row| row.scope))
    }

    /// The stored row for `entry` at `scope`, so a caller that must undo its own
    /// write can put back exactly what was there (Go `ServerOverride`).
    pub fn mcp_stored_row(
        &self,
        entry: &PluginEntry,
        root: &str,
        scope: ActivationScope,
    ) -> Result<Option<ActivationOverride>, ActivationError> {
        let file = self.load()?;
        let key = override_key(&mcp_override_for(entry, root, scope));
        Ok(file
            .overrides
            .iter()
            .find(|row| override_key(row) == key)
            .cloned())
    }

    /// One locked read-modify-write transaction.
    fn update(&self, mutate: impl FnOnce(&mut ActivationFile)) -> Result<(), ActivationError> {
        if self.path.as_os_str().is_empty() {
            return Err(ActivationError::because("no Reasonix home"));
        }
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        fileutil::mkdir_all_mode(dir, 0o700)
            .map_err(|err| ActivationError::because(err.to_string()))?;
        // Atomic rename keeps the JSON whole; the lock additionally stops the
        // last writer silently dropping another process's override.
        let _guard = filelock::acquire(&dir.join(LOCK_FILE), LOCK_WAIT)
            .map_err(|err| ActivationError::because(err.to_string()))?;
        let mut file = self.load()?;
        mutate(&mut file);
        file.version = VERSION;
        self.save(&file)
    }

    fn save(&self, file: &ActivationFile) -> Result<(), ActivationError> {
        let wire = WireFile {
            version: file.version,
            overrides: file.overrides.clone(),
        };
        let mut data = serde_json::to_vec_pretty(&wire)
            .map_err(|err| ActivationError::because(err.to_string()))?;
        data.push(b'\n');
        fileutil::atomic_write_file(&self.path, &data, 0o600)
            .map_err(|err| ActivationError::because(err.to_string()))
    }

    /// Folds the pre-rename MCP file into an empty record. A legacy row is
    /// tagged rather than rewritten, because the path it digested is
    /// unrecoverable; the next write upgrades it through `project_keys`.
    fn load_legacy(&self) -> ActivationFile {
        let empty = ActivationFile {
            version: VERSION,
            overrides: Vec::new(),
        };
        let Ok(data) = std::fs::read(&self.legacy_path) else {
            return empty;
        };
        let Ok(legacy) = serde_json::from_slice::<LegacyFile>(&data) else {
            return empty;
        };
        let mut out = Vec::new();
        for row in legacy.overrides {
            let mut next = ActivationOverride {
                kind: CapabilityKind::Mcp,
                scope: ActivationScope::parse(&row.scope),
                source: row.source,
                owner: row.owner,
                name: row.server,
                enabled: row.enabled,
                ..Default::default()
            };
            if next.scope == ActivationScope::Project && !row.workspace.trim().is_empty() {
                next.key = format!("{}{}", LEGACY_PREFIX, row.workspace.trim());
            }
            out.push(next);
        }
        ActivationFile {
            version: VERSION,
            overrides: compact_overrides(out),
        }
    }
}

/// Answers many names against one loaded file and one workspace identity.
#[derive(Debug, Clone, Default)]
pub struct SkillResolver {
    overrides: Vec<ActivationOverride>,
    keys: Vec<String>,
}

impl SkillResolver {
    /// A resolver over rows already loaded, keyed by `root`'s identities.
    pub fn for_root(overrides: Vec<ActivationOverride>, root: &str) -> Self {
        Self {
            overrides,
            keys: project_keys(root),
        }
    }

    /// Whether `name` is on, with `declared` used when nothing overrides it.
    pub fn enabled(&self, name: &str, declared: bool) -> bool {
        match self.find(name) {
            Some(row) => row.enabled,
            None => declared,
        }
    }

    /// Where the decision governing `name` lives, and whether one exists.
    pub fn scope(&self, name: &str) -> Option<ActivationScope> {
        self.find(name).map(|row| row.scope)
    }

    /// The names this resolver decides for. Discovery needs the pair rather
    /// than a per-name question, because it does not yet know which names
    /// exist when it is configured.
    pub fn switches(&self) -> (Vec<String>, Vec<String>) {
        let mut off = Vec::new();
        let mut on = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let passes: Vec<&str> = self
            .keys
            .iter()
            .map(String::as_str)
            .chain(std::iter::once(""))
            .collect();
        for storage_key in passes {
            for row in &self.overrides {
                if row.kind != CapabilityKind::Skill
                    || row.name.is_empty()
                    || seen.contains(&row.name)
                {
                    continue;
                }
                // A project row answers its own workspace only; a global row
                // answers where no project row does — the empty-key pass.
                let matches = if storage_key.is_empty() {
                    row.scope == ActivationScope::Global
                } else {
                    row.scope == ActivationScope::Project && row.key == storage_key
                };
                if !matches {
                    continue;
                }
                seen.push(row.name.clone());
                if row.enabled {
                    on.push(row.name.clone());
                } else {
                    off.push(row.name.clone());
                }
            }
        }
        (off, on)
    }

    fn find(&self, name: &str) -> Option<ActivationOverride> {
        let key = skill_name_key(name);
        if key.is_empty() {
            return None;
        }
        for storage_key in &self.keys {
            let probe = ActivationOverride {
                kind: CapabilityKind::Skill,
                scope: ActivationScope::Project,
                key: storage_key.clone(),
                name: key.clone(),
                ..Default::default()
            };
            if let Some(row) = self
                .overrides
                .iter()
                .find(|row| override_key(row) == override_key(&probe))
            {
                return Some(row.clone());
            }
        }
        let probe = ActivationOverride {
            kind: CapabilityKind::Skill,
            scope: ActivationScope::Global,
            name: key,
            ..Default::default()
        };
        self.overrides
            .iter()
            .find(|row| override_key(row) == override_key(&probe))
            .cloned()
    }
}

/// The override identity for a skill `name` at `scope` (`SkillOverrideFor`).
pub fn skill_override_for(name: &str, root: &str, scope: ActivationScope) -> ActivationOverride {
    place_project_row(
        ActivationOverride {
            kind: CapabilityKind::Skill,
            scope,
            name: skill_name_key(name),
            ..Default::default()
        },
        root,
    )
}

/// The fixed part of a server's override identity (Go `mcpIdentity`): whether the
/// row is pinned to one project, then the source and owner that keep two
/// same-named servers apart.
fn mcp_identity(entry: &PluginEntry) -> (bool, String, String) {
    let source = entry.source.as_str().trim().to_owned();
    if entry.source == PluginSource::PluginPackage {
        return (false, source.clone(), source);
    }
    // A declaration that arrives with the workspace is pinned to it: a global row
    // would reach another project's same-named server. Unknown provenance counts
    // as repository-declared, because the source survives only a merge that ran.
    let pinned = entry.source.is_project_scoped()
        || source.is_empty()
        || source == "workspace_config"
        || source == "project"
        || source == ".mcp.json";
    (pinned, source, String::new())
}

/// What a server does when the store holds no row for it (Go `DeclaredDefaultOn`).
/// A repository-declared server is off, so an error fallback must not read
/// `auto_start` and re-enable exactly the servers the gate exists for.
pub fn declared_default_on(entry: &PluginEntry) -> bool {
    !mcp_identity(entry).0 && entry.auto_start.unwrap_or(true)
}

/// The verdict one loaded store holds for `entry` in `root` (Go `ServerDecision`
/// over a read), so callers resolving many servers answer from one load. An
/// enabled repository row is `Changed` when its declaration digest is not one
/// the user confirmed for these bytes.
pub fn mcp_decision_from(
    file: &ActivationFile,
    entry: &PluginEntry,
    root: &str,
) -> (ActivationDecision, bool) {
    let pinned = mcp_identity(entry).0;
    let default_on = declared_default_on(entry);
    let row = deciding_row(
        &file.overrides,
        &mcp_override_for(entry, root, ActivationScope::Global),
        root,
        pinned,
    );
    match row {
        Some(row)
            if row.enabled
                && pinned
                && !confirmed_declarations(&row).contains(&mcp_declaration_digest(entry, root)) =>
        {
            (ActivationDecision::Changed, default_on)
        }
        Some(row) if row.enabled => (ActivationDecision::Enabled, default_on),
        Some(_) => (ActivationDecision::Disabled, default_on),
        None => (ActivationDecision::Undecided, default_on),
    }
}

/// Whether one loaded store holds `entry` on in `root` (Go `IsEnabled`): a
/// `Changed` enable reads off, like a disable, until the user answers again.
pub fn mcp_enabled_from(file: &ActivationFile, entry: &PluginEntry, root: &str) -> bool {
    let (decision, default_on) = mcp_decision_from(file, entry, root);
    decision.decide(default_on)
}

/// How many declarations one row remembers a yes for (Go
/// `maxConfirmedDeclarations`): a row in a user file read at every launch, and
/// eight projects declaring one name differently is already far past a real
/// layout. Past the bound the oldest confirmation drops, which only asks about
/// that project again.
const MAX_CONFIRMED_DECLARATIONS: usize = 8;

/// The declaration digests the user answered yes for on this row (Go
/// `confirmedDeclarations`): the list a current build writes plus the single
/// identity an older one did, so a file from before the list still reads.
fn confirmed_declarations(row: &ActivationOverride) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for digest in row.identities.iter().chain(std::iter::once(&row.identity)) {
        if !digest.is_empty() && !out.contains(digest) {
            out.push(digest.clone());
        }
    }
    out
}

/// What a declaration the repository controls reads as right now (Go
/// `ProjectDeclarationDigest`, `activation_mcp_identity.go`): sha256 over the
/// launch text plus the `.env` values it expands. The workspace-files leg has
/// no Rust machinery and stays empty, so a Go-written row whose command named
/// workspace files reads as changed once — off, which asks again.
pub fn mcp_declaration_digest(entry: &PluginEntry, _root: &str) -> String {
    let expansion = entry.expansion_env.clone().unwrap_or_default();
    let dot_env = RefCell::new(BTreeMap::<String, String>::new());
    let lookup = |name: &str| -> String {
        let value = expansion.get(name).cloned().unwrap_or_default();
        dot_env.borrow_mut().insert(name.to_owned(), value.clone());
        value
    };
    expand_vars_lookup(&entry.command, &lookup);
    expand_vars_lookup(&entry.url, &lookup);
    for field in entry
        .args
        .iter()
        .chain(entry.env.values())
        .chain(entry.headers.values())
    {
        expand_vars_lookup(field, &lookup);
    }

    let payload = format!(
        "{{\"Declaration\":{},\"DotEnv\":{},\"Files\":{{}}}}",
        go_json(&DeclarationText {
            kind: entry.kind.trim().to_lowercase(),
            command: entry.command.as_str(),
            url: entry.url.as_str(),
            args: Some(entry.args.as_slice()).filter(|args| !args.is_empty()),
            env: Some(&entry.env).filter(|env| !env.is_empty()),
            headers: Some(&entry.headers).filter(|headers| !headers.is_empty()),
        }),
        go_json(&dot_env.into_inner()),
    );
    let sum = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in sum.iter() {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// The launch part of the declaration as the file spells it (Go
/// `declarationText`): field names and order are Go's JSON, so a digest a Go
/// build wrote still matches. Empty lists and maps marshal as null there.
#[derive(Serialize)]
#[allow(non_snake_case)]
struct DeclarationText<'a> {
    #[serde(rename = "Type")]
    kind: String,
    #[serde(rename = "Command")]
    command: &'a str,
    #[serde(rename = "URL")]
    url: &'a str,
    #[serde(rename = "Args")]
    args: Option<&'a [String]>,
    #[serde(rename = "Env")]
    env: Option<&'a BTreeMap<String, String>>,
    #[serde(rename = "Headers")]
    headers: Option<&'a BTreeMap<String, String>>,
}

/// Serializes like Go's `json.Marshal`, which HTML-escapes `<`, `>` and `&` in
/// strings (serde_json does not), so digests stay byte-identical across a home
/// a Go build wrote.
fn go_json(value: &impl Serialize) -> String {
    let text = serde_json::to_string(value).unwrap_or_default();
    text.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// The override identity for one MCP server at `scope`. A server declared by the
/// repository is pinned to its project whatever was asked for, and carries its
/// source so two packages exposing one short name stay apart.
pub fn mcp_override_for(
    entry: &PluginEntry,
    root: &str,
    scope: ActivationScope,
) -> ActivationOverride {
    let (pinned, source, owner) = mcp_identity(entry);
    let scope = if pinned {
        ActivationScope::Project
    } else {
        scope
    };
    place_project_row(
        ActivationOverride {
            kind: CapabilityKind::Mcp,
            scope,
            source,
            owner,
            name: entry.name.trim().to_owned(),
            ..Default::default()
        },
        root,
    )
}

/// Files a project row under `root`, falling back to the global layer when
/// there is no project to name — a project row with no key is unreachable.
pub fn place_project_row(mut override_: ActivationOverride, root: &str) -> ActivationOverride {
    if override_.scope != ActivationScope::Project {
        return override_;
    }
    let key = project_key(root);
    if key.is_empty() {
        override_.scope = ActivationScope::Global;
        override_.key = String::new();
        return override_;
    }
    override_.key = key;
    override_
}

/// The identities a project override may be filed under, current first. The
/// legacy entry keeps a pre-rename override answering.
pub fn project_keys(root: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let key = project_key(root);
    if !key.is_empty() {
        keys.push(key);
    }
    let fingerprint = path_fingerprint(root);
    if !fingerprint.is_empty() {
        keys.push(format!("{LEGACY_PREFIX}{fingerprint}"));
    }
    keys
}

/// The identity a project-scoped override is filed under: the repository when
/// `root` is in one, so every linked worktree shares it. A folder outside a
/// repository keys by path.
pub fn project_key(root: &str) -> String {
    let base = canonical_root(root);
    if base.as_os_str().is_empty() {
        return String::new();
    }
    if let Some(common) = repository_dir(&base) {
        return format!("{REPO_PREFIX}{}", digest(&common));
    }
    // The folder itself is the identity: a switch flipped in a plain directory
    // stays a project switch. Digest `base`, not the drive the walk ended on.
    format!("{PATH_PREFIX}{}", digest(&base.to_string_lossy()))
}

/// The shared git directory every linked worktree of `root` resolves to, or
/// none when no level above it holds one.
fn repository_dir(base: &Path) -> Option<String> {
    let mut dir = base.to_path_buf();
    loop {
        // One unreadable or malformed marker only says "not here": the identity
        // lives above the folder, so the walk climbs rather than answering none.
        if let Some(common) = git_dirs_at(&dir.join(".git"), &dir) {
            return Some(common);
        }
        dir = dir.parent()?.to_path_buf();
    }
}

/// Go `gitDirsAt` (workspaceid.go:110-140): a directory marker is its own
/// shared dir, a regular file names this tree's dir whose `worktrees/<name>`
/// element is cut so the trees converge. A submodule has no such element and
/// keeps its own directory.
fn git_dirs_at(marker: &Path, dir: &Path) -> Option<String> {
    let info = std::fs::symlink_metadata(marker).ok()?;
    if info.is_dir() {
        return Some(
            canonical_root(&marker.to_string_lossy())
                .to_string_lossy()
                .into_owned(),
        );
    }
    if !info.is_file() {
        return None;
    }
    let body = std::fs::read_to_string(marker).ok()?;
    let target = body
        .lines()
        .map(str::trim)
        .find_map(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
        .unwrap_or_default();
    if target.is_empty() {
        return None;
    }
    let joined = if Path::new(target).is_absolute() {
        PathBuf::from(target)
    } else {
        dir.join(target)
    };
    let own = canonical_root(&joined.to_string_lossy());
    let common = cut_worktrees(&own);
    Some(
        canonical_root(&common.to_string_lossy())
            .to_string_lossy()
            .into_owned(),
    )
}

fn cut_worktrees(own: &Path) -> PathBuf {
    let parts: Vec<&std::ffi::OsStr> = own
        .components()
        .map(std::path::Component::as_os_str)
        .collect();
    let n = parts.len();
    if n >= 2 && parts[n - 2] == std::ffi::OsStr::new("worktrees") {
        return parts[..n - 2].iter().collect();
    }
    own.to_path_buf()
}

fn canonical_root(path: &str) -> PathBuf {
    let path = path.trim();
    if path.is_empty() {
        return PathBuf::new();
    }
    let abs = std::path::absolute(path)
        .map(|abs| clean_path(&abs))
        .unwrap_or_else(|_| clean_path(Path::new(path)));
    std::fs::canonicalize(&abs)
        .map(strip_verbatim)
        .unwrap_or(abs)
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Ok(stripped) = path.strip_prefix(r"\\?\") {
        return stripped.to_path_buf();
    }
    path
}

fn digest(value: &str) -> String {
    let sum = Sha256::digest(value.replace('\\', "/").as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in sum.iter().take(8) {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn normalize_override(mut o: ActivationOverride) -> ActivationOverride {
    o.name = o.name.trim().to_owned();
    o.source = o.source.trim().to_owned();
    o.owner = o.owner.trim().to_owned();
    o.key = o.key.trim().to_owned();
    o.identity = o.identity.trim().to_owned();
    o.identities.retain(|id| !id.trim().is_empty());
    if o.kind != CapabilityKind::Skill {
        o.kind = CapabilityKind::Mcp;
    }
    if o.scope != ActivationScope::Project {
        o.scope = ActivationScope::Global;
        o.key = String::new();
    }
    o
}

fn override_key(o: &ActivationOverride) -> String {
    let o = normalize_override(o.clone());
    [
        o.kind.as_str(),
        o.scope.as_str(),
        &o.key,
        &o.source,
        &o.owner,
        &o.name,
    ]
    .join("\0")
}

fn upsert_override(rows: &mut Vec<ActivationOverride>, next: ActivationOverride) {
    let key = override_key(&next);
    for existing in rows.iter_mut() {
        if override_key(existing) == key {
            *existing = next;
            return;
        }
    }
    rows.push(next);
}

fn drop_override(rows: &mut Vec<ActivationOverride>, key: &str) {
    rows.retain(|existing| override_key(existing) != key);
}

/// Drops unnamed rows and keeps the last of each identity — the same rows a
/// load through Go would hand back.
fn compact_overrides(rows: Vec<ActivationOverride>) -> Vec<ActivationOverride> {
    let mut out: Vec<ActivationOverride> = Vec::new();
    for row in rows {
        let row = normalize_override(row);
        if row.name.is_empty() {
            continue;
        }
        let key = override_key(&row);
        match out
            .iter_mut()
            .find(|existing| override_key(existing) == key)
        {
            Some(slot) => *slot = row,
            None => out.push(row),
        }
    }
    out
}

fn deciding_row(
    rows: &[ActivationOverride],
    want: &ActivationOverride,
    root: &str,
    project_only: bool,
) -> Option<ActivationOverride> {
    let want = normalize_override(want.clone());
    for key in project_keys(root) {
        let probe = ActivationOverride {
            scope: ActivationScope::Project,
            key,
            ..want.clone()
        };
        let probe_key = override_key(&probe);
        if let Some(row) = rows.iter().find(|row| override_key(row) == probe_key) {
            return Some(row.clone());
        }
    }
    // A row pinned to its project never inherits the user's global verdict: that
    // would let one enable govern a same-named server in every workspace.
    if project_only {
        return None;
    }
    let probe = ActivationOverride {
        scope: ActivationScope::Global,
        key: String::new(),
        ..want
    };
    let probe_key = override_key(&probe);
    rows.iter()
        .find(|row| override_key(row) == probe_key)
        .cloned()
}

fn resolve_in(
    rows: &[ActivationOverride],
    want: ActivationOverride,
    root: &str,
    declared: bool,
) -> bool {
    deciding_row(rows, &want, root, false)
        .map(|row| row.enabled)
        .unwrap_or(declared)
}

fn json_error_line(data: &[u8], err: &serde_json::Error) -> usize {
    if !err.is_syntax() {
        return 1;
    }
    let offset = err.column().min(data.len());
    1 + data[..offset].iter().filter(|byte| **byte == b'\n').count()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WireFile {
    #[serde(default)]
    version: i64,
    #[serde(default)]
    overrides: Vec<ActivationOverride>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct LegacyFile {
    #[serde(default)]
    overrides: Vec<LegacyOverride>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct LegacyOverride {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    workspace: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    owner: String,
    #[serde(default)]
    server: String,
    #[serde(default)]
    enabled: bool,
}

impl Serialize for ActivationOverride {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut out = s.serialize_struct("ActivationOverride", 9)?;
        out.serialize_field("kind", self.kind.as_str())?;
        out.serialize_field("scope", self.scope.as_str())?;
        if !self.key.is_empty() {
            out.serialize_field("key", &self.key)?;
        }
        if !self.source.is_empty() {
            out.serialize_field("source", &self.source)?;
        }
        if !self.owner.is_empty() {
            out.serialize_field("owner", &self.owner)?;
        }
        out.serialize_field("name", &self.name)?;
        out.serialize_field("enabled", &self.enabled)?;
        if !self.identity.is_empty() {
            out.serialize_field("identity", &self.identity)?;
        }
        if !self.identities.is_empty() {
            out.serialize_field("identities", &self.identities)?;
        }
        out.end()
    }
}

impl<'de> Deserialize<'de> for ActivationOverride {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Raw {
            kind: String,
            scope: String,
            key: String,
            source: String,
            owner: String,
            name: String,
            enabled: bool,
            identity: String,
            identities: Vec<String>,
        }
        let raw = Raw::deserialize(d)?;
        Ok(ActivationOverride {
            kind: CapabilityKind::parse(&raw.kind),
            scope: ActivationScope::parse(&raw.scope),
            key: raw.key,
            source: raw.source,
            owner: raw.owner,
            name: raw.name,
            enabled: raw.enabled,
            identity: raw.identity,
            identities: raw.identities,
        })
    }
}
