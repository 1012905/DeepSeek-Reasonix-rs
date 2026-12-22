//! The hub's session-tree write verbs (Go serve `hub_tree.go`,
//! `hub_viewed.go`): the pin, the viewed mark, the archive flag, the
//! transcript export, the removal, and the pin sync a window replays. The
//! store primitives live in `reasonix-state`; this seam supplies the
//! confinement that keeps a client-supplied path inside what the kernel
//! itself lists, and the typed refusal a frontend maps to one code.
//!
//! Every method here is synchronous file I/O: a frontend calls it through
//! `spawn_blocking`, never from an async context.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use reasonix_state::sessionstore::auto_archive::{archive_inactive_sessions, pin_sessions};
use reasonix_state::sessionstore::branch::set_session_rank;
use reasonix_state::sessionstore::branch::{BranchMetaError, branch_id, set_session_pinned};
use reasonix_state::sessionstore::cleanup_pending::clear_cleanup_pending;
use reasonix_state::sessionstore::composition_archive::export_native_archive;
use reasonix_state::sessionstore::eventlog::record::CreatedAt;
use reasonix_state::sessionstore::listing::{
    list_sessions, session_preview, user_messages_title_source,
};
use reasonix_state::sessionstore::recovery_archive::{
    LineageArchiveError, recovery_lineage_paths, set_session_lineage_archived,
};
use reasonix_state::sessionstore::recovery_gc::recovery_branch_covered_by_parent;
use reasonix_state::sessionstore::session::canonical_session_path;
use reasonix_state::sessionstore::session::load_session;
use reasonix_state::sessionstore::session_lease::{SessionLeaseError, SessionLeaseInfo};
use reasonix_state::sessionstore::session_move;
use reasonix_state::sessionstore::session_order::{list_session_order, mark_cleanup_pending};
use reasonix_state::sessionstore::session_removal::try_acquire_session_removal_guard;
use reasonix_state::sessionstore::session_unread::mark_session_viewed;
use reasonix_state::sessionstore::subagent_records::list_subagents_by_parent;
use reasonix_state::sessionstore::versions::session_version_paths;
use reasonix_state::store::naming;
use reasonix_state::store::{is_session_transcript_name, remove_session_artifacts, session_stem};

use crate::listing::{compare_sessions, rank_updates_for_step, session_content_mod_time};
use crate::model::{SessionMoveTo, SessionMoveToRefusal, SessionTreeRefusal};
use crate::paths::session_dir_for;
use crate::title::{TitleCache, title_source};
use crate::tree::remembered_roots;

use super::Hub;

/// One auto-name request's inputs, confined (Go `titleRequest`'s return plus
/// the message its title is generated from). The directory and name are what
/// the frontend's cache handle and the write-back key need; the frontend owns
/// the provider, so it does the generating.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTitleRequest {
    /// The session directory the transcript was confined to.
    pub dir: PathBuf,
    /// The transcript's file name, which is the sidecar key.
    pub name: String,
    /// The user message a title is generated from (Go `titleSource` applied).
    pub source: String,
    /// The transcript's content time, the cache's staleness anchor.
    pub modified_nanos: i64,
}

impl SessionTitleRequest {
    fn of(path: &Path, source: String) -> Self {
        Self {
            dir: path.parent().unwrap_or(Path::new("")).to_path_buf(),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            modified_nanos: session_content_mod_time(path).unix_nanos(),
            source,
        }
    }
}

/// What one export hands back (Go `exportSession`'s response struct): the
/// transcript basename with its extension trimmed, and the bytes rendered the
/// way Go's `string(content)` renders them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedSession {
    /// Export name offered to the user, without the `.jsonl`.
    pub name: String,
    /// Transcript bytes, or the native archive for a bound session.
    pub content: String,
}

