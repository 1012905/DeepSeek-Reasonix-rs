use std::sync::Arc;

use reasonix_agent::TurnError;
use reasonix_agent::compose::DefaultComposer;
use reasonix_agent::seams::{RequestBase, RequestComposer};
use reasonix_agent::sink::Sink;
use reasonix_contract::memory_recall::{MemoryRecallAudit, MemoryRecallHit};
use reasonix_contract::provider::Message;
use reasonix_provider::ChatCompletionRequest;
use reasonix_state::memory::RecallResult;
use reasonix_tools::Registry;

use crate::memory::FilesystemMemoryStore;

#[derive(Debug, Clone, Copy)]
pub struct MemoryProjectionPolicy {
    pub instructions_unverified: bool,
    pub retrieval: bool,
}

impl Default for MemoryProjectionPolicy {
    fn default() -> Self {
        Self {
            instructions_unverified: false,
            retrieval: true,
        }
    }
}

pub struct MemoryComposer {
    memory: Arc<FilesystemMemoryStore>,
    sink: Arc<dyn Sink>,
    inner: DefaultComposer,
}

impl MemoryComposer {
    #[cfg(test)]
    pub fn new(memory: Arc<FilesystemMemoryStore>) -> Self {
        Self::with_sink(memory, Arc::new(reasonix_agent::sink::Discard))
    }

    pub fn with_sink(memory: Arc<FilesystemMemoryStore>, sink: Arc<dyn Sink>) -> Self {
        Self {
            memory,
            sink,
            inner: DefaultComposer::default(),
        }
    }
}

impl RequestComposer for MemoryComposer {
    fn compose(
        &self,
        system: &str,
        session_messages: &[Message],
        registry: &Registry,
        base: &RequestBase,
    ) -> Result<ChatCompletionRequest, TurnError> {
        let (projected, recall) = self.memory.project_messages(session_messages);
        if let Some(recall) = recall {
            self.sink.record_memory_recall(recall_audit(&recall));
        }
        self.inner.compose(system, &projected, registry, base)
    }
}

fn recall_audit(result: &RecallResult) -> MemoryRecallAudit {
    let hits = result
        .hits
        .iter()
        .map(|hit| MemoryRecallHit {
            id: hit.memory.id.clone(),
            revision: hit.memory.revision,
            scope: hit.memory.resolved_scope().as_str().to_owned(),
            kind: hit.memory.fact_type.as_str().to_owned(),
            freshness: hit.freshness.as_str().to_owned(),
            score: hit.score,
        })
        .collect();
    let shadow = result
        .shadow_hits
        .iter()
        .map(|hit| MemoryRecallHit {
            id: hit.id.clone(),
            score: hit.score,
            ..MemoryRecallHit::default()
        })
        .collect();
    let omitted_by_limit = result.omitted_by_limit as i64;
    let omitted_by_budget = result.omitted_by_budget as i64;
    MemoryRecallAudit {
        hits,
        char_budget: result.char_budget,
        used_chars: result.used_chars,
        omitted: omitted_by_limit + omitted_by_budget,
        omitted_by_limit,
        omitted_by_budget,
        suppressed: result.suppressed.clone(),
        suppression_code: result
            .suppression_code
            .map(|code| code.as_str().to_owned())
            .unwrap_or_default(),
        shadow,
    }
}
