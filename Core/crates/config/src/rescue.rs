//! The legacy roots a rescue re-reads, and the halves of that rescue this
//! crate owns (`internal/state/migration/migration.go`:
//! `migrateLegacyMemorySources`, `copyLegacyMemoryRoot`,
//! `migrateLegacySessionSources`, `RunLegacyRescue`).
//!
//! The session store sits below this crate, so a caller hands over the import;
//! this module decides which roots a rescue reads, where each one lands, and
//! what the summary counts. `reasonix_state::rescue::RescueSummary` renders
//! the line, so only the counts travel back.

use std::io;
use std::path::{Path, PathBuf};

use crate::legacy_keyring::KeyringProbe;
use crate::paths::clean_path;
use crate::roots::{RootEnv, RootId, same_path};

/// The v0.x install directory beside the user's home (`ReasonixHomeDir`).
const LEGACY_HOME_DIR: &str = ".reasonix";

/// The instruction files a legacy root keeps beside its config.
const MEMORY_NOTE_FILES: [&str; 3] = ["REASONIX.md", "AGENTS.md", "CLAUDE.md"];

/// Why a rescue read no legacy root at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RescueDecline {
    /// A pinned home: nothing real sits beside it to import.
    IsolatedHome,
    /// A redirected state root: it did not ask for the production install.
    IsolatedState,
}

/// What a rescue pass counted, in the shape `RescueSummary` renders. The three
/// warning fields stay apart because a config refusal, a memory refusal and a
/// left-behind session are three answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RescueReport {
    /// A legacy config and credential import ran (`Result.Config != nil`).
    pub config_migrated: bool,
    /// The config import refused (`Result.ConfigErr`).
    pub config_warnings: usize,
    /// Legacy memory files copied.
    pub memory_imported: usize,
    /// Legacy memory roots that refused.
    pub memory_warnings: usize,
    /// Past sessions imported.
    pub sessions_imported: usize,
    /// Session roots that refused, plus the entries they left behind.
    pub session_warnings: usize,
    /// The decline arm; `None` when the rescue read the legacy roots.
    pub declined: Option<RescueDecline>,
}

impl RescueReport {
    /// The warning count the summary prints (`migration.go:66-77`).
    pub fn warnings(&self) -> usize {
        self.config_warnings + self.memory_warnings + self.session_warnings
    }
}

/// One legacy memory root, and the label its notice names it by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMemoryRoot {
    pub root: PathBuf,
    pub label: String,
}

/// Which completion marker pass a legacy session root belongs to: the v0.x
/// home directory, or an independent config directory (`MigrateLegacySessions`
/// versus `MigrateLegacySessionsFromConfigDir`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacySessionStore {
    Home,
    ConfigDir,
}

/// One legacy session root: what it holds, where it lands, how it is named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySessionSource {
    pub dir: PathBuf,
    pub dest: PathBuf,
    pub label: String,
    pub store: LegacySessionStore,
}

/// What one session root answered: what landed, and what was left behind.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LegacySessionPass {
    pub imported: usize,
    pub skipped: usize,
}

/// The memory destination: the state root, which owns the memory tree, the
/// project folders, and the instruction files (`MemoryUserDir`).
pub fn legacy_memory_dest(binding: &RootEnv) -> PathBuf {
    binding.dir(RootId::State)
}

/// The legacy memory roots a rescue reads: the v0.x home directory and every
/// legacy config directory, each once and never the destination itself.
pub fn legacy_memory_roots(binding: &RootEnv) -> Vec<LegacyMemoryRoot> {
    let dest = legacy_memory_dest(binding);
    let mut roots: Vec<LegacyMemoryRoot> = Vec::new();
    if let Some(home) = crate::paths::user_home_dir_in(&binding.env) {
        push_memory_root(&mut roots, &dest, home.join(LEGACY_HOME_DIR), "~/.reasonix");
    }
    for dir in legacy_config_dirs(binding) {
        let label = dir.to_string_lossy().into_owned();
        push_memory_root(&mut roots, &dest, dir, &label);
    }
    roots
}

fn push_memory_root(roots: &mut Vec<LegacyMemoryRoot>, dest: &Path, root: PathBuf, label: &str) {
    if root.as_os_str().is_empty() {
        return;
    }
    let root = clean_path(&root);
    if (!dest.as_os_str().is_empty() && same_path(&root, dest))
        || roots.iter().any(|seen| same_path(&seen.root, &root))
    {
        return;
    }
    roots.push(LegacyMemoryRoot {
        root,
        label: label.to_owned(),
    });
}