impl Hub {
    /// Every conversation the hub lists under a remembered workspace, keyed
    /// by canonical session path (Go `listedSessionPaths`) so a path the
    /// client spells is only ever used through the value the kernel
    /// reported. A root whose listing fails contributes nothing.
    pub fn listed_session_paths(&self) -> HashMap<String, PathBuf> {
        let inputs = self.paths.tree_inputs();
        let mut out = HashMap::new();
        for root in remembered_roots(&inputs) {
            let dir = session_dir_for(&inputs.state_root, &root.dir);
            let Ok(infos) = list_session_order(&dir) else {
                continue;
            };
            for info in infos {
                out.insert(
                    canonical_session_path(&info.path),
                    PathBuf::from(&info.path),
                );
            }
        }
        out
    }

    /// Records the user's "keep this" so automatic archiving honours it (Go
    /// `pinSession`). A pin is metadata: it never blocks a run, and an
    /// unlisted transcript is refused rather than written.
    pub fn pin_session(&self, raw: &str, pinned: bool) -> Result<(), SessionTreeRefusal> {
        let path = self.listed_session(raw)?;
        set_session_pinned(&path, pinned).map_err(store_refusal)
    }

    /// Clears the unread mark of a listed conversation (Go
    /// `markSessionViewed`); one that is not unread is left as it is.
    pub fn mark_session_viewed(&self, raw: &str) -> Result<(), SessionTreeRefusal> {
        let path = self.listed_session(raw)?;
        mark_session_viewed(&path, CreatedAt::now()).map_err(store_refusal)
    }

    /// Changes a listed lineage's catalog visibility without moving or
    /// deleting anything (Go `archiveSession`). An idle pane is closed
    /// first; one whose turn state this seam cannot prove idle is refused,
    /// because a host-adopted controller exposes no turn group here.
    pub fn archive_session(&self, raw: &str, archived: bool) -> Result<(), SessionTreeRefusal> {
        let abs = resolved_transcript(raw)?;
        if let Some(holder) = self.find_session(&abs.to_string_lossy()) {
            match self.turn_controller(holder.clone()) {
                Some(turn) if !turn.running() => {
                    // A close that no longer finds the slot means another
                    // writer raced it; archiving under that is not safe.
                    self.close_runtime(&holder.0)
                        .map_err(|_| SessionTreeRefusal::Running {
                            runtime: holder.0.clone(),
                        })?;
                }
                _ => {
                    return Err(SessionTreeRefusal::Running {
                        runtime: holder.0.clone(),
                    });
                }
            }
        }
        let path = self.listed_session(&abs.to_string_lossy())?;
        let excluded = self.open_session_paths();
        let except: Vec<&str> = excluded.iter().map(String::as_str).collect();
        set_session_lineage_archived(&path.to_string_lossy(), archived, &except)
            .map_err(lineage_refusal)
    }

    /// Adds the pins a window made before the kernel kept them (Go
    /// `syncPins`). An unlisted path is dropped, not refused: it is a pin
    /// this kernel cannot vouch for. Returns how many pins the store took.
    pub fn sync_pins(&self, raws: &[String]) -> usize {
        let listed = self.listed_session_paths();
        let mut paths: Vec<PathBuf> = Vec::new();
        for raw in raws {
            let Ok(abs) = std::path::absolute(raw.trim()) else {
                continue;
            };
            if let Some(path) = listed.get(&canonical_session_path(&abs.to_string_lossy())) {
                paths.push(path.clone());
            }
        }
        let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let failures = pin_sessions(&refs);
        if !failures.is_empty() {
            tracing::warn!(
                "hub: {} of {} pin syncs refused: {}",
                failures.len(),
                paths.len(),
                store_messages(&failures)
            );
            return paths.len() - failures.len();
        }
        // Go sets `pinsSynced` only after the store took the report: a pin it
        // could not write is a pin this process does not have, and the sweep
        // that cannot say what the user wanted kept archives nothing.
        self.pins_synced.store(true, Ordering::Release);
        paths.len()
    }

