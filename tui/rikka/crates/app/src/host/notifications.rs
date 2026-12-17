//! 通知策略：焦点、当前性、去重与发送

use std::collections::BTreeSet;

use tui_model::{RequestId, SessionId, TurnId};
use tui_shell::{AppState, NotificationCandidate, NotificationKind};
use tui_terminal::TerminalSession;
use tui_ui::{Ui, t};

use crate::config;

fn notification_allowed(
    setting: config::NotificationSetting,
    focus_known: bool,
    focused: bool,
) -> bool {
    match setting {
        config::NotificationSetting::Off => false,
        config::NotificationSetting::On => focus_known && !focused,
    }
}

/// 候选到达时事件可能已经结算：发送前按当前前端状态再确认一次
/// 同一批事件里创建后立刻被 resolve/cancel 的请求、已删除的会话都不通知
fn notification_is_current(app: &AppState, candidate: &NotificationCandidate) -> bool {
    let Some(entry) = app.sessions.get(&candidate.session) else {
        return false;
    };
    match candidate.kind {
        NotificationKind::Completion | NotificationKind::Goal => true,
        NotificationKind::Request => candidate
            .request
            .as_ref()
            .is_some_and(|request| entry.pending_requests.contains_key(request)),
    }
}

/// 去重表只在会话生命周期内有效；超过阈值时丢掉已删除会话的条目，
/// 避免长时间运行后随会话增删缓慢增长
const NOTIFY_TRACK_LIMIT: usize = 1024;

fn prune_notifications(
    app: &AppState,
    turns: &mut BTreeSet<(SessionId, TurnId)>,
    requests: &mut BTreeSet<(SessionId, RequestId)>,
) {
    turns.retain(|(session, _)| app.sessions.get(session).is_some());
    requests.retain(|(session, _)| app.sessions.get(session).is_some());
}

pub(crate) fn flush_notifications(
    terminal: &mut TerminalSession,
    ui: &Ui,
    app: &AppState,
    ui_config: &config::UiConfig,
    notified_turns: &mut BTreeSet<(SessionId, TurnId)>,
    notified_requests: &mut BTreeSet<(SessionId, RequestId)>,
    pending: &mut Vec<NotificationCandidate>,
) {
    // 生命周期浮层独占前端：挂起与退出确认期间不往终端外发任何通知
    if app.suspend.is_some() || app.exit_request.is_some() {
        pending.clear();
        return;
    }
    if notified_turns.len() + notified_requests.len() > NOTIFY_TRACK_LIMIT {
        prune_notifications(app, notified_turns, notified_requests);
    }
    let focus_known = terminal.caps().focus;
    let focused = ui.focused();
    for candidate in pending.drain(..) {
        if !notification_is_current(app, &candidate) {
            continue;
        }
        if !notification_allowed(ui_config.notifications, focus_known, focused) {
            continue;
        }
        match candidate.kind {
            NotificationKind::Completion => {
                if let Some(turn) = candidate.turn.clone()
                    && !notified_turns.insert((candidate.session.clone(), turn))
                {
                    continue;
                }
            }
            NotificationKind::Request => {
                if let Some(request) = candidate.request.clone()
                    && !notified_requests.insert((candidate.session.clone(), request))
                {
                    continue;
                }
            }
            // 目标停下不按回合去重：一次停下只产生一条候选
            NotificationKind::Goal => {}
        }
        let title = match candidate.kind {
            NotificationKind::Completion => t("notify.completion"),
            NotificationKind::Request => t("notify.request"),
            NotificationKind::Goal => t("notify.goal"),
        };
        let body = if candidate.title.trim().is_empty() {
            t("notify.session").to_owned()
        } else {
            candidate.title
        };
        if let Err(error) = terminal.notify(title, &body) {
            eprintln!("agent-tui: cannot send notification: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use tui_model::{AdapterInfo, CapabilitySet, RequestKind, UiRequest};
    use tui_shell::{PendingRequest, Retention};

    use super::*;

    #[test]
    fn notification_dedupe_drops_removed_sessions() {
        let mut app = AppState::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            CapabilitySet::default(),
        );
        let live = SessionId::new("live");
        let gone = SessionId::new("gone");
        app.sessions.ensure(&live, Retention::Full);
        app.sessions.ensure(&gone, Retention::Full);
        app.sessions.remove(&gone);

        let mut turns = BTreeSet::from([
            (live.clone(), TurnId::new("t-1")),
            (gone.clone(), TurnId::new("t-2")),
        ]);
        let mut requests = BTreeSet::from([
            (live.clone(), RequestId::new("r-1")),
            (gone.clone(), RequestId::new("r-2")),
        ]);
        prune_notifications(&app, &mut turns, &mut requests);
        assert_eq!(turns.len(), 1);
        assert_eq!(requests.len(), 1);
        assert!(turns.contains(&(live.clone(), TurnId::new("t-1"))));
        assert!(requests.contains(&(live, RequestId::new("r-1"))));
    }

    #[test]
    fn notification_policy_respects_focus_and_unknown_focus() {
        use config::NotificationSetting::{Off, On};
        assert!(!notification_allowed(Off, true, false));
        assert!(!notification_allowed(Off, false, false));
        assert!(!notification_allowed(On, true, true));
        assert!(notification_allowed(On, true, false));
        assert!(!notification_allowed(On, false, false));
    }

    #[test]
    fn notify_skips_settled_requests_and_removed_sessions() {
        let mut app = AppState::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            CapabilitySet::default(),
        );
        let session = SessionId::new("s-1");
        let request = RequestId::new("r-1");
        let waiting = NotificationCandidate {
            session: session.clone(),
            kind: NotificationKind::Request,
            turn: None,
            request: Some(request.clone()),
            title: "Approve".to_owned(),
        };
        assert!(!notification_is_current(&app, &waiting), "session is gone");

        app.sessions.ensure(&session, Retention::Full);
        assert!(
            !notification_is_current(&app, &waiting),
            "request is absent"
        );
        app.sessions
            .get_mut(&session)
            .expect("session")
            .pending_requests
            .insert(
                request.clone(),
                PendingRequest {
                    request: UiRequest {
                        id: request.clone(),
                        kind: RequestKind::Approval,
                        title: "Approve".to_owned(),
                        body: String::new(),
                        options: Vec::new(),
                        custom: false,
                        fields: Vec::new(),
                        expires_at_ms: None,
                    },
                    responding: false,
                },
            );
        assert!(notification_is_current(&app, &waiting));

        app.sessions.resolve_request(&session, &request);
        assert!(!notification_is_current(&app, &waiting), "request settled");

        let completed = NotificationCandidate {
            session: session.clone(),
            kind: NotificationKind::Completion,
            turn: Some(TurnId::new("t-1")),
            request: None,
            title: "s-1".to_owned(),
        };
        assert!(notification_is_current(&app, &completed));
        app.sessions.remove(&session);
        assert!(!notification_is_current(&app, &completed));
    }
}
