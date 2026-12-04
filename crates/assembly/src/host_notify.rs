//! The notification sink (host.md §6.5): wraps every per-runtime live answer,
//! forwarding the stream untouched and mirroring the few attention events the
//! window asks to be told about. The settings are asked again on every emit,
//! so a runtime built while notifications were off still delivers once they
//! are turned on.
//!
//! The platform sender and the enrolled-phone link live with their slices;
//! this machine owns the wrap, the switch read and the event selection.

use std::sync::Arc;

use reasonix_serve::sink::{AuditForwarder, Event, Sink};

const TURN_DONE: &str = "turn_done";
const APPROVAL_REQUEST: &str = "approval_request";
const ASK_REQUEST: &str = "ask_request";

/// The switches the sink reads live, mirroring the `[notifications]` section.
/// The config model is above this crate's layer, so the answer is handed in
/// rather than a cached copy of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NoticePrefs {
    pub enabled: bool,
    pub turn_done: bool,
    pub approval_request: bool,
    pub ask_request: bool,
    pub sound: bool,
}

/// Why a notice was raised; the message wording is the i18n layer's job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    TurnDone { failed: bool },
    Approval,
    Ask,
}

/// One attention event handed to the platform notifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
}

/// Delivers a notice without owning event routing. A sender that can also
/// play a short audible cue overrides [`NoticeSender::chime`], so the sound
/// does not depend on the system notification settings.
pub trait NoticeSender: Send + Sync {
    fn send(&self, notice: Notice);

    fn chime(&self) {}
}

/// The wrapped sink: inner receives the whole stream; the sender receives
/// only the mirrored attention events.
pub struct NotifySink {
    forwarder: AuditForwarder,
    sender: Option<Arc<dyn NoticeSender>>,
    prefs: Arc<dyn Fn() -> NoticePrefs + Send + Sync>,
}

impl NotifySink {
    /// Wraps an existing sink with best-effort notification delivery. A
    /// `None` sender leaves the mirroring silent while the stream still flows.
    pub fn wrap(
        inner: Arc<dyn Sink>,
        sender: Option<Arc<dyn NoticeSender>>,
        prefs: Arc<dyn Fn() -> NoticePrefs + Send + Sync>,
    ) -> Arc<dyn Sink> {
        Arc::new(Self {
            forwarder: AuditForwarder::new(inner),
            sender,
            prefs,
        })
    }

    fn mirror(&self, event: &Event) {
        let Some(sender) = &self.sender else {
            return;
        };
        let prefs = (self.prefs)();
        let kind = match event.kind.as_str() {
            TURN_DONE if prefs.turn_done => Some(NoticeKind::TurnDone {
                failed: !event.err.is_empty(),
            }),
            APPROVAL_REQUEST if prefs.approval_request => Some(NoticeKind::Approval),
            ASK_REQUEST if prefs.ask_request => Some(NoticeKind::Ask),
            _ => None,
        };
        let Some(kind) = kind else {
            return;
        };
        if prefs.enabled {
            sender.send(Notice { kind });
        }
        if prefs.sound {
            sender.chime();
        }
    }
}

impl Sink for NotifySink {
    fn emit(&self, event: Event) {
        // Forward first: the notice is a side effect of the stream and must
        // never come between an event and the frontend rendering it.
        self.forwarder.inner.emit(event.clone());
        self.mirror(&event);
    }

    fn record_turn_completion(&self) {
        self.forwarder.record_turn_completion();
    }

    fn record_memory_recall(&self, a: reasonix_serve::sink::MemoryRecallAudit) {
        self.forwarder.record_memory_recall(a);
    }

    fn record_delegation_audit(&self, a: reasonix_serve::sink::DelegationAudit) {
        self.forwarder.record_delegation_audit(a);
    }

    fn record_workspace_mutation(&self, m: reasonix_serve::sink::WorkspaceMutation) {
        self.forwarder.record_workspace_mutation(m);
    }

    fn record_run_budget(&self, s: reasonix_serve::sink::RunBudgetSample) {
        self.forwarder.record_run_budget(s);
    }

    fn capture_usage_scope(&self) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        self.forwarder.capture_usage_scope()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Recorder {
        events: Mutex<Vec<Event>>,
    }

    impl Recorder {
        fn shared() -> Arc<Self> {
            Arc::new(Self {
                events: Mutex::new(Vec::new()),
            })
        }

        fn kinds(&self) -> Vec<String> {
            self.events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .map(|e| e.kind.clone())
                .collect()
        }
    }

    impl Sink for Recorder {
        fn emit(&self, event: Event) {
            self.events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(event);
        }
    }

    struct CapturingSender {
        sent: Arc<Mutex<Vec<NoticeKind>>>,
        chimed: Arc<Mutex<u32>>,
    }

    impl NoticeSender for CapturingSender {
        fn send(&self, notice: Notice) {
            self.sent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(notice.kind);
        }

        fn chime(&self) {
            *self.chimed.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        }
    }

    fn event(kind: &str) -> Event {
        Event {
            kind: kind.to_owned(),
            ..Event::default()
        }
    }

    fn prefs(value: NoticePrefs) -> Arc<dyn Fn() -> NoticePrefs + Send + Sync> {
        Arc::new(move || value)
    }

