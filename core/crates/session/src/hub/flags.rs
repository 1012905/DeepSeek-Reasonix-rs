//! The hub's session-tree write verbs (Go serve `hub_tree.go`,
//! `hub_viewed.go`): the pin, the viewed mark, the archive flag, and the pin
//! sync a window replays. The store primitives live in `reasonix-state`;
//! this seam supplies the confinement that keeps a client-supplied path
//! inside what the kernel itself lists, and the typed refusal a frontend
//! maps to one code.
//!
//! Every method here is synchronous file I/O: a frontend calls it through
//! `spawn_blocking`, never from an async context.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use reasonix_state::sessionstore::auto_archive::pin_sessions;
use reasonix_state::sessionstore::branch::{BranchMetaError, set_session_pinned};
use reasonix_state::sessionstore::eventlog::record::CreatedAt;
use reasonix_state::sessionstore::recovery_archive::{
    LineageArchiveError, set_session_lineage_archived,
};
use reasonix_state::sessionstore::session::canonical_session_path;
use reasonix_state::sessionstore::session_order::list_session_order;
use reasonix_state::sessionstore::session_unread::mark_session_viewed;
use reasonix_state::store::is_session_transcript_name;

use crate::model::SessionTreeRefusal;
use crate::paths::session_dir_for;
use crate::tree::remembered_roots;

use super::Hub;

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
        }
        paths.len() - failures.len()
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

fn store_messages(errors: &[BranchMetaError]) -> String {
    errors
        .iter()
        .map(|err| err.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}