/// The directories that held a legacy user config, in load order.
fn legacy_config_dirs(binding: &RootEnv) -> Vec<PathBuf> {
    crate::workspace_roots::legacy_user_config_paths(binding)
        .iter()
        .filter_map(|path| PathBuf::from(path).parent().map(Path::to_path_buf))
        .collect()
}

/// Copies the memory a legacy install kept: the instruction files, the global
/// memory tree, and each project's memory tree. Nothing already at the
/// destination is rewritten, so a rescue that runs twice moves nothing twice.
pub fn copy_legacy_memory_root(src: &Path, dest: &Path) -> io::Result<usize> {
    if src.as_os_str().is_empty() || dest.as_os_str().is_empty() || same_path(src, dest) {
        return Ok(0);
    }
    let mut total = 0usize;
    for name in MEMORY_NOTE_FILES {
        total += copy_if_missing(&src.join(name), &dest.join(name))?;
    }
    total += copy_tree_if_missing(&src.join("memory"), &dest.join("memory"))?;
    total += copy_project_memory(src, dest)?;
    Ok(total)
}

/// Each project's memory tree, in directory order.
fn copy_project_memory(src: &Path, dest: &Path) -> io::Result<usize> {
    let mut total = 0usize;
    for slug in directory_names(&src.join("projects"))? {
        let from = src.join("projects").join(&slug).join("memory");
        let to = dest.join("projects").join(&slug).join("memory");
        total += copy_tree_if_missing(&from, &to)?;
    }
    Ok(total)
}

/// Every regular file under `src` that `dst` does not hold yet.
fn copy_tree_if_missing(src: &Path, dst: &Path) -> io::Result<usize> {
    let info = match std::fs::metadata(src) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    if !info.is_dir() {
        return copy_if_missing(src, dst);
    }
    let mut total = 0usize;
    for name in child_names(src, false)? {
        total += copy_tree_if_missing(&src.join(&name), &dst.join(&name))?;
    }
    Ok(total)
}

