//! The record a move leaves in the home root, so an interrupted one can be
//! finished rather than guessed at (Go `move.go`'s journal half).
//!
//! Home is the one root a move never touches, which is why the record lives
//! there: it has to survive the relocation it describes.

use std::fs;
use std::io;
use std::path::PathBuf;

use reasonix_core::fileutil;
use serde::{Deserialize, Serialize};

use crate::roots::{RootEnv, RootId};

use super::marker::now;

/// The journal's name in the home root (`move.go:490`).
const JOURNAL_NAME: &str = "storage-move.json";

/// The journal is a pointer into the user's configuration; it stays 0600.
const JOURNAL_PERM: u32 = 0o600;

/// Where a move got to (`move.go:25-34`). The order is the guarantee: anything
/// before `Committed` can be abandoned and leaves the runtime on its original
/// data; from `Committed` on there is only retry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Copying,
    Verifying,
    Committed,
    Done,
    /// The whole of a move whose target already held the data.
    Adopting,
    /// A phase this build does not name. Go keeps any unfinished string as a
    /// live claim, and dropping the claim would strand a target its copy is
    /// already sitting in.
    Unrecorded,
}

impl Phase {
    /// The wire spelling the reference writes (`move.go:27-33`).
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Copying => "copying",
            Phase::Verifying => "verifying",
            Phase::Committed => "committed",
            Phase::Done => "done",
            Phase::Adopting => "adopting",
            Phase::Unrecorded => "",
        }
    }

    /// "" and "done" end the claim (`PendingMove`, `move.go:530`); everything
    /// else keeps it, whatever it was called.
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "copying" => Some(Self::Copying),
            "verifying" => Some(Self::Verifying),
            "committed" => Some(Self::Committed),
            "adopting" => Some(Self::Adopting),
            other if !other.is_empty() && other != "done" => Some(Self::Unrecorded),
            _ => None,
        }
    }
}

/// What an interrupted move said it was doing (`Journal`, `move.go:39-46`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journal {
    pub root: RootId,
    pub from: PathBuf,
    pub to: PathBuf,
    pub phase: Phase,
    /// RFC 3339, the shape `time.Time` marshals to.
    pub started: String,
    pub updated: String,
}

/// The journal as it sits on disk: one shape, every key always present.
#[derive(Debug, Serialize, Deserialize)]
struct Record {
    root: String,
    from: String,
    to: String,
    phase: String,
    started: String,
    updated: String,
}

impl Record {
    fn of(journal: &Journal) -> Self {
        Record {
            root: journal.root.as_str().to_owned(),
            from: journal.from.to_string_lossy().into_owned(),
            to: journal.to.to_string_lossy().into_owned(),
            phase: journal.phase.as_str().to_owned(),
            started: journal.started.clone(),
            updated: journal.updated.clone(),
        }
    }

    /// A record naming a root this build does not declare claims nothing, the
    /// same reading `marker.rs` gives an undeclared marker.
    fn into_pending(self) -> Option<Journal> {
        let root = RootId::parse(&self.root)?;
        let phase = Phase::parse(&self.phase)?;
        Some(Journal {
            root,
            from: PathBuf::from(self.from),
            to: PathBuf::from(self.to),
            phase,
            started: self.started,
            updated: self.updated,
        })
    }
}

/// `journalPath` (`move.go:485`): empty home resolves to nowhere, and a move
/// with nowhere to record itself refuses rather than writing blind.
fn journal_path(binding: &RootEnv) -> Option<PathBuf> {
    let home = binding.dir(RootId::Home);
    (!home.as_os_str().is_empty()).then(|| home.join(JOURNAL_NAME))
}

/// Records where the move got to, stamped with the moment of the write
/// (`writeJournal`, `move.go:493`).
pub(super) fn write_journal(binding: &RootEnv, journal: &mut Journal) -> io::Result<()> {
    let path = journal_path(binding)
        .ok_or_else(|| io::Error::other("storage: nowhere to record the move"))?;
    journal.updated = now();
    let record = Record::of(journal);
    let mut body = serde_json::to_vec_pretty(&record).map_err(io::Error::other)?;
    body.push(b'\n');
    fileutil::atomic_write_file(&path, &body, JOURNAL_PERM)
}

/// Drops the record once the move is fully done (`clearJournal`, `move.go:506`).
/// A move that kept its source — written-to, or undeleletable — is done in the
/// journal's own eyes but leaves the record behind stamped `Done`.
pub(super) fn clear_journal(binding: &RootEnv) -> io::Result<()> {
    match journal_path(binding) {
        Some(path) => fileutil::remove(&path),
        None => Ok(()),
    }
}

/// A move that did not reach done (`PendingMove`, `move.go:520`), so a launch
/// can finish or report it instead of leaving two half-populated folders with
/// no account of which is live.
pub fn pending_move(binding: &RootEnv) -> Option<Journal> {
    let path = journal_path(binding)?;
    let body = fs::read(path).ok()?;
    serde_json::from_slice::<Record>(&body).ok()?.into_pending()
}
