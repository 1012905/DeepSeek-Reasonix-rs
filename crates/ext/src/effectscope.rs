//! Effect scope (contract §18.10): the live resources of one generation, the
//! class of undo each one supports, and the receipts irreversible work leaves.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

/// How an effect may be undone when its scope is disposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EffectClass {
    /// Fully undone by dispose.
    Reversible,
    /// Further work is stopped; dispose waits for completion.
    Cancelable,
    /// May run its compensation when dispose cannot reverse it.
    Compensatable,
    /// Records a receipt only; rollback success is never claimed.
    Irreversible,
}

impl EffectClass {
    /// The ordinal the receipt carries: the class is a number on the wire, not
    /// a name, because the ledger is read back by recovery rather than by a
    /// user.
    pub fn as_code(self) -> u8 {
        match self {
            EffectClass::Reversible => 0,
            EffectClass::Cancelable => 1,
            EffectClass::Compensatable => 2,
            EffectClass::Irreversible => 3,
        }
    }

    /// The class an ordinal names, if any does.
    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(EffectClass::Reversible),
            1 => Some(EffectClass::Cancelable),
            2 => Some(EffectClass::Compensatable),
            3 => Some(EffectClass::Irreversible),
            _ => None,
        }
    }

    /// The token diagnostics name this class by.
    pub fn as_str(self) -> &'static str {
        match self {
            EffectClass::Reversible => "reversible",
            EffectClass::Cancelable => "cancelable",
            EffectClass::Compensatable => "compensatable",
            EffectClass::Irreversible => "irreversible",
        }
    }
}

impl Serialize for EffectClass {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.as_code())
    }
}

impl<'de> Deserialize<'de> for EffectClass {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let code = u8::deserialize(deserializer)?;
        Self::from_code(code).ok_or_else(|| {
            serde::de::Error::invalid_value(
                serde::de::Unexpected::Unsigned(u64::from(code)),
                &"an effect class between 0 and 3",
            )
        })
    }
}

/// The caller's release context, mirroring the Go `context.Context` threaded
/// through `Dispose`/`Compensate`: a deadline and a cancellation flag a release
/// closure consults, so a drain deadline can interrupt a wait that never
/// returns. Synchronous by design — no task is spawned and none is held across a
/// blocking wait; the closure polls the context instead of awaiting a channel.
#[derive(Clone, Default)]
pub struct DisposeContext {
    cancelled: Arc<AtomicBool>,
    deadline: Option<Instant>,
}

impl DisposeContext {
    /// No deadline, no cancellation: the release runs to completion unless the
    /// resource itself fails.
    pub fn background() -> Self {
        Self::default()
    }

    /// Already cancelled, the mirror of a pre-cancelled Go context.
    pub fn cancelled() -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(true)),
            deadline: None,
        }
    }

    /// A release that must finish by this instant.
    pub fn with_deadline(deadline: Instant) -> Self {
        Self {
            cancelled: Arc::new(AtomicBool::new(false)),
            deadline: Some(deadline),
        }
    }

    /// Whether the caller asked the release to stop further work.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Whether the deadline has already passed.
    pub fn deadline_expired(&self) -> bool {
        self.deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Whether the release should stop: cancelled or past its deadline.
    pub fn stopped(&self) -> bool {
        self.is_cancelled() || self.deadline_expired()
    }

    /// The reason a stopped context names, if it has stopped at all.
    pub fn stop_reason(&self) -> Option<&'static str> {
        if self.is_cancelled() {
            Some("extension: release context cancelled")
        } else if self.deadline_expired() {
            Some("extension: release deadline expired")
        } else {
            None
        }
    }
}

/// A resource release returning the reason it failed, if it did. The closure
/// receives the caller's context so a waiting release can observe a deadline or
/// cancellation instead of hanging.
pub type Disposer = Box<dyn FnMut(&DisposeContext) -> Result<(), String> + Send>;

/// A closer handed to the runtime set: the same release shape named from the
/// caller's side.
pub type Closer = Disposer;

/// One live resource owned by a generation.
pub struct Effect {
    pub id: String,
    pub owner: String,
    pub component: String,
    pub class: EffectClass,
    pub dispose: Option<Disposer>,
    pub compensate: Option<Disposer>,
}

