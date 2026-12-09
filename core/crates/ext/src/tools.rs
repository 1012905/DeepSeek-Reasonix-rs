//! Extension tool DTOs and the model-visible name (contract §7, §12.10).
//!
//! A tool is declared in the runtime manifest, activated at initialize, and
//! called through the host: the model sees `ext__<plugin>__<tool>`, the host
//! runs its permission check, and the extension only runs the call.

use crate::error::{ErrorReason, ProtocolError, ProtocolFault};
use crate::rawjson::RawJson;
use serde::{Deserialize, Serialize};

/// Namespace of every model-visible extension tool name.
pub const EXTENSION_NAME_PREFIX: &str = "ext__";
/// Ceiling on a model-visible tool name.
pub const MAX_MODEL_TOOL_NAME: usize = 64;
/// Budget of one `extension/tool/call` (milliseconds): five minutes today.
pub const TOOL_CALL_TIMEOUT_MS: i64 = 300_000;

/// Runs one call of a declared tool; `name` is the manifest's name, not the
/// host-qualified one the model sees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallParams {
    pub name: String,
    pub arguments: RawJson,
    #[serde(rename = "timeoutMillis")]
    pub timeout_millis: i64,
}

impl ToolCallParams {
    /// Enforces the declared identity and a non-negative budget.
    pub fn validate(&self) -> Result<(), ProtocolFault> {
        if self.name.trim().is_empty() {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                "tool name is required",
            ));
        }
        if self.timeout_millis < 0 {
            return Err(ProtocolFault::new(
                ErrorReason::InvalidParams,
                "timeoutMillis must be non-negative",
            ));
        }
        Ok(())
    }
}

/// What the model reads as a tool's output. `is_error` marks a failure the
/// tool reports about its own work; a call the extension could not run at all
/// is a protocol error instead.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallResult {
    pub content: String,
    #[serde(
        rename = "isError",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub is_error: bool,
}

impl ToolCallResult {
    /// Whether the result stands in for a failed tool run.
    pub fn failed(&self) -> bool {
        self.is_error
    }
}

impl From<ToolCallResult> for Result<String, String> {
    fn from(result: ToolCallResult) -> Self {
        if result.is_error {
            Err(result.content)
        } else {
            Ok(result.content)
        }
    }
}

/// Strictly decodes one `extension/tool/call` result.
///
/// A malformed result is a protocol error, never a tool failure: the model
/// must not read a host decoding bug as something the tool reported.
pub fn decode_tool_call_result(value: &serde_json::Value) -> Result<ToolCallResult, ProtocolError> {
    serde_json::from_value(value.clone())
        .map_err(|_| ProtocolError::new(ErrorReason::ProtocolError))
}

/// Renders the model-visible name of one extension tool.
///
/// The plugin ID is dotted, so dots become underscores: a model tool name may
/// not carry them, and two plugins keep distinct namespaces.
pub fn model_tool_name(plugin_id: &str, tool: &str) -> String {
    format!(
        "{EXTENSION_NAME_PREFIX}{}__{tool}",
        plugin_id.replace('.', "_")
    )
}

/// Whether the rendered name fits the model's 64-character budget.
pub fn model_tool_name_fits(plugin_id: &str, tool: &str) -> bool {
    model_tool_name(plugin_id, tool).len() <= MAX_MODEL_TOOL_NAME
}

/// Longest name a declared tool may carry (Go `runtimeToolName`).
pub const MAX_RUNTIME_TOOL_NAME_LEN: usize = 48;
/// Ceiling on one declared tool's input schema.
pub const MAX_RUNTIME_TOOL_SCHEMA_BYTES: usize = 64 << 10;

/// Why a declaration is not a tool a provider could be shown.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ToolDeclarationError(String);

impl ToolDeclarationError {
    fn new(detail: impl Into<String>) -> Self {
        Self(detail.into())
    }

    /// The constraint the declaration broke.
    pub fn detail(&self) -> &str {
        &self.0
    }
}

