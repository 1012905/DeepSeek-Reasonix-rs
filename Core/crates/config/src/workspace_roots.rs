//! Workspace-root vetting (workspace_roots.go): whether a folder may become an
//! extra workspace root, the forbid composition that vetting and the read
//! guards share, and the folder judgement workspace trust reuses.
//!
//! The load-time projection of stored grants ([`vetted_extra_roots`]) answers
//! what Go's load computes in memory (project_scope.go applyWorkspaceGrants,
//! roots half). The load-warning surface for a refused or moved entry stays
//! with the load machinery; this projection drops it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use reasonix_core::hostwrite;
use reasonix_core::secrets::{
    CredentialRoots, credential_dirs, forbidden_read_paths, host_secret_paths, sensitive_home_dirs,
};

use crate::model::Config;
use crate::paths::{clean_path, expand_vars, is_absolute_path, user_home_dir_in};
use crate::project_grants::ProjectGrantStore;
use crate::roots::{RootEnv, RootId, root_ids, same_path};
use crate::workspace_grants::append_missing;

/// Canonicalize's `\\?\`-prefixed answer is the Win32 file namespace, not a
/// distinct location: a drive survives as `C:\`, a UNC share as `\\host\share`
/// (core `filepath::resolve_links`). The grant store's fingerprint normalizes
/// its own input, so this machine strips the resolved spellings it produces.
fn resolved_root(real: std::path::PathBuf) -> String {
    reasonix_core::filepath::strip_extended_prefix(&real.to_string_lossy())
}

/// The folder under the Reasonix home that holds installed skills
/// (workspace_roots.go UserSkillsDirName): never granted for writing.
pub const USER_SKILLS_DIR_NAME: &str = "skills";

/// Why a folder cannot be an extra workspace root (workspace_roots.go
/// WorkspaceRootRefusal): the value is the identity a frontend maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceRootRefusal {
    NotDirectory,
    CoveredAlready,
    TooBroad,
    Protected,
    SkillStore,
    NotOwned,
    OverlapsWrite,
}

impl WorkspaceRootRefusal {
    /// The wire identity (workspace_roots.go's string constants).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDirectory => "workspace_roots.not_directory",
            Self::CoveredAlready => "workspace_roots.covered_by_primary",
            Self::TooBroad => "workspace_roots.too_broad",
            Self::Protected => "workspace_roots.protected",
            Self::SkillStore => "workspace_roots.skill_store",
            Self::NotOwned => "workspace_roots.not_owned",
            Self::OverlapsWrite => "workspace_roots.overlaps_write_root",
        }
    }
}

impl std::fmt::Display for WorkspaceRootRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A vetting refusal: the identity plus the folder it concerns
/// (workspace_roots.go WorkspaceRootError).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{code}: {path}")]
pub struct WorkspaceRootError {
    pub code: WorkspaceRootRefusal,
    pub path: String,
}

/// What one load carries as the granted extra roots (project_scope.go
/// applyWorkspaceGrants, roots half).
pub struct VettedExtraRoots {
    /// The granted folders that passed vetting at this load, each under the
    /// path it resolves to now.
    pub vetted: Vec<String>,
    /// Entries without a volume: the load moves them into the write roots
    /// instead of the extras.
    pub non_absolute: Vec<String>,
}

/// Resolves `dir` and refuses it unless it may take writes: an existing
/// directory the user owns, clear of the primary and of every write root the
/// session has (`existing` are the extra roots already granted), and not one
/// [`folder_grant_refusal`] or the forbid list rules out
/// (workspace_roots.go VetExtraRoot). The resolved path is what a grant stores.
pub fn vet_extra_root(
    config: &Config,
    roots: &RootEnv,
    primary: &str,
    dir: &str,
    existing: &[String],
) -> Result<String, WorkspaceRootError> {
    let dir = dir.trim();
    let (real, key) = vet_root(config, roots, primary, dir, true)?;
    let refuse = |code| {
        Err(WorkspaceRootError {
            code,
            path: dir.to_owned(),
        })
    };
    let mut held = write_roots_before_extras(config, primary);
    held.push(std::env::temp_dir().to_string_lossy().into_owned());
    held.extend(hostwrite::dirs());
    for w in &held {
        let wk = root_key(Path::new(w));
        if key_within(Path::new(&key), Path::new(&wk))
            || key_within(Path::new(&wk), Path::new(&key))
        {
            return refuse(WorkspaceRootRefusal::OverlapsWrite);
        }
    }
    for w in existing {
        let wk = root_key(Path::new(w));
        if wk == key {
            continue;
        }
        if key_within(Path::new(&key), Path::new(&wk))
            || key_within(Path::new(&wk), Path::new(&key))
        {
            return refuse(WorkspaceRootRefusal::OverlapsWrite);
        }
    }
    Ok(real)
}

