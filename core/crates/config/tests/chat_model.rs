//! The chat-model name predicate and the filtered provider list it drives,
//! through the crate's public surface (Go `chat_model.go`, `chat_model_test.go`).

use reasonix_config::is_likely_chat_model;
use reasonix_config::provider::ProviderEntry;

fn names(models: &[&str]) -> Vec<String> {
    models.iter().map(|model| (*model).to_owned()).collect()
}

#[test]
fn rejects_a_blank_name() {
    for model in ["", "   ", "\t", "\n"] {
        assert!(
            !is_likely_chat_model(model),
            "{model:?} is not a chat model"
        );
    }
}

#[test]
fn accepts_go_s_known_chat_models() {
    for model in [
        "mimo-v2.5",
        "mimo-v2.5-pro",
        "mimo-v2-pro",
        "mimo-v2-omni",
        "deepseek-v4-flash",
        "deepseek-v4-pro",
        "gpt-4o",
        "gpt-4o-mini",
        "claude-3.5-sonnet",
        "qwen-max",
    ] {
        assert!(is_likely_chat_model(model), "{model} is a chat model");
    }
}

#[test]
fn rejects_each_declared_non_chat_token() {
    for token in [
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
    ] {
        assert!(
            !is_likely_chat_model(token),
            "{token} alone is not a chat model"
        );
        assert!(
            !is_likely_chat_model(&format!("vendor-{token}-v2")),
            "{token} inside a name is not a chat model"
        );
    }
}

#[test]
fn rejects_the_compounds_spanning_separators() {
    for compound in ["text-embedding", "text-to-speech", "speech-to-text"] {
        assert!(
            !is_likely_chat_model(compound),
            "{compound} is not a chat model"
        );
        // Neither half is a declared token, so only the compound pass rejects it.
        let straddling = format!("gw/{compound}/v3:latest");
        assert!(
            !is_likely_chat_model(&straddling),
            "{straddling} is not a chat model"
        );
    }
}

#[test]
fn rejects_go_s_real_world_matrix() {
    for model in [
        "mimo-v2.5-asr",
        "mimo-v2.5-tts",
        "mimo-v2.5-tts-voice",
        "mimo-v2-tts-voiceclone",
        "mimo-v2-tts-voicedesign",
        "tts-1",
        "whisper-1",
        "text-embedding-3-small",
        "text-embedding-ada-002",
        "text-moderation-stable",
        "rerank-v1",
        "bge-reranker-v2",
        "jina-reranker-v3",
        "text-embeddings-inference",
        "nomic-embed-text",
        "dall-e-3",
        "text-to-speech-v1",
        "speech-to-text-v2",
    ] {
        assert!(!is_likely_chat_model(model), "{model} is not a chat model");
    }
}

#[test]
fn does_not_filter_voice_alone() {
    for model in ["voice-chat-model", "gpt-4o-voice"] {
        assert!(is_likely_chat_model(model), "{model} is a chat model");
    }
}

#[test]
fn the_rejects_and_accepts_are_case_insensitive() {
    assert!(!is_likely_chat_model("WHISPER-1"));
    assert!(!is_likely_chat_model("Text-Embedding-3-Small"));
    assert!(is_likely_chat_model("DeepSeek-V4-Pro"));
}

#[test]
fn chat_model_list_keeps_order_and_drops_non_chat_entries() {
    let mut entry = ProviderEntry::default();
    entry.models = names(&[
        "mimo-v2.5",
        "mimo-v2.5-pro",
        "mimo-v2.5-asr",
        "mimo-v2.5-tts",
        "mimo-v2.5-tts-voice",
        "mimo-v2-tts-voiceclone",
        "mimo-v2-tts-voicedesign",
    ]);
    assert_eq!(
        entry.chat_model_list(),
        names(&["mimo-v2.5", "mimo-v2.5-pro"])
    );
    assert_eq!(
        entry.model_list(),
        names(&[
            "mimo-v2.5",
            "mimo-v2.5-pro",
            "mimo-v2.5-asr",
            "mimo-v2.5-tts",
            "mimo-v2.5-tts-voice",
            "mimo-v2-tts-voiceclone",
            "mimo-v2-tts-voicedesign",
        ]),
        "the raw list stays unfiltered"
    );
}

#[test]
fn chat_model_list_answers_everything_when_all_entries_are_chat() {
    let mut entry = ProviderEntry::default();
    entry.models = names(&["gpt-4o", "gpt-4o-mini"]);
    assert_eq!(entry.chat_model_list(), names(&["gpt-4o", "gpt-4o-mini"]));
}

#[test]
fn chat_model_list_answers_nothing_when_no_entry_is_chat() {
    let mut entry = ProviderEntry::default();
    entry.models = names(&["mimo-v2.5-tts", "mimo-v2.5-asr"]);
    assert!(entry.chat_model_list().is_empty());
}

#[test]
fn chat_model_list_answers_nothing_for_an_empty_raw_list() {
    let entry = ProviderEntry::default();
    assert!(entry.chat_model_list().is_empty());
}

#[test]
fn chat_model_list_falls_back_to_the_single_model_field() {
    let mut entry = ProviderEntry::default();
    entry.model = "deepseek-chat".to_owned();
    assert_eq!(entry.chat_model_list(), names(&["deepseek-chat"]));
    entry.model = "deepseek-embedding".to_owned();
    assert!(entry.chat_model_list().is_empty());
}