/// Holds one manifest-declared or handshake-described tool to the rules a
/// provider's tool definition obeys (Go `pluginpkg.ValidateRuntimeTool`).
///
/// A name the model could not read, an undocumented tool, or a schema that is
/// not an object would otherwise reach the model as a definition it cannot
/// call correctly.
pub fn validate_tool_declaration(
    name: &str,
    description: &str,
    input_schema: &RawJson,
) -> Result<(), ToolDeclarationError> {
    let valid_name = !name.is_empty()
        && name.len() <= MAX_RUNTIME_TOOL_NAME_LEN
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid_name {
        return Err(ToolDeclarationError::new(format!(
            "tool name {name:?} must be 1-{MAX_RUNTIME_TOOL_NAME_LEN} letters, digits, _ or -"
        )));
    }
    if description.trim().is_empty() {
        return Err(ToolDeclarationError::new(format!(
            "tool {name:?} needs a description"
        )));
    }
    let text = input_schema.get();
    if text.len() > MAX_RUNTIME_TOOL_SCHEMA_BYTES {
        return Err(ToolDeclarationError::new(format!(
            "tool {name:?} inputSchema is over {MAX_RUNTIME_TOOL_SCHEMA_BYTES} bytes"
        )));
    }
    let schema: serde_json::Value = serde_json::from_str(text)
        .map_err(|_| ToolDeclarationError::new(format!("tool {name:?} inputSchema is not JSON")))?;
    if !schema
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|kind| kind == "object")
    {
        return Err(ToolDeclarationError::new(format!(
            "tool {name:?} inputSchema must be a JSON schema with \"type\": \"object\""
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn raw(text: &str) -> RawJson {
        RawJson::parse(text).unwrap()
    }

    #[test]
    fn call_params_round_trip_and_validate() {
        let params = ToolCallParams {
            name: "search".into(),
            arguments: raw("{\"query\":\"rust\"}"),
            timeout_millis: TOOL_CALL_TIMEOUT_MS,
        };
        let json = serde_json::to_string(&params).unwrap();
        assert_eq!(
            json,
            "{\"name\":\"search\",\"arguments\":{\"query\":\"rust\"},\"timeoutMillis\":300000}"
        );
        assert_eq!(
            serde_json::from_str::<ToolCallParams>(&json).unwrap(),
            params
        );
        assert!(params.validate().is_ok());
    }

    #[test]
    fn call_params_reject_empty_name_and_negative_budget() {
        let mut params = ToolCallParams {
            name: String::new(),
            arguments: raw("{}"),
            timeout_millis: 10,
        };
        let fault = params.validate().unwrap_err();
        assert_eq!(fault.reason, ErrorReason::InvalidParams);
        params.name = "search".into();
        params.timeout_millis = -1;
        assert!(params.validate().is_err());
    }

    #[test]
    fn tool_result_marks_its_own_failures() {
        let ok = ToolCallResult {
            content: "done".into(),
            is_error: false,
        };
        assert_eq!(
            serde_json::to_string(&ok).unwrap(),
            "{\"content\":\"done\"}"
        );
        let failed = ToolCallResult {
            content: "no such file".into(),
            is_error: true,
        };
        assert_eq!(
            serde_json::to_string(&failed).unwrap(),
            "{\"content\":\"no such file\",\"isError\":true}"
        );
        assert_eq!(
            Result::<String, String>::from(failed),
            Err("no such file".to_string())
        );
    }

    #[test]
    fn malformed_results_are_protocol_errors() {
        assert!(decode_tool_call_result(&json!({"content": "x"})).is_ok());
        let err = decode_tool_call_result(&json!({"content": "x", "extra": 1})).unwrap_err();
        assert_eq!(err.reason, ErrorReason::ProtocolError);
    }

    #[test]
    fn model_names_are_plugin_namespaced() {
        assert_eq!(
            model_tool_name("acme.tools", "search"),
            "ext__acme_tools__search"
        );
        assert!(model_tool_name_fits("acme", "search"));
        assert!(!model_tool_name_fits("acme", &"x".repeat(60)));
    }

    #[test]
    fn declarations_obey_provider_tool_rules() {
        let object = raw("{\"type\":\"object\"}");
        assert!(validate_tool_declaration("lookup", "look a thing up", &object).is_ok());
        assert!(validate_tool_declaration("lookup_2-x", "d", &object).is_ok());

        let long = "x".repeat(MAX_RUNTIME_TOOL_NAME_LEN + 1);
        for name in ["", "has space", "has.dot", long.as_str()] {
            assert!(
                validate_tool_declaration(name, "d", &object).is_err(),
                "tool name {name:?} was accepted"
            );
        }
        assert!(validate_tool_declaration("lookup", "  ", &object).is_err());
        assert!(validate_tool_declaration("lookup", "d", &raw("{\"type\":\"string\"}")).is_err());
        assert!(validate_tool_declaration("lookup", "d", &raw("[]")).is_err());
    }

    #[test]
    fn oversized_schemas_are_refused() {
        let big = format!(
            "{{\"type\":\"object\",\"pad\":\"{}\"}}",
            "x".repeat(MAX_RUNTIME_TOOL_SCHEMA_BYTES)
        );
        let err = validate_tool_declaration("lookup", "d", &raw(&big)).unwrap_err();
        assert!(err.detail().contains("inputSchema"), "{err}");
    }
}
