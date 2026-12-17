//! JSON-RPC 2.0 envelope with strict validation for the fields the shell uses.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, Deserializer};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tui_model::{AdapterError, RequestId};

pub const JSONRPC_VERSION: &str = "2.0";

/// Marker for the fixed `jsonrpc` member.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JsonRpcVersion;

impl Serialize for JsonRpcVersion {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(JSONRPC_VERSION)
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        if value == JSONRPC_VERSION {
            Ok(Self)
        } else {
            Err(de::Error::custom(format!(
                "jsonrpc must be `{JSONRPC_VERSION}`"
            )))
        }
    }
}

impl JsonSchema for JsonRpcVersion {
    fn schema_name() -> Cow<'static, str> {
        "JsonRpcVersion".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "const": JSONRPC_VERSION
        })
    }
}

/// JSON-RPC error codes used on the wire. Business failures use `-32000`
/// and carry a typed `AdapterError` in `data.error`.
pub mod error_code {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    pub const BUSINESS_ERROR: i32 = -32000;
    pub const INCOMPATIBLE_VERSION: i32 = -32010;
    pub const CAPABILITY_UNAVAILABLE: i32 = -32011;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResponseError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl ResponseError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(code: i32, message: impl Into<String>, data: Value) -> Self {
        Self {
            code,
            message: message.into(),
            data: Some(data),
        }
    }

    pub fn business(error: AdapterError) -> Self {
        Self::with_adapter_error(error_code::BUSINESS_ERROR, error)
    }

    pub fn capability_unavailable(error: AdapterError) -> Self {
        Self::with_adapter_error(error_code::CAPABILITY_UNAVAILABLE, error)
    }

