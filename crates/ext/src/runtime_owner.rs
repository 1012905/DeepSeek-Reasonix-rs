//! Runtime owner (contract §18.9): the generation-scoped lifecycle state of one
//! logical controller lineage. Rebuilds reuse the owner; independent sessions
//! get independent owners, so publishing one runtime never drains another.

use crate::effectscope::{EffectClass, EffectReceipt};
use crate::file_compensate::{
    DEFAULT_FILE_PRIOR_MAX_BYTES, DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES, FilePriorStore, PriorError,
};
use crate::host_stream::HostStreamRegistry;
use crate::message_dedup::MessageSendGuard;
use crate::receipt_store::{
    DEFAULT_RECEIPT_GENERATION_LIMIT, DEFAULT_RECEIPT_PER_GENERATION_LIMIT, ReceiptStore,
    Recoverability,
};
use crate::recovery_policy::{ResumeDecision, decide_resume};
use crate::runtime::PublishGate;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Owns one lineage's publish gate, receipt ledger, file priors, send
/// suppression, and host streams, and wires their retention together.
pub struct RuntimeOwner {
    gate: Arc<PublishGate>,
    receipts: Arc<Mutex<ReceiptStore>>,
    file_priors: Arc<Mutex<FilePriorStore>>,
    messages: Arc<Mutex<MessageSendGuard>>,
    host_streams: Arc<HostStreamRegistry>,
    receipt_seq: AtomicU64,
}

impl Default for RuntimeOwner {
    fn default() -> Self {
        Self::new()
    }
}

impl RuntimeOwner {
    /// An isolated owner with the frozen retention bounds.
    pub fn new() -> Self {
        Self::with_file_prior_budgets(
            DEFAULT_FILE_PRIOR_MAX_BYTES,
            DEFAULT_FILE_PRIOR_MAX_ENTRY_BYTES,
        )
    }

    /// An isolated owner whose prior budgets are its own, so a bounded test
    /// exercises truncation through the same wiring a production owner uses.
    pub fn with_file_prior_budgets(max_bytes: usize, max_entry_bytes: usize) -> Self {
        let priors = Arc::new(Mutex::new(FilePriorStore::with_budgets(
            max_bytes,
            max_entry_bytes,
        )));
        let messages = Arc::new(Mutex::new(MessageSendGuard::new()));
        let evicted_priors = Arc::clone(&priors);
        let evicted_messages = Arc::clone(&messages);
        let receipts = Arc::new(Mutex::new(ReceiptStore::with_limits(
            DEFAULT_RECEIPT_GENERATION_LIMIT,
            DEFAULT_RECEIPT_PER_GENERATION_LIMIT,
            Some(Box::new(move |receipt: &EffectReceipt| {
                if receipt.class == EffectClass::Compensatable {
                    evicted_priors
                        .lock()
                        .expect("file prior store")
                        .forget(&receipt.id);
                }
                evicted_messages
                    .lock()
                    .expect("message guard")
                    .forget_receipt(receipt);
            })),
        )));
        let gate = Arc::new(PublishGate::with_receipts(Arc::clone(&receipts)));
        Self {
            host_streams: Arc::new(HostStreamRegistry::new(Arc::clone(&gate))),
            gate,
            receipts,
            file_priors: priors,
            messages,
            receipt_seq: AtomicU64::new(0),
        }
    }

    /// The gate this lineage publishes through.
    pub fn gate(&self) -> &Arc<PublishGate> {
        &self.gate
    }

    /// The lineage's effect ledger.
    pub fn receipts(&self) -> &Arc<Mutex<ReceiptStore>> {
        &self.receipts
    }

    /// The prior content this lineage can restore.
    pub fn file_priors(&self) -> &Arc<Mutex<FilePriorStore>> {
        &self.file_priors
    }

    /// The lineage's send-suppression keys.
    pub fn messages(&self) -> &Arc<Mutex<MessageSendGuard>> {
        &self.messages
    }

    /// The host streams this lineage's drains cancel.
    pub fn host_streams(&self) -> &Arc<HostStreamRegistry> {
        &self.host_streams
    }

    /// Records one receipt and returns what its retention bounds evicted.
    pub fn record(&self, receipt: EffectReceipt) -> Vec<EffectReceipt> {
        self.receipts
            .lock()
            .expect("receipt ledger")
            .record(receipt)
    }

    /// The receipt under an ID.
    pub fn receipt(&self, id: &str) -> Option<EffectReceipt> {
        self.receipts
            .lock()
            .expect("receipt ledger")
            .get(id)
            .cloned()
    }

    /// Records one irreversible provider request.
    pub fn record_provider_submit(&self, generation: u64, stream_id: &str, owner: &str) {
        self.record(EffectReceipt {
            id: format!("provider-submit:{stream_id}"),
            owner: owner.to_owned(),
            generation,
            component: String::new(),
            class: EffectClass::Irreversible,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "not_applicable".to_owned(),
            error: String::new(),
        });
    }