/// The write roots one live session runs under: the configured `[sandbox]
/// allow_write` entries plus this workspace's saved grant, folded through the
/// load-time vet (project_scope.go applyWorkspaceGrants — a stored root that no
/// longer resolves to itself widens nothing, and a root without a volume joins
/// the list as Go joins it to `Sandbox.AllowWrite`). An unreadable grant record
/// widens nothing rather than failing the boot.
pub fn session_allow_write_roots(config: &Config, roots: &RootEnv, primary: &str) -> Vec<String> {
    let mut write_roots = config.sandbox.allow_write.clone();
    let granted = granted_roots(config, roots, primary);
    write_roots = append_missing(&write_roots, &granted.non_absolute);
    append_missing(&write_roots, &granted.vetted)
}

/// The write roots one live session's confined command may reach (Go
/// `Config.WriteRootsForRoot`): the resolved workspace root and the
/// `[sandbox] allow_write` entries, plus this workspace's saved grant. The OS
/// sandbox binds these and nothing else, so a root missing here is a read-only
/// path inside the namespaces even though the file tools may write it.
pub fn session_write_roots(config: &Config, roots: &RootEnv, primary: &str) -> Vec<String> {
    let mut write_roots = write_roots_before_extras(config, primary);
    let granted = granted_roots(config, roots, primary);
    write_roots = append_missing(&write_roots, &granted.non_absolute);
    append_missing(&write_roots, &granted.vetted)
}

/// The workspace's saved grant as one load, vetted: an empty home or a blank
/// primary has nothing stored, and an unreadable record widens nothing (Go
/// `projectScope.extraRoots`, filled by `applyWorkspaceGrants`).
fn granted_roots(config: &Config, roots: &RootEnv, primary: &str) -> VettedExtraRoots {
    let empty = || VettedExtraRoots {
        vetted: Vec::new(),
        non_absolute: Vec::new(),
    };
    let home = roots.dir(RootId::Home);
    if home.as_os_str().is_empty() || primary.trim().is_empty() {
        return empty();
    }
    let Ok(grant) = ProjectGrantStore::new(&home).grant(primary) else {
        return empty();
    };
    if grant.allow_write.is_empty() {
        return empty();
    }
    vetted_extra_roots(config, roots, primary, &grant.allow_write)
}

/// Whether anything may be read through a granted folder: everything the
/// shared checks refuse except the write-only overlap rules, so a grant that
/// overlaps a write root still reads (workspace_roots.go VetReadableRoot).
pub fn vet_readable_root(
    config: &Config,
    roots: &RootEnv,
    primary: &str,
    dir: &str,
) -> Result<String, WorkspaceRootError> {
    vet_root(config, roots, primary, dir.trim(), false).map(|(real, _)| real)
}

/// The granted extra roots as vetted at one load: absolute entries that pass
/// the vet and still resolve to the spelling they were stored under; the rest
/// is dropped (project_scope.go applyWorkspaceGrants).
pub fn vetted_extra_roots(
    config: &Config,
    roots: &RootEnv,
    primary: &str,
    allow_write: &[String],
) -> VettedExtraRoots {
    let mut vetted: Vec<String> = Vec::new();
    let mut non_absolute: Vec<String> = Vec::new();
    for entry in allow_write {
        if !is_absolute_path(Path::new(entry)) {
            non_absolute.push(entry.clone());
            continue;
        }
        let Ok(resolved) = vet_extra_root(config, roots, primary, entry, &vetted) else {
            continue;
        };
        if !same_path(Path::new(&resolved), Path::new(entry)) {
            continue;
        }
        vetted = append_missing(&vetted, &[resolved]);
    }
    VettedExtraRoots {
        vetted,
        non_absolute,
    }
}

/// Why nobody should grant a folder wholesale: a drive root, a home directory
/// or anything holding one, and Reasonix's storage and the key and credential
/// directories in either direction. Judged where symlinks resolve; a folder
/// that does not exist yet is judged by its nearest existing parent
/// (workspace_roots.go FolderGrantRefusal).
pub fn folder_grant_refusal(roots: &RootEnv, dir: &str) -> Option<WorkspaceRootRefusal> {
    let dir = dir.trim();
    if dir.is_empty() || !ordinary_path(dir) {
        return Some(WorkspaceRootRefusal::NotDirectory);
    }
    let key = root_key(Path::new(&resolve_through_existing(dir)));
    if key == "." || go_parent_dir(&key) == key {
        return Some(WorkspaceRootRefusal::TooBroad);
    }
    let home = user_home(roots);
    if !home.is_empty() && key_within(Path::new(&root_key(Path::new(&home))), Path::new(&key)) {
        return Some(WorkspaceRootRefusal::TooBroad);
    }
    let skills = roots.dir(RootId::Home).join(USER_SKILLS_DIR_NAME);
    let skills_key = root_key(Path::new(&resolve_through_existing(
        &skills.to_string_lossy(),
    )));
    if key_within(Path::new(&key), Path::new(&skills_key)) {
        return Some(WorkspaceRootRefusal::SkillStore);
    }
    let mut guarded: Vec<String> = root_ids()
        .iter()
        .map(|id| roots.dir(*id).to_string_lossy().into_owned())
        .collect();
    guarded.extend(legacy_user_config_paths(roots));
    let cred = credential_roots(roots);
    guarded.extend(credential_dirs(&cred));
    guarded.extend(sensitive_home_dirs(&cred));
    for g in &guarded {
        if g.is_empty() {
            continue;
        }
        let gk = root_key(Path::new(&resolve_through_existing(g)));
        if key_within(Path::new(&key), Path::new(&gk))
            || key_within(Path::new(&gk), Path::new(&key))
        {
            return Some(WorkspaceRootRefusal::Protected);
        }
    }
    None
}