    fn with_adapter_error(code: i32, error: AdapterError) -> Self {
        Self {
            code,
            message: error.message.clone(),
            data: Some(json!({ "error": error })),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.message.is_empty() {
            Err("error message must not be empty".to_owned())
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Request {
        id: RequestId,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Option<RequestId>,
        result: Option<Value>,
        error: Option<ResponseError>,
    },
}

impl Message {
    pub fn request(id: RequestId, method: impl Into<String>, params: Value) -> Self {
        Self::Request {
            id,
            method: method.into(),
            params,
        }
    }

    pub fn request_typed<T: Serialize>(
        id: RequestId,
        method: impl Into<String>,
        params: &T,
    ) -> Result<Self, crate::ProtocolError> {
        let params = serde_json::to_value(params)
            .map_err(|error| crate::ProtocolError::Encode(error.to_string()))?;
        Ok(Self::request(id, method, params))
    }

    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        Self::Notification {
            method: method.into(),
            params,
        }
    }

    pub fn notification_typed<T: Serialize>(
        method: impl Into<String>,
        params: &T,
    ) -> Result<Self, crate::ProtocolError> {
        let params = serde_json::to_value(params)
            .map_err(|error| crate::ProtocolError::Encode(error.to_string()))?;
        Ok(Self::notification(method, params))
    }

    pub fn response(id: RequestId, result: Value) -> Self {
        Self::Response {
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: RequestId, code: i32, message: impl Into<String>) -> Self {
        Self::error_with_data(Some(id), code, message, None)
    }

    pub fn error_with_data(
        id: Option<RequestId>,
        code: i32,
        message: impl Into<String>,
        data: Option<Value>,
    ) -> Self {
        Self::Response {
            id,
            result: None,
            error: Some(ResponseError {
                code,
                message: message.into(),
                data,
            }),
        }
    }

    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::error_with_data(None, error_code::PARSE_ERROR, message, None)
    }

    pub fn id(&self) -> Option<&RequestId> {
        match self {
            Self::Request { id, .. } => Some(id),
            Self::Response { id, .. } => id.as_ref(),
            Self::Notification { .. } => None,
        }
    }

    pub fn method_name(&self) -> Option<&str> {
        match self {
            Self::Request { method, .. } | Self::Notification { method, .. } => Some(method),
            Self::Response { .. } => None,
        }
    }

    pub fn params<T: de::DeserializeOwned>(&self) -> Result<T, crate::ProtocolError> {
        let params = match self {
            Self::Request { params, .. } | Self::Notification { params, .. } => params,
            Self::Response { .. } => {
                return Err(crate::ProtocolError::InvalidParams(
                    "response has no params".to_owned(),
                ));
            }
        };
        serde_json::from_value(params.clone())
            .map_err(|error| crate::ProtocolError::InvalidParams(error.to_string()))
    }

    pub fn result<T: de::DeserializeOwned>(&self) -> Result<T, crate::ProtocolError> {
        let result = match self {
            Self::Response {
                result: Some(result),
                ..
            } => result,
            Self::Response {
                result: None,
                error: Some(error),
                ..
            } => {
                return Err(crate::ProtocolError::InvalidParams(format!(
                    "response is an error: {}",
                    error.message
                )));
            }
            _ => {
                return Err(crate::ProtocolError::InvalidParams(
                    "message has no result".to_owned(),
                ));
            }
        };
        serde_json::from_value(result.clone())
            .map_err(|error| crate::ProtocolError::InvalidParams(error.to_string()))
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Request { id, method, params } => {
                if id.as_str().is_empty() {
                    return Err("request id must not be empty".to_owned());
                }
                if method.is_empty() {
                    return Err("method must not be empty".to_owned());
                }
                validate_params(params)
            }
            Self::Notification { method, params } => {
                if method.is_empty() {
                    return Err("method must not be empty".to_owned());
                }
                validate_params(params)
            }
            Self::Response { id, result, error } => match (result, error) {
                (Some(_), None) => {
                    if id.is_none() {
                        Err("success response requires an id".to_owned())
                    } else {
                        Ok(())
                    }
                }
                (None, Some(error)) => error.validate(),
                (Some(_), Some(_)) => Err("response cannot carry both result and error".to_owned()),
                (None, None) => Err("response requires result or error".to_owned()),
            },
        }
    }
}

fn validate_params(params: &Value) -> Result<(), String> {
    if params.is_object() || params.is_array() {
        Ok(())
    } else {
        Err("params must be an object or array".to_owned())
    }
}

impl Serialize for Message {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(4))?;
        map.serialize_entry("jsonrpc", JSONRPC_VERSION)?;
        match self {
            Self::Request { id, method, params } => {
                map.serialize_entry("id", id)?;
                map.serialize_entry("method", method)?;
                map.serialize_entry("params", params)?;
            }
            Self::Notification { method, params } => {
                map.serialize_entry("method", method)?;
                map.serialize_entry("params", params)?;
            }
            Self::Response { id, result, error } => {
                map.serialize_entry("id", id)?;
                match (result, error) {
                    (Some(result), None) => map.serialize_entry("result", result)?,
                    (None, Some(error)) => map.serialize_entry("error", error)?,
                    _ => {
                        return Err(serde::ser::Error::custom(
                            "response requires exactly one of result or error",
                        ));
                    }
                }
            }
        }
        map.end()
    }
}

#[derive(Deserialize)]
struct RawMessage {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    params: Option<Value>,
    #[serde(default, deserialize_with = "double_option")]
    result: Option<Value>,
    #[serde(default)]
    error: Option<ResponseError>,
}

/// Keeps an explicit JSON `null` distinct from a missing member.
fn double_option<'de, D>(deserializer: D) -> Result<Option<Value>, D::Error>
where
    D: Deserializer<'de>,
{
    Value::deserialize(deserializer).map(Some)
}