impl Effect {
    /// An effect of one class, with no release wired yet.
    pub fn new(id: impl Into<String>, class: EffectClass) -> Self {
        Self {
            id: id.into(),
            owner: String::new(),
            component: String::new(),
            class,
            dispose: None,
            compensate: None,
        }
    }
}

/// What recovery knows about one effect after it was tracked or disposed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectReceipt {
    pub id: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub generation: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub component: String,
    pub class: EffectClass,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub completed_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub compensation_status: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Why an effect was refused entry to a scope.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TrackError {
    #[error("extension: effect id is required")]
    IdRequired,
    #[error("extension: effect {0:?} requires Dispose")]
    DisposeRequired(String),
    #[error("extension: duplicate effect id {0:?}")]
    DuplicateId(String),
}

/// Why disposal did not complete, naming every effect whose release failed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisposeError(pub Vec<String>);

impl std::fmt::Display for DisposeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join("\n"))
    }
}

impl std::error::Error for DisposeError {}

impl DisposeError {
    /// Whether every effect released cleanly.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

struct Tracked {
    id: String,
    class: EffectClass,
    dispose: Option<Disposer>,
    compensate: Option<Disposer>,
    disposed: bool,
}

/// The default scope: reverse-registration, once-only release of every effect,
/// with individual failures reported together instead of skipping the rest.
#[derive(Default)]
pub struct EffectScope {
    generation: u64,
    effects: Vec<Tracked>,
    receipts: Vec<EffectReceipt>,
    seen: BTreeSet<String>,
    closed: bool,
    closers: u64,
}

impl EffectScope {
    /// An empty scope bound to one generation.
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            ..Default::default()
        }
    }

    /// The generation whose resources this scope owns.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Whether dispose has completed.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// A copy of the recorded receipts.
    pub fn receipts(&self) -> Vec<EffectReceipt> {
        self.receipts.clone()
    }

    /// How many tracked effects have not been released yet.
    pub fn live_effects(&self) -> usize {
        self.effects.iter().filter(|e| !e.disposed).count()
    }

    /// Registers an effect. A resource arriving after the scope closed is
    /// released immediately, because an activation race must not leak it.
    pub fn track(&mut self, effect: Effect) -> Result<(), TrackError> {
        if effect.id.is_empty() {
            return Err(TrackError::IdRequired);
        }
        if effect.dispose.is_none() && effect.class != EffectClass::Irreversible {
            return Err(TrackError::DisposeRequired(effect.id));
        }
        if !self.seen.insert(effect.id.clone()) {
            return Err(TrackError::DuplicateId(effect.id));
        }
        if self.closed {
            release_late(effect, &DisposeContext::background());
            return Ok(());
        }
        let started = now_rfc3339();
        if matches!(
            effect.class,
            EffectClass::Irreversible | EffectClass::Compensatable
        ) {
            self.receipts.push(EffectReceipt {
                id: effect.id.clone(),
                owner: effect.owner.clone(),
                generation: self.generation,
                component: effect.component.clone(),
                class: effect.class,
                started_at: started,
                completed_at: String::new(),
                compensation_status: String::new(),
                error: String::new(),
            });
        }
        self.effects.push(Tracked {
            id: effect.id,
            class: effect.class,
            dispose: effect.dispose,
            compensate: effect.compensate,
            disposed: false,
        });
        Ok(())
    }

    /// Registers a closer as a reversible effect. A resource that is already
    /// gone records nothing; an unnamed one is named by its registration index.
    pub fn track_closer(&mut self, id: &str, closer: Option<Closer>) -> Result<(), TrackError> {
        let Some(mut closer) = closer else {
            return Ok(());
        };
        let named = if id.is_empty() {
            self.closers += 1;
            format!("closer-{}", self.closers)
        } else {
            id.to_owned()
        };
        self.track(Effect {
            id: named,
            class: EffectClass::Reversible,
            dispose: Some(Box::new(move |ctx| closer(ctx))),
            owner: String::new(),
            component: String::new(),
            compensate: None,
        })
    }

    /// Releases every tracked effect in reverse order. Idempotent. The caller's
    /// context reaches every release closure, so a waiting release can observe a
    /// deadline or cancellation.
    pub fn dispose(&mut self, ctx: &DisposeContext) -> Result<(), DisposeError> {
        if self.closed {
            return Ok(());
        }
        self.closed = true;
        let mut errors = Vec::new();
        while let Some(mut effect) = self.effects.pop() {
            if effect.disposed {
                continue;
            }
            if let Some(err) = self.release(&mut effect, ctx) {
                errors.push(format!("dispose {}: {err}", effect.id));
            }
        }
        self.effects.clear();
        if errors.is_empty() {
            return Ok(());
        }
        Err(DisposeError(errors))
    }

    fn release(&mut self, effect: &mut Tracked, ctx: &DisposeContext) -> Option<String> {
        effect.disposed = true;
        let mut failure: Option<String> = None;
        if let Some(dispose) = effect.dispose.as_mut()
            && let Err(err) = dispose(ctx)
        {
            failure = Some(err);
        }
        let mut status = String::new();
        if effect.class == EffectClass::Compensatable
            && let Some(compensate) = effect.compensate.as_mut()
        {
            match compensate(ctx) {
                Ok(()) => status = "applied".to_owned(),
                Err(err) => {
                    status = "failed".to_owned();
                    let joined = match failure {
                        Some(previous) => {
                            format!("{previous}\ncompensate {}: {err}", effect.id)
                        }
                        None => format!("compensate {}: {err}", effect.id),
                    };
                    failure = Some(joined);
                }
            }
        }
        if effect.class == EffectClass::Irreversible {
            // Releasing a handle never means the external action was undone.
            status = "not_applicable".to_owned();
        }
        if let Some(receipt) = self
            .receipts
            .iter_mut()
            .find(|r| r.id == effect.id && r.completed_at.is_empty())
        {
            receipt.completed_at = now_rfc3339();
            receipt.compensation_status = status;
            if let Some(err) = failure.as_ref() {
                receipt.error = err.clone();
            }
        }
        failure
    }
}

