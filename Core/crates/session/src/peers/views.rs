//! The shell-facing views of the peer family (Go `control/peer_settings.go`'s
//! settings row and `PeerHeld`): what the panel shows, and the empty-state rule
//! that an absent list is `[]` and never `null`.

use serde::{Deserialize, Serialize};

use reasonix_tools::builtin::peer::{PeerReceipt, PeerView};

use crate::peers::threads::PeerThread;

/// The `[peers]` switches as the user's file states them, carried into the
/// session side so a view can be built without reaching `reasonix-config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PeerSwitches {
    pub enabled: bool,
    pub dispatch: bool,
    pub release_projects: Vec<String>,
    pub max_dispatch_depth: i64,
    pub max_dispatched_sessions: i64,
    pub open_nested: bool,
}

impl Default for PeerSwitches {
    fn default() -> Self {
        Self {
            enabled: true,
            dispatch: true,
            release_projects: Vec::new(),
            max_dispatch_depth: 1,
            max_dispatched_sessions: 8,
            open_nested: false,
        }
    }
}

/// One released project: the path the user saved, and the name the panel prints
/// beside it (Go `PeerProjectRow`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PeerProject {
    pub path: String,
    pub name: String,
}

/// The peers block of the settings sheet (Go `peersSettings`). `available` is
/// whether this session has a spool at all and `pending` whether what it runs
/// differs from what the file now says; neither is a constant the shell could
/// invent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PeersSettings {
    pub enabled: bool,
    pub dispatch: bool,
    pub release_projects: Vec<PeerProject>,
    pub max_dispatch_depth: i64,
    pub max_dispatched_sessions: i64,
    pub open_nested: bool,
    pub path: String,
    pub applies: String,
    pub pending: bool,
    pub available: bool,
}

/// One message waiting for this session's user (Go `control.PeerHeld`). Nothing
/// in it reaches the model until the user approves it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerHeldView {
    pub id: String,
    pub from_session: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from_title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from_project: String,
    pub sent_at: String,
    pub body: String,
}

/// Another session this one can write to (Go `control.PeerView`). The tools'
/// own [`PeerView`] carries no wire identity — the panel's rows are declared
/// here, where the shell's names are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRow {
    pub key: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
}

impl From<&PeerView> for PeerRow {
    fn from(p: &PeerView) -> Self {
        Self {
            key: p.key.clone(),
            title: p.title.clone(),
            project: p.project.clone(),
        }
    }
}

/// Says a message reached the receiver's spool, not that it was read (Go
/// `tool.PeerReceipt`). The tools return prose; this is what a panel shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerReceiptView {
    pub id: String,
    pub to: PeerRow,
}

impl From<&PeerReceipt> for PeerReceiptView {
    fn from(r: &PeerReceipt) -> Self {
        Self {
            id: r.id.clone(),
            to: PeerRow::from(&r.to),
        }
    }
}

/// The peer panel's whole payload (Go's `peers` state event): who is listening,
/// what waits, and where each conversation stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PeersState {
    pub enabled: bool,
    pub peers: Vec<PeerRow>,
    pub held: Vec<PeerHeldView>,
    pub threads: Vec<PeerThread>,
}

impl PeersState {
    /// An empty list is `[]`, never `null`: the shell renders a row set, and a
    /// missing one would read as "not yet known".
    pub fn empty() -> Self {
        Self {
            enabled: false,
            peers: Vec::new(),
            held: Vec::new(),
            threads: Vec::new(),
        }
    }
}

/// The settings row for one user file. `running` is what this session actually
/// applied — `(enabled, dispatch)`, or `None` while no spool was ever opened —
/// and `available` says whether the session has a spool folder to read.
pub fn peers_settings_view(
    switches: &PeerSwitches,
    path: &str,
    running: Option<(bool, bool)>,
    available: bool,
) -> PeersSettings {
    PeersSettings {
        enabled: switches.enabled,
        // Go's `PeersDispatch()` is the conjunction: a disabled peer family
        // cannot dispatch whatever its own switch says.
        dispatch: switches.enabled && switches.dispatch,
        release_projects: switches
            .release_projects
            .iter()
            .map(|p| PeerProject {
                name: base_name(p),
                path: p.clone(),
            })
            .collect(),
        // A ceiling taken out of the file reads as removed, not as a limit.
        max_dispatch_depth: switches.max_dispatch_depth.max(0),
        max_dispatched_sessions: switches.max_dispatched_sessions.max(0),
        open_nested: switches.open_nested,
        path: path.to_owned(),
        applies: "next_turn".to_owned(),
        pending: available
            && running.is_some_and(|(enabled, dispatch)| {
                enabled != switches.enabled || dispatch != switches.dispatch
            }),
        available,
    }
}

/// The last path element, with separators trimmed (Go `baseName`).
pub fn base_name(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(at) => trimmed[at + 1..].to_owned(),
        None => trimmed.to_owned(),
    }
}