impl RawMessage {
    fn into_message(self) -> Result<Message, crate::ProtocolError> {
        if self.jsonrpc.as_deref() != Some(JSONRPC_VERSION) {
            return Err(crate::ProtocolError::InvalidRequest(
                "jsonrpc must be \"2.0\"".to_owned(),
            ));
        }

        match (self.method, self.id) {
            (Some(method), None) => {
                reject_response_members(self.result, self.error)?;
                validate_method(&method)?;
                Ok(Message::Notification {
                    method,
                    params: structured_params(self.params)?,
                })
            }
            (Some(method), Some(id)) => {
                reject_response_members(self.result, self.error)?;
                validate_method(&method)?;
                Ok(Message::Request {
                    id: request_id(id)?,
                    method,
                    params: structured_params(self.params)?,
                })
            }
            (None, Some(id)) => {
                if self.params.is_some() {
                    return Err(crate::ProtocolError::InvalidRequest(
                        "response must not carry params".to_owned(),
                    ));
                }
                let id = response_id(id)?;
                match (self.result, self.error) {
                    (Some(result), None) => Ok(Message::Response {
                        id,
                        result: Some(result),
                        error: None,
                    }),
                    (None, Some(error)) => {
                        error
                            .validate()
                            .map_err(crate::ProtocolError::InvalidRequest)?;
                        Ok(Message::Response {
                            id,
                            result: None,
                            error: Some(error),
                        })
                    }
                    (Some(_), Some(_)) => Err(crate::ProtocolError::InvalidRequest(
                        "response cannot carry both result and error".to_owned(),
                    )),
                    (None, None) => Err(crate::ProtocolError::InvalidRequest(
                        "response requires result or error".to_owned(),
                    )),
                }
            }
            (None, None) => Err(crate::ProtocolError::InvalidRequest(
                "message has neither method nor id".to_owned(),
            )),
        }
    }
}

