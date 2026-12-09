use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sha2::{Digest, Sha256};

use reasonix_agent::window::is_compaction_summary;
use reasonix_contract::provider::{Message, Role};
use reasonix_state::memory::{
    self, FactStamp, Memory, SaveOptions, assess_remember_write, fact_at, instructions_block_for,
    stamp_of_fact,
};
use reasonix_state::sessionstore::preview::leading_transient_block;
use reasonix_tools::builtin::memory::{MemoryRecord, MemoryRuntime, MemorySaveRequest};

use crate::memory::FilesystemMemoryStore;
use crate::memory_prompt::MemoryProjectionPolicy;

#[derive(Clone, Debug, PartialEq)]
pub struct MemorySuggestion {
    pub id: String,
    pub memory: Memory,
    pub at: DateTime<Utc>,
}

#[derive(Debug)]
pub enum MemorySuggestionError {
    NotFound(String),
    Store(memory::Error),
}

impl fmt::Display for MemorySuggestionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(id) => write!(formatter, "memory.suggestion_not_found: {id}"),
            Self::Store(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for MemorySuggestionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotFound(_) => None,
            Self::Store(error) => Some(error),
        }
    }
}

#[derive(Debug)]
pub(crate) struct MemoryRuntimeState {
    book: Mutex<MemoryRuntimeBook>,
    writes: Mutex<()>,
    pub(crate) prompt: Mutex<MemoryPromptState>,
}

#[derive(Debug)]
pub(crate) struct MemoryPromptState {
    pub(crate) set: Arc<memory::Set>,
    projections: BTreeMap<String, TurnProjection>,
    policy: MemoryProjectionPolicy,
}

#[derive(Debug, Clone, Default)]
struct TurnProjection {
    instructions: String,
    notes: Vec<String>,
    recall: String,
}

impl Default for MemoryPromptState {
    fn default() -> Self {
        Self {
            set: Arc::new(memory::Set::default()),
            projections: BTreeMap::new(),
            policy: MemoryProjectionPolicy::default(),
        }
    }
}

impl MemoryRuntimeState {
    pub(crate) fn with_prompt(set: memory::Set) -> Self {
        Self::with_prompt_and_policy(set, MemoryProjectionPolicy::default())
    }

    pub(crate) fn with_prompt_and_policy(set: memory::Set, policy: MemoryProjectionPolicy) -> Self {
        Self {
            book: Mutex::new(MemoryRuntimeBook::default()),
            writes: Mutex::new(()),
            prompt: Mutex::new(MemoryPromptState {
                set: Arc::new(set),
                policy,
                ..MemoryPromptState::default()
            }),
        }
    }

    pub(crate) fn queue_note(&self, note: &str) {
        self.book
            .lock()
            .expect("memory runtime lock")
            .delivery
            .pending_notes
            .push(note.to_owned());
    }
}

#[derive(Debug, Default)]
struct MemoryRuntimeBook {
    delivery: DeliveryState,
    suggestions: SuggestionState,
    claims: ClaimState,
    proactive: ProactiveState,
}

#[derive(Debug, Default)]
struct DeliveryState {
    facts: Vec<DeliveredFact>,
    pending_notes: Vec<String>,
    last_recall: Option<Arc<memory::RecallResult>>,
}

#[derive(Debug, Clone)]
struct DeliveredFact {
    memory: Memory,
    stamp: FactStamp,
    tracked: bool,
}

#[derive(Debug, Default)]
struct SuggestionState {
    next: u64,
    items: Vec<MemorySuggestion>,
}

#[derive(Debug, Default)]
struct ClaimState {
    counts: HashMap<[u8; 32], usize>,
}

#[derive(Debug)]
struct ProactiveState {
    ask_before_remember: bool,
}

impl Default for ProactiveState {
    fn default() -> Self {
        Self {
            ask_before_remember: true,
        }
    }
}

impl FilesystemMemoryStore {
    pub fn authorize_auto_memory_write(&self, args: &Value) {
        let key = claim_key(args);
        let mut book = self.runtime.book.lock().expect("memory runtime lock");
        *book.claims.counts.entry(key).or_default() += 1;
    }

    pub fn revoke_auto_memory_write(&self, args: &Value) {
        let key = claim_key(args);
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .claims
            .counts
            .remove(&key);
    }

    pub fn clear_auto_memory_writes(&self) {
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .claims
            .counts
            .clear();
    }

