//! Stability contract for Extension Protocol v2 (contract §9).
//!
//! Within major version 2 the only permitted evolutions are new optional
//! fields, new enum values, and new methods. This module holds the frozen
//! tables that make those three the only visible changes: the generated
//! schema hash, and every wire enum's accepted vocabulary.

use crate::enums::{
    ContentEncoding, Direction, InterceptDecision, InterceptEvent, OperationClass,
    ProviderChunkType, ProviderErrorCode, ProviderRole, UIFieldKind, UIHostKind, UINodeKind,
    UIRequestKind, UISeverity, UISurfaceKind, UITone,
};

/// SHA-256 of the frozen protocol schema (`docs/EXTENSION_PROTOCOL.schema.json`).
pub const SCHEMA_HASH: &str =
    "sha256:a0716fcfa8aab0f67a5c2299c4e6fa1573378e44c6050633a930d6d736f35fd7";

/// The committed generated index, read so its hash is checked against the pin.
pub const GENERATED_DOC: &str = include_str!("../../../../docs/EXTENSION_PROTOCOL.generated.md");

/// The evolution rules major 2 permits, in the generated document's words.
pub const EVOLUTION_RULE: &str = "only optional fields, new enum values, and new methods";

/// One frozen wire vocabulary: an enum name and the values it may carry.
pub struct FrozenEnum {
    pub name: &'static str,
    pub values: &'static [&'static str],
}

/// Every wire enum's frozen vocabulary, sorted by enum name.
pub const FROZEN_ENUMS: &[FrozenEnum] = &[
    FrozenEnum {
        name: "ContentEncoding",
        values: ContentEncoding::WIRE_VALUES,
    },
    FrozenEnum {
        name: "Direction",
        values: Direction::WIRE_VALUES,
    },
    FrozenEnum {
        name: "InterceptDecision",
        values: InterceptDecision::WIRE_VALUES,
    },
    FrozenEnum {
        name: "InterceptEvent",
        values: InterceptEvent::WIRE_VALUES,
    },
    FrozenEnum {
        name: "OperationClass",
        values: OperationClass::WIRE_VALUES,
    },
    FrozenEnum {
        name: "ProviderChunkType",
        values: ProviderChunkType::WIRE_VALUES,
    },
    FrozenEnum {
        name: "ProviderErrorCode",
        values: ProviderErrorCode::WIRE_VALUES,
    },
    FrozenEnum {
        name: "ProviderRole",
        values: ProviderRole::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UIFieldKind",
        values: UIFieldKind::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UIHostKind",
        values: UIHostKind::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UINodeKind",
        values: UINodeKind::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UIRequestKind",
        values: UIRequestKind::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UISeverity",
        values: UISeverity::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UISurfaceKind",
        values: UISurfaceKind::WIRE_VALUES,
    },
    FrozenEnum {
        name: "UITone",
        values: UITone::WIRE_VALUES,
    },
];

/// One frozen registry entry: a method, its direction, its operation class,
/// and the params/result documents it carries.
pub struct FrozenMethod {
    pub name: &'static str,
    pub direction: Direction,
    pub class: OperationClass,
    pub params: &'static str,
    pub result: &'static str,
}

