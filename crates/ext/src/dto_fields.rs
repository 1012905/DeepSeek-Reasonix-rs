//! DTO field identity registry for the SDK mirror (EXT-045).
//!
//! The Go kernel walks its type registry by reflection to render
//! `sdk/go/types_generated.go`; the Rust port has no reflection registry, so
//! this module declares the SDK DTO field ids and their source classification
//! explicitly and cross-checks them against the frozen protocol descriptors.
//! Lookup of an unknown field id (or DTO) returns a typed error rather than a
//! silent miss.

use thiserror::Error;

use crate::protocolgen::{FieldSource, descriptor_defs};

/// The declared SDK wire DTOs, in registry order: the hand-written identity
/// table that replaces the Go reflection walk; the coverage tests keep it in
/// step with the descriptors.
pub const DECLARED_SDK_DTOS: &[&str] = &[
    "CapabilityWire",
    "ContentReadParams",
    "ContentReadResult",
    "EventParams",
    "ExternalizedField",
    "HostCapabilities",
    "InitializeParams",
    "InitializeResult",
    "InitializedParams",
    "InterceptParams",
    "InterceptResult",
    "ManifestExpectation",
    "PromptSubmitParams",
    "PromptSubmitResult",
    "ProviderCatalogParams",
    "ProviderCatalogResult",
    "ProviderChunk",
    "ProviderDescriptor",
    "ProviderError",
    "ProviderMessage",
    "ProviderRequest",
    "ProviderResponseFormat",
    "ProviderToolCall",
    "ProviderToolSchema",
    "ProviderUsage",
    "RequirementWire",
    "ResourcesChangedParams",
    "SessionContext",
    "SessionMessage",
    "SessionReadParams",
    "SessionReadResult",
    "SessionUsage",
    "ShutdownParams",
    "ShutdownResult",
    "StreamCancelParams",
    "StreamCancelResult",
    "StreamChunkParams",
    "StreamEndParams",
    "StreamOpenParams",
    "StreamOpenResult",
    "ToolCallParams",
    "ToolCallResult",
    "ToolSpec",
    "UIActionDecl",
    "UIActionParams",
    "UIActionResult",
    "UIPublishParams",
    "UIPublishResult",
    "UIRequestParams",
    "UIRequestResult",
    "UISubmitParams",
    "UISubmitResult",
];

/// A field or DTO the identity registry does not know about.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum FieldLookupError {
    #[error("unknown DTO {dto}")]
    UnknownDto { dto: String },
    #[error("unknown field {field} on DTO {dto}")]
    UnknownField { dto: String, field: String },
}

/// Resolves the source classification of one declared DTO field.
pub fn field_source(dto: &str, field: &str) -> Result<FieldSource, FieldLookupError> {
    let def = descriptor_defs()
        .into_iter()
        .find(|def| def.name == dto)
        .ok_or_else(|| FieldLookupError::UnknownDto {
            dto: dto.to_owned(),
        })?;
    def.fields
        .into_iter()
        .find(|view| view.id == field)
        .map(|view| view.source)
        .ok_or_else(|| FieldLookupError::UnknownField {
            dto: dto.to_owned(),
            field: field.to_owned(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_dto_names_match_the_descriptors_exactly() {
        let descriptor: Vec<&str> = descriptor_defs().iter().map(|def| def.name).collect();
        let mut declared: Vec<&str> = DECLARED_SDK_DTOS.to_vec();
        declared.sort_unstable();
        let mut expected = descriptor.clone();
        expected.sort_unstable();
        assert_eq!(
            declared, expected,
            "declared table must cover every descriptor DTO and add no phantom"
        );
    }

    #[test]
    fn every_descriptor_field_resolves_its_source() {
        for def in descriptor_defs() {
            for field in &def.fields {
                assert_eq!(
                    field_source(def.name, field.id),
                    Ok(field.source),
                    "{}.{} must resolve",
                    def.name,
                    field.id
                );
            }
        }
    }

    #[test]
    fn an_unknown_field_id_is_a_typed_error() {
        let err = field_source("ProviderUsage", "not_a_field").expect_err("bogus field");
        assert_eq!(
            err,
            FieldLookupError::UnknownField {
                dto: "ProviderUsage".to_owned(),
                field: "not_a_field".to_owned(),
            }
        );
    }

    #[test]
    fn an_unknown_dto_is_a_typed_error() {
        let err = field_source("NoSuchDto", "id").expect_err("bogus dto");
        assert_eq!(
            err,
            FieldLookupError::UnknownDto {
                dto: "NoSuchDto".to_owned(),
            }
        );
    }
}