    #[test]
    fn the_stream_reaches_the_inner_sink_untouched() {
        let recorder = Recorder::shared();
        let sink = NotifySink::wrap(recorder.clone(), None, prefs(NoticePrefs::default()));
        for kind in ["text", "tool_dispatch", "turn_done"] {
            sink.emit(event(kind));
        }
        assert_eq!(
            recorder.kinds(),
            vec![
                "text".to_owned(),
                "tool_dispatch".to_owned(),
                "turn_done".to_owned()
            ]
        );
    }

    #[test]
    fn a_finished_turn_mirrors_under_its_switch() {
        let recorder = Recorder::shared();
        let sender = Arc::new(CapturingSender {
            sent: Arc::new(Mutex::new(Vec::new())),
            chimed: Arc::new(Mutex::new(0)),
        });
        let sink = NotifySink::wrap(
            recorder.clone(),
            Some(sender.clone()),
            prefs(NoticePrefs {
                enabled: true,
                turn_done: true,
                ..NoticePrefs::default()
            }),
        );

        sink.emit(event("turn_done"));
        let sent = sender.sent.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(*sent, vec![NoticeKind::TurnDone { failed: false }]);

        let failed = Event {
            kind: "turn_done".to_owned(),
            err: "provider broke".to_owned(),
            ..Event::default()
        };
        drop(sent);
        sink.emit(failed);
        let sent = sender.sent.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(
            *sent,
            vec![
                NoticeKind::TurnDone { failed: false },
                NoticeKind::TurnDone { failed: true }
            ]
        );
    }

    #[test]
    fn approval_and_ask_are_each_gated_by_their_switch() {
        let recorder = Recorder::shared();
        let sender = Arc::new(CapturingSender {
            sent: Arc::new(Mutex::new(Vec::new())),
            chimed: Arc::new(Mutex::new(0)),
        });
        let sink = NotifySink::wrap(
            recorder.clone(),
            Some(sender.clone()),
            prefs(NoticePrefs {
                enabled: true,
                approval_request: true,
                ask_request: false,
                ..NoticePrefs::default()
            }),
        );
        sink.emit(event("approval_request"));
        sink.emit(event("ask_request"));
        let sent = sender.sent.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(*sent, vec![NoticeKind::Approval]);
    }

    #[test]
    fn the_master_switch_holds_every_notice_back() {
        let recorder = Recorder::shared();
        let sender = Arc::new(CapturingSender {
            sent: Arc::new(Mutex::new(Vec::new())),
            chimed: Arc::new(Mutex::new(0)),
        });
        let sink = NotifySink::wrap(
            recorder.clone(),
            Some(sender.clone()),
            prefs(NoticePrefs {
                enabled: false,
                turn_done: true,
                approval_request: true,
                ask_request: true,
                ..NoticePrefs::default()
            }),
        );
        for kind in ["turn_done", "approval_request", "ask_request"] {
            sink.emit(event(kind));
        }
        assert!(
            sender
                .sent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        );
        assert_eq!(recorder.kinds().len(), 3);
    }

    #[test]
    fn the_settings_are_reread_on_every_emit() {
        let recorder = Recorder::shared();
        let sender = Arc::new(CapturingSender {
            sent: Arc::new(Mutex::new(Vec::new())),
            chimed: Arc::new(Mutex::new(0)),
        });
        let live = Arc::new(Mutex::new(NoticePrefs {
            enabled: true,
            turn_done: true,
            ..NoticePrefs::default()
        }));
        let live_read = live.clone();
        let sink = NotifySink::wrap(
            recorder.clone(),
            Some(sender.clone()),
            Arc::new(move || *live_read.lock().unwrap_or_else(|e| e.into_inner())),
        );

        sink.emit(event("turn_done"));
        *live.lock().unwrap_or_else(|e| e.into_inner()) = NoticePrefs::default();
        sink.emit(event("turn_done"));

        let sent = sender.sent.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(*sent, vec![NoticeKind::TurnDone { failed: false }]);
    }

    #[test]
    fn the_chime_follows_the_sound_switch() {
        let recorder = Recorder::shared();
        let sender = Arc::new(CapturingSender {
            sent: Arc::new(Mutex::new(Vec::new())),
            chimed: Arc::new(Mutex::new(0)),
        });
        let on = NoticePrefs {
            enabled: true,
            approval_request: true,
            sound: true,
            ..NoticePrefs::default()
        };
        let sink = NotifySink::wrap(recorder.clone(), Some(sender.clone()), prefs(on));
        sink.emit(event("approval_request"));
        assert_eq!(*sender.chimed.lock().unwrap_or_else(|e| e.into_inner()), 1);

        let quiet = NoticePrefs { sound: false, ..on };
        let sink = NotifySink::wrap(recorder.clone(), Some(sender.clone()), prefs(quiet));
        sink.emit(event("approval_request"));
        assert_eq!(*sender.chimed.lock().unwrap_or_else(|e| e.into_inner()), 1);
    }

    #[test]
    fn a_missing_sender_keeps_the_stream_silent() {
        let recorder = Recorder::shared();
        let sink = NotifySink::wrap(
            recorder.clone(),
            None,
            prefs(NoticePrefs {
                enabled: true,
                turn_done: true,
                sound: true,
                ..NoticePrefs::default()
            }),
        );
        sink.emit(event("turn_done"));
        assert_eq!(recorder.kinds(), vec!["turn_done".to_owned()]);
    }
}
