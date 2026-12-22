//! What a relocated directory says about itself (Go
//! `internal/state/storage/marker.go`).

use std::fs;
use std::io;
use std::path::Path;

use reasonix_core::fileutil;

use crate::roots::{self, RootEnv, RootId};

use super::survey::is_dir_at;

/// The file a relocated root carries at its own top, never inside a subdirectory.
pub const MARKER_NAME: &str = ".reasonix-root.json";

/// A marker says who a folder belongs to; it holds nothing worth reading.
const MARKER_PERM: u32 = 0o600;

/// A directory's claim to be one root's storage. Without it the `[storage]`
/// table is the only record a relocation leaves, and that pointer can go — a
/// config read from another profile, a reinstall, a hand-edit — while the data
/// it named sits untouched. A folder that says what it is can be pointed at
/// again; one that says nothing cannot be told from a stranger's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    pub root: RootId,
    /// Where the data was before, kept for diagnosis rather than for use.
    pub from: String,
    /// The instant the claim was written, as RFC 3339.
    pub written: String,
}

/// The marker as it sits on disk: an id this build may or may not declare.
#[derive(serde::Deserialize, serde::Serialize)]
struct Claim {
    root: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    from: String,
    #[serde(default)]
    written: String,
}

impl Claim {
    /// A marker naming a root this build does not declare is no marker at all.
    fn into_marker(self) -> Option<Marker> {
        let root = RootId::parse(&self.root)?;
        Some(Marker {
            root,
            from: self.from,
            written: self.written,
        })
    }
}

/// Answers what `dir` claims to be. Absent, unreadable, or naming a root this
/// build does not declare all answer `None`: a marker is evidence, and missing
/// evidence is not a claim.
pub fn read_marker(dir: &Path) -> Option<Marker> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    let body = fs::read(dir.join(MARKER_NAME)).ok()?;
    serde_json::from_slice::<Claim>(&body).ok()?.into_marker()
}

/// Records that `root` now lives in `dir` — where the data is rather than beside
/// the configuration, so losing one does not lose both. Written in place rather
/// than replaced atomically: there is no earlier content to protect, and a
/// half-written marker reads as no claim at all, which is the same answer an
/// absent one gives.
pub fn write_marker(dir: &Path, root: RootId, from: &str) -> io::Result<()> {
    let claim = Claim {
        root: root.as_str().to_owned(),
        from: from.to_owned(),
        written: now(),
    };
    let mut body = serde_json::to_vec_pretty(&claim).map_err(io::Error::other)?;
    body.push(b'\n');
    let path = dir.join(MARKER_NAME);
    fs::write(&path, body)?;
    fileutil::set_file_mode(&path, MARKER_PERM)
}

/// Marks the locations a configuration already chose and that carry no marker —
/// every relocation performed before this file existed. A directory it cannot
/// write is left alone: a marker is how the data is found again, never a
/// condition of reading it.
pub fn record_relocated_roots(binding: &RootEnv) {
    // The rule the relocation importers follow: a run whose roots the
    // environment redirected did not ask for the production install to be
    // written into, and this writes into the directory the data lives in.
    if !binding.pinned_home_dir().as_os_str().is_empty()
        || !binding.pinned_state_dir().as_os_str().is_empty()
    {
        return;
    }
    for id in roots::root_ids() {
        // Only a location someone chose. A root sitting where it falls back to
        // shares that directory with others, and a default home claiming to be
        // the state root is a claim nobody made.
        let dir = binding.configured_root_dir(id);
        if dir.as_os_str().is_empty() || !is_dir_at(&dir) {
            continue;
        }
        if read_marker(&dir).is_some() {
            continue;
        }
        let _ = write_marker(&dir, id, "");
    }
}

/// Whether `dir` already holds this root's own data, given the top-level `names`
/// read there. Structure answers it: the marker names the root, or — for a root
/// that declares what it owns — the folder holds those entries and nothing else.
/// A root with sole occupancy and no marker cannot be told from a stranger's
/// folder, so it is not claimed rather than guessed at.
pub fn holds_root(root: RootId, dir: &Path, names: &[String]) -> bool {
    if let Some(marker) = read_marker(dir) {
        return marker.root == root;
    }
    let owned = roots::root_owns(root);
    if owned.is_empty() {
        return false;
    }
    let mut claimed = 0usize;
    for name in names {
        if name == MARKER_NAME {
            continue;
        }
        if !owned.iter().any(|entry| entry == name) {
            return false;
        }
        claimed += 1;
    }
    claimed > 0
}

/// Names what a folder holds that the root does not own: the reason a folder is
/// refused as a target, which a person can act on by moving those entries out.
pub fn foreign_entries(root: RootId, names: &[String]) -> Vec<String> {
    let owned = roots::root_owns(root);
    names
        .iter()
        .filter(|name| name.as_str() != MARKER_NAME && !owned.iter().any(|entry| entry == *name))
        .cloned()
        .collect()
}

/// The instant a claim is written, in the shape the reference emits.
pub(crate) fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
}