    pub fn claim_auto_memory_write(&self, args: &Value) -> bool {
        let key = claim_key(args);
        let mut book = self.runtime.book.lock().expect("memory runtime lock");
        let Some(count) = book.claims.counts.get_mut(&key) else {
            return false;
        };
        if *count == 0 {
            book.claims.counts.remove(&key);
            return false;
        }
        *count -= 1;
        if *count == 0 {
            book.claims.counts.remove(&key);
        }
        true
    }

    pub fn allow_low_risk_remember(&self, args: &Value) -> bool {
        let asks_before = self
            .runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .proactive
            .ask_before_remember;
        let targets_existing = args
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty());
        if asks_before && !targets_existing {
            return true;
        }
        let bytes = serde_json::to_vec(args).expect("JSON value serializes");
        if assess_remember_write(&self.store, &bytes).auto_allow {
            self.authorize_auto_memory_write(args);
            true
        } else {
            self.revoke_auto_memory_write(args);
            false
        }
    }

    pub fn set_ask_before_remember(&self, ask: bool) {
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .proactive
            .ask_before_remember = ask;
    }

    pub fn memory_suggestions(&self) -> Vec<MemorySuggestion> {
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .suggestions
            .items
            .clone()
    }

    pub fn suggest_memory(&self, request: MemorySaveRequest) -> Option<String> {
        if self.store.dir.as_os_str().is_empty() {
            return None;
        }
        let asks_before = self
            .runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .proactive
            .ask_before_remember;
        if !asks_before {
            return None;
        }
        let (memory, _) = self.candidate(request, Utc::now()).ok()?;
        let mut book = self.runtime.book.lock().expect("memory runtime lock");
        book.suggestions.next += 1;
        let id = format!("s{}", book.suggestions.next);
        book.suggestions.items.push(MemorySuggestion {
            id: id.clone(),
            memory,
            at: Utc::now(),
        });
        Some(id)
    }

    pub fn accept_memory_suggestion(
        &self,
        id: &str,
        edited: Option<Memory>,
    ) -> Result<PathBuf, MemorySuggestionError> {
        // A write into a store that cannot be read is not a write we can
        // complete: listing the active facts first surfaces the store's own
        // typed read failure (directory or fact) instead of an I/O error from
        // the attempt, and leaves the suggestion in place.
        self.store
            .list_active()
            .map_err(MemorySuggestionError::Store)?;
        let suggestion = self
            .runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .suggestions
            .take(id)
            .ok_or_else(|| MemorySuggestionError::NotFound(id.to_owned()))?;
        let mut fact = edited.unwrap_or_else(|| suggestion.memory.clone());
        if fact.name.is_empty() {
            fact.name = suggestion.memory.name.clone();
        }
        let note = saved_note(&fact);
        let outcome = self.save_suggestion_fact(fact, note);
        if outcome.is_err() {
            self.runtime
                .book
                .lock()
                .expect("memory runtime lock")
                .suggestions
                .restore(suggestion);
        }
        outcome
    }

    pub fn dismiss_memory_suggestion(&self, id: &str) -> Result<(), MemorySuggestionError> {
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .suggestions
            .take(id)
            .map(|_| ())
            .ok_or_else(|| MemorySuggestionError::NotFound(id.to_owned()))
    }

    pub fn queue_memory(&self, _note: &str, delivered: &[MemoryRecord]) {
        let _write = self.runtime.writes.lock().expect("memory write lock");
        let mut held = Vec::with_capacity(delivered.len());
        for record in delivered {
            let reference = if record.id.is_empty() {
                record.reference.as_str()
            } else {
                record.id.as_str()
            };
            if let Ok(Some(memory)) = self.store.read(reference) {
                held.push(memory);
            }
        }
        self.apply_delivery(held, None);
        self.reload_prompt();
    }

    pub fn delivered_facts(&self) -> Vec<Memory> {
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .delivery
            .facts
            .iter()
            .map(|fact| fact.memory.clone())
            .collect()
    }

    pub fn drain_pending_notes(&self) -> Vec<String> {
        std::mem::take(
            &mut self
                .runtime
                .book
                .lock()
                .expect("memory runtime lock")
                .delivery
                .pending_notes,
        )
    }

    pub fn last_memory_recall(&self) -> Option<Arc<memory::RecallResult>> {
        self.runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .delivery
            .last_recall
            .clone()
    }

    #[cfg(test)]
    pub fn set_retrieval(&self, enabled: bool) {
        self.runtime
            .prompt
            .lock()
            .expect("memory prompt lock")
            .policy
            .retrieval = enabled;
    }

    pub(crate) fn project_messages(
        &self,
        messages: &[Message],
    ) -> (Vec<Message>, Option<Arc<memory::RecallResult>>) {
        let keys = turn_keys(messages);
        let Some(index) = messages.iter().rposition(real_user) else {
            return (messages.to_vec(), None);
        };
        let source = &messages[index];
        let turn = &keys[index];
        let delivered = self
            .runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .delivery
            .facts
            .clone();
        self.refresh_delivered(&delivered);
        let mut book = self.runtime.book.lock().expect("memory runtime lock");
        let mut prompt = self.runtime.prompt.lock().expect("memory prompt lock");
        let mut decision = None;
        if let Some(projection) = prompt.projections.get_mut(turn) {
            projection
                .notes
                .extend(std::mem::take(&mut book.delivery.pending_notes));
        } else {
            let notes = std::mem::take(&mut book.delivery.pending_notes);
            let previous = newest_instruction(messages, &keys, &prompt.projections);
            let options = prompt.set.load_options();
            let discovered = if options.cwd.to_string_lossy().trim().is_empty() {
                String::new()
            } else {
                instructions_block_for(options, prompt.policy.instructions_unverified)
            };
            let instructions = if discovered.is_empty() {
                match previous.as_deref() {
                    Some(INSTRUCTIONS_CLEARED) => String::new(),
                    Some(_) => INSTRUCTIONS_CLEARED.to_owned(),
                    None => String::new(),
                }
            } else if previous.as_deref() == Some(discovered.as_str()) {
                String::new()
            } else {
                discovered
            };
            let recall = if let Some(carried) = existing_recall(source) {
                carried
            } else {
                let result = if !notes.is_empty() {
                    let mut result = memory::RecallResult::default();
                    result.suppress(
                        memory::SuppressionCode::CarriedNote,
                        "memory update already supplies the new fact",
                    );
                    result
                } else if !prompt.policy.retrieval {
                    let mut result = memory::RecallResult::default();
                    result.suppress(
                        memory::SuppressionCode::RetrievalOff,
                        "automatic recall is switched off for this turn",
                    );
                    result
                } else {
                    prompt
                        .set
                        .auto_recall(&source.raw_content, memory::RecallOptions::default())
                };
                if !result.hits.is_empty() {
                    let facts = result
                        .hits
                        .iter()
                        .map(|hit| hit.memory.clone())
                        .collect::<Vec<_>>();
                    let _ = self.store.record_use(&facts, true, Utc::now());
                    book.delivery.facts = facts
                        .into_iter()
                        .map(|fact| stamp_fact(&self.store, fact))
                        .collect();
                }
                let mut result = result;
                result.query = source.raw_content.trim().to_owned();
                let result = Arc::new(result);
                book.delivery.last_recall = Some(result.clone());
                decision = Some(result.clone());
                result.block().to_owned()
            };
            prompt.projections.insert(
                turn.clone(),
                TurnProjection {
                    instructions,
                    notes,
                    recall,
                },
            );
        }
        let projected = apply_projections(messages, &keys, &prompt.projections);
        (projected, decision)
    }

    fn save_suggestion_fact(
        &self,
        fact: Memory,
        note: String,
    ) -> Result<PathBuf, MemorySuggestionError> {
        let _write = self.runtime.writes.lock().expect("memory write lock");
        let result = self
            .store
            .save_with_options(fact, SaveOptions::default())
            .map_err(MemorySuggestionError::Store)?;
        self.apply_delivery(vec![result.memory.clone()], Some(note));
        self.reload_prompt();
        self.store
            .mark_reviewed(&result.memory, Utc::now())
            .map_err(MemorySuggestionError::Store)?;
        Ok(result.path)
    }

    fn refresh_delivered(&self, delivered: &[DeliveredFact]) {
        if delivered.is_empty() {
            return;
        }
        let _write = self.runtime.writes.lock().expect("memory write lock");
        for held in delivered {
            let unchanged = if held.tracked {
                held.stamp.same_content()
            } else {
                self.store
                    .read(&held.memory.id)
                    .ok()
                    .flatten()
                    .is_some_and(|memory| same_fact(&held.memory, &memory))
            };
            if unchanged {
                continue;
            }
            self.reload_prompt();
            self.apply_delivery(Vec::new(), None);
            return;
        }
    }

    fn apply_delivery(&self, delivered: Vec<Memory>, note: Option<String>) {
        let previous = self
            .runtime
            .book
            .lock()
            .expect("memory runtime lock")
            .delivery
            .facts
            .clone();
        let mut settled = Vec::with_capacity(previous.len() + delivered.len());
        for held in previous {
            if let Ok(Some(memory)) = self.store.read(&held.memory.id) {
                settled.push(stamp_fact(&self.store, memory));
            }
        }
        for memory in delivered {
            let fact = stamp_fact(&self.store, memory);
            if let Some(index) = settled
                .iter()
                .position(|existing| same_file(existing, &fact))
            {
                settled[index] = fact;
            } else {
                settled.push(fact);
            }
        }
        let mut book = self.runtime.book.lock().expect("memory runtime lock");
        book.delivery.facts = settled;
        if let Some(note) = note {
            book.delivery.pending_notes.push(note);
        }
    }
}