/// Every method Extension Protocol v2 registers, sorted by name (Go
/// `protocol.Registry`). Adding a method is additive; an existing entry's
/// name, direction, class, or document pair never moves.
pub const FROZEN_METHODS: &[FrozenMethod] = &[
    FrozenMethod {
        name: "extension/event",
        direction: Direction::HostToExtensionNotification,
        class: OperationClass::Observation,
        params: "EventParams",
        result: "NoResult",
    },
    FrozenMethod {
        name: "extension/initialize",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Lifecycle,
        params: "InitializeParams",
        result: "InitializeResult",
    },
    FrozenMethod {
        name: "extension/initialized",
        direction: Direction::HostToExtensionNotification,
        class: OperationClass::Lifecycle,
        params: "InitializedParams",
        result: "NoResult",
    },
    FrozenMethod {
        name: "extension/intercept",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Intercept,
        params: "InterceptParams",
        result: "InterceptResult",
    },
    FrozenMethod {
        name: "extension/provider/catalog",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Provider,
        params: "ProviderCatalogParams",
        result: "ProviderCatalogResult",
    },
    FrozenMethod {
        name: "extension/provider/stream/cancel",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Provider,
        params: "StreamCancelParams",
        result: "StreamCancelResult",
    },
    FrozenMethod {
        name: "extension/provider/stream/chunk",
        direction: Direction::ExtensionToHostNotification,
        class: OperationClass::Provider,
        params: "StreamChunkParams",
        result: "NoResult",
    },
    FrozenMethod {
        name: "extension/provider/stream/end",
        direction: Direction::ExtensionToHostNotification,
        class: OperationClass::Provider,
        params: "StreamEndParams",
        result: "NoResult",
    },
    FrozenMethod {
        name: "extension/provider/stream/open",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Provider,
        params: "StreamOpenParams",
        result: "StreamOpenResult",
    },
    FrozenMethod {
        name: "extension/resources/changed",
        direction: Direction::HostToExtensionNotification,
        class: OperationClass::Observation,
        params: "ResourcesChangedParams",
        result: "NoResult",
    },
    FrozenMethod {
        name: "extension/shutdown",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Lifecycle,
        params: "ShutdownParams",
        result: "ShutdownResult",
    },
    FrozenMethod {
        name: "extension/tool/call",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Tool,
        params: "ToolCallParams",
        result: "ToolCallResult",
    },
    FrozenMethod {
        name: "extension/ui/action",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Ui,
        params: "UIActionParams",
        result: "UIActionResult",
    },
    FrozenMethod {
        name: "extension/ui/submit",
        direction: Direction::HostToExtensionRequest,
        class: OperationClass::Ui,
        params: "UISubmitParams",
        result: "UISubmitResult",
    },
    FrozenMethod {
        name: "host/content/read",
        direction: Direction::ExtensionToHostRequest,
        class: OperationClass::Content,
        params: "ContentReadParams",
        result: "ContentReadResult",
    },
    FrozenMethod {
        name: "host/prompt/submit",
        direction: Direction::ExtensionToHostRequest,
        class: OperationClass::Session,
        params: "PromptSubmitParams",
        result: "PromptSubmitResult",
    },
    FrozenMethod {
        name: "host/session/read",
        direction: Direction::ExtensionToHostRequest,
        class: OperationClass::Session,
        params: "SessionReadParams",
        result: "SessionReadResult",
    },
    FrozenMethod {
        name: "host/ui/publish",
        direction: Direction::ExtensionToHostRequest,
        class: OperationClass::Ui,
        params: "UIPublishParams",
        result: "UIPublishResult",
    },
    FrozenMethod {
        name: "host/ui/request",
        direction: Direction::ExtensionToHostRequest,
        class: OperationClass::Ui,
        params: "UIRequestParams",
        result: "UIRequestResult",
    },
];

