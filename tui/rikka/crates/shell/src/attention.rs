//! Attention queue for parked sessions.

use tui_model::{RequestId, RequestKind, SessionId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttentionPriority {
    Approval,
    Question,
    PlanReview,
    Completion,
}

#[derive(Debug, Clone)]
pub struct AttentionItem {
    pub session: SessionId,
    pub request: Option<RequestId>,
    pub priority: AttentionPriority,
    pub title: String,
}

#[derive(Debug, Default)]
pub struct AttentionQueue {
    items: Vec<AttentionItem>,
}

impl AttentionQueue {
    pub fn push(&mut self, item: AttentionItem) {
        if let Some(request) = &item.request
            && self
                .items
                .iter()
                .any(|existing| existing.request.as_ref() == Some(request))
        {
            return;
        }
        self.items.push(item);
        self.items.sort_by_key(|item| item.priority);
    }

    pub fn remove_session(&mut self, session: &SessionId) {
        self.items.retain(|item| &item.session != session);
    }

    pub fn remove_request(&mut self, request: &RequestId) {
        self.items
            .retain(|item| item.request.as_ref() != Some(request));
    }

    pub fn pop_next(&mut self) -> Option<AttentionItem> {
        if self.items.is_empty() {
            None
        } else {
            Some(self.items.remove(0))
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &AttentionItem> {
        self.items.iter()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

pub fn priority_for_kind(kind: RequestKind) -> AttentionPriority {
    match kind {
        RequestKind::Approval => AttentionPriority::Approval,
        RequestKind::PlanReview => AttentionPriority::PlanReview,
        RequestKind::Question | RequestKind::Select | RequestKind::Confirm | RequestKind::Form => {
            AttentionPriority::Question
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(session: &str, priority: AttentionPriority) -> AttentionItem {
        AttentionItem {
            session: SessionId::new(session),
            request: None,
            priority,
            title: session.to_owned(),
        }
    }

    #[test]
    fn queue_orders_by_priority() {
        let mut queue = AttentionQueue::default();
        queue.push(item("s-1", AttentionPriority::Completion));
        let mut approval = item("s-2", AttentionPriority::Approval);
        approval.request = Some(RequestId::new("r-1"));
        queue.push(approval);
        assert_eq!(
            queue.pop_next().unwrap().priority,
            AttentionPriority::Approval
        );
        assert_eq!(queue.len(), 1);
    }

    #[test]
    fn request_items_deduplicate() {
        let mut queue = AttentionQueue::default();
        let mut item = item("s-1", AttentionPriority::Approval);
        item.request = Some(RequestId::new("r-1"));
        queue.push(item.clone());
        queue.push(item);
        assert_eq!(queue.len(), 1);
    }
}