/// Every path the host denies readers: the configured forbid_read roots, the
/// host's credential files, the broad denylist's directories when it is on,
/// and Reasonix's own state (workspace_roots.go ForbiddenRootsForRoot).
pub fn forbidden_roots_for_root(config: &Config, roots: &RootEnv, root: &str) -> Vec<String> {
    let mut base = forbid_read_roots_for_root(config, root);
    let cred = credential_roots(roots);
    base = append_unique_resolved(
        base,
        &forbidden_read_paths(&cred, config.secrets.protect_sensitive_files),
    );
    let mut machine = host_secret_paths();
    machine.push(remote_state_dir(roots));
    machine.push(state_dir(roots, "schedules"));
    base = append_unique_resolved(base, &machine);
    let peers = state_dir(roots, "peers");
    if !peers.is_empty() {
        base = append_unique_resolved(base, &[peers]);
    }
    let sandbox = state_dir(roots, "sandbox");
    if !sandbox.is_empty() {
        base = append_unique_resolved(base, &[sandbox]);
    }
    let credential_path = roots
        .user_credentials_path()
        .to_string_lossy()
        .trim()
        .to_owned();
    if credential_path.is_empty() {
        return base;
    }
    let Ok(info) = std::fs::metadata(&credential_path) else {
        return base;
    };
    if info.is_dir() {
        return base;
    }
    let credential_path = match std::fs::canonicalize(&credential_path) {
        Ok(real) => resolved_root(real),
        Err(_) => credential_path,
    };
    append_unique_resolved(base, &[credential_path])
}

/// The workspace root plus the configured allow_write entries, with ${VAR}
/// expanded; `fallback_root` stands in when the config sets no workspace_root
/// (config.go writeRootsBeforeExtras).
pub fn write_roots_before_extras(config: &Config, fallback_root: &str) -> Vec<String> {
    let mut root = expand_vars(&config.sandbox.workspace_root);
    if root.is_empty() {
        root = fallback_root.to_owned();
        if root.is_empty() || root == "." {
            root = std::env::current_dir()
                .map(|cwd| cwd.to_string_lossy().into_owned())
                .unwrap_or_else(|_| ".".to_owned());
        }
    }
    let mut roots = vec![root];
    for d in &config.sandbox.allow_write {
        let d = expand_vars(d);
        if !d.is_empty() {
            roots.push(d);
        }
    }
    roots
}