/// Child names in a stable order; an absent directory is no entries.
fn child_names(dir: &Path, dirs_only: bool) -> io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries.filter_map(|entry| entry.ok()) {
        if dirs_only && !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

/// Subdirectory names only: a project's memory lives in a directory, never a file.
fn directory_names(dir: &Path) -> io::Result<Vec<String>> {
    child_names(dir, true)
}

fn copy_if_missing(src: &Path, dst: &Path) -> io::Result<usize> {
    if std::fs::metadata(dst).is_ok() {
        return Ok(0);
    }
    let info = match std::fs::metadata(src) {
        Ok(info) => info,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    if !info.is_file() {
        return Ok(0);
    }
    crate::support::copy_file(src, dst)?;
    Ok(1)
}

/// The session destination: the store the running kernel reads.
fn session_dest(binding: &RootEnv) -> PathBuf {
    let state = legacy_memory_dest(binding);
    if state.as_os_str().is_empty() {
        return PathBuf::new();
    }
    state.join("sessions")
}

/// Every legacy session root a rescue reads, in the reference's order and
/// deduplicated by the pair one pass works through.
pub fn legacy_session_sources(binding: &RootEnv) -> Vec<LegacySessionSource> {
    let dest = session_dest(binding);
    if dest.as_os_str().is_empty() {
        return Vec::new();
    }
    let mut sources: Vec<LegacySessionSource> = Vec::new();
    if let Some(home) = crate::paths::user_home_dir_in(&binding.env) {
        let legacy = home.join(LEGACY_HOME_DIR);
        push_session_source(
            &mut sources,
            &dest,
            &legacy,
            "~/.reasonix/sessions",
            LegacySessionStore::Home,
        );
        push_project_sources(binding, &mut sources, &legacy);
    }
    for dir in legacy_config_dirs(binding) {
        let label = dir.join("sessions").to_string_lossy().into_owned();
        push_session_source(
            &mut sources,
            &dest,
            &dir,
            &label,
            LegacySessionStore::ConfigDir,
        );
        push_project_sources(binding, &mut sources, &dir);
    }
    // The current session directory is a source too: a config root redirected
    // before this rewrite already keeps its event logs where v2 stores them.
    push_source(
        &mut sources,
        LegacySessionSource {
            label: dest.to_string_lossy().into_owned(),
            store: LegacySessionStore::ConfigDir,
            dir: dest.clone(),
            dest,
        },
    );
    sources
}

fn push_session_source(
    sources: &mut Vec<LegacySessionSource>,
    dest: &Path,
    root: &Path,
    label: &str,
    store: LegacySessionStore,
) {
    push_source(
        sources,
        LegacySessionSource {
            dir: root.join("sessions"),
            dest: dest.to_path_buf(),
            label: label.to_owned(),
            store,
        },
    );
}

/// One legacy root's per-project session stores, in directory order.
fn push_project_sources(binding: &RootEnv, sources: &mut Vec<LegacySessionSource>, root: &Path) {
    let memory = legacy_memory_dest(binding);
    if memory.as_os_str().is_empty() || same_path(root, &memory) {
        return;
    }
    let Ok(slugs) = directory_names(&root.join("projects")) else {
        return;
    };
    for slug in slugs {
        let dir = root.join("projects").join(&slug).join("sessions");
        let label = dir.to_string_lossy().into_owned();
        push_source(
            sources,
            LegacySessionSource {
                dest: memory.join("projects").join(&slug).join("sessions"),
                label,
                dir,
                store: LegacySessionStore::ConfigDir,
            },
        );
    }
}

fn push_source(sources: &mut Vec<LegacySessionSource>, source: LegacySessionSource) {
    if source.dir.as_os_str().is_empty() {
        return;
    }
    let dir = clean_path(&source.dir);
    let dest = clean_path(&source.dest);
    if sources
        .iter()
        .any(|seen| same_path(&seen.dir, &dir) && same_path(&seen.dest, &dest))
    {
        return;
    }
    sources.push(LegacySessionSource {
        dir,
        dest,
        ..source
    });
}

/// The boot-time import: memory and sessions, declining when a pin redirected
/// either root (`migrateLegacySources`, `assembly_reuse.go:67-75`).
pub fn migrate_legacy_sources_for_root(
    binding: &RootEnv,
    import: &mut dyn FnMut(&LegacySessionSource) -> Result<LegacySessionPass, String>,
) -> RescueReport {
    let mut report = RescueReport::default();
    if !binding.pinned_home_dir().as_os_str().is_empty() {
        report.declined = Some(RescueDecline::IsolatedHome);
        return report;
    }
    if !binding.pinned_state_dir().as_os_str().is_empty() {
        report.declined = Some(RescueDecline::IsolatedState);
        return report;
    }
    import_memory_half(binding, &mut report);
    import_session_half(binding, import, &mut report);
    report
}

/// The bare `/migrate` rescue: config first, then memory, then sessions — and
/// a pinned home says so instead of silently importing nothing
/// (`RunLegacyRescue`, `migration.go:97-129`).
///
/// `notice` carries one line per half before the caller renders the summary, so
/// a long scan reads as progress instead of silence. A decline sends none: the
/// summary is the decline's whole answer.
pub fn run_legacy_rescue_for_root(
    binding: &RootEnv,
    probe: &dyn KeyringProbe,
    notice: &mut dyn FnMut(&str),
    import: &mut dyn FnMut(&LegacySessionSource) -> Result<LegacySessionPass, String>,
) -> RescueReport {
    let mut report = RescueReport::default();
    if !binding.pinned_home_dir().as_os_str().is_empty() {
        report.declined = Some(RescueDecline::IsolatedHome);
        return report;
    }
    notice("migration rescue: checking legacy config and credentials");
    match crate::migration::migrate_legacy_if_needed_for_root(binding, probe) {
        Ok(Some(_)) => report.config_migrated = true,
        Ok(None) => {}
        Err(_) => report.config_warnings += 1,
    }
    notice("migration rescue: scanning legacy memory");
    import_memory_half(binding, &mut report);
    notice("migration rescue: scanning legacy sessions");
    import_session_half(binding, import, &mut report);
    report
}

/// The memory half, counted into `report`. Each half has one implementation so
/// the order and the counting cannot reach one entry point and miss the other.
fn import_memory_half(binding: &RootEnv, report: &mut RescueReport) {
    let dest = legacy_memory_dest(binding);
    if !dest.as_os_str().is_empty() {
        for source in legacy_memory_roots(binding) {
            match copy_legacy_memory_root(&source.root, &dest) {
                Ok(copied) => report.memory_imported += copied,
                Err(_) => report.memory_warnings += 1,
            }
        }
    }
}

/// The session half: every legacy root is offered to the caller's import, which
/// owns the store this crate cannot reach.
fn import_session_half(
    binding: &RootEnv,
    import: &mut dyn FnMut(&LegacySessionSource) -> Result<LegacySessionPass, String>,
    report: &mut RescueReport,
) {
    for source in legacy_session_sources(binding) {
        match import(&source) {
            Ok(pass) => {
                report.sessions_imported += pass.imported;
                report.session_warnings += pass.skipped;
            }
            Err(_) => report.session_warnings += 1,
        }
    }
}
