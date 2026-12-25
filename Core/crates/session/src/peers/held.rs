//! The held queue (Go `peerMail`'s `held`/`order`/`resolving`/`rejected`): what
//! another session sent that this session's user has not decided, plus the two
//! bounds that keep a chatty peer from filling the screen.

use std::collections::{HashMap, HashSet};

use crate::peers::mail::peer_attribute;
use crate::peers::spool::Message;
use crate::peers::views::PeerHeldView;

/// How many messages wait at once (Go `peerHeldCap`).
pub const HELD_CAP: usize = 32;
/// How many of them one sender may have waiting (Go `peerPerSenderCap`).
pub const PER_SENDER_CAP: usize = 8;

#[derive(Debug, Default)]
pub struct HeldRegistry {
    messages: HashMap<String, Message>,
    order: Vec<String>,
    /// Ids a decision is in the middle of, so two clicks on one card cannot
    /// settle it twice.
    resolving: HashSet<String>,
    /// Rejected file names already audited, so one damaged file is one line.
    rejected: HashSet<String>,
}

impl HeldRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Arrival order, which is the order the card list shows.
    pub fn order(&self) -> &[String] {
        &self.order
    }

    pub fn contains(&self, id: &str) -> bool {
        self.messages.contains_key(id)
    }

    pub fn message(&self, id: &str) -> Option<&Message> {
        self.messages.get(id)
    }

    /// Takes one message in, and says whether it was held or refused for being
    /// over a bound.
    pub fn hold(&mut self, message: Message) -> bool {
        if self.messages.contains_key(&message.id) {
            return false;
        }
        if self.order.len() >= HELD_CAP
            || self.per_sender(&message.from.session_id) >= PER_SENDER_CAP
        {
            return false;
        }
        let id = message.id.clone();
        self.messages.insert(id.clone(), message);
        self.order.push(id);
        true
    }

    fn per_sender(&self, sender: &str) -> usize {
        self.order
            .iter()
            .filter(|id| {
                self.messages
                    .get(*id)
                    .is_some_and(|m| m.from.session_id == sender)
            })
            .count()
    }

    /// The cards the user has not decided, in arrival order. A name the sender
    /// chose is reduced where it is shown: it came from a file.
    pub fn list(&self) -> Vec<PeerHeldView> {
        self.order
            .iter()
            .filter_map(|id| self.messages.get(id))
            .map(|m| PeerHeldView {
                id: m.id.clone(),
                from_session: m.from.session_id.clone(),
                from_title: peer_attribute(&m.from.title),
                from_project: peer_attribute(&m.from.project),
                sent_at: m.sent_at.clone(),
                body: m.body.clone(),
            })
            .collect()
    }

    /// Settles a card: the message leaves the queue and its slot frees.
    pub fn take(&mut self, id: &str) -> Option<Message> {
        self.resolving.remove(id);
        let message = self.messages.remove(id)?;
        if let Some(at) = self.order.iter().position(|held| held == id) {
            self.order.remove(at);
        }
        Some(message)
    }

    /// Claims an id for one decision, and says whether this call got it.
    pub fn begin_resolve(&mut self, id: &str) -> bool {
        if !self.messages.contains_key(id) || self.resolving.contains(id) {
            return false;
        }
        self.resolving.insert(id.to_owned());
        true
    }

    pub fn end_resolve(&mut self, id: &str) {
        self.resolving.remove(id);
    }

    /// Says whether this rejected name is new, remembering it if it is.
    pub fn reject(&mut self, name: &str) -> bool {
        self.rejected.insert(name.to_owned())
    }

    /// Forgets everything: held messages belong to the address that read them,
    /// and stay in the spool for whoever opens that address next.
    pub fn reset(&mut self) {
        self.messages.clear();
        self.order.clear();
        self.resolving.clear();
        self.rejected.clear();
    }
}