impl MemoryRuntime for FilesystemMemoryStore {
    fn queue_memory(&self, note: &str, delivered: &[MemoryRecord]) {
        FilesystemMemoryStore::queue_memory(self, note, delivered);
    }

    fn suggest_memory(&self, candidate: MemorySaveRequest) -> Option<String> {
        FilesystemMemoryStore::suggest_memory(self, candidate)
    }

    fn claim_auto_memory_write(&self, args: &Value) -> bool {
        FilesystemMemoryStore::claim_auto_memory_write(self, args)
    }

    fn allow_low_risk_remember(&self, args: &Value) -> bool {
        FilesystemMemoryStore::allow_low_risk_remember(self, args)
    }

    fn clear_auto_memory_writes(&self) {
        FilesystemMemoryStore::clear_auto_memory_writes(self);
    }
}

fn turn_keys(messages: &[Message]) -> Vec<String> {
    let mut occurrences = HashMap::<(i64, String), usize>::new();
    messages
        .iter()
        .map(|message| {
            if !real_user(message) {
                return String::new();
            }
            let identity = (message.created_at, message.raw_content.clone());
            let occurrence = occurrences.entry(identity).or_default();
            let key = format!(
                "{}:{}:{}:{}",
                message.created_at,
                message.raw_content.len(),
                message.raw_content,
                occurrence
            );
            *occurrence += 1;
            key
        })
        .collect()
}