    /// Whether a window has reported its pins, which is the only thing that
    /// lets an idle sweep archive anything (Go `pinsSynced`).
    pub fn pins_synced(&self) -> bool {
        self.pins_synced.load(Ordering::Acquire)
    }

    /// Archives conversations idle past `idle` under every workspace this hub
    /// lists (Go `Controller.ArchiveInactiveSessions`). Zero `idle` is the
    /// setting being off, and nothing is walked; an unreported pin list is the
    /// same answer, since the kernel cannot tell what the user wanted kept.
    /// Returns how many transcripts moved.
    ///
    /// Go holds the one conversation its controller has open. A hub publishes
    /// many runtimes, so the hold covers each session an open runtime writes —
    /// strictly the wider keep, never a narrower one.
    pub fn archive_inactive_sessions(&self, idle: Duration) -> usize {
        if idle.is_zero() || !self.pins_synced() {
            return 0;
        }
        let inputs = self.paths.tree_inputs();
        let held = self.open_session_paths();
        let now = CreatedAt::now();
        let mut archived = 0;
        for root in remembered_roots(&inputs) {
            let dir = session_dir_for(&inputs.state_root, &root.dir);
            let report = archive_inactive_sessions(
                &dir,
                now,
                idle,
                Some(&|path: &Path| {
                    held.contains(&canonical_session_path(&path.to_string_lossy()))
                }),
                None,
            );
            if !report.failures.is_empty() {
                tracing::warn!(
                    "hub: idle sweep incomplete under {}: {}",
                    dir.display(),
                    store_messages(&report.failures)
                );
            }
            archived += report.archived;
        }
        if archived > 0 {
            tracing::info!("hub: archived {archived} inactive conversations");
        }
        archived
    }

