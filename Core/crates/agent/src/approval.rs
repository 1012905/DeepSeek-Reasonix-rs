//! The interactive approval gate and ask broker (Go: `control` approval
//! bridge + orchestration's Ask half). An unattended run installs the
//! headless gate that refuses fresh-human calls without inventing an answer.
//!
//! The gate composes `reasonix_safety::permission::Gate`: rule evaluation,
//! the read-only posture and refusal identities stay with their owner. The
//! broker here adds the host half — one decision in flight, ids a frontend
//! can answer, session grants, and receipts that reach the transcript and
//! the SSE notice.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_contract::eventwire::approval::Approval as WireApproval;
use reasonix_contract::eventwire::ask::{Ask, AskQuestion};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::provider::DecisionReceipt;
pub use reasonix_safety::permission::Policy;
use reasonix_safety::permission::gate::{Checker, Verdict as SafetyVerdict};
use reasonix_safety::permission::{Approver, Decision, GateError, Rule, subject};
use reasonix_state::sessionstore::Session;
use reasonix_tools::builtin::memory::MemoryRuntime;
use serde_json::value::RawValue;

use crate::sink::{Sink, kind, level, notice_code};

/// Tool-approval postures (Go: `ToolApproval*`). [`parse_mode`] is the one
/// canonicalizer a frontend uses, so aliases cannot drift from the kernel.
pub mod mode {
    pub const ASK: &str = "ask";
    pub const AUTO: &str = "auto";
    pub const DONT_ASK: &str = "dontAsk";
    pub const READ_ONLY: &str = "readOnly";
    pub const YOLO: &str = "yolo";
}

/// Canonicalizes a posture name, reporting whether the name is one at all
/// (Go: `ParseToolApprovalMode`). An empty or unknown name is refused, never
/// silently read as Ask.
pub fn parse_mode(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ask" => Some(mode::ASK),
        "auto" | "approve" | "allow" => Some(mode::AUTO),
        "dontask" | "dont-ask" | "deny" => Some(mode::DONT_ASK),
        "readonly" | "read-only" => Some(mode::READ_ONLY),
        "yolo" | "full" | "full-access" | "bypass" => Some(mode::YOLO),
        _ => None,
    }
}

/// Shapes the base policy for a posture (Go: `newInteractiveGate`). Fresh-human
/// session grants never survive the shape, and memory writes ask in every
/// non-YOLO posture before a configured allow rule can apply.
pub fn policy_for_mode(base: &Policy, mode: &str) -> Policy {
    let mut policy = base.clone();
    policy
        .session_allow
        .retain(|rule| !requires_fresh_human(&rule.tool));
    match mode {
        mode::AUTO | mode::YOLO => policy.mode = Decision::Allow,
        mode::DONT_ASK => policy.mode = Decision::Deny,
        mode::READ_ONLY => {
            policy.mode = Decision::Deny;
            policy.read_only = true;
        }
        _ => policy.mode = Decision::Ask,
    }
    if mode != mode::YOLO {
        policy.ask.push(Rule {
            tool: "remember".to_owned(),
            ..Rule::default()
        });
        policy.ask.push(Rule {
            tool: "forget".to_owned(),
            ..Rule::default()
        });
    }
    policy
}

/// Receipt outcomes (Go: `ApproveFrom`'s outcome, `askOutcomeTimedOut`).
/// `timed_out` is the host's own answer, never a person's.
pub mod outcome {
    pub const ALLOW_ONCE: &str = "allow_once";
    pub const ALLOW_SESSION: &str = "allow_session";
    pub const ALLOW_PERSIST: &str = "allow_persist";
    pub const DENY: &str = "deny";
    pub const ASK_ANSWERED: &str = "answered";
    pub const TIMED_OUT: &str = "timed_out";
    pub const CANCELLED: &str = "cancelled";
}

/// A decision about one pending tool prompt (Go: `Approve`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct DecisionInput {
    pub allow: bool,
    pub session: bool,
    pub persist: bool,
}

/// How an ask's wait ended, in the broker's own identities. The journal owner
/// maps these to its dispositions (Go: `closeBarrier(id, barrier…)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarrierEnd {
    Resolved,
    Cancelled,
    TimedOut,
}

/// The adjudication journal the ask lifecycle reports through (Go:
/// `openBarrier`/`closeBarrier` from the control layer). The broker calls it
/// around its own wait, so no caller can record one half and forget the other.
pub trait AskBarriers: Send + Sync {
    /// Records the debt before the card exists. A failing write aborts the ask:
    /// the alternative is asking a person a question the host has no record of
    /// owing (Go: `openBarrier` returns, never swallows, the error).
    fn opened(&self, id: &str, kind: &str, questions: &[AskQuestion])
    -> Result<(), std::io::Error>;
    /// Records how the barrier ended, best-effort: the answer already reached
    /// its owner, and refusing it here would strand a live turn.
    fn closed(&self, id: &str, end: BarrierEnd);
}