/// The configured forbid_read entries with ${VAR} expanded; relative ones
/// resolve against `fallback_root` (config.go ForbidReadRootsForRoot).
pub fn forbid_read_roots_for_root(config: &Config, fallback_root: &str) -> Vec<String> {
    let mut root = fallback_root.to_owned();
    if root.is_empty() || root == "." {
        root = std::env::current_dir()
            .map(|cwd| cwd.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".to_owned());
    }
    config
        .sandbox
        .forbid_read
        .iter()
        .filter_map(|d| {
            let d = expand_vars(d);
            if d.is_empty() {
                return None;
            }
            Some(if is_absolute_path(Path::new(&d)) {
                d
            } else {
                clean_path(&Path::new(&root).join(&d))
                    .to_string_lossy()
                    .into_owned()
            })
        })
        .collect()
}

/// The checks both vets share, in the order a refusal is reported; `for_write`
/// adds the one only a writer needs, that the folder is not already inside the
/// primary (workspace_roots.go vetRoot).
fn vet_root(
    config: &Config,
    roots: &RootEnv,
    primary: &str,
    dir: &str,
    for_write: bool,
) -> Result<(String, String), WorkspaceRootError> {
    let refuse = |code| {
        Err(WorkspaceRootError {
            code,
            path: dir.to_owned(),
        })
    };
    if !is_absolute_path(Path::new(dir)) || !ordinary_path(dir) {
        return refuse(WorkspaceRootRefusal::NotDirectory);
    }
    let real = match std::fs::canonicalize(clean_path(Path::new(dir))) {
        Ok(real) => resolved_root(real),
        Err(_) => return refuse(WorkspaceRootRefusal::NotDirectory),
    };
    let Ok(info) = std::fs::metadata(&real) else {
        return refuse(WorkspaceRootRefusal::NotDirectory);
    };
    if !info.is_dir() {
        return refuse(WorkspaceRootRefusal::NotDirectory);
    }
    if is_reparse_point(Path::new(&real)) {
        return refuse(WorkspaceRootRefusal::Protected);
    }
    let key = root_key(Path::new(&real));
    if for_write
        && !primary.is_empty()
        && key_within(Path::new(&key), Path::new(&root_key(Path::new(primary))))
    {
        return refuse(WorkspaceRootRefusal::CoveredAlready);
    }
    if let Some(code) = folder_grant_refusal(roots, &real) {
        return refuse(code);
    }
    if !owned_by_current_user(&info) {
        return refuse(WorkspaceRootRefusal::NotOwned);
    }
    for p in forbidden_roots_for_root(config, roots, primary) {
        let pk = root_key(Path::new(&p));
        if key_within(Path::new(&key), Path::new(&pk))
            || key_within(Path::new(&pk), Path::new(&key))
        {
            return refuse(WorkspaceRootRefusal::Protected);
        }
    }
    Ok((real, key))
}

/// A path's identity for comparison: absolute, symlinks resolved, and folded
/// where the filesystem ignores case (workspace_roots.go rootKey).
fn root_key(path: &Path) -> String {
    let mut p = clean_path(path);
    if !is_absolute_path(&p) {
        p = absolute_of(&p);
    }
    if let Ok(real) = std::fs::canonicalize(&p) {
        p = PathBuf::from(resolved_root(real));
    }
    let text = p.to_string_lossy().into_owned();
    if cfg!(windows) || cfg!(target_os = "macos") {
        text.to_lowercase()
    } else {
        text
    }
}

/// Whether `path` is `dir` or lies beneath it: the spelling first, then file
/// identity over every ancestor, because a firmlink, a device namespace and an
/// 8.3 name all spell one directory differently (workspace_roots.go keyWithin).
fn key_within(path: &Path, dir: &Path) -> bool {
    if path.strip_prefix(dir).is_ok() {
        return true;
    }
    let Ok(real_dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    let mut p = clean_path(path);
    loop {
        if let Ok(real) = std::fs::canonicalize(&p)
            && real == real_dir
        {
            return true;
        }
        match p.parent() {
            Some(parent) if !parent.as_os_str().is_empty() && parent != p => {
                p = parent.to_path_buf();
            }
            _ => return false,
        }
    }
}

/// Only what a drive letter or a Unix root names is ordinary: UNC shares,
/// `\\?\`, `\\.\` and the NT `\??\` prefix all name a directory the
/// drive-letter checks cannot see (workspace_roots.go ordinaryPath).
fn ordinary_path(dir: &str) -> bool {
    if !cfg!(windows) {
        return true;
    }
    let bytes = dir.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' {
        return false;
    }
    let letter = bytes[0].to_ascii_lowercase();
    letter.is_ascii_lowercase()
}

/// The nearest existing ancestor resolved, with the not-yet-existing tail
/// joined back (workspace_roots.go resolveThroughExisting).
fn resolve_through_existing(p: &str) -> String {
    let mut path = PathBuf::from(p);
    if !is_absolute_path(&path) {
        path = absolute_of(&path);
    }
    let path = clean_path(&path);
    let mut dir = path.clone();
    let mut rest = PathBuf::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&dir) {
            let resolved = if rest.as_os_str().is_empty() {
                real
            } else {
                real.join(&rest)
            };
            return resolved_root(resolved);
        }
        match dir.parent() {
            Some(parent) if !parent.as_os_str().is_empty() && parent != dir => {
                if let Some(base) = dir.file_name() {
                    rest = PathBuf::from(base).join(&rest);
                }
                dir = parent.to_path_buf();
            }
            _ => return path.to_string_lossy().into_owned(),
        }
    }
}

/// A junction or link at the path itself: the EvalSymlinks analog does not
/// follow Windows mount points, so the resolved path would still name the
/// junction while writes land in its target (owner_windows.go isReparsePoint).
#[cfg(windows)]
fn is_reparse_point(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type().is_symlink(),
        Err(_) => true,
    }
}

/// Unix knows no reparse points (owner_unix.go isReparsePoint).
#[cfg(not(windows))]
fn is_reparse_point(_path: &Path) -> bool {
    false
}

/// Windows grants ownership by construction (owner_windows.go
/// ownedByCurrentUser).
#[cfg(windows)]
fn owned_by_current_user(_info: &std::fs::Metadata) -> bool {
    true
}

/// The file's uid is the process uid; a Sys() that is not a Stat_t reads as
/// owned (owner_unix.go ownedByCurrentUser).
#[cfg(unix)]
fn owned_by_current_user(info: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    Some(info.uid()) == reasonix_platform::identity::current_uid()
}

#[cfg(not(any(windows, unix)))]
fn owned_by_current_user(_info: &std::fs::Metadata) -> bool {
    true
}

/// Dedups on the root key, keeping the cleaned spelling
/// (workspace_roots.go appendUniqueResolved).
fn append_unique_resolved(base: Vec<String>, extra: &[String]) -> Vec<String> {
    let mut out = base;
    let mut seen: HashSet<String> = out.iter().map(|p| root_key(Path::new(p))).collect();
    for p in extra {
        let clean = clean_path(Path::new(p)).to_string_lossy().into_owned();
        if !seen.insert(root_key(Path::new(&clean))) {
            continue;
        }
        out.push(clean);
    }
    out
}