fn real_user(message: &Message) -> bool {
    message.role == Role::USER
        && !message.local_only
        && !message.raw_content.is_empty()
        && !is_compaction_summary(message)
}

fn newest_instruction(
    messages: &[Message],
    keys: &[String],
    projections: &BTreeMap<String, TurnProjection>,
) -> Option<String> {
    messages
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, message)| {
            if !real_user(message) {
                return None;
            }
            projections
                .get(&keys[index])
                .map(|projection| projection.instructions.clone())
                .filter(|instructions| !instructions.is_empty())
                .or_else(|| existing_instruction(message))
        })
}

fn apply_projections(
    messages: &[Message],
    keys: &[String],
    projections: &BTreeMap<String, TurnProjection>,
) -> Vec<Message> {
    let mut projected = messages.to_vec();
    let newest = messages.iter().enumerate().rposition(|(index, message)| {
        real_user(message)
            && projections
                .get(&keys[index])
                .is_some_and(|projection| !projection.instructions.is_empty())
    });
    for (index, message) in messages.iter().enumerate() {
        if !real_user(message) {
            continue;
        }
        let Some(projection) = projections.get(&keys[index]) else {
            continue;
        };
        let mut content = message.content.clone();
        if !projection.instructions.is_empty() {
            content = drop_leading_tag(&content, "project-instructions");
        }
        if !projection.recall.is_empty() {
            content = strip_trailing_recall(&content);
        }
        if newest == Some(index) && !projection.instructions.is_empty() {
            content = format!(
                "<project-instructions>\n{}\n</project-instructions>\n\n{}",
                projection.instructions, content
            );
        }
        if !projection.notes.is_empty() {
            content =
                insert_after_leading_blocks(&content, &memory_update_block(&projection.notes));
        }
        if !projection.recall.is_empty() {
            content = format!(
                "{}\n\n{}",
                content.trim_end_matches('\n'),
                projection.recall
            );
        }
        projected[index].content = content;
    }
    projected
}