    /// Hands the shell the bytes of a listed conversation (Go
    /// `exportSession`). A session whose leading system message carries a
    /// composition binding exports the native archive instead; either way the
    /// client's directory is dropped and the hub's own listed path is read.
    pub fn export_session(&self, raw: &str) -> Result<ExportedSession, SessionTreeRefusal> {
        let path = self.listed_session(raw)?;
        // `symlink_metadata`, not `metadata`: Go's `Lstat` refuses a link the
        // listing let through rather than exporting what it points at.
        let meta = std::fs::symlink_metadata(&path).map_err(store_io_refusal)?;
        if !meta.is_file() {
            return Err(SessionTreeRefusal::NotRegular);
        }
        let spelled = path.to_string_lossy();
        let loaded = load_session(&spelled).map_err(store_io_refusal)?;
        let bytes = if loaded.composition().is_some() {
            export_native_archive(&spelled).map_err(store_io_refusal)?
        } else {
            std::fs::read(&path).map_err(store_io_refusal)?
        };
        let base = path.file_name().unwrap_or_default();
        let stem = session_stem(Path::new(base));
        Ok(ExportedSession {
            name: stem
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            content: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    /// Erases a listed conversation and the recovery copies that provably go
    /// with it (Go `removeSession`). A pane holding it is closed first, so the
    /// pane tears down its own jobs; one whose turn this seam cannot prove
    /// idle is refused. Every removal guard is taken before anything is
    /// erased, and the lead transcript goes last.
    pub fn remove_session(&self, raw: &str) -> Result<(), SessionTreeRefusal> {
        let abs = resolved_transcript(raw)?;
        let spelled = abs.to_string_lossy().into_owned();
        if let Some(holder) = self.find_session(&spelled) {
            match self.turn_controller(holder.clone()) {
                Some(turn) if !turn.running() => {
                    self.close_runtime(&holder.0)
                        .map_err(|_| SessionTreeRefusal::Running {
                            runtime: holder.0.clone(),
                        })?;
                }
                _ => {
                    return Err(SessionTreeRefusal::Running {
                        runtime: holder.0.clone(),
                    });
                }
            }
        }
        let path = self.listed_session(&spelled)?;
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        // Removing only the lead lets a covered recovery copy take its place
        // and the delete reads as having done nothing. Copies holding content
        // their parent lacks, and any a pane has open, are left alone.
        let excluded = self.open_session_paths();
        let except: Vec<&str> = excluded.iter().map(String::as_str).collect();
        let lead = path.to_string_lossy().into_owned();
        let mut paths = vec![path];
        let lineage = recovery_lineage_paths(&lead, &except).map_err(store_io_refusal)?;
        for sibling in lineage {
            if canonical_session_path(&sibling) == canonical_session_path(&lead) {
                continue;
            }
            let sibling = PathBuf::from(&sibling);
            if recovery_branch_covered_by_parent(&sibling, &dir) {
                paths.push(sibling);
            }
        }
        erase_lineage(&dir, paths)
    }

    /// Go `renameSession` (hub_title.go:60-85): the title a person typed
    /// replaces every generated projection until cleared — the sidecar
    /// entry and the branch meta's custom title move together. An empty
    /// title clears; this build generates nothing, so the preview answers
    /// again on the next read and nothing is scheduled behind the clear.
    pub fn rename_session(&self, raw: &str, title: &str) -> Result<(), SessionTreeRefusal> {
        let path = self.title_path(raw)?;
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let cache = TitleCache::new(dir);
        let trimmed = title.trim();
        let outcome = if trimmed.is_empty() {
            cache.clear_explicit(&name)
        } else {
            cache.put_explicit(&name, trimmed)
        };
        outcome.map_err(|err| SessionTreeRefusal::TitleSave(err.to_string()))
    }

    /// Go `moveSession` (session_order.go:110-153): place one conversation a
    /// step up or down in its project's list. Every rank is a sidecar write
    /// onto a path this hub lists; the direction is judged by the caller
    /// before it gets here.
    pub fn move_session(&self, raw: &str, direction: i64) -> Result<(), SessionTreeRefusal> {
        let path = self.listed_session(raw)?;
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let mut order = list_sessions(&dir).map_err(store_io_refusal)?;
        order.sort_by(compare_sessions);
        let Some(updates) = rank_updates_for_step(&order, &path.to_string_lossy(), direction)
        else {
            return Ok(());
        };
        let mut failed: Option<String> = None;
        for (target, rank) in updates {
            if let Err(err) = set_session_rank(Path::new(&target), rank) {
                failed = Some(match failed {
                    Some(prev) => format!("{prev}; {err}"),
                    None => err.to_string(),
                });
            }
        }
        failed.map_or(Ok(()), |detail| Err(SessionTreeRefusal::Store(detail)))
    }

    /// Re-homes one listed conversation into another known project (Go
    /// `moveSessionTo`): the conversation and the person's own labels
    /// travel, and the target decides everything else from then on. A
    /// conversation a window has open, or any writer holds, is refused
    /// rather than pulled out from under its work. An arrived copy whose
    /// original refused removal is a success with `original_removed`
    /// false, because the conversation is readable at the target.
    pub fn move_session_to(
        &self,
        raw: &str,
        target: &str,
    ) -> Result<SessionMoveTo, SessionMoveToRefusal> {
        let path = self.listed_session(raw).map_err(|err| match err {
            SessionTreeRefusal::BadPath => SessionMoveToRefusal::BadPath,
            SessionTreeRefusal::OutsideWorkspace => SessionMoveToRefusal::OutsideWorkspace,
            other => SessionMoveToRefusal::Store(other.to_string()),
        })?;
        let known = self
            .known_workspace_dir(target)
            .ok_or(SessionMoveToRefusal::WorkspaceUnknown)?;
        let key = canonical_session_path(&path.to_string_lossy());
        if self.open_session_paths().contains(&key) {
            return Err(SessionMoveToRefusal::OpenInWindow);
        }
        let inputs = self.paths.tree_inputs();
        let dir = session_dir_for(&inputs.state_root, &known);
        match reasonix_state::sessionstore::session_move::move_session(
            &path.to_string_lossy(),
            &dir,
            &known,
        ) {
            Ok(dst) => Ok(SessionMoveTo {
                path: dst,
                original_removed: true,
            }),
            // Go answers the copy's survival as success; the refusal rode
            // inside the error only because removal runs last.
            Err(session_move::MoveSessionError::SourceNotRemoved { path, .. }) => {
                Ok(SessionMoveTo {
                    path,
                    original_removed: false,
                })
            }
            Err(session_move::MoveSessionError::WorkspaceBound) => {
                Err(SessionMoveToRefusal::WorkspaceBound)
            }
            Err(session_move::MoveSessionError::SameFolder) => {
                Err(SessionMoveToRefusal::SameProject)
            }
            Err(session_move::MoveSessionError::Held(SessionLeaseError::Held { info, .. })) => {
                Err(match holder_of(info.as_ref()) {
                    Some((pid, host)) => SessionMoveToRefusal::HeldBy { pid, host },
                    None => SessionMoveToRefusal::Held,
                })
            }
            Err(session_move::MoveSessionError::Held(SessionLeaseError::HeldBare)) => {
                Err(SessionMoveToRefusal::Held)
            }
            Err(session_move::MoveSessionError::DisplayDamaged) => {
                Err(SessionMoveToRefusal::Unreadable)
            }
            // Go carries the joined sentinel and its causes to writeErr;
            // the rollback already happened in the store seam.
            Err(err) => {
                let mut detail = err.to_string();
                if let session_move::MoveSessionError::NotVerified(cause) = &err
                    && !cause.is_empty()
                {
                    detail = format!("{detail}: {cause}");
                }
                Err(SessionMoveToRefusal::Store(detail))
            }
        }
    }

    /// The declared project root the request names, if any (Go
    /// `knownWorkspaceDir`): the text is compared only against roots this
    /// hub already knows and never handed to the file system.
    fn known_workspace_dir(&self, target: &str) -> Option<String> {
        let abs = std::path::absolute(target.trim()).ok()?;
        remembered_roots(&self.paths.tree_inputs())
            .into_iter()
            .map(|root| root.dir)
            .find(|dir| *dir == abs.to_string_lossy())
    }

    /// The listed path a client path resolves to: trimmed, absolutised, a
    /// transcript name, and one the hub lists. Go applies the last two
    /// checks here and only the name check to the archive verb.
    fn listed_session(&self, raw: &str) -> Result<PathBuf, SessionTreeRefusal> {
        let abs = resolved_transcript(raw)?;
        self.listed_session_paths()
            .get(&canonical_session_path(&abs.to_string_lossy()))
            .cloned()
            .ok_or(SessionTreeRefusal::OutsideWorkspace)
    }

    /// Canonical keys of the transcripts an open runtime is writing (Go
    /// `Hub.openSessions`), which a lineage archive must leave alone.
    fn open_session_paths(&self) -> Vec<String> {
        self.runtimes()
            .iter()
            .map(|rt| canonical_session_path(&rt.session_path))
            .filter(|key| !key.is_empty())
            .collect()
    }

    /// The confined transcript and the message a title is generated from
    /// (Go `autoNameSession` past `titleRequest`, over
    /// `UserMessagesTitleSource`). An empty `source` is not a refusal here:
    /// it is the session having no user message, which the caller answers
    /// `session.title_no_message`.
    pub fn auto_name_source(&self, raw: &str) -> Result<SessionTitleRequest, SessionTreeRefusal> {
        let path = self.title_path(raw)?;
        let source = user_messages_title_source(&path).map_err(store_io_refusal)?;
        Ok(SessionTitleRequest::of(&path, source))
    }

    /// Go `resumeAutomaticTitle`, decided where the cache and the transcript
    /// live. After a rename cleared an explicit title a generated one is owed
    /// only when the session has a message to title and the cache holds
    /// nothing that still answers for that message: a matching sidecar entry
    /// costs no call, and an empty session never earns one.
    pub fn automatic_title_resume(&self, raw: &str) -> Option<SessionTitleRequest> {
        let path = self.title_path(raw).ok()?;
        let (first, _) = session_preview(&path);
        let source = title_source(&first);
        if source.is_empty() {
            return None;
        }
        let dir = path.parent()?.to_path_buf();
        let name = path.file_name()?.to_string_lossy().into_owned();
        let modified_nanos = session_content_mod_time(&path).unix_nanos();
        if TitleCache::new(&dir)
            .snapshot()
            .display(&name, &source, modified_nanos, "")
            .is_empty()
        {
            return Some(SessionTitleRequest {
                dir,
                name,
                source,
                modified_nanos,
            });
        }
        None
    }

    /// Go `titleRequest` (hub_title.go:18-58): the request names a
    /// transcript by its listing path — a session transcript name whose
    /// parent is exactly a session root this hub remembers, then confined by
    /// the symlink evaluation the read side walks. Unlike the write verbs
    /// above this does not require the hub to list the conversation.
    fn title_path(&self, raw: &str) -> Result<PathBuf, SessionTreeRefusal> {
        let trimmed = raw.trim();
        let Ok(requested) = std::path::absolute(trimmed) else {
            return Err(SessionTreeRefusal::BadPath);
        };
        let Some(name) = requested.file_name() else {
            return Err(SessionTreeRefusal::BadPath);
        };
        if !is_session_transcript_name(name) {
            return Err(SessionTreeRefusal::BadPath);
        }
        let inputs = self.paths.tree_inputs();
        for root in remembered_roots(&inputs) {
            // Go Abs-cleans the remembered dir before the exact-parent test
            // (hub_title.go:35); the listing path arrives Abs-cleaned too,
            // and a remembered root can still carry `..` segments.
            let dir = std::path::absolute(session_dir_for(&inputs.state_root, &root.dir))
                .map_err(|err| SessionTreeRefusal::Store(err.to_string()))?;
            if requested.parent() != Some(dir.as_path()) {
                continue;
            }
            let path = dir.join(name);
            let resolved = std::fs::canonicalize(&path)
                .map_err(|err| SessionTreeRefusal::Missing(err.to_string()))?;
            let physical_dir = std::fs::canonicalize(&dir)
                .map_err(|err| SessionTreeRefusal::Store(err.to_string()))?;
            if !resolved.starts_with(&physical_dir)
                || resolved.parent() != Some(physical_dir.as_path())
            {
                return Err(SessionTreeRefusal::OutsideWorkspace);
            }
            return Ok(path);
        }
        Err(SessionTreeRefusal::OutsideWorkspace)
    }
}

/// Trim and absolutise a client path, keeping only a session transcript
/// (Go's `filepath.Abs` beside `store.IsSessionTranscriptName`).
fn resolved_transcript(raw: &str) -> Result<PathBuf, SessionTreeRefusal> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SessionTreeRefusal::BadPath);
    }
    let Ok(abs) = std::path::absolute(trimmed) else {
        return Err(SessionTreeRefusal::BadPath);
    };
    if !abs.file_name().is_some_and(is_session_transcript_name) {
        return Err(SessionTreeRefusal::BadPath);
    }
    Ok(abs)
}

