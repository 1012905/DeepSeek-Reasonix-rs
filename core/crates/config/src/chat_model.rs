//! `chat_model.go` — telling a chat model from a specialised one by its name.
//!
//! This is the predicate's only home: the OpenAI-compatible `/models` API
//! returns no modality metadata, so the name is the sole signal, and both
//! frontends project this one rule instead of keeping private copies of it.

use crate::provider::ProviderEntry;

/// Whether a model id looks like something you can hold a conversation with.
/// `voice` is deliberately not a non-chat term: it is too broad to exclude on.
pub fn is_likely_chat_model(model: &str) -> bool {
    let model = model.trim();
    if model.is_empty() {
        return false;
    }
    let lower = model.to_lowercase();
    if NON_CHAT_COMPOUNDS.iter().any(|c| lower.contains(*c)) {
        return false;
    }
    !lower
        .split(['-', '_', '.', '/', ':'])
        .any(|token| NON_CHAT_TOKENS.contains(&token))
}

/// Compound terms that span the separator boundaries pass 2 splits on.
const NON_CHAT_COMPOUNDS: [&str; 3] = ["text-embedding", "text-to-speech", "speech-to-text"];

/// Tokens are matched exactly, so a family's spellings each need an entry:
/// `bge-reranker-v2` and `text-embeddings-inference` tokenize to `reranker` and
/// `embeddings`, which `rerank` and `embedding` alone do not catch.
const NON_CHAT_TOKENS: [&str; 12] = [
    "asr",
    "stt",
    "tts",
    "whisper",
    "embedding",
    "embeddings",
    "embed",
    "moderation",
    "rerank",
    "reranker",
    "dall",
    "transcription",
];

impl ProviderEntry {
    /// `ChatModelList` (`chat_model.go:53-65`): the model list narrowed to
    /// chat-capable entries, in provider order. Use [`ProviderEntry::model_list`]
    /// where the raw list is wanted instead — serialization, provider
    /// diagnostics, model-fetch editing.
    pub fn chat_model_list(&self) -> Vec<String> {
        self.model_list()
            .into_iter()
            .filter(|model| is_likely_chat_model(model))
            .collect()
    }
}