fn existing_instruction(message: &Message) -> Option<String> {
    let mut rest = message.content.as_str();
    let mut found = None;
    while let Some((tag, _, end)) = leading_transient_block(rest) {
        if tag == "project-instructions" {
            found = Some(
                rest[..end]
                    .trim_end_matches([' ', '\t', '\r', '\n'])
                    .to_owned(),
            );
        }
        rest = &rest[end..];
    }
    found
}

fn existing_recall(message: &Message) -> Option<String> {
    let trimmed = message.content.trim_end_matches([' ', '\t', '\r', '\n']);
    if !trimmed.ends_with("</memory-recall>") {
        return None;
    }
    let start = trimmed.rfind("<memory-recall")?;
    Some(trimmed[start..].to_owned())
}

fn strip_trailing_recall(content: &str) -> String {
    let trimmed = content.trim_end_matches([' ', '\t', '\r', '\n']);
    if !trimmed.ends_with("</memory-recall>") {
        return content.to_owned();
    }
    match trimmed.rfind("<memory-recall") {
        Some(start) => trimmed[..start]
            .trim_end_matches([' ', '\t', '\r', '\n'])
            .to_owned(),
        None => content.to_owned(),
    }
}

fn drop_leading_tag(content: &str, dropped: &str) -> String {
    let mut rest = content;
    let mut kept = String::new();
    while let Some((tag, _, end)) = leading_transient_block(rest) {
        if tag == dropped {
            rest = &rest[end..];
        } else {
            kept.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    kept.push_str(rest);
    kept
}

fn insert_after_leading_blocks(content: &str, block: &str) -> String {
    let mut rest = content;
    let mut end = 0;
    while let Some((_, _, next)) = leading_transient_block(rest) {
        rest = &rest[next..];
        end += next;
    }
    format!("{}\n\n{}\n\n{}", &content[..end], block, &content[end..])
}

impl SuggestionState {
    fn take(&mut self, id: &str) -> Option<MemorySuggestion> {
        let index = self.items.iter().position(|item| item.id == id)?;
        Some(self.items.remove(index))
    }

    fn restore(&mut self, suggestion: MemorySuggestion) {
        self.items.insert(0, suggestion);
    }
}

fn claim_key(args: &Value) -> [u8; 32] {
    let bytes = serde_json::to_vec(args).expect("JSON value serializes");
    Sha256::digest(bytes).into()
}

fn stamp_fact(store: &reasonix_state::memory::Store, memory: Memory) -> DeliveredFact {
    let (stamp, ok) = stamp_of_fact(store, &memory);
    if !ok {
        return DeliveredFact {
            memory,
            stamp: FactStamp::default(),
            tracked: false,
        };
    }
    let (current, found) = fact_at(&stamp.path);
    if !found || !same_fact(&memory, &current) {
        return DeliveredFact {
            memory,
            stamp: FactStamp::default(),
            tracked: false,
        };
    }
    DeliveredFact {
        memory,
        stamp,
        tracked: true,
    }
}

fn same_file(left: &DeliveredFact, right: &DeliveredFact) -> bool {
    left.tracked && right.tracked && left.stamp.path == right.stamp.path
}

fn same_fact(left: &Memory, right: &Memory) -> bool {
    left.id == right.id
        && left.revision == right.revision
        && left.name == right.name
        && left.title == right.title
        && left.description == right.description
        && left.fact_type == right.fact_type
        && left.scope == right.scope
        && left.activation == right.activation
        && left.volatility == right.volatility
        && left.subject_key == right.subject_key
        && left.expires_at == right.expires_at
        && left.last_verified_at == right.last_verified_at
        && left.keywords == right.keywords
        && left.body == right.body
}

fn saved_note(fact: &Memory) -> String {
    let description = fact
        .description
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let decoded = String::from_utf8_lossy(fact.body.as_bytes());
    let body = decoded.trim();
    format!("Saved memory \"{}\": {description}\n{body}", fact.name)
}

const INSTRUCTIONS_CLEARED: &str = "# Instructions\n\nThis project's standing instructions have been removed. Anything you were told under this heading earlier no longer applies.";

fn memory_update_block(notes: &[String]) -> String {
    let mut body =
        String::from("The following project-memory changes were just made and apply from now on:");
    for note in notes {
        body.push_str("\n- ");
        body.push_str(note);
    }
    format!("<memory-update>\n{body}\n</memory-update>")
}