fn reject_response_members(
    result: Option<Value>,
    error: Option<ResponseError>,
) -> Result<(), crate::ProtocolError> {
    if result.is_some() || error.is_some() {
        Err(crate::ProtocolError::InvalidRequest(
            "request or notification must not carry result or error".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn validate_method(method: &str) -> Result<(), crate::ProtocolError> {
    if method.is_empty() {
        Err(crate::ProtocolError::InvalidRequest(
            "method must not be empty".to_owned(),
        ))
    } else {
        Ok(())
    }
}

fn structured_params(params: Option<Value>) -> Result<Value, crate::ProtocolError> {
    match params {
        None => Ok(json!({})),
        Some(params) if params.is_object() || params.is_array() => Ok(params),
        Some(Value::Null) => Err(crate::ProtocolError::InvalidRequest(
            "params must not be null".to_owned(),
        )),
        Some(_) => Err(crate::ProtocolError::InvalidRequest(
            "params must be an object or array".to_owned(),
        )),
    }
}

fn request_id(value: Value) -> Result<RequestId, crate::ProtocolError> {
    match value {
        Value::String(id) if !id.is_empty() => Ok(RequestId::new(id)),
        Value::String(_) => Err(crate::ProtocolError::InvalidRequest(
            "request id must not be empty".to_owned(),
        )),
        Value::Null => Err(crate::ProtocolError::InvalidRequest(
            "request id must be a string".to_owned(),
        )),
        _ => Err(crate::ProtocolError::InvalidRequest(
            "request id must be a string".to_owned(),
        )),
    }
}

fn response_id(value: Value) -> Result<Option<RequestId>, crate::ProtocolError> {
    match value {
        Value::String(id) if !id.is_empty() => Ok(Some(RequestId::new(id))),
        Value::String(_) => Err(crate::ProtocolError::InvalidRequest(
            "response id must not be empty".to_owned(),
        )),
        Value::Null => Ok(None),
        _ => Err(crate::ProtocolError::InvalidRequest(
            "response id must be a string or null".to_owned(),
        )),
    }
}

impl<'de> Deserialize<'de> for Message {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        RawMessage::deserialize(deserializer)?
            .into_message()
            .map_err(de::Error::custom)
    }
}

impl JsonSchema for Message {
    fn schema_name() -> Cow<'static, str> {
        "Message".into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        let request_id = generator.subschema_for::<RequestId>().to_value();
        let response_error = generator.subschema_for::<ResponseError>().to_value();
        let response_id = json!({
            "anyOf": [request_id.clone(), { "type": "null" }]
        });

        json_schema!({
            "anyOf": [
                {
                    "type": "object",
                    "required": ["jsonrpc", "id", "method"],
                    "properties": {
                        "jsonrpc": { "const": JSONRPC_VERSION },
                        "id": request_id.clone(),
                        "method": { "type": "string", "minLength": 1 },
                        "params": { "type": ["object", "array"] }
                    }
                },
                {
                    "type": "object",
                    "required": ["jsonrpc", "method"],
                    "properties": {
                        "jsonrpc": { "const": JSONRPC_VERSION },
                        "method": { "type": "string", "minLength": 1 },
                        "params": { "type": ["object", "array"] }
                    }
                },
                {
                    "type": "object",
                    "required": ["jsonrpc", "id", "result"],
                    "properties": {
                        "jsonrpc": { "const": JSONRPC_VERSION },
                        "id": request_id,
                        "result": true
                    }
                },
                {
                    "type": "object",
                    "required": ["jsonrpc", "id", "error"],
                    "properties": {
                        "jsonrpc": { "const": JSONRPC_VERSION },
                        "id": response_id,
                        "error": response_error
                    }
                }
            ]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode, encode};

    fn request() -> Message {
        Message::request(
            RequestId::new("r-1"),
            "initialize",
            json!({
                "protocol": {"major": 2, "minor": 0},
                "client": {"name": "test", "version": "0.1.0"},
                "limits": {"max_inflight_events_per_session": 64, "max_blob_bytes": 1024}
            }),
        )
    }

    #[test]
    fn request_round_trips_through_ndjson() {
        let message = request();
        let line = encode(&message).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(decode(&line).unwrap(), message);
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["jsonrpc"], JSONRPC_VERSION);
    }

    #[test]
    fn notification_has_no_id() {
        let message = Message::notification("event", json!({"seq": 1}));
        let value = serde_json::to_value(&message).unwrap();
        assert_eq!(value["jsonrpc"], JSONRPC_VERSION);
        assert!(value.get("id").is_none());
        assert_eq!(
            decode(&serde_json::to_string(&value).unwrap()).unwrap(),
            message
        );
    }

    #[test]
    fn response_and_error_round_trip() {
        let response = Message::response(RequestId::new("r-1"), Value::Null);
        assert_eq!(response.result::<Value>().unwrap(), Value::Null);

        let error = Message::error(RequestId::new("r-2"), -32601, "unknown method");
        assert!(matches!(
            decode(&serde_json::to_string(&error).unwrap()).unwrap(),
            Message::Response {
                result: None,
                error: Some(ResponseError { code: -32601, .. }),
                ..
            }
        ));
    }

    #[test]
    fn invalid_version_is_rejected() {
        let line = r#"{"jsonrpc":"1.0","id":"r-1","method":"initialize","params":{}}"#;
        assert!(matches!(
            decode(line),
            Err(crate::ProtocolError::InvalidRequest(_))
        ));
    }

    #[test]
    fn null_params_are_rejected() {
        let line = r#"{"jsonrpc":"2.0","id":"r-1","method":"initialize","params":null}"#;
        assert!(matches!(
            decode(line),
            Err(crate::ProtocolError::InvalidRequest(_))
        ));
    }

    #[test]
    fn response_with_both_members_is_rejected() {
        let line = r#"{"jsonrpc":"2.0","id":"r-1","result":{},"error":{"code":1,"message":"x"}}"#;
        assert!(matches!(
            decode(line),
            Err(crate::ProtocolError::InvalidRequest(_))
        ));
    }

    #[test]
    fn notification_with_null_id_is_rejected() {
        let line = r#"{"jsonrpc":"2.0","id":null,"method":"event","params":{}}"#;
        assert!(matches!(
            decode(line),
            Err(crate::ProtocolError::InvalidRequest(_))
        ));
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let line = r#"{"jsonrpc":"2.0","id":"r-1","method":"shutdown","params":{},"future":true}"#;
        assert!(decode(line).is_ok());
    }

    #[test]
    fn error_response_allows_null_id() {
        let line = r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"bad json"}}"#;
        let message = decode(line).unwrap();
        assert_eq!(message.id(), None);
    }

    #[test]
    fn typed_params_reject_wrong_shape() {
        let message = request();
        assert!(message.params::<crate::InitializeParams>().is_ok());

        let bad = Message::request(
            RequestId::new("r-1"),
            "initialize",
            json!({"protocol": "bad"}),
        );
        assert!(matches!(
            bad.params::<crate::InitializeParams>(),
            Err(crate::ProtocolError::InvalidParams(_))
        ));
    }
}