/// Runs a late arrival's releases without recording anything: the scope is
/// closed, so its receipts are already the final word. The late path carries no
/// caller context (Go `disposeNow` runs `context.Background()`), so it receives
/// the background context.
fn release_late(mut effect: Effect, ctx: &DisposeContext) {
    if let Some(dispose) = effect.dispose.as_mut() {
        let _ = dispose(ctx);
    }
    if effect.class == EffectClass::Compensatable
        && let Some(compensate) = effect.compensate.as_mut()
    {
        let _ = compensate(ctx);
    }
}

impl std::fmt::Debug for EffectScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectScope")
            .field("generation", &self.generation)
            .field("effects", &self.effects.len())
            .field("receipts", &self.receipts.len())
            .field("closed", &self.closed)
            .finish()
    }
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Log = Arc<Mutex<Vec<String>>>;

    fn new_log() -> Log {
        Arc::new(Mutex::new(Vec::new()))
    }

    fn logged(log: &Log) -> Vec<String> {
        log.lock().expect("log lock").clone()
    }

    fn recorder(log: &Log, name: &str, fail: bool) -> Disposer {
        let log = Arc::clone(log);
        let named = name.to_owned();
        Box::new(move |_ctx| {
            log.lock().expect("log lock").push(named.clone());
            if fail {
                return Err(format!("{named} refused"));
            }
            Ok(())
        })
    }

    fn effect(log: &Log, id: &str, class: EffectClass) -> Effect {
        Effect {
            dispose: Some(recorder(log, id, false)),
            ..Effect::new(id, class)
        }
    }

    #[test]
    fn a_class_is_named_by_what_dispose_may_claim() {
        assert_eq!(EffectClass::Reversible.as_str(), "reversible");
        assert_eq!(EffectClass::Irreversible.as_str(), "irreversible");
        let receipt = EffectReceipt {
            id: "r".into(),
            owner: String::new(),
            generation: 3,
            component: String::new(),
            class: EffectClass::Compensatable,
            started_at: "t".into(),
            completed_at: String::new(),
            compensation_status: String::new(),
            error: String::new(),
        };
        let json = serde_json::to_string(&receipt).unwrap();
        assert!(json.contains("\"class\":2"), "{json}");
        assert!(!json.contains("component"), "{json}");
        assert!(!json.contains("compensationStatus"), "{json}");
        let decoded: EffectReceipt = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, receipt);
        let unknown = json.replace("\"class\":2", "\"class\":9");
        assert!(
            serde_json::from_str::<EffectReceipt>(&unknown).is_err(),
            "{unknown}"
        );
    }

    #[test]
    fn the_four_class_tokens_and_ordinals_round_trip() {
        let expected = [
            (EffectClass::Reversible, 0u8, "reversible"),
            (EffectClass::Cancelable, 1, "cancelable"),
            (EffectClass::Compensatable, 2, "compensatable"),
            (EffectClass::Irreversible, 3, "irreversible"),
        ];
        for (class, code, token) in expected {
            assert_eq!(class.as_code(), code);
            assert_eq!(class.as_str(), token);
            assert_eq!(EffectClass::from_code(code), Some(class));
        }
        assert!(EffectClass::from_code(4).is_none());
    }

    #[test]
    fn a_cancelable_effect_is_released_and_waited_through_the_scope() {
        let log = new_log();
        let mut scope = EffectScope::new(1);
        scope
            .track(effect(&log, "watcher", EffectClass::Cancelable))
            .unwrap();
        assert_eq!(scope.live_effects(), 1);
        scope.dispose(&DisposeContext::background()).unwrap();
        assert_eq!(logged(&log), vec!["watcher"]);
        assert!(scope.closed());
        assert_eq!(scope.live_effects(), 0);
    }

    #[test]
    fn a_release_is_wired_for_every_class_but_irreversible() {
        let log = new_log();
        let mut scope = EffectScope::new(1);
        assert_eq!(
            scope.track(effect(&log, "", EffectClass::Reversible)),
            Err(TrackError::IdRequired)
        );
        assert_eq!(
            scope.track(Effect::new("gate", EffectClass::Cancelable)),
            Err(TrackError::DisposeRequired("gate".into()))
        );
        scope
            .track(Effect::new("submit", EffectClass::Irreversible))
            .unwrap();
        assert_eq!(
            scope.track(Effect::new("copy", EffectClass::Compensatable)),
            Err(TrackError::DisposeRequired("copy".into()))
        );
        assert_eq!(
            scope.receipts().len(),
            1,
            "only irreversible records at track"
        );
        assert_eq!(logged(&log), Vec::<String>::new(), "nothing was released");
    }

    #[test]
    fn a_duplicate_id_is_refused_before_it_could_double_release() {
        let log = new_log();
        let mut scope = EffectScope::new(2);
        scope
            .track(effect(&log, "watcher", EffectClass::Reversible))
            .unwrap();
        assert_eq!(
            scope.track(effect(&log, "watcher", EffectClass::Reversible)),
            Err(TrackError::DuplicateId("watcher".into()))
        );
        assert!(scope.receipts().is_empty());
    }

    #[test]
    fn release_runs_backwards_and_only_once() {
        let log = new_log();
        let mut scope = EffectScope::new(3);
        for id in ["first", "second", "third"] {
            scope
                .track(effect(&log, id, EffectClass::Reversible))
                .unwrap();
        }
        assert_eq!(scope.live_effects(), 3);
        scope.dispose(&DisposeContext::background()).unwrap();
        assert_eq!(logged(&log), vec!["third", "second", "first"]);
        assert!(scope.closed());
        scope.dispose(&DisposeContext::background()).unwrap();
        assert_eq!(logged(&log), vec!["third", "second", "first"], "idempotent");
        assert!(scope.receipts().is_empty());
    }

    #[test]
    fn one_failing_release_does_not_skip_the_rest_and_names_each_failure() {
        let log = new_log();
        let mut scope = EffectScope::new(4);
        scope
            .track(effect(&log, "ok", EffectClass::Reversible))
            .unwrap();
        scope
            .track(Effect {
                dispose: Some(recorder(&log, "broken", true)),
                ..Effect::new("broken", EffectClass::Reversible)
            })
            .unwrap();
        let err = scope.dispose(&DisposeContext::background()).unwrap_err();
        assert_eq!(logged(&log), vec!["broken", "ok"]);
        assert_eq!(err.to_string(), "dispose broken: broken refused");
    }

    #[test]
    fn a_compensatable_failure_is_reported_and_the_compensation_marked_failed() {
        let log = new_log();
        let mut scope = EffectScope::new(5);
        scope
            .track(Effect {
                dispose: Some(recorder(&log, "write", false)),
                compensate: Some(Box::new(|_ctx| Err("prior gone".into()))),
                ..Effect::new("write", EffectClass::Compensatable)
            })
            .unwrap();
        assert!(scope.receipts()[0].compensation_status.is_empty());
        let err = scope.dispose(&DisposeContext::background()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "dispose write: compensate write: prior gone"
        );
        let receipt = &scope.receipts()[0];
        assert_eq!(receipt.compensation_status, "failed");
        assert_eq!(receipt.error, "compensate write: prior gone");
        assert!(!receipt.completed_at.is_empty());
    }

    #[test]
    fn a_successful_compensation_is_applied_and_irreversible_stays_not_applicable() {
        let log = new_log();
        let mut scope = EffectScope::new(6);
        scope
            .track(Effect {
                dispose: Some(recorder(&log, "write", false)),
                compensate: Some(recorder(&log, "restore", false)),
                ..Effect::new("write", EffectClass::Compensatable)
            })
            .unwrap();
        scope
            .track(Effect {
                id: "submit".into(),
                owner: "provider".into(),
                component: String::new(),
                class: EffectClass::Irreversible,
                dispose: None,
                compensate: None,
            })
            .unwrap();
        scope.dispose(&DisposeContext::background()).unwrap();
        assert_eq!(logged(&log), vec!["write", "restore"]);
        let receipts = scope.receipts();
        assert_eq!(receipts[0].compensation_status, "applied");
        assert_eq!(receipts[1].compensation_status, "not_applicable");
        assert_eq!(receipts[1].owner, "provider");
        assert_eq!(receipts[1].generation, 6);
    }

    #[test]
    fn a_late_arrival_is_released_at_once_and_leaves_the_scope_empty() {
        let log = new_log();
        let mut scope = EffectScope::new(7);
        scope.dispose(&DisposeContext::background()).unwrap();
        scope
            .track(effect(&log, "late", EffectClass::Reversible))
            .unwrap();
        assert_eq!(logged(&log), vec!["late"]);
        assert!(scope.receipts().is_empty());
        assert_eq!(scope.live_effects(), 0);
    }

    #[test]
    fn a_late_compensation_runs_once_and_is_not_recorded_twice() {
        let log = new_log();
        let mut scope = EffectScope::new(8);
        scope.dispose(&DisposeContext::background()).unwrap();
        scope
            .track(Effect {
                dispose: Some(recorder(&log, "file", false)),
                compensate: Some(recorder(&log, "prior", false)),
                ..Effect::new("file", EffectClass::Compensatable)
            })
            .unwrap();
        assert_eq!(logged(&log), vec!["file", "prior"]);
        assert!(scope.receipts().is_empty());
    }

    #[test]
    fn a_closer_is_tracked_as_reversible_and_named_when_the_caller_omits_a_name() {
        let log = new_log();
        let mut scope = EffectScope::new(9);
        let unnamed = {
            let log = Arc::clone(&log);
            Box::new(move |_ctx: &DisposeContext| {
                log.lock().expect("log lock").push("a".into());
                Ok(())
            }) as Disposer
        };
        let named = {
            let log = Arc::clone(&log);
            Box::new(move |_ctx: &DisposeContext| {
                log.lock().expect("log lock").push("b".into());
                Ok(())
            }) as Disposer
        };
        scope.track_closer("", Some(unnamed)).unwrap();
        scope.track_closer("named", Some(named)).unwrap();
        scope.track_closer("nothing", None).unwrap();
        scope.dispose(&DisposeContext::background()).unwrap();
        assert_eq!(logged(&log), vec!["b", "a"]);
    }
}