/// One registered method by name.
pub fn method(name: &str) -> Option<&'static FrozenMethod> {
    FROZEN_METHODS
        .binary_search_by(|entry| entry.name.cmp(name))
        .ok()
        .map(|index| &FROZEN_METHODS[index])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorReason;
    use serde::Serialize;

    fn encoded<T: Serialize>(value: &T) -> String {
        serde_json::to_string(value).unwrap()
    }

    fn declared<R: Serialize>(name: &'static str, variants: &'static [R]) -> Vec<String> {
        let mut out: Vec<String> = variants
            .iter()
            .map(|v| encoded(v).trim_matches('"').to_owned())
            .collect();
        out.sort();
        let _ = name;
        out
    }

    fn assert_frozen(name: &str, actual: Vec<String>, frozen: &'static [&'static str]) {
        let mut want: Vec<String> = frozen.iter().map(|s| (*s).to_owned()).collect();
        want.sort();
        assert_eq!(actual, want, "wire vocabulary of {name} drifted");
    }

    #[test]
    fn schema_hash_matches_the_generated_document() {
        assert!(GENERATED_DOC.contains(SCHEMA_HASH));
        assert!(GENERATED_DOC.contains(crate::enums::PROTOCOL_ID));
        assert!(GENERATED_DOC.contains("Protocol major: `2`"));
        assert!(GENERATED_DOC.contains(EVOLUTION_RULE));
    }

    #[test]
    fn every_wire_enum_is_frozen() {
        assert_eq!(FROZEN_ENUMS.len(), 15);
        assert_frozen(
            "ContentEncoding",
            declared("ContentEncoding", ContentEncoding::VARIANTS),
            ContentEncoding::WIRE_VALUES,
        );
        assert_frozen(
            "Direction",
            declared("Direction", Direction::VARIANTS),
            Direction::WIRE_VALUES,
        );
        assert_frozen(
            "InterceptDecision",
            declared("InterceptDecision", InterceptDecision::VARIANTS),
            InterceptDecision::WIRE_VALUES,
        );
        assert_frozen(
            "InterceptEvent",
            declared("InterceptEvent", InterceptEvent::VARIANTS),
            InterceptEvent::WIRE_VALUES,
        );
        assert_frozen(
            "OperationClass",
            declared("OperationClass", OperationClass::VARIANTS),
            OperationClass::WIRE_VALUES,
        );
        assert_frozen(
            "ProviderChunkType",
            declared("ProviderChunkType", ProviderChunkType::VARIANTS),
            ProviderChunkType::WIRE_VALUES,
        );
        assert_frozen(
            "ProviderErrorCode",
            declared("ProviderErrorCode", ProviderErrorCode::VARIANTS),
            ProviderErrorCode::WIRE_VALUES,
        );
        assert_frozen(
            "ProviderRole",
            declared("ProviderRole", ProviderRole::VARIANTS),
            ProviderRole::WIRE_VALUES,
        );
        assert_frozen(
            "UIFieldKind",
            declared("UIFieldKind", UIFieldKind::VARIANTS),
            UIFieldKind::WIRE_VALUES,
        );
        assert_frozen(
            "UIHostKind",
            declared("UIHostKind", UIHostKind::VARIANTS),
            UIHostKind::WIRE_VALUES,
        );
        assert_frozen(
            "UINodeKind",
            declared("UINodeKind", UINodeKind::VARIANTS),
            UINodeKind::WIRE_VALUES,
        );
        assert_frozen(
            "UIRequestKind",
            declared("UIRequestKind", UIRequestKind::VARIANTS),
            UIRequestKind::WIRE_VALUES,
        );
        assert_frozen(
            "UISeverity",
            declared("UISeverity", UISeverity::VARIANTS),
            UISeverity::WIRE_VALUES,
        );
        assert_frozen(
            "UISurfaceKind",
            declared("UISurfaceKind", UISurfaceKind::VARIANTS),
            UISurfaceKind::WIRE_VALUES,
        );
        assert_frozen(
            "UITone",
            declared("UITone", UITone::VARIANTS),
            UITone::WIRE_VALUES,
        );
    }

    #[test]
    fn hook_points_and_node_primitives_are_pinned() {
        assert_eq!(InterceptEvent::WIRE_VALUES.len(), 17);
        assert_eq!(UISurfaceKind::WIRE_VALUES.len(), 6);
        assert_eq!(UIRequestKind::WIRE_VALUES.len(), 4);
        assert_eq!(UINodeKind::WIRE_VALUES.len(), 9);
        assert_eq!(UITone::WIRE_VALUES.len(), 6);
    }

    #[test]
    fn error_reasons_and_their_specs_are_frozen() {
        let rows: Vec<String> = ErrorReason::ALL
            .iter()
            .map(|reason| {
                let spec = reason.spec();
                format!(
                    "{}|{}|{}|{}",
                    reason.as_wire(),
                    spec.code,
                    spec.retryable,
                    spec.message
                )
            })
            .collect();
        assert_eq!(rows.len(), 20);
        assert_eq!(rows.join("\n"), FROZEN_ERROR_ROWS.trim_end());
    }

    const FROZEN_ERROR_ROWS: &str = "\
activation_failed|-32000|false|Component activation failed; the new generation was not published.
capability_not_declared|-32000|false|The extension used a capability its manifest did not declare.
cleanup_failed|-32000|true|Component cleanup failed while disposing scoped effects.
content_ref_expired|-32000|true|The referenced content has expired.
dependency_cycle|-32000|false|The dependency graph contains a required cycle.
dependency_unsatisfied|-32000|false|A required dependency is missing or not version-compatible.
frame_too_large|-32000|false|The frame exceeds the frozen protocol size limit.
intercept_timeout|-32000|true|The extension did not answer an intercept within its timeout.
internal|-32603|true|An internal extension protocol error occurred.
invalid_params|-32602|false|The params do not match the registered method schema.
protocol_error|-32600|false|The extension protocol frame or envelope is invalid.
provider_failed|-32000|true|The extension provider stream failed.
provider_interrupted|-32000|true|The extension provider stream was interrupted.
schema_mismatch|-32000|false|A capability schema hash does not match the expected pin.
shutdown_timeout|-32000|true|The extension did not shut down within the requested timeout.
stale_generation|-32000|false|The message belongs to a superseded runtime generation.
stream_cancelled|-32000|false|The provider stream was cancelled.
stream_gap|-32000|true|A provider stream chunk is missing from the ordered sequence.
unknown_method|-32601|false|The method is not registered in Extension Protocol v2.
unsupported_version|-32000|false|The peer's extension protocol version is not supported.
";

    #[test]
    fn minimal_documents_decode_so_optional_fields_stay_additive() {
        let checks: &[(&str, bool)] = &[
            (
                r#"{"protocolVersion":"2","name":"acme","version":"1.0.0","stateSchemaVersion":1}"#,
                serde_json::from_str::<crate::lifecycle::InitializeResult>(r#"{"protocolVersion":"2","name":"acme","version":"1.0.0","stateSchemaVersion":1}"#).is_ok(),
            ),
            (
                r#"{"decision":"continue"}"#,
                serde_json::from_str::<crate::intercept::InterceptResult>(r#"{"decision":"continue"}"#).is_ok(),
            ),
            (
                r#"{"type":"text"}"#,
                serde_json::from_str::<crate::provider::ProviderChunk>(r#"{"type":"text"}"#).is_ok(),
            ),
            (
                r#"{"content":"ok"}"#,
                serde_json::from_str::<crate::tools::ToolCallResult>(r#"{"content":"ok"}"#).is_ok(),
            ),
            (
                r#"{"label":"ready"}"#,
                serde_json::from_str::<crate::ui::UIStatusPayload>(r#"{"label":"ready"}"#).is_ok(),
            ),
        ];
        for (document, ok) in checks {
            assert!(*ok, "minimal document stopped decoding: {document}");
        }
    }

    #[test]
    fn unknown_fields_and_values_are_rejected() {
        assert!(
            serde_json::from_str::<crate::intercept::InterceptResult>(
                r#"{"decision":"continue","nonsense":1}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<crate::provider::ProviderChunk>(r#"{"type":"telepathy"}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<crate::ui::UIStatusPayload>(r#"{"label":"x","html":"<b>"}"#)
                .is_err()
        );
    }

    const FROZEN_METHOD_NAMES: &str = "\
extension/event
extension/initialize
extension/initialized
extension/intercept
extension/provider/catalog
extension/provider/stream/cancel
extension/provider/stream/chunk
extension/provider/stream/end
extension/provider/stream/open
extension/resources/changed
extension/shutdown
extension/tool/call
extension/ui/action
extension/ui/submit
host/content/read
host/prompt/submit
host/session/read
host/ui/publish
host/ui/request";

    #[test]
    fn frozen_methods_are_pinned_sorted_and_unique() {
        assert_eq!(FROZEN_METHODS.len(), 19);
        let names: Vec<&str> = FROZEN_METHODS.iter().map(|m| m.name).collect();
        assert_eq!(names.join("\n"), FROZEN_METHOD_NAMES);
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted, "the registry must stay sorted by name");
        let unique: std::collections::BTreeSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "duplicate frozen method");
    }

    #[test]
    fn every_frozen_method_carries_its_direction_and_class() {
        let expected: &[(&str, Direction, OperationClass, &str)] = &[
            (
                "extension/initialize",
                Direction::HostToExtensionRequest,
                OperationClass::Lifecycle,
                "InitializeParams",
            ),
            (
                "extension/intercept",
                Direction::HostToExtensionRequest,
                OperationClass::Intercept,
                "InterceptParams",
            ),
            (
                "extension/provider/stream/chunk",
                Direction::ExtensionToHostNotification,
                OperationClass::Provider,
                "StreamChunkParams",
            ),
            (
                "extension/tool/call",
                Direction::HostToExtensionRequest,
                OperationClass::Tool,
                "ToolCallParams",
            ),
            (
                "host/ui/publish",
                Direction::ExtensionToHostRequest,
                OperationClass::Ui,
                "UIPublishParams",
            ),
            (
                "host/content/read",
                Direction::ExtensionToHostRequest,
                OperationClass::Content,
                "ContentReadParams",
            ),
            (
                "host/session/read",
                Direction::ExtensionToHostRequest,
                OperationClass::Session,
                "SessionReadParams",
            ),
            (
                "extension/event",
                Direction::HostToExtensionNotification,
                OperationClass::Observation,
                "EventParams",
            ),
        ];
        for (name, direction, class, params) in expected {
            let entry = method(name).unwrap_or_else(|| panic!("{name} is not registered"));
            assert_eq!(entry.direction, *direction, "{name} direction drifted");
            assert_eq!(entry.class, *class, "{name} class drifted");
            assert_eq!(entry.params, *params, "{name} params drifted");
        }
    }

    #[test]
    fn notification_methods_carry_no_result() {
        let notifications: Vec<&FrozenMethod> = FROZEN_METHODS
            .iter()
            .filter(|m| m.direction.is_notification())
            .collect();
        assert_eq!(notifications.len(), 5);
        for entry in &notifications {
            assert_eq!(entry.result, "NoResult", "{} answers nothing", entry.name);
        }
        for entry in FROZEN_METHODS
            .iter()
            .filter(|m| !m.direction.is_notification())
        {
            assert_ne!(
                entry.result, "NoResult",
                "{} is a request and needs a result",
                entry.name
            );
        }
    }
}
