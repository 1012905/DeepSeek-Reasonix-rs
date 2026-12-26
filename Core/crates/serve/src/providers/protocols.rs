//! `GET /providers/protocols`: the wire formats the kernel can drive.
//!
//! The catalog is the contract the desktop draws its protocol picker from, so
//! every key is always present and an empty list field is `[]`, never null.

use axum::Router;
use axum::response::Response;
use axum::routing::get;
use serde::Serialize;

use crate::router::{RouterState, write_json};

/// One wire format (Go `protocolView`).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ProtocolView {
    pub kind: &'static str,
    pub answers: &'static str,
    pub discovery: &'static str,
    #[serde(rename = "serverWebSearch")]
    pub server_web_search: bool,
    #[serde(rename = "reasoningParams")]
    pub reasoning_params: bool,
    #[serde(rename = "effortField")]
    pub effort_field: &'static str,
    #[serde(rename = "effortUnder")]
    pub effort_under: &'static [&'static str],
}

/// The frozen catalog, in the order the picker lists it
/// (Go `internal/contract/config/protocol.go:45`).
const CATALOG: &[ProtocolView] = &[
    ProtocolView {
        kind: "openai",
        answers: "chat",
        discovery: "openai",
        server_web_search: false,
        reasoning_params: true,
        effort_field: "reasoning_effort",
        effort_under: &["openai"],
    },
    ProtocolView {
        kind: "responses",
        answers: "chat",
        discovery: "openai",
        server_web_search: true,
        reasoning_params: true,
        effort_field: "reasoning.effort",
        effort_under: &[],
    },
    ProtocolView {
        kind: "anthropic",
        answers: "chat",
        discovery: "anthropic",
        server_web_search: true,
        reasoning_params: false,
        effort_field: "output_config.effort",
        effort_under: &["anthropic"],
    },
    ProtocolView {
        kind: "gemini",
        answers: "chat",
        discovery: "",
        server_web_search: false,
        reasoning_params: false,
        effort_field: "generation_config.thinking_level",
        effort_under: &[],
    },
    ProtocolView {
        kind: "typesafe",
        answers: "decision",
        discovery: "",
        server_web_search: false,
        reasoning_params: false,
        effort_field: "",
        effort_under: &[],
    },
];

/// Whether `kind` names a wire format this kernel drives. `dashscope-responses`
/// is an alias that resolves onto `responses`.
pub(crate) fn is_supported_kind(kind: &str) -> bool {
    let kind = kind.trim().to_ascii_lowercase();
    let resolved = if kind == "dashscope-responses" {
        "responses"
    } else {
        kind.as_str()
    };
    CATALOG.iter().any(|entry| entry.kind == resolved)
}

/// The kind an alias resolves to, or the trimmed kind itself.
pub(crate) fn resolve_kind(kind: &str) -> String {
    let kind = kind.trim().to_ascii_lowercase();
    if kind == "dashscope-responses" {
        return "responses".to_owned();
    }
    kind
}

/// What a wire produces; an unknown kind answers chat, which is what every
/// wire before decision backends produced.
pub(crate) fn answers_for(kind: &str) -> &'static str {
    catalog(kind).map_or("chat", |entry| entry.answers)
}

/// Whether this wire has a format for a provider-executed web search tool.
pub(crate) fn supports_server_web_search(kind: &str) -> bool {
    catalog(kind).is_some_and(|entry| entry.server_web_search)
}

/// Whether an endpoint of this wire has a model listing to read (Go
/// `config.CanListModels`). A kind this catalog does not name keeps the control
/// it always had, so an unknown wire is still listed against.
pub(crate) fn can_list_models(kind: &str) -> bool {
    catalog(kind).is_none_or(|entry| !entry.discovery.is_empty())
}

/// Whether this wire can carry context between turns by reference.
pub(crate) fn supports_stateful_continuation(kind: &str) -> bool {
    catalog(kind).is_some_and(|entry| entry.kind == "responses")
}

/// Whether a probe that answered `found` is consistent with the wire `declared`
/// records. Sharing a listing shape is the whole test: a Responses source
/// answering the OpenAI listing is not a change (Go `ProtocolAnswerMatches`).
pub(crate) fn answers_match(declared: &str, found: &str) -> bool {
    match (catalog(declared), catalog(found)) {
        (Some(declared), Some(found)) => declared.discovery == found.discovery,
        _ => false,
    }
}

fn catalog(kind: &str) -> Option<&'static ProtocolView> {
    let resolved = resolve_kind(kind);
    CATALOG.iter().find(|entry| entry.kind == resolved)
}

pub(crate) fn routes() -> Router<RouterState> {
    Router::new().route(
        "/providers/protocols",
        get(protocols).fallback(super::wrong_method),
    )
}

async fn protocols() -> Response {
    write_json(CATALOG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_lists_every_wire_format_in_order() {
        let kinds: Vec<&str> = CATALOG.iter().map(|entry| entry.kind).collect();
        assert_eq!(
            kinds,
            vec!["openai", "responses", "anthropic", "gemini", "typesafe"]
        );
    }

    #[test]
    fn every_entry_carries_every_documented_key() {
        let json = serde_json::to_value(CATALOG).expect("the catalog serializes");
        for entry in json.as_array().expect("an array") {
            for key in [
                "kind",
                "answers",
                "discovery",
                "serverWebSearch",
                "reasoningParams",
                "effortField",
                "effortUnder",
            ] {
                assert!(entry.get(key).is_some(), "missing {key} in {entry}");
            }
            assert!(entry["effortUnder"].is_array(), "effortUnder is a list");
        }
    }

    #[test]
    fn the_openai_wire_carries_its_effort_field_and_its_protocol() {
        let openai = CATALOG
            .iter()
            .find(|entry| entry.kind == "openai")
            .expect("openai is in the catalog");
        assert_eq!(openai.effort_field, "reasoning_effort");
        assert_eq!(openai.effort_under, &["openai"]);
        assert!(openai.reasoning_params);
        assert!(!openai.server_web_search);
    }

    #[test]
    fn the_dashscope_alias_resolves_onto_responses() {
        assert!(is_supported_kind("dashscope-responses"));
        assert_eq!(resolve_kind("dashscope-responses"), "responses");
        assert!(!is_supported_kind("nope"));
    }
}
