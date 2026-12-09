//! The `[peers]` section: messages between sessions of one user on one machine
//! (peers_config.go:11-34).
//!
//! Every switch here is the user file alone: a repository cannot publish this
//! session, hand a task to another project, or widen the approval bypass.

use serde::Deserialize;

/// Built-in depth ceiling for chained dispatches (default 1: a dispatched
/// session cannot dispatch further).
pub const DEFAULT_MAX_DISPATCH_DEPTH: i64 = 1;
/// Built-in open dispatched-session ceiling.
pub const DEFAULT_MAX_DISPATCHED_SESSIONS: i64 = 8;

/// `[peers]`: the inter-session messaging switches.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PeersSection {
    /// Publish this session to its peers and read its own spool.
    pub enabled: bool,
    /// Give the model a tool that hands a task to a session in another project.
    pub dispatch: bool,
    /// Projects whose sessions take a message without the approval card.
    pub release_projects: Vec<String>,
    /// How many sessions deep a dispatch may chain; 0 removes the ceiling.
    pub max_dispatch_depth: i64,
    /// How many open dispatched sessions one session may have at once; 0 for no
    /// ceiling.
    pub max_dispatched_sessions: i64,
    /// Let open_projects add folders inside the asking session's own workspace
    /// without the card.
    pub open_nested: bool,
}

impl Default for PeersSection {
    fn default() -> Self {
        // defaultPeers() (peers_config.go:36-38): enabled and dispatch on, the
        // two ceilings at their built-in values.
        Self {
            enabled: true,
            dispatch: true,
            release_projects: Vec::new(),
            max_dispatch_depth: DEFAULT_MAX_DISPATCH_DEPTH,
            max_dispatched_sessions: DEFAULT_MAX_DISPATCHED_SESSIONS,
            open_nested: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_MAX_DISPATCH_DEPTH, DEFAULT_MAX_DISPATCHED_SESSIONS, PeersSection};

    #[test]
    fn built_in_defaults_match_default_peers() {
        let peers = PeersSection::default();
        assert!(peers.enabled);
        assert!(peers.dispatch);
        assert!(peers.release_projects.is_empty());
        assert_eq!(peers.max_dispatch_depth, DEFAULT_MAX_DISPATCH_DEPTH);
        assert_eq!(
            peers.max_dispatched_sessions,
            DEFAULT_MAX_DISPATCHED_SESSIONS
        );
        assert!(!peers.open_nested);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let peers: PeersSection = toml::from_str(
            r#"
enabled = false
dispatch = false
release_projects = ["svc-a"]
max_dispatch_depth = 0
max_dispatched_sessions = 4
open_nested = true
"#,
        )
        .expect("peers document decodes");
        assert!(!peers.enabled);
        assert!(!peers.dispatch);
        assert_eq!(peers.release_projects, vec!["svc-a".to_owned()]);
        assert_eq!(peers.max_dispatch_depth, 0);
        assert_eq!(peers.max_dispatched_sessions, 4);
        assert!(peers.open_nested);
    }
}