    /// Records a user-visible send exactly once per generation/message pair.
    pub fn record_message_sent_once(&self, generation: u64, message_id: &str, owner: &str) -> bool {
        if !self
            .messages
            .lock()
            .expect("message guard")
            .try_record(generation, message_id)
        {
            return false;
        }
        self.record(EffectReceipt {
            id: format!("message-sent:{message_id}"),
            owner: owner.to_owned(),
            generation,
            // The component is what survives an ID reused across generations,
            // so eviction can still find the key to release.
            component: message_id.to_owned(),
            class: EffectClass::Irreversible,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "not_applicable".to_owned(),
            error: String::new(),
        });
        true
    }

    /// Records a user-visible send without deduplicating it.
    pub fn record_message_sent(&self, generation: u64, message_id: &str, owner: &str) {
        self.record(EffectReceipt {
            id: format!("message-sent:{message_id}"),
            owner: owner.to_owned(),
            generation,
            component: String::new(),
            class: EffectClass::Irreversible,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "not_applicable".to_owned(),
            error: String::new(),
        });
    }

    /// Captures prior state under a unique receipt ID, so repeated writes to one
    /// path never overwrite an earlier generation's evidence.
    pub fn record_file_write(&self, path: &Path, had_prior: bool, prior: &[u8]) -> String {
        let generation = self.gate.published();
        let sequence = self.receipt_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let id = format!("file-write:{generation}:{sequence}");
        let retained = self
            .file_priors
            .lock()
            .expect("file prior store")
            .capture(&id, path, prior, had_prior);
        self.record(EffectReceipt {
            id: id.clone(),
            owner: "write_file".to_owned(),
            generation,
            component: String::new(),
            class: EffectClass::Compensatable,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: if retained {
                "prior_captured".to_owned()
            } else {
                "prior_truncated".to_owned()
            },
            error: format!("prior_bytes={} retained={retained}", prior.len()),
        });
        id
    }

    /// Restores prior file state and updates this lineage's receipt without
    /// touching another runtime owner.
    pub fn apply_file_write_compensation(&self, receipt_id: &str) -> Result<(), PriorError> {
        if let Err(err) = self
            .file_priors
            .lock()
            .expect("file prior store")
            .compensate(receipt_id)
        {
            self.record(EffectReceipt {
                id: receipt_id.to_owned(),
                owner: String::new(),
                generation: 0,
                component: String::new(),
                class: EffectClass::Compensatable,
                started_at: String::new(),
                completed_at: String::new(),
                compensation_status: "failed".to_owned(),
                error: err.to_string(),
            });
            return Err(err);
        }
        self.file_priors
            .lock()
            .expect("file prior store")
            .forget(receipt_id);
        self.record(EffectReceipt {
            id: receipt_id.to_owned(),
            owner: String::new(),
            generation: 0,
            component: String::new(),
            class: EffectClass::Compensatable,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: "applied".to_owned(),
            error: String::new(),
        });
        Ok(())
    }

    /// Recovery evidence owned by this lineage.
    pub fn decide_resume(&self, generation: u64) -> ResumeDecision {
        decide_resume(
            Some(&self.receipts.lock().expect("receipt ledger")),
            generation,
        )
    }

    /// Whether this lineage's evidence supports a clean rollback.
    pub fn assess_recoverability(&self, generation: u64) -> Recoverability {
        self.receipts
            .lock()
            .expect("receipt ledger")
            .assess_recoverability(generation)
    }
}

impl std::fmt::Debug for RuntimeOwner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeOwner")
            .field("published", &self.gate.published())
            .field(
                "receipt_generations",
                &self.receipts.lock().expect("receipt ledger").generations(),
            )
            .finish_non_exhaustive()
    }
}

static DEFAULT_RUNTIME_OWNER: OnceLock<Arc<RuntimeOwner>> = OnceLock::new();
static DEFAULT_OWNER_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// The compatibility owner for callers that never supplied one. Product boot
/// paths build an isolated owner instead.
pub fn default_runtime_owner() -> Arc<RuntimeOwner> {
    Arc::clone(DEFAULT_RUNTIME_OWNER.get_or_init(|| Arc::new(RuntimeOwner::new())))
}

/// The owner a caller asked for, or the compatibility owner. Missed wiring is
/// counted so doctor can report shared state instead of the two lineages reading
/// as one.
pub fn runtime_owner_or_default(owner: Option<Arc<RuntimeOwner>>) -> Arc<RuntimeOwner> {
    select_runtime_owner(owner).owner
}

/// One owner choice, with the fallback recorded structurally: a caller that must
/// tell a bound lineage from a shared one reads the flag rather than a global.
#[derive(Debug, Clone)]
pub struct OwnerSelection {
    pub owner: Arc<RuntimeOwner>,
    pub fell_back: bool,
}