/// filepath.Dir for the root check: the volume roots name themselves, and a
/// bare name's parent is ".".
fn go_parent_dir(key: &str) -> String {
    match Path::new(key).parent() {
        Some(parent) if parent.as_os_str().is_empty() => ".".to_owned(),
        Some(parent) => clean_path(parent).to_string_lossy().into_owned(),
        None => key.to_owned(),
    }
}

/// Go os.UserHomeDir through this binding's environment (paths.go
/// osUserHomeDir).
fn user_home(roots: &RootEnv) -> String {
    user_home_dir_in(&roots.env)
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn credential_roots(roots: &RootEnv) -> CredentialRoots {
    CredentialRoots::from_raw(&user_home(roots))
}

/// `<home>/remote`, empty when the home does not resolve (paths.go
/// Roots.RemoteStateDir).
fn remote_state_dir(roots: &RootEnv) -> String {
    let home = roots.dir(RootId::Home);
    if home.as_os_str().is_empty() {
        return String::new();
    }
    home.join("remote").to_string_lossy().into_owned()
}

/// A machine-wide folder under the state root: `schedules`, `peers`,
/// `sandbox` (paths.go Roots.ScheduleDir / PeersDir / SandboxDir).
fn state_dir(roots: &RootEnv, name: &str) -> String {
    let dir = roots.dir(RootId::State);
    if dir.as_os_str().is_empty() {
        return String::new();
    }
    dir.join(name).to_string_lossy().into_owned()
}

/// Every known legacy user config path that differs from the current one
/// (paths.go Roots.legacyUserConfigPaths).
pub(crate) fn legacy_user_config_paths(roots: &RootEnv) -> Vec<String> {
    let primary = roots.user_config_path();
    let mut out: Vec<PathBuf> = Vec::new();
    let add = |path: PathBuf, out: &mut Vec<PathBuf>| {
        if path.as_os_str().is_empty() {
            return;
        }
        if !primary.as_os_str().is_empty() && same_path(&path, &primary) {
            return;
        }
        if out.iter().any(|seen| same_path(seen, path.as_path())) {
            return;
        }
        out.push(path);
    };
    add(roots.legacy_user_config_path(), &mut out);
    for path in roots.legacy_xdg_config_paths() {
        add(path, &mut out);
    }
    out.into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

fn absolute_of(path: &Path) -> PathBuf {
    match std::env::current_dir() {
        Ok(cwd) => clean_path(&cwd.join(path)),
        Err(_) => clean_path(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::root_load::{LoadForRootOptions, load_for_root};
    use tempfile::{Builder, TempDir};

    /// workspace_roots_test.go rootsFixture: a Reasonix home, a distinct user
    /// home holding the key directories, and a primary workspace to vet
    /// against; the extra folders come from the crate directory so no fixture
    /// can overlap temp or the tool caches.
    struct Fixture {
        _home: TempDir,
        _user_home: TempDir,
        _primary: TempDir,
        config: Config,
        binding: RootEnv,
        home: PathBuf,
        user_home: PathBuf,
        primary: String,
    }

    fn binding_for(home: &Path, user_home: &Path, extra: &[(&str, &str)]) -> RootEnv {
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        vars.insert(
            "REASONIX_HOME".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert("HOME".to_owned(), user_home.to_string_lossy().into_owned());
        vars.insert(
            "USERPROFILE".to_owned(),
            user_home.to_string_lossy().into_owned(),
        );
        for (key, value) in extra {
            vars.insert((*key).to_owned(), (*value).to_owned());
        }
        RootEnv {
            env: crate::paths::DirEnv::with_vars(vars, std::env::current_dir().unwrap_or_default()),
            stated_home: home.to_path_buf(),
            configured: Vec::new(),
        }
    }

    fn load(binding: &RootEnv, primary: &str) -> Config {
        load_for_root(
            binding,
            Path::new(primary),
            LoadForRootOptions {
                with_project: true,
                migrate_on_disk: false,
            },
        )
    }

    fn fixture() -> Fixture {
        let home = TempDir::new().unwrap();
        let user_home = TempDir::new().unwrap();
        let primary = TempDir::new().unwrap();
        for dir in [".ssh", ".gnupg", ".aws"] {
            std::fs::create_dir_all(user_home.path().join(dir)).unwrap();
        }
        std::fs::write(user_home.path().join(".ssh").join("id_ed25519"), "k").unwrap();
        std::fs::write(user_home.path().join(".aws").join("credentials"), "k").unwrap();
        let home_path = home.path().to_path_buf();
        let user_home_path = user_home.path().to_path_buf();
        let primary_text = primary.path().to_string_lossy().into_owned();
        let binding = binding_for(&home_path, &user_home_path, &[]);
        let config = load(&binding, &primary_text);
        Fixture {
            _home: home,
            _user_home: user_home,
            _primary: primary,
            config,
            binding,
            home: home_path,
            user_home: user_home_path,
            primary: primary_text,
        }
    }

    /// tempAside (workspace_roots_test.go): a folder beside the temp tree.
    fn extra_folder() -> (TempDir, String) {
        let dir = Builder::new().prefix("extra-").tempdir_in(".").unwrap();
        let real = match std::fs::canonicalize(dir.path()) {
            Ok(real) => resolved_root(real),
            Err(_) => dir.path().to_string_lossy().into_owned(),
        };
        (dir, real)
    }

    impl Fixture {
        /// The caller line names the case; the folder is a path under the
        /// fixture home that holds credentials, so it never enters a message.
        #[track_caller]
        fn refusal_of(&self, dir: &str) -> WorkspaceRootRefusal {
            match vet_extra_root(&self.config, &self.binding, &self.primary, dir, &[]) {
                Ok(_) => panic!("VetExtraRoot admitted a folder"),
                Err(err) => err.code,
            }
        }
    }

    fn join(base: &Path, name: &str) -> String {
        base.join(name).to_string_lossy().into_owned()
    }

    fn symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    #[test]
    fn refuses_what_holds_keys_or_the_system() {
        let f = fixture();
        let (_aside, elsewhere) = extra_folder();
        let via_link = join(Path::new(&elsewhere), "innocent");
        let linked = symlink_dir(&f.user_home.join(".ssh"), Path::new(&via_link));

        assert_eq!(
            f.refusal_of(&join(&f.user_home, ".ssh")),
            WorkspaceRootRefusal::Protected
        );
        assert_eq!(
            f.refusal_of(&join(&f.user_home, ".gnupg")),
            WorkspaceRootRefusal::Protected
        );
        assert_eq!(
            f.refusal_of(&join(&f.user_home, ".aws")),
            WorkspaceRootRefusal::Protected
        );
        assert_eq!(
            f.refusal_of(&f.user_home.to_string_lossy()),
            WorkspaceRootRefusal::TooBroad
        );
        assert_eq!(
            f.refusal_of(&f.home.to_string_lossy()),
            WorkspaceRootRefusal::Protected
        );
        assert_eq!(
            f.refusal_of(&f.user_home.parent().unwrap().to_string_lossy()),
            WorkspaceRootRefusal::TooBroad
        );
        assert_eq!(
            f.refusal_of(&f.primary),
            WorkspaceRootRefusal::CoveredAlready
        );
        assert_eq!(f.refusal_of("sub"), WorkspaceRootRefusal::NotDirectory);
        if linked {
            assert_eq!(f.refusal_of(&via_link), WorkspaceRootRefusal::Protected);
        }
        #[cfg(windows)]
        {
            let temp = std::env::temp_dir().to_string_lossy().into_owned();
            let drive = format!("{}\\", &temp[..2]);
            assert_eq!(f.refusal_of(&drive), WorkspaceRootRefusal::TooBroad);
            assert_eq!(
                f.refusal_of(&join(&f.user_home, ".SSH")),
                WorkspaceRootRefusal::Protected
            );
        }
        #[cfg(unix)]
        assert_eq!(f.refusal_of("/etc"), WorkspaceRootRefusal::NotOwned);
        assert!(
            vet_extra_root(&f.config, &f.binding, &f.primary, &elsewhere, &[]).is_ok(),
            "an ordinary folder was refused"
        );
    }

    #[test]
    fn reads_the_configured_forbid_list() {
        let mut f = fixture();
        let (_aside, secret) = extra_folder();
        let (_aside2, ordinary) = extra_folder();
        f.config.sandbox.forbid_read.push(secret.clone());
        assert_eq!(f.refusal_of(&secret), WorkspaceRootRefusal::Protected);
        let inside = join(Path::new(&ordinary), "vault");
        std::fs::create_dir(&inside).unwrap();
        f.config.sandbox.forbid_read.push(inside);
        assert_eq!(f.refusal_of(&ordinary), WorkspaceRootRefusal::Protected);
    }

    #[test]
    fn granted_root_is_vetted_again_at_every_load() {
        let f = fixture();
        let (_aside, parent) = extra_folder();
        let extra = join(Path::new(&parent), "shared");
        std::fs::create_dir(&extra).unwrap();
        let real = vet_extra_root(&f.config, &f.binding, &f.primary, &extra, &[])
            .expect("an ordinary folder is granted");
        ProjectGrantStore::new(&f.home)
            .update(&f.primary, |mut grant| {
                grant.allow_write.push(real.clone());
                grant
            })
            .expect("grant saved");
        let allow_write = ProjectGrantStore::new(&f.home)
            .grant(&f.primary)
            .expect("grant read")
            .allow_write;
        let loaded = vetted_extra_roots(
            &load(&f.binding, &f.primary),
            &f.binding,
            &f.primary,
            &allow_write,
        );
        assert_eq!(loaded.vetted, vec![real.clone()]);

        std::fs::remove_dir_all(&real).unwrap();
        let swapped = symlink_dir(&f.user_home.join(".ssh"), Path::new(&real));
        if swapped {
            let reloaded = vetted_extra_roots(
                &load(&f.binding, &f.primary),
                &f.binding,
                &f.primary,
                &allow_write,
            );
            assert!(
                reloaded.vetted.is_empty(),
                "a link to ~/.ssh stayed granted"
            );
        }
    }

    #[test]
    fn a_saved_grant_widens_the_session_write_roots() {
        let f = fixture();
        let (_aside, parent) = extra_folder();
        let extra = join(Path::new(&parent), "shared");
        std::fs::create_dir(&extra).unwrap();
        let real = vet_extra_root(&f.config, &f.binding, &f.primary, &extra, &[])
            .expect("an ordinary folder is granted");
        ProjectGrantStore::new(&f.home)
            .update(&f.primary, |mut grant| {
                grant.allow_write.push(real.clone());
                grant.allow_write.push("relative-elsewhere".to_owned());
                grant
            })
            .expect("grant saved");
        let config = load(&f.binding, &f.primary);
        let widened = session_allow_write_roots(&config, &f.binding, &f.primary);
        assert!(
            widened.contains(&real),
            "the persisted grant widens a live session's writes"
        );
        assert!(
            widened.iter().any(|entry| entry == "relative-elsewhere"),
            "a stored entry without a volume joins the write roots"
        );
        assert!(
            config.sandbox.allow_write.is_empty(),
            "the fold projects the grant; it never rewrites the loaded config"
        );
        assert!(
            session_allow_write_roots(&config, &RootEnv::default(), &f.primary).is_empty(),
            "an unresolved home widens nothing"
        );
        assert!(
            session_allow_write_roots(&config, &f.binding, "").is_empty(),
            "no workspace means no grant to read"
        );
        // The confinement composition reads the same grant: a folder granted for
        // writing is bindable inside the namespaces too, beside the session root
        // the guard's list never carries.
        let confined = session_write_roots(&config, &f.binding, &f.primary);
        assert!(
            confined.contains(&real),
            "the persisted grant binds nothing inside the sandbox"
        );
        assert!(
            confined
                .iter()
                .any(|root| root.ends_with("relative-elsewhere")),
            "a stored entry without a volume joins the confined write roots: {confined:?}"
        );
        assert!(
            confined
                .iter()
                .any(|root| same_path(Path::new(root), Path::new(&f.primary))),
            "the session root is always writable: {confined:?}"
        );

        std::fs::remove_dir_all(&real).unwrap();
        let moved =
            session_allow_write_roots(&load(&f.binding, &f.primary), &f.binding, &f.primary);
        assert!(
            !moved.contains(&real),
            "a stored root that stopped resolving to itself widens nothing"
        );
        assert!(
            !session_write_roots(&load(&f.binding, &f.primary), &f.binding, &f.primary)
                .contains(&real),
            "a grant that stopped resolving binds nothing inside the sandbox either"
        );
    }

    #[test]
    fn keeps_clear_of_every_other_writable_root() {
        let f = fixture();
        let (aside, parent) = extra_folder();
        let child = join(Path::new(&parent), "child");
        std::fs::create_dir(&child).unwrap();
        vet_extra_root(&f.config, &f.binding, &f.primary, &parent, &[])
            .expect("the parent is granted");
        vet_extra_root(
            &f.config,
            &f.binding,
            &f.primary,
            &parent,
            std::slice::from_ref(&parent),
        )
        .expect("granting the same root again stays idempotent");
        let err = vet_extra_root(
            &f.config,
            &f.binding,
            &f.primary,
            &child,
            std::slice::from_ref(&parent),
        )
        .expect_err("a root inside another extra root");
        assert_eq!(err.code, WorkspaceRootRefusal::OverlapsWrite);
        let err = vet_extra_root(&f.config, &f.binding, &f.primary, &parent, &[child])
            .expect_err("a root holding another extra root");
        assert_eq!(err.code, WorkspaceRootRefusal::OverlapsWrite);
        let under_temp = join(&std::env::temp_dir(), "granted-under-w4");
        std::fs::create_dir_all(&under_temp).unwrap();
        let err = vet_extra_root(&f.config, &f.binding, &f.primary, &under_temp, &[])
            .expect_err("a folder under the temp directory");
        assert_eq!(err.code, WorkspaceRootRefusal::OverlapsWrite);
        drop(aside);
    }

    #[test]
    fn extras_are_write_roots_but_not_guard_exemptions() {
        let f = fixture();
        let (_aside, extra) = extra_folder();
        let real = vet_extra_root(&f.config, &f.binding, &f.primary, &extra, &[])
            .expect("the folder is granted");
        ProjectGrantStore::new(&f.home)
            .update(&f.primary, |mut grant| {
                grant.allow_write.push(real.clone());
                grant
            })
            .expect("grant saved");
        let allow_write = ProjectGrantStore::new(&f.home)
            .grant(&f.primary)
            .expect("grant read")
            .allow_write;
        let loaded = vetted_extra_roots(
            &load(&f.binding, &f.primary),
            &f.binding,
            &f.primary,
            &allow_write,
        );
        assert!(loaded.vetted.contains(&real), "a granted root is an extra");
        assert!(
            !loaded.non_absolute.contains(&real),
            "a granted root never became a raw-access exemption"
        );
        assert!(
            !write_roots_before_extras(&f.config, &f.primary).contains(&real),
            "the extras ride outside the configured write roots"
        );
    }

    #[test]
    fn refuses_a_moved_state_root() {
        let f = fixture();
        let (_aside, moved) = extra_folder();
        let binding = binding_for(&f.home, &f.user_home, &[("REASONIX_RS_STATE_HOME", &moved)]);
        let config = load(&binding, &f.primary);
        let err = vet_extra_root(&config, &binding, &f.primary, &moved, &[])
            .expect_err("a relocated state root was offered as a workspace folder");
        assert_eq!(err.code, WorkspaceRootRefusal::Protected);
    }

    #[test]
    fn compares_file_identity_not_spelling() {
        let f = fixture();
        let hop = Builder::new().prefix("hop-").tempdir_in(".").unwrap();
        let link = hop.path().join("link");
        if symlink_dir(&f.user_home.join(".ssh"), &link) {
            let err = vet_extra_root(
                &f.config,
                &f.binding,
                &f.primary,
                &link.to_string_lossy(),
                &[],
            )
            .expect_err("a link to ~/.ssh");
            assert_eq!(err.code, WorkspaceRootRefusal::Protected);
        }
    }

    #[test]
    fn skill_store_refusal_is_its_own_identity() {
        let f = fixture();
        let skills = f.home.join(USER_SKILLS_DIR_NAME);
        std::fs::create_dir_all(skills.join("my-skill")).unwrap();
        assert_eq!(
            f.refusal_of(&skills.to_string_lossy()),
            WorkspaceRootRefusal::SkillStore
        );
        assert_eq!(
            f.refusal_of(&join(&skills, "my-skill")),
            WorkspaceRootRefusal::SkillStore
        );
        std::fs::create_dir_all(f.home.join("memory")).unwrap();
        assert_eq!(
            f.refusal_of(&join(&f.home, "memory")),
            WorkspaceRootRefusal::Protected
        );
    }

    #[test]
    fn readable_vet_leaves_out_what_only_a_writer_needs() {
        let f = fixture();
        let (_aside, extra) = extra_folder();
        let real = vet_extra_root(&f.config, &f.binding, &f.primary, &extra, &[]).expect("granted");
        // The same folder read through the grant it already holds: no
        // covered-by-primary or overlap rule applies to a read.
        assert!(
            vet_readable_root(&f.config, &f.binding, &f.primary, &real).is_ok(),
            "the granted folder still reads"
        );
        assert!(vet_readable_root(&f.config, &f.binding, &f.primary, &f.primary).is_ok());
    }

    #[test]
    fn the_shared_machine_answers_the_forbid_composition() {
        let f = fixture();
        let forbidden = forbidden_roots_for_root(&f.config, &f.binding, &f.primary);
        let keys: Vec<String> = forbidden.iter().map(|p| root_key(Path::new(p))).collect();
        let folded = cfg!(windows) || cfg!(target_os = "macos");
        let fold = |text: &str| {
            if folded {
                text.to_lowercase()
            } else {
                text.to_owned()
            }
        };
        let state = f.home.clone();
        assert!(
            keys.contains(&fold(&join(&f.home, "remote"))),
            "remote state"
        );
        assert!(
            keys.contains(&fold(&join(&state, "schedules"))),
            "schedules"
        );
        assert!(keys.contains(&fold(&join(&state, "peers"))), "peers");
        assert!(keys.contains(&fold(&join(&state, "sandbox"))), "sandbox");
    }

    #[test]
    fn ordinary_path_admits_only_volume_spellings() {
        #[cfg(not(windows))]
        assert!(ordinary_path("/tmp/x"));
        #[cfg(windows)]
        {
            assert!(ordinary_path("C:\\x"));
            assert!(ordinary_path("c:"));
            assert!(!ordinary_path("\\\\server\\share"));
            assert!(!ordinary_path("\\\\?\\C:\\x"));
            assert!(!ordinary_path("\\??\\C:\\x"));
            assert!(!ordinary_path("1:\\x"));
        }
    }

    #[test]
    fn append_unique_resolved_dedups_on_the_root_key() {
        #[cfg(not(windows))]
        {
            let base = vec!["/a".to_owned()];
            let merged = append_unique_resolved(base, &["/a/".to_owned(), "/b".to_owned()]);
            assert_eq!(merged, vec!["/a".to_owned(), "/b".to_owned()]);
        }
        #[cfg(windows)]
        {
            let base = vec!["C:\\a".to_owned()];
            let merged = append_unique_resolved(base, &["C:\\a\\".to_owned(), "C:\\b".to_owned()]);
            assert_eq!(merged, vec!["C:\\a".to_owned(), "C:\\b".to_owned()]);
        }
    }

    #[test]
    fn write_roots_before_extras_falls_back_and_expands() {
        let mut f = fixture();
        f.config.sandbox.workspace_root = String::new();
        f.config.sandbox.allow_write = vec![join(&f.home, "allowed")];
        let roots = write_roots_before_extras(&f.config, "C:\\fallback");
        assert_eq!(
            roots,
            vec!["C:\\fallback".to_owned(), join(&f.home, "allowed")]
        );
    }
}
