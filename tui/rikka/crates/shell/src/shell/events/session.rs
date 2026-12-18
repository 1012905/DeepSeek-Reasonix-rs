//! 会话条目：丢弃、标题、按需建项、元数据合并与提示注入。

use std::collections::BTreeMap;

use tui_model::{AdapterEvent, SessionId, SessionMeta, caps};

use crate::projection::SessionProjection;
use crate::state::{Retention, SessionEntry};

use super::super::Shell;

impl Shell {
    /// Drops every trace of a session the adapter no longer reports.
    pub(in crate::shell) fn drop_session(&mut self, session: &SessionId) {
        self.state.sessions.remove(session);
        self.attaching.remove(session);
        self.viewers.remove(session);
        self.loaders.remove(session);
        self.rewinds.remove(session);
        self.state.attention.remove_session(session);
    }

    pub(super) fn session_title(&self, session: &SessionId) -> String {
        self.state
            .sessions
            .get(session)
            .map(|entry| entry.meta.title.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| session.as_str().to_owned())
    }

    pub(super) fn ensure_entry(&mut self, session: &SessionId) -> &mut SessionEntry {
        let replay = self.state.has(caps::SESSIONS_REPLAY);
        let retention = self
            .state
            .sessions
            .get(session)
            .map(|entry| entry.retention)
            .unwrap_or(if replay {
                Retention::Summary
            } else {
                Retention::Full
            });
        let entry = self.state.sessions.ensure(session, retention);
        if entry.retention == Retention::Full && entry.projection.is_none() {
            entry.projection = Some(SessionProjection::new());
        }
        entry
    }

    pub(in crate::shell) fn upsert_meta(&mut self, meta: SessionMeta) {
        let replay = self.state.has(caps::SESSIONS_REPLAY);
        let retention = self
            .state
            .sessions
            .get(&meta.id)
            .map(|entry| entry.retention)
            .unwrap_or(if replay {
                Retention::Summary
            } else {
                Retention::Full
            });
        let entry = self.state.sessions.upsert_with(meta, retention);
        if entry.retention == Retention::Full && entry.projection.is_none() {
            entry.projection = Some(SessionProjection::new());
        }
    }

    pub(in crate::shell) fn push_notice(&mut self, session: &SessionId, code: &str) {
        if let Some(entry) = self.state.sessions.get_mut(session)
            && let Some(projection) = &mut entry.projection
        {
            let mut params = BTreeMap::new();
            params.insert("code".to_owned(), code.to_owned());
            projection.apply_event(
                &AdapterEvent::Notice {
                    session: Some(session.clone()),
                    code: code.to_owned(),
                    params,
                },
                None,
            );
        }
    }
}