/// The chosen owner and whether it is the shared compatibility one.
pub fn select_runtime_owner(owner: Option<Arc<RuntimeOwner>>) -> OwnerSelection {
    match owner {
        Some(owner) => OwnerSelection {
            owner,
            fell_back: false,
        },
        None => {
            DEFAULT_OWNER_FALLBACKS.fetch_add(1, Ordering::Relaxed);
            OwnerSelection {
                owner: default_runtime_owner(),
                fell_back: true,
            }
        }
    }
}

/// How many process-local compatibility owner fallbacks were observed.
pub fn runtime_owner_fallback_count() -> u64 {
    DEFAULT_OWNER_FALLBACKS.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn receipt(id: &str, generation: u64, class: EffectClass) -> EffectReceipt {
        EffectReceipt {
            id: id.into(),
            owner: "test".into(),
            generation,
            component: String::new(),
            class,
            started_at: String::new(),
            completed_at: String::new(),
            compensation_status: String::new(),
            error: String::new(),
        }
    }

    #[test]
    fn an_unbound_caller_shares_the_compat_owner_and_an_explicit_one_does_not() {
        let before = runtime_owner_fallback_count();
        let fallback = select_runtime_owner(None);
        assert!(
            fallback.fell_back,
            "an unbound caller gets the compat owner"
        );
        assert!(Arc::ptr_eq(&fallback.owner, &default_runtime_owner()));
        let bound = select_runtime_owner(Some(Arc::new(RuntimeOwner::new())));
        assert!(
            !bound.fell_back,
            "a supplied owner is never counted as a fallback"
        );

        let other = Arc::new(RuntimeOwner::new());
        other.record_provider_submit(2, "s1", "test");
        assert!(
            default_runtime_owner()
                .receipt("provider-submit:s1")
                .is_none(),
            "an isolated lineage cannot see another's evidence"
        );
        assert!(
            runtime_owner_fallback_count() > before,
            "the missed wiring stays observable"
        );
    }

    #[test]
    fn repeated_file_writes_keep_distinct_priors() {
        let owner = RuntimeOwner::new();
        owner.gate().publish(7);
        let dir = tempfile::tempdir().expect("prior dir");
        let path = dir.path().join("same.txt");
        std::fs::write(&path, "old").expect("seed old");

        let first = owner.record_file_write(&path, true, b"old");
        std::fs::write(&path, "middle").expect("seed middle");
        let second = owner.record_file_write(&path, true, b"middle");
        std::fs::write(&path, "new").expect("seed new");

        assert_ne!(first, second, "repeated writes get distinct IDs");
        assert_eq!(owner.receipts().lock().unwrap().for_generation(7).len(), 2);
        owner
            .apply_file_write_compensation(&second)
            .expect("second restores");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "middle");
        owner
            .apply_file_write_compensation(&first)
            .expect("first restores");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        for id in [&first, &second] {
            let recorded = owner.receipt(id).expect("receipt survives");
            assert_eq!(recorded.compensation_status, "applied", "{id}");
            assert_eq!(recorded.generation, 7, "an update keeps its generation");
        }
        assert!(
            owner
                .file_priors()
                .lock()
                .expect("file prior store")
                .is_empty(),
            "a settled compensation releases its prior bytes"
        );
    }

    #[test]
    fn a_failed_compensation_is_recorded_and_keeps_its_identity() {
        let owner = RuntimeOwner::new();
        owner.gate().publish(8);
        let dir = tempfile::tempdir().expect("prior dir");
        let path = dir.path().join("created.txt");
        let id = owner.record_file_write(&path, false, b"");
        std::fs::write(&path, "written").expect("seed write");

        owner
            .apply_file_write_compensation(&id)
            .expect("created file goes");
        assert!(!path.exists(), "a file the write created is removed");
        let settled = owner.receipt(&id).expect("receipt");
        assert_eq!(settled.compensation_status, "applied");
        assert_eq!(settled.class, EffectClass::Compensatable);

        let missing = owner.apply_file_write_compensation(&id);
        assert_eq!(missing, Err(PriorError::NoPrior(id.clone())));
        assert_eq!(
            owner.receipt(&id).expect("updated").compensation_status,
            "failed",
            "the failure rewrites the same receipt, not a new one"
        );
    }

    #[test]
    fn receipt_eviction_releases_the_file_prior_it_held() {
        let owner = RuntimeOwner::new();
        owner.gate().publish(11);
        let dir = tempfile::tempdir().expect("prior dir");
        let path = dir.path().join("bounded.txt");
        std::fs::write(&path, "old").expect("seed");
        let first = owner.record_file_write(&path, true, b"old");
        for _ in 0..DEFAULT_RECEIPT_PER_GENERATION_LIMIT {
            owner.record_file_write(&path, true, b"old");
        }

        assert!(
            owner.receipt(&first).is_none(),
            "the oldest receipt goes at the per-generation limit"
        );
        let failure = owner
            .file_priors()
            .lock()
            .expect("file prior store")
            .compensate(&first);
        assert_eq!(
            failure,
            Err(PriorError::NoPrior(first)),
            "and its prior with it"
        );
        assert!(
            !owner.assess_recoverability(11).clean,
            "a truncated history cannot claim a clean rollback"
        );
    }

    #[test]
    fn a_spent_prior_budget_marks_recovery_truncated() {
        let owner = RuntimeOwner::with_file_prior_budgets(1, 1);
        owner.gate().publish(12);
        let dir = tempfile::tempdir().expect("prior dir");
        let id = owner.record_file_write(&dir.path().join("oversized"), true, b"12");
        let recorded = owner.receipt(&id).expect("receipt");
        assert_eq!(recorded.compensation_status, "prior_truncated");
        assert_eq!(recorded.error, "prior_bytes=2 retained=false");
        assert!(!owner.assess_recoverability(12).clean);
        assert!(
            owner.decide_resume(12).blocking.contains(&id),
            "an unretained prior blocks a clean rollback"
        );
    }

    #[test]
    fn receipt_eviction_releases_the_message_dedup_key() {
        let owner = RuntimeOwner::new();
        let generation = 13;
        assert!(owner.record_message_sent_once(generation, "oldest", "test"));
        for index in 0..DEFAULT_RECEIPT_PER_GENERATION_LIMIT as u64 {
            owner.record(receipt(
                &format!("later-{index}"),
                generation,
                EffectClass::Irreversible,
            ));
        }
        assert!(
            owner.receipt("message-sent:oldest").is_none(),
            "the oldest message receipt was evicted"
        );
        assert!(
            owner.record_message_sent_once(generation, "oldest", "test"),
            "an evicted receipt cannot keep an unbounded dedup key"
        );
    }

    #[test]
    fn sends_are_suppressed_once_and_a_plain_record_is_not() {
        let owner = RuntimeOwner::new();
        assert!(owner.record_message_sent_once(3, "body", "control"));
        assert!(!owner.record_message_sent_once(3, "body", "control"));
        owner.record_message_sent(3, "body", "control");
        let ledger = owner.receipts().lock().expect("ledger");
        let recorded = ledger.for_generation(3);
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].component, "body");
        assert_eq!(recorded[0].compensation_status, "not_applicable");
    }

    #[test]
    fn the_host_streams_of_a_lineage_cancel_when_its_own_generation_drains() {
        let owner = RuntimeOwner::new();
        owner.gate().publish(4);
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        let stream = owner.host_streams().track(
            4,
            Box::new(move || {
                seen.fetch_add(1, Ordering::Relaxed);
            }),
        );
        assert_eq!(owner.host_streams().count(4), 1);
        assert_eq!(hits.load(Ordering::Relaxed), 0);

        owner.gate().publish(5);
        owner.gate().begin_drain(3);
        owner.gate().fire_drain_cancels(3);
        assert_eq!(
            owner.host_streams().count(4),
            1,
            "a drain of another generation is not mine"
        );
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        owner.gate().force_expire_drain(4);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(owner.host_streams().count(4), 0);
        assert!(!owner.host_streams().is_hooked(4));
        drop(stream);
        assert_eq!(
            hits.load(Ordering::Relaxed),
            1,
            "the handle no longer owns a stream"
        );
    }

    #[test]
    fn a_stream_tracked_for_a_provably_stale_generation_cancels_at_once() {
        let owner = RuntimeOwner::new();
        owner.gate().publish(8);
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&hits);
        let stream = owner.host_streams().track(
            7,
            Box::new(move || {
                seen.fetch_add(1, Ordering::Relaxed);
            }),
        );
        assert_eq!(
            hits.load(Ordering::Relaxed),
            1,
            "a generation the gate already moved past cannot keep a live read"
        );
        assert_eq!(owner.host_streams().count(7), 0);
        assert!(!owner.host_streams().is_hooked(7));
        assert_eq!(stream.generation(), 7);
    }

    #[test]
    fn resume_answers_from_this_lineages_own_ledger() {
        let owner = RuntimeOwner::new();
        owner.record_provider_submit(6, "s2", "provider");
        let decision = owner.decide_resume(6);
        assert!(decision.allow_resume);
        assert!(!decision.clean_rollback);
        assert!(decision.has_irreversible);
        assert!(owner.assess_recoverability(7).clean);
        assert!(
            Arc::new(RuntimeOwner::new())
                .decide_resume(6)
                .clean_rollback,
            "a fresh lineage holds none of this evidence"
        );
    }
}