/// The store's own words for a refused sidecar write; the refusal variant,
/// not this text, is what a caller branches on.
fn store_refusal(err: BranchMetaError) -> SessionTreeRefusal {
    SessionTreeRefusal::Store(err.to_string())
}

fn lineage_refusal(err: LineageArchiveError) -> SessionTreeRefusal {
    SessionTreeRefusal::Store(err.to_string())
}

/// A read the store or the filesystem refused. Go answers each of these with
/// `writeErr`; the variant is what the caller branches on, not this text.
fn store_io_refusal<E: std::fmt::Display>(err: E) -> SessionTreeRefusal {
    SessionTreeRefusal::Store(err.to_string())
}

fn store_messages(errors: &[BranchMetaError]) -> String {
    errors
        .iter()
        .map(|err| err.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

/// Takes every removal guard before erasing anything, then erases backward so
/// the lead transcript goes last (Go's `acquireRemovalGuard` loop plus
/// `slices.Backward`). A guard held by another writer refuses with the whole
/// lineage intact.
fn erase_lineage(dir: &Path, mut paths: Vec<PathBuf>) -> Result<(), SessionTreeRefusal> {
    let mut guards = Vec::with_capacity(paths.len());
    for path in &paths {
        match try_acquire_session_removal_guard(&path.to_string_lossy()) {
            Ok(guard) => guards.push(guard),
            Err(err) => {
                for taken in guards {
                    taken.release();
                }
                return Err(lease_refusal(err));
            }
        }
    }
    let mut remaining = paths.drain(..).zip(guards).rev();
    while let Some((path, guard)) = remaining.next() {
        if let Err(err) = erase_session_files(dir, &path) {
            guard.release();
            for (_left, taken) in remaining {
                taken.release();
            }
            return Err(SessionTreeRefusal::Store(err.to_string()));
        }
        if let Err(err) = guard.remove_sidecars_and_release() {
            // The conversation is already gone; surviving lock files are
            // stale bookkeeping, not a failed delete.
            tracing::warn!(
                "serve: session removed, lock files survived: {} ({err})",
                path.display()
            );
        }
    }
    Ok(())
}

/// Go `removeSessionFiles` (serve.go:901): the marker hides the conversation
/// first, so a sweep that dies halfway is one act a later reconcile finishes
/// rather than a transcript neither present nor gone. Bytes still held are
/// logged, not an error; only the marker's own failure is.
fn erase_session_files(dir: &Path, path: &Path) -> io::Result<()> {
    let text = path.to_string_lossy().into_owned();
    mark_cleanup_pending(&text, "remove")?;
    let mut held: Vec<io::Error> = Vec::new();
    let no_extras: &[&Path] = &[];
    if let Err(err) = remove_session_artifacts(path, no_extras) {
        held.push(io::Error::other(err));
    }
    for version in session_version_paths(&text) {
        if let Err(err) = erase_session_files(dir, Path::new(&version)) {
            held.push(err);
        }
    }
    match list_subagents_by_parent(dir, &branch_id(&text)) {
        Ok(artifacts) => {
            for artifact in artifacts {
                if let Err(err) =
                    remove_session_artifacts(&artifact.session_path, &[&artifact.meta_path])
                {
                    held.push(io::Error::other(err));
                }
            }
        }
        Err(err) => held.push(err),
    }
    let jobs = naming::session_jobs_dir(path);
    if !jobs.as_os_str().is_empty()
        && let Err(err) = std::fs::remove_dir_all(&jobs)
        && err.kind() != io::ErrorKind::NotFound
    {
        held.push(err);
    }
    if !held.is_empty() {
        tracing::warn!(
            "serve: session hidden, artifacts still held; cleanup stays pending: {}",
            store_joined(&held)
        );
        return Ok(());
    }
    clear_cleanup_pending(&text)
}

/// Go `sessionHolder` beside `acquireRemovalGuard`'s two refusals: a lease
/// this process holds means a write is in flight here, which is a different
/// cause carrying a different code.
fn lease_refusal(err: SessionLeaseError) -> SessionTreeRefusal {
    match err {
        SessionLeaseError::Held { info, .. } => match holder_of(info.as_ref()) {
            Some((pid, host)) => SessionTreeRefusal::InUseBy { pid, host },
            None => SessionTreeRefusal::InUse,
        },
        other => SessionTreeRefusal::Store(other.to_string()),
    }
}

fn holder_of(info: Option<&SessionLeaseInfo>) -> Option<(i64, String)> {
    let info = info?;
    (info.pid != 0 && info.pid != i64::from(std::process::id()))
        .then(|| (info.pid, info.hostname.clone()))
}

fn store_joined(errors: &[io::Error]) -> String {
    errors
        .iter()
        .map(|err| err.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}