/// The barrier kind an ask journal writes (Go: `string(DecisionAsk)`).
pub const ASK_BARRIER_KIND: &str = "ask";

/// A structured answer to one question, in wire shape (Go: `event.AskAnswer`).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(default)]
pub struct AskAnswer {
    #[serde(rename = "questionId")]
    pub id: String,
    pub selected: Vec<String>,
}

/// The typed ask flow. `timed_out` and `cancelled` are the host's own causes,
/// never an empty answer a model can read as a person's choice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskResult {
    pub answers: Vec<AskAnswer>,
    pub timed_out: bool,
    pub cancelled: bool,
    /// The journal refused to record the barrier, so nobody was asked (Go:
    /// `ask` returns the `openBarrier` error instead of asking unrecorded);
    /// the string is the display cause, the identity is `Some`.
    pub unrecorded: Option<String>,
    pub id: String,
}

/// How long a prompt waits before the host answers "blocked" itself. Zero
/// waits indefinitely, which is correct for a terminal with a person at it
/// (Go: `approvalTimeout == 0`). A headless caller must set it so a walked-
/// away user cannot wedge the session.
#[derive(Debug, Clone, Copy)]
pub struct ApprovalConfig {
    pub mode: &'static str,
    pub timeout: Duration,
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            mode: mode::ASK,
            timeout: Duration::ZERO,
        }
    }
}

/// The two halves of one snapshot, in emission order: approvals first, then
/// questions (Go `emitPendingPrompts`). `prompt_serial` admits at most one
/// prompt at a time, so a live run carries one entry; the shape stays a list
/// because that invariant is the serialization's, not the snapshot's.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PendingPrompts {
    pub approvals: Vec<WireApproval>,
    pub asks: Vec<Ask>,
}

impl PendingPrompts {
    pub fn is_empty(&self) -> bool {
        self.approvals.is_empty() && self.asks.is_empty()
    }

    /// The prompts as the event frames a client re-renders from.
    pub fn events(&self) -> Vec<Event> {
        self.approvals
            .iter()
            .cloned()
            .map(|approval| Event {
                kind: kind::APPROVAL_REQUEST.to_owned(),
                approval: Some(approval),
                ..Event::default()
            })
            .chain(self.asks.iter().cloned().map(|ask| Event {
                kind: kind::ASK_REQUEST.to_owned(),
                ask: Some(ask),
                ..Event::default()
            }))
            .collect()
    }
}

#[derive(Debug, Clone, Copy)]
struct Approved {
    allow: bool,
    session: bool,
    persist: bool,
}

enum Reply {
    Approval(Sender<Approved>),
    Ask(Sender<Vec<AskAnswer>>),
}

struct Pending {
    tool: String,
    reply: Option<Reply>,
    /// The frame the frontend was shown, kept so a client that attaches
    /// after the emission can still render the card it is blocked on.
    shown: ShownPrompt,
}

/// What one pending prompt looks like on the wire (Go: the `event.Approval` /
/// `event.Ask` a reconnect is re-emitted). The approval payload is the larger
/// of the two and rides boxed; a map of live prompts should not carry the
/// approval's size in every entry.
#[derive(Debug, Clone)]
enum ShownPrompt {
    Approval(Box<WireApproval>),
    Ask(Box<Ask>),
}

impl ShownPrompt {
    fn id(&self) -> &str {
        match self {
            ShownPrompt::Approval(a) => &a.id,
            ShownPrompt::Ask(a) => &a.id,
        }
    }

    /// The event frame this prompt is delivered as. One frame per prompt, so
    /// a replayed card and the original emission cannot disagree.
    fn event(&self) -> Event {
        match self {
            ShownPrompt::Approval(approval) => Event {
                kind: kind::APPROVAL_REQUEST.to_owned(),
                approval: Some((**approval).clone()),
                ..Event::default()
            },
            ShownPrompt::Ask(ask) => Event {
                kind: kind::ASK_REQUEST.to_owned(),
                ask: Some((**ask).clone()),
                ..Event::default()
            },
        }
    }
}

#[derive(Default)]
struct ApprovalLifetime {
    cancelled: bool,
}

/// The bookkeeping half of approval (Go: `approvalManager`): it touches only
/// its own state and never calls back into the agent.
struct Manager {
    next: u64,
    prefix: String,
    pending: HashMap<String, Pending>,
    grants: Vec<(String, String)>,
    lifetime: ApprovalLifetime,
}

impl Manager {
    fn new() -> Self {
        Self {
            next: 0,
            prefix: random_prefix(),
            pending: HashMap::new(),
            grants: Vec::new(),
            lifetime: ApprovalLifetime::default(),
        }
    }

    fn issue(&mut self) -> String {
        self.next += 1;
        format!("{}-{}", self.prefix, self.next)
    }

