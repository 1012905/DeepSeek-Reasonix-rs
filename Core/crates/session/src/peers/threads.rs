//! The thread trail (Go `control/peer_threads.go`): where a conversation with
//! one other session stands, read off the audit records both sides write and
//! never off any message's words.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::peers::spool::{AuditRecord, Decision, parse_at};

/// Where one peer conversation stands (Go `PeerThreadState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PeerThreadState {
    /// My last message is still in the other session's inbox.
    Waiting,
    /// Its user took my last message and has not answered.
    Working,
    /// It wrote to me after my last message.
    Replied,
    /// Its user refused my last message.
    Declined,
}

/// One session this one has sent to, and where that stands (Go `PeerThread`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeerThread {
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub session_path: String,
    pub state: PeerThreadState,
    pub since: String,
    pub message_id: String,
}

/// Folds the trail into one thread per session `self_key` wrote to, newest
/// thread first. A session that was never written to is not a thread: the trail
/// records sends, so an unanswered peer with no send is indistinguishable from
/// one that never existed.
pub fn threads_from(self_key: &str, trail: &[AuditRecord]) -> Vec<PeerThread> {
    if self_key.is_empty() {
        return Vec::new();
    }
    // Insertion order is the order of the first send, which breaks a tie in the
    // newest-first sort below without depending on a map's.
    let mut sent: Vec<(String, String, DateTime<Utc>)> = Vec::new();
    for r in trail {
        if r.decision != Decision::Sent || r.sender != self_key {
            continue;
        }
        let Some(at) = parse_at(&r.at) else { continue };
        match sent.iter_mut().find(|(peer, _, _)| *peer == r.receiver) {
            Some(entry) if at < entry.2 => {}
            Some(entry) => {
                entry.1 = r.id.clone();
                entry.2 = at;
            }
            None => sent.push((r.receiver.clone(), r.id.clone(), at)),
        }
    }

    let mut out: Vec<PeerThread> = Vec::new();
    for (peer, id, at) in &sent {
        let mut thread = PeerThread {
            key: peer.clone(),
            title: String::new(),
            project: String::new(),
            session_path: String::new(),
            state: PeerThreadState::Waiting,
            since: rfc3339(*at),
            message_id: id.clone(),
        };
        for r in trail {
            let Some(recorded) = parse_at(&r.at) else {
                continue;
            };
            if r.receiver == *peer && r.sender == self_key && r.id == *id {
                match r.decision {
                    Decision::Approved | Decision::Released => {
                        thread.state = PeerThreadState::Working;
                        thread.since = rfc3339(recorded);
                    }
                    Decision::Denied => {
                        thread.state = PeerThreadState::Declined;
                        thread.since = rfc3339(recorded);
                    }
                    _ => {}
                }
            } else if r.receiver == self_key
                && r.sender == *peer
                && recorded > *at
                && r.decision == Decision::Held
            {
                thread.state = PeerThreadState::Replied;
                thread.since = rfc3339(recorded);
            }
        }
        out.push(thread);
    }
    // `sort_by` is stable, so equal `since` keeps first-send order.
    out.sort_by(|a, b| {
        let (left, right) = (parse_at(&a.since), parse_at(&b.since));
        right.cmp(&left)
    });
    out
}

fn rfc3339(at: DateTime<Utc>) -> String {
    use chrono::SecondsFormat;
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}