    fn grant_allows(&self, tool: &str, subject: &str) -> bool {
        self.grants.iter().any(|(t, s)| {
            reasonix_safety::permission::session_grant_matches(
                &reasonix_safety::permission::session_grant_rule_for_scope(t, s),
                tool,
                subject,
            )
        })
    }

    fn grant(&mut self, tool: &str, subject: &str) {
        if !self.grant_allows(tool, subject) {
            self.grants.push((tool.to_owned(), subject.to_owned()));
        }
    }

    /// What this session was allowed on a prompt, as the rules they stand for,
    /// sorted so a reader sees the same order twice (Go: `sessionGrants`).
    fn session_grants(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .grants
            .iter()
            .map(|(tool, subject)| {
                reasonix_safety::permission::session_grant_rule_for_scope(tool, subject)
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Takes back a rule a prompt allowed, or every rule when `rule` is empty.
    /// Drops each pair deriving the rule, since a kept pair would keep both the
    /// listing and the allowance (Go: `revokeSessionGrant`). Counts pairs.
    fn revoke_session_grant(&mut self, rule: &str) -> usize {
        let before = self.grants.len();
        if rule.is_empty() {
            self.grants.clear();
        } else {
            self.grants.retain(|(tool, subject)| {
                reasonix_safety::permission::session_grant_rule_for_scope(tool, subject) != rule
            });
        }
        before - self.grants.len()
    }
}

fn random_prefix() -> String {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).expect("CSPRNG for prompt ids");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect()
}

fn ask_subject(questions: &[AskQuestion]) -> String {
    let parts: Vec<String> = questions
        .iter()
        .map(|q| {
            let prompt = if q.prompt.trim().is_empty() {
                q.header.trim()
            } else {
                q.prompt.trim()
            };
            format!("{prompt}: (pending)")
        })
        .collect();
    clip(&parts.join(" | "), 240)
}

/// The host-owned approval surface. One broker serves both the Gate (tool
/// decisions) and the Asker (the `ask` tool); they share the id space and
/// the one-decision-in-flight rule.
#[derive(Clone)]
pub struct ApprovalBroker {
    manager: Arc<Mutex<Manager>>,
    /// Held across a blocking wait; answer paths never take it.
    prompt_serial: Arc<Mutex<()>>,
    /// Serializes prompt emission against snapshot reads (Go
    /// `promptEmitMu`): a snapshot that ran between registering a prompt and
    /// emitting it would list a card the client never received, and one that
    /// ran just after would list nothing while the event was still in flight.
    prompt_emit: Arc<Mutex<()>>,
    config: ApprovalConfig,
    session: Arc<Session>,
    sink: Arc<dyn Sink>,
    barriers: Arc<Mutex<Option<Arc<dyn AskBarriers>>>>,
}

impl ApprovalBroker {
    pub fn new(config: ApprovalConfig, session: Arc<Session>, sink: Arc<dyn Sink>) -> Arc<Self> {
        Arc::new(Self {
            manager: Arc::new(Mutex::new(Manager::new())),
            prompt_serial: Arc::new(Mutex::new(())),
            prompt_emit: Arc::new(Mutex::new(())),
            config,
            session,
            sink,
            barriers: Arc::new(Mutex::new(None)),
        })
    }

    /// Installs the adjudication journal the ask lifecycle folds through.
    pub fn install_barriers(&self, barriers: Arc<dyn AskBarriers>) {
        *self.barriers.lock().expect("barriers lock") = Some(barriers);
    }

    fn barriers(&self) -> Option<Arc<dyn AskBarriers>> {
        self.barriers.lock().expect("barriers lock").clone()
    }

    /// Answers a pending tool prompt by id. Unknown or answered ids are
    /// ignored (Go: `Approve` ignores expired identities).
    pub fn decide(&self, id: &str, input: DecisionInput) -> bool {
        let (reply, approved) = {
            let mut m = self.manager.lock().expect("approval manager lock");
            if m.lifetime.cancelled {
                return false;
            }
            if !m
                .pending
                .get(id)
                .is_some_and(|p| matches!(&p.reply, Some(Reply::Approval(_))))
            {
                return false;
            }
            let Some(p) = m.pending.remove(id) else {
                return false;
            };
            let (session_grant, persist_grant) = approval_grants(&p.tool);
            (
                p.reply,
                Approved {
                    allow: input.allow,
                    session: input.allow && input.session && session_grant,
                    persist: input.allow && input.persist && persist_grant,
                },
            )
        };
        if let Some(Reply::Approval(tx)) = reply {
            let _ = tx.send(approved);
        }
        true
    }

    /// Invalidates every live prompt and wakes its waiter. A later answer to
    /// one of those ids is no longer a decision the run can consume.
    pub fn cancel_pending(&self) {
        let mut m = self.manager.lock().expect("approval manager lock");
        m.lifetime.cancelled = true;
        m.pending.clear();
    }

    pub fn reset_for_turn(&self) {
        self.manager
            .lock()
            .expect("approval manager lock")
            .lifetime
            .cancelled = false;
    }

    /// Commits an explicit grant only after the waiting call received the
    /// answer. Timeout and cancellation therefore cannot leave authorization
    /// for a call that never consumed the decision.
    fn commit_grant(
        &self,
        tool: &str,
        subject: &str,
        approved: &Approved,
    ) -> Result<(), GateError> {
        let mut m = self.manager.lock().expect("approval manager lock");
        if m.lifetime.cancelled {
            return Err(GateError::cancelled());
        }
        if approved.allow && approved.session && approval_grants(tool).0 {
            m.grant(tool, subject);
        }
        Ok(())
    }

    /// Answers a pending structured question by id (Go: `AnswerQuestion`).
    pub fn answer(&self, id: &str, answers: Vec<AskAnswer>) -> bool {
        let reply = {
            let mut m = self.manager.lock().expect("approval manager lock");
            if m.lifetime.cancelled {
                return false;
            }
            if !m
                .pending
                .get(id)
                .is_some_and(|p| matches!(&p.reply, Some(Reply::Ask(_))))
            {
                return false;
            }
            m.pending.remove(id).and_then(|p| p.reply)
        };
        match reply {
            Some(Reply::Ask(tx)) => {
                let _ = tx.send(answers);
                true
            }
            _ => false,
        }
    }

    fn record(&self, id: &str, kind: &str, tool: &str, subject: &str, outcome: &str) {
        let receipt = DecisionReceipt {
            id: id.to_owned(),
            kind: kind.to_owned(),
            tool: tool.to_owned(),
            subject: clip(subject.trim(), 240),
            outcome: outcome.to_owned(),
            ..DecisionReceipt::default()
        };
        self.session.add_decision_receipt(receipt);
        self.sink.emit(Event {
            kind: kind::NOTICE.to_owned(),
            code: notice_code::DECISION_RECEIPT.to_owned(),
            level: level::INFO.to_owned(),
            text: format!("Decision recorded: {outcome}"),
            decision_receipt: Some(reasonix_contract::eventwire::event::DecisionReceipt {
                id: id.to_owned(),
                kind: kind.to_owned(),
                tool: tool.to_owned(),
                subject: clip(subject.trim(), 240),
                outcome: outcome.to_owned(),
                ..Default::default()
            }),
            ..Event::default()
        });
    }

    fn wait_approval(&self, id: &str, rx: Receiver<Approved>) -> Result<Approved, GateError> {
        if self.config.timeout.is_zero() {
            return rx.recv().map_err(|_| GateError::cancelled());
        }
        match rx.recv_timeout(self.config.timeout) {
            Ok(a) => Ok(a),
            Err(RecvTimeoutError::Timeout) => {
                let mut m = self.manager.lock().expect("approval manager lock");
                if m.pending.remove(id).is_some() {
                    Err(GateError::timed_out())
                } else if m.lifetime.cancelled {
                    Err(GateError::cancelled())
                } else {
                    // A resolver may have removed the id before the timer won;
                    // a stalled delivery must not wedge the turn indefinitely.
                    drop(m);
                    rx.recv_timeout(Duration::from_secs(1))
                        .map_err(|_| GateError::timed_out())
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if self
                    .manager
                    .lock()
                    .expect("approval manager lock")
                    .lifetime
                    .cancelled
                {
                    Err(GateError::cancelled())
                } else {
                    Err(GateError::timed_out())
                }
            }
        }
    }

    fn wait_ask(&self, id: &str, rx: Receiver<Vec<AskAnswer>>) -> (Vec<AskAnswer>, bool, bool) {
        let (answers, timed_out, cancelled) = if self.config.timeout.is_zero() {
            match rx.recv() {
                Ok(a) => (Some(a), false, false),
                Err(_) => (None, false, true),
            }
        } else {
            match rx.recv_timeout(self.config.timeout) {
                Ok(a) => (Some(a), false, false),
                Err(RecvTimeoutError::Timeout) => {
                    let mut m = self.manager.lock().expect("approval manager lock");
                    if m.pending.remove(id).is_some() {
                        (None, true, false)
                    } else if m.lifetime.cancelled {
                        (None, false, true)
                    } else {
                        // answer() may have removed the id and still be sending;
                        // Go bounds this in-flight delivery wait at one second.
                        drop(m);
                        match rx.recv_timeout(Duration::from_secs(1)) {
                            Ok(a) => (Some(a), false, false),
                            Err(_) => (None, true, false),
                        }
                    }
                }
                Err(RecvTimeoutError::Disconnected) => (None, false, true),
            }
        };
        (answers.unwrap_or_default(), timed_out, cancelled)
    }

    /// Shows one prompt to the frontend, holding off snapshot reads until the
    /// pending record exists. Registration precedes the emission, so a client
    /// that attached between the two is served the prompt by the snapshot
    /// rather than waiting on an event that already went out.
    fn emit_prompt(&self, shown: &ShownPrompt) {
        let _emitting = self.prompt_emit.lock().unwrap_or_else(|e| e.into_inner());
        self.sink.emit(shown.event());
    }

    /// The prompts this run is blocked on, in a stable order (Go
    /// `replayPendingPromptsTo`). Taken under the emission lock, so a prompt
    /// raised during the read is either in the snapshot or numbered after
    /// it — never half-registered in neither.
    pub fn pending_prompts(&self) -> PendingPrompts {
        let _emitting = self.prompt_emit.lock().unwrap_or_else(|e| e.into_inner());
        self.snapshot_prompts()
    }

    /// What a prompt allowed for this session alone, as rule strings. Nothing
    /// wrote these down, so a reader holding only the config file sees less
    /// than the agent may currently do (Go: `Controller.PermissionRules`).
    pub fn session_grants(&self) -> Vec<String> {
        self.manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_grants()
    }

    /// Takes back a rule a prompt allowed for this session alone, or every one
    /// of them when `rule` is empty, answering how many grants it removed
    /// (Go: `Controller.RevokeSessionGrant`).
    pub fn revoke_session_grant(&self, rule: &str) -> usize {
        self.manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .revoke_session_grant(rule)
    }

    /// Subscribes a client and reads the pending prompts as one handoff (Go
    /// `ReplayPendingPromptsWith`): no prompt can be emitted between the
    /// subscription and the snapshot, so a client that attached while a card
    /// was open either receives the original event or finds it in the
    /// snapshot — never neither.
    pub fn prompt_handoff<T>(&self, subscribe: impl FnOnce() -> T) -> (T, PendingPrompts) {
        let _emitting = self.prompt_emit.lock().unwrap_or_else(|e| e.into_inner());
        let subscribed = subscribe();
        (subscribed, self.snapshot_prompts())
    }

    fn snapshot_prompts(&self) -> PendingPrompts {
        let manager = self.manager.lock().expect("approval manager lock");
        let mut shown: Vec<&ShownPrompt> = manager.pending.values().map(|p| &p.shown).collect();
        // Stable ordering, so a snapshot round-trip compares equal regardless
        // of map iteration order.
        shown.sort_by(|a, b| a.id().cmp(b.id()));
        let mut out = PendingPrompts::default();
        for s in shown {
            match s {
                ShownPrompt::Approval(a) => out.approvals.push((**a).clone()),
                ShownPrompt::Ask(a) => out.asks.push((**a).clone()),
            }
        }
        out
    }

    /// Re-emits every prompt this run is blocked on, so a frontend that
    /// reconnected after the original emission can rebuild its card (Go
    /// `ReplayPendingPrompts`).
    pub fn replay_pending_prompts(&self) {
        for event in self.pending_prompts().events() {
            self.sink.emit(event);
        }
    }

    /// The frame one pending prompt was shown as.
    fn shown(&self, id: &str) -> Option<ShownPrompt> {
        self.manager
            .lock()
            .expect("approval manager lock")
            .pending
            .get(id)
            .map(|p| p.shown.clone())
    }

    /// The typed ask flow. A host building an `ask` tool calls this rather
    /// than the plain [`crate::Asker`] seam so a skip stays distinguishable.
    pub fn ask_questions(&self, questions: &[AskQuestion]) -> AskResult {
        let serial = self.prompt_serial.lock().unwrap_or_else(|e| e.into_inner());
        let subject = ask_subject(questions);
        let id = {
            let mut m = self.manager.lock().expect("approval manager lock");
            if m.lifetime.cancelled {
                return AskResult {
                    cancelled: true,
                    ..AskResult::default()
                };
            }
            m.issue()
        };
        // The record comes before the registration: a question a frontend can
        // already answer must never outrun the journal that owes it (Go
        // openBarrier before registerAsk; a failed write aborts the ask).
        let journal = self.barriers();
        if let Some(journal) = &journal
            && let Err(err) = journal.opened(&id, ASK_BARRIER_KIND, questions)
        {
            return AskResult {
                id,
                unrecorded: Some(err.to_string()),
                ..AskResult::default()
            };
        }
        let (tx, rx) = mpsc::channel();
        {
            let mut m = self.manager.lock().expect("approval manager lock");
            if m.lifetime.cancelled {
                drop(m);
                if let Some(journal) = &journal {
                    journal.closed(&id, BarrierEnd::Cancelled);
                }
                return AskResult {
                    cancelled: true,
                    id,
                    ..AskResult::default()
                };
            }
            let ask = Ask {
                id: id.clone(),
                questions: questions.to_vec(),
                ..Ask::default()
            };
            m.pending.insert(
                id.clone(),
                Pending {
                    tool: String::new(),
                    reply: Some(Reply::Ask(tx)),
                    shown: ShownPrompt::Ask(Box::new(ask)),
                },
            );
        }
        // The shown payload is the one the pending record keeps, so a replayed
        // prompt and the original emission are the same bytes.
        if let Some(shown) = self.shown(&id) {
            self.emit_prompt(&shown);
        }
        let (answers, timed_out, cancelled) = self.wait_ask(&id, rx);
        if let Some(journal) = &journal {
            let end = if cancelled {
                BarrierEnd::Cancelled
            } else if timed_out {
                BarrierEnd::TimedOut
            } else {
                BarrierEnd::Resolved
            };
            journal.closed(&id, end);
        }
        let outcome = if cancelled {
            outcome::CANCELLED
        } else if timed_out {
            outcome::TIMED_OUT
        } else {
            outcome::ASK_ANSWERED
        };
        self.record(&id, "ask", "", &subject, outcome);
        drop(serial);
        AskResult {
            answers,
            timed_out,
            cancelled,
            unrecorded: None,
            id,
        }
    }

    fn run_approval(&self, tool: &str, subject: &str, reason: &str) -> Result<Approved, GateError> {
        let allowed = Approved {
            allow: true,
            session: false,
            persist: false,
        };
        let (session_grant, persist_grant) = approval_grants(tool);
        // YOLO stands in for nobody on an ordinary tool prompt (Go:
        // `preApproved`). Fresh-human decisions and the ask tool are never
        // answered by a posture.
        if self.config.mode == mode::YOLO && !requires_fresh_human(tool) {
            return Ok(allowed);
        }
        {
            let m = self.manager.lock().expect("approval manager lock");
            if m.lifetime.cancelled {
                return Err(GateError::cancelled());
            }
            if session_grant && m.grant_allows(tool, subject) {
                return Ok(allowed);
            }
        }
        let serial = self.prompt_serial.lock().unwrap_or_else(|e| e.into_inner());
        let (view_tx, rx) = mpsc::channel();
        let id = {
            let mut m = self.manager.lock().expect("approval manager lock");
            if m.lifetime.cancelled {
                return Err(GateError::cancelled());
            }
            if session_grant && m.grant_allows(tool, subject) {
                return Ok(allowed);
            }
            let id = m.issue();
            let shown = WireApproval {
                id: id.clone(),
                tool: tool.to_owned(),
                subject: subject.to_owned(),
                reason: reason.to_owned(),
                reason_code: explicit_reason_code(tool, subject),
                fresh: requires_fresh_human(tool),
                allows_session: session_grant,
                allows_persist: persist_grant,
                ..WireApproval::default()
            };
            m.pending.insert(
                id.clone(),
                Pending {
                    tool: tool.to_owned(),
                    reply: Some(Reply::Approval(view_tx)),
                    shown: ShownPrompt::Approval(Box::new(shown)),
                },
            );
            id
        };
        if let Some(shown) = self.shown(&id) {
            self.emit_prompt(&shown);
        }
        let approved = self.wait_approval(&id, rx);
        drop(serial);
        let approved = match approved {
            Ok(approved) => self
                .commit_grant(tool, subject, &approved)
                .map(|()| approved),
            Err(err) => Err(err),
        };
        // A timeout is the host's own denial; the record names it so a
        // frontend can settle the card it showed (Go: `endUnansweredAsk`
        // records a receipt even when its answer never arrived).
        let outcome = match &approved {
            Err(GateError::Cancelled) => outcome::CANCELLED,
            Ok(a) if a.allow => match (a.persist, a.session) {
                (true, _) => outcome::ALLOW_PERSIST,
                (false, true) => outcome::ALLOW_SESSION,
                (false, false) => outcome::ALLOW_ONCE,
            },
            _ => outcome::DENY,
        };
        self.record(&id, "tool", tool, subject, outcome);
        approved
    }
}

/// A call whose shape requires a fresh person cannot be answered by a posture
/// or a configured session-allow rule; an explicit grant follows
/// [`approval_grants`] (Go: `RequiresFreshHumanApprovalTool`).
fn requires_fresh_human(tool: &str) -> bool {
    // The Rust write-fence and install names stay stricter: this broker has no
    // separate request-fresh flag, so dropping them would let YOLO answer.
    matches!(
        tool,
        "plan_approval"
            | "remember"
            | "forget"
            | "mod_check"
            | "origin_check"
            | "sandbox_escape"
            | reasonix_safety::permission::EXTEND_WRITE_PATHS
            | "config_write"
            | reasonix_safety::permission::INSTALL_SOURCE_TOOL
            | reasonix_safety::permission::NETWORK_EGRESS
            | reasonix_safety::permission::PAID_SEARCH
            | reasonix_safety::permission::MCP_SIGNIN
            | "mcp_scope_upgrade"
            | "setting_change"
            | "setting_change_elevated"
    )
}

fn approval_grants(tool: &str) -> (bool, bool) {
    if !requires_fresh_human(tool) {
        return (true, true);
    }
    let session = matches!(
        tool,
        "sandbox_escape"
            | reasonix_safety::permission::EXTEND_WRITE_PATHS
            | "config_write"
            | reasonix_safety::permission::INSTALL_SOURCE_TOOL
            | reasonix_safety::permission::NETWORK_EGRESS
            | reasonix_safety::permission::PAID_SEARCH
            | reasonix_safety::permission::MCP_SIGNIN
            | "setting_change"
    );
    (session, false)
}

/// Names why a call needs a person rather than auto or a broad rule (Go:
/// `ExplicitApprovalCode`). The code is the identity a window renders; the
/// decision stays with the host.
fn explicit_reason_code(tool: &str, subject: &str) -> String {
    if tool.eq_ignore_ascii_case("bash")
        && reasonix_safety::permission::gate::bash_subject_approval_blocker(subject)
            != reasonix_safety::permission::BashApprovalBlocker::None
    {
        return "dynamic_bash".to_owned();
    }
    if reasonix_safety::permission::rule_group::is_browser_tool(tool)
        && subject.starts_with(reasonix_safety::permission::BROWSER_SCRIPT_PREFIX)
    {
        return "browser_script".to_owned();
    }
    if reasonix_safety::permission::rule_group::is_computer_tool(tool) {
        return "computer_use".to_owned();
    }
    String::new()
}

impl Approver for ApprovalBroker {
    fn approve(
        &self,
        tool_name: &str,
        subject: &str,
        _args: &RawValue,
        policy_reason: &str,
    ) -> Result<(bool, bool, String), GateError> {
        let approved = self.run_approval(tool_name, subject, policy_reason)?;
        Ok((approved.allow, approved.persist, String::new()))
    }
}

/// The agent's per-call Gate seam backed by the composed safety gate.
pub struct InteractiveGate {
    safety: Arc<reasonix_safety::permission::Gate>,
    memory: Option<Arc<dyn MemoryRuntime>>,
}

impl InteractiveGate {
    pub fn new(broker: &Arc<ApprovalBroker>, base: &Policy, config: &ApprovalConfig) -> Self {
        // A posture with nobody to answer refuses every would-ask call
        // instead of opening a prompt with no decision behind it.
        let approver: Option<Arc<dyn Approver>> = match config.mode {
            mode::DONT_ASK | mode::READ_ONLY => None,
            _ => Some(broker.clone()),
        };
        Self {
            safety: Arc::new(reasonix_safety::permission::Gate::new(
                policy_for_mode(base, config.mode),
                approver,
            )),
            memory: None,
        }
    }

    pub fn with_memory(mut self, memory: Arc<dyn MemoryRuntime>) -> Self {
        self.memory = Some(memory);
        self
    }

    /// The safety verdict with its refusal code (Go: `permission.VerdictOf`).
    pub fn verdict(&self, tool: &str, args: &serde_json::Value, read_only: bool) -> SafetyVerdict {
        if low_risk_remember_allowed(&self.safety, self.memory.as_ref(), tool, args, read_only) {
            return SafetyVerdict {
                allow: true,
                ..SafetyVerdict::default()
            };
        }
        composed_verdict(&self.safety, tool, args, read_only)
    }
}

fn low_risk_remember_allowed(
    safety: &reasonix_safety::permission::Gate,
    memory: Option<&Arc<dyn MemoryRuntime>>,
    tool: &str,
    args: &serde_json::Value,
    read_only: bool,
) -> bool {
    if tool != "remember" || read_only {
        return false;
    }
    let Some(memory) = memory else {
        return false;
    };
    let Some(raw) = raw_args(args) else {
        return false;
    };
    let asks = {
        let policy = safety.policy.lock().expect("permission policy lock");
        policy.mode != Decision::Deny
            && !policy.read_only
            && policy.decide(tool, read_only, &raw) == Decision::Ask
    };
    asks && memory.allow_low_risk_remember(args)
}

fn raw_args(args: &serde_json::Value) -> Option<Box<RawValue>> {
    let raw = serde_json::to_string(args).ok()?;
    RawValue::from_string(raw).ok()
}

fn composed_verdict(
    safety: &reasonix_safety::permission::Gate,
    tool: &str,
    args: &serde_json::Value,
    read_only: bool,
) -> SafetyVerdict {
    let Some(raw) = raw_args(args) else {
        return SafetyVerdict::default();
    };
    match safety.verdict(tool, &raw, read_only, "") {
        Ok(v) => v,
        Err(GateError::Cancelled) => SafetyVerdict {
            reason:
                "the host cancelled this turn while waiting for approval: no decision was recorded, so the call was blocked"
                    .to_owned(),
            code: reasonix_safety::permission::REFUSAL_UNATTENDED.to_owned(),
            ..SafetyVerdict::default()
        },
        Err(GateError::TimedOut) => SafetyVerdict {
            reason:
                "no answer within the approval timeout: nobody answered, so the call was blocked"
                    .to_owned(),
            code: reasonix_safety::permission::REFUSAL_UNATTENDED.to_owned(),
            ..SafetyVerdict::default()
        },
    }
}

pub struct HeadlessGate {
    safety: Arc<reasonix_safety::permission::Gate>,
    memory: Option<Arc<dyn MemoryRuntime>>,
}

impl HeadlessGate {
    pub fn new(base: &Policy) -> Self {
        // No posture was supplied: keep the configured writer fallback while
        // retaining the fresh-human memory fence.
        let mut policy = policy_for_mode(base, mode::ASK);
        policy.mode = base.mode;
        Self {
            safety: Arc::new(reasonix_safety::permission::Gate::new(policy, None)),
            memory: None,
        }
    }

    pub fn with_memory(mut self, memory: Arc<dyn MemoryRuntime>) -> Self {
        self.memory = Some(memory);
        self
    }

    fn verdict(
        &self,
        tool: &str,
        args: &serde_json::Value,
        read_only: bool,
    ) -> crate::seams::GateVerdict {
        if low_risk_remember_allowed(&self.safety, self.memory.as_ref(), tool, args, read_only) {
            return crate::seams::GateVerdict {
                allow: true,
                ..crate::seams::GateVerdict::default()
            };
        }
        let Some(raw) = raw_args(args) else {
            return crate::seams::GateVerdict::default();
        };
        let media_asks = tool.eq_ignore_ascii_case("read_video")
            && self
                .safety
                .policy
                .lock()
                .expect("permission policy lock")
                .decide(tool, read_only, &raw)
                == Decision::Ask;
        if media_asks {
            // No OS sandbox bounds the decoder in this build, and this gate has
            // nobody who can answer the media Ask.
            return crate::seams::GateVerdict {
                allow: false,
                reason: "read_video decodes untrusted media and needs a person when no sandbox bounds it, but no approver is attached to this session".to_owned(),
                refusal_code: reasonix_safety::permission::REFUSAL_UNATTENDED.to_owned(),
            };
        }
        let v = composed_verdict(&self.safety, tool, args, read_only);
        crate::seams::GateVerdict {
            allow: v.allow,
            reason: v.reason,
            refusal_code: v.code,
        }
    }
}

impl crate::seams::Gate for HeadlessGate {
    fn check(&self, tool: &str, args: &serde_json::Value, read_only: bool) -> Result<bool, String> {
        Ok(self.verdict(tool, args, read_only).allow)
    }

    fn check_verdict(
        &self,
        tool: &str,
        args: &serde_json::Value,
        read_only: bool,
    ) -> crate::seams::GateVerdict {
        self.verdict(tool, args, read_only)
    }
}

impl crate::seams::Gate for InteractiveGate {
    fn check(&self, tool: &str, args: &serde_json::Value, read_only: bool) -> Result<bool, String> {
        Ok(self.verdict(tool, args, read_only).allow)
    }

    fn check_verdict(
        &self,
        tool: &str,
        args: &serde_json::Value,
        read_only: bool,
    ) -> crate::seams::GateVerdict {
        let v = self.verdict(tool, args, read_only);
        crate::seams::GateVerdict {
            allow: v.allow,
            reason: v.reason,
            refusal_code: v.code,
        }
    }
}

/// The agent's [`crate::Asker`] seam backed by the same broker. The timeout
/// is an identity on the outcome, so the tool renders a skip rather than an
/// empty answer a model could read as a dismissal.
pub struct BrokerAsker(pub Arc<ApprovalBroker>);

impl crate::seams::Asker for BrokerAsker {
    fn ask(&self, questions: &[AskQuestion]) -> crate::seams::AskOutcome {
        let result = self.0.ask_questions(questions);
        crate::seams::AskOutcome {
            answers: result
                .answers
                .into_iter()
                .map(|a| crate::seams::AskAnswer {
                    question_id: a.id,
                    selected: a.selected,
                    value: None,
                })
                .collect(),
            timed_out: result.timed_out.then_some(self.0.config.timeout),
            cancelled: result.cancelled,
            unrecorded: result.unrecorded,
        }
    }
}
/// The call's subject, read from args by the owner of rule matching.
pub fn call_subject(args: &serde_json::Value) -> String {
    let Ok(raw) = serde_json::to_string(args) else {
        return String::new();
    };
    match RawValue::from_string(raw) {
        Ok(raw) => subject(&raw),
        Err(_) => String::new(),
    }
}

#[cfg(test)]
mod tests;
