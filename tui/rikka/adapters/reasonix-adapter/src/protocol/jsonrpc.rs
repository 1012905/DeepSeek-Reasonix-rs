use serde::de::{self, Deserializer};
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::AdapterError;

use super::types::{ProtocolVersion, RequestId};

pub const JSONRPC_VERSION: &str = "2.0";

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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
            data: Some(serde_json::json!({ "error": error })),
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.message.is_empty() {
            Err("error message must not be empty".into())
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

    pub fn notification(method: impl Into<String>, params: Value) -> Self {
        Self::Notification {
            method: method.into(),
            params,
        }
    }

    pub fn response(id: RequestId, result: Value) -> Self {
        Self::Response {
            id: Some(id),
            result: Some(result),
            error: None,
        }
    }

    pub fn error(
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

    pub fn id(&self) -> Option<&RequestId> {
        match self {
            Self::Request { id, .. } => Some(id),
            Self::Response { id, .. } => id.as_ref(),
            Self::Notification { .. } => None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Request { id, method, params } => {
                if id.as_str().is_empty() {
                    return Err("request id must not be empty".into());
                }
                if method.is_empty() {
                    return Err("method must not be empty".into());
                }
                validate_params(params)
            }
            Self::Notification { method, params } => {
                if method.is_empty() {
                    return Err("method must not be empty".into());
                }
                validate_params(params)
            }
            Self::Response { id, result, error } => match (result, error) {
                (Some(_), None) => {
                    if id.is_none() {
                        Err("success response requires an id".into())
                    } else {
                        Ok(())
                    }
                }
                (None, Some(error)) => error.validate(),
                (Some(_), Some(_)) => Err("response cannot carry both result and error".into()),
                (None, None) => Err("response requires result or error".into()),
            },
        }
    }
}

fn validate_params(params: &Value) -> Result<(), String> {
    if params.is_object() || params.is_array() {
        Ok(())
    } else {
        Err("params must be an object or array".into())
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
    fn into_message(self) -> Result<Message, ProtocolError> {
        if self.jsonrpc.as_deref() != Some(JSONRPC_VERSION) {
            return Err(ProtocolError::InvalidRequest(
                "jsonrpc must be \"2.0\"".into(),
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
                    return Err(ProtocolError::InvalidRequest(
                        "response must not carry params".into(),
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
                        error.validate().map_err(ProtocolError::InvalidRequest)?;
                        Ok(Message::Response {
                            id,
                            result: None,
                            error: Some(error),
                        })
                    }
                    (Some(_), Some(_)) => Err(ProtocolError::InvalidRequest(
                        "response cannot carry both result and error".into(),
                    )),
                    (None, None) => Err(ProtocolError::InvalidRequest(
                        "response requires result or error".into(),
                    )),
                }
            }
            (None, None) => Err(ProtocolError::InvalidRequest(
                "message has neither method nor id".into(),
            )),
        }
    }
}

fn reject_response_members(
    result: Option<Value>,
    error: Option<ResponseError>,
) -> Result<(), ProtocolError> {
    if result.is_some() || error.is_some() {
        Err(ProtocolError::InvalidRequest(
            "request or notification must not carry result or error".into(),
        ))
    } else {
        Ok(())
    }
}

fn validate_method(method: &str) -> Result<(), ProtocolError> {
    if method.is_empty() {
        Err(ProtocolError::InvalidRequest(
            "method must not be empty".into(),
        ))
    } else {
        Ok(())
    }
}

fn structured_params(params: Option<Value>) -> Result<Value, ProtocolError> {
    match params {
        None => Ok(serde_json::json!({})),
        Some(params) if params.is_object() || params.is_array() => Ok(params),
        Some(Value::Null) => Err(ProtocolError::InvalidRequest(
            "params must not be null".into(),
        )),
        Some(_) => Err(ProtocolError::InvalidRequest(
            "params must be an object or array".into(),
        )),
    }
}

fn request_id(value: Value) -> Result<RequestId, ProtocolError> {
    match value {
        Value::String(id) if !id.is_empty() => Ok(RequestId::new(id)),
        Value::String(_) => Err(ProtocolError::InvalidRequest(
            "request id must not be empty".into(),
        )),
        _ => Err(ProtocolError::InvalidRequest(
            "request id must be a string".into(),
        )),
    }
}

fn response_id(value: Value) -> Result<Option<RequestId>, ProtocolError> {
    match value {
        Value::String(id) if !id.is_empty() => Ok(Some(RequestId::new(id))),
        Value::String(_) => Err(ProtocolError::InvalidRequest(
            "response id must not be empty".into(),
        )),
        Value::Null => Ok(None),
        _ => Err(ProtocolError::InvalidRequest(
            "response id must be a string or null".into(),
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

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("empty protocol frame")]
    EmptyFrame,
    #[error("invalid protocol json: {0}")]
    Json(String),
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("incompatible protocol: peer {peer:?}, local {local:?}")]
    IncompatibleVersion {
        peer: ProtocolVersion,
        local: ProtocolVersion,
    },
    #[error("cannot encode protocol message: {0}")]
    Encode(String),
}

impl ProtocolError {
    pub fn code(&self) -> i32 {
        match self {
            Self::EmptyFrame | Self::Json(_) => error_code::PARSE_ERROR,
            Self::InvalidRequest(_) => error_code::INVALID_REQUEST,
            Self::IncompatibleVersion { .. } => error_code::INCOMPATIBLE_VERSION,
            Self::Encode(_) => error_code::INTERNAL_ERROR,
        }
    }

    pub fn to_response(&self, id: Option<RequestId>) -> Message {
        match self {
            Self::EmptyFrame | Self::Json(_) => {
                Message::error(None, self.code(), self.to_string(), None)
            }
            Self::IncompatibleVersion { peer, local } => Message::error(
                id,
                self.code(),
                self.to_string(),
                Some(serde_json::json!({ "peer": peer, "local": local })),
            ),
            _ => Message::error(id, self.code(), self.to_string(), None),
        }
    }
}

pub fn decode(line: &str) -> Result<Message, ProtocolError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(ProtocolError::EmptyFrame);
    }
    let value: Value = serde_json::from_str(line).map_err(|error| {
        if error.is_syntax() {
            ProtocolError::Json(error.to_string())
        } else {
            ProtocolError::InvalidRequest(error.to_string())
        }
    })?;
    let message: Message = serde_json::from_value(value)
        .map_err(|error| ProtocolError::InvalidRequest(error.to_string()))?;
    message.validate().map_err(ProtocolError::InvalidRequest)?;
    Ok(message)
}

pub fn encode_line(message: &Message) -> Result<String, ProtocolError> {
    message.validate().map_err(ProtocolError::Encode)?;
    let mut line =
        serde_json::to_string(message).map_err(|error| ProtocolError::Encode(error.to_string()))?;
    line.push('\n');
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_round_trips() {
        let line = r#"{"jsonrpc":"2.0","id":"r1","method":"initialize","params":{}}"#;
        let message = decode(line).unwrap();
        assert!(matches!(message, Message::Request { .. }));
        assert_eq!(encode_line(&message).unwrap().trim(), line);
    }

    #[test]
    fn null_result_is_present() {
        let message = decode(r#"{"jsonrpc":"2.0","id":"r1","result":null}"#).unwrap();
        match message {
            Message::Response { result, .. } => assert_eq!(result, Some(Value::Null)),
            _ => panic!("expected response"),
        }
    }

    #[test]
    fn wrong_jsonrpc_version_is_rejected() {
        let error =
            decode(r#"{"jsonrpc":"1.0","id":"r1","method":"shutdown","params":{}}"#).unwrap_err();
        assert_eq!(error.code(), error_code::INVALID_REQUEST);
    }

    #[test]
    fn null_params_are_rejected() {
        let error =
            decode(r#"{"jsonrpc":"2.0","id":"r1","method":"shutdown","params":null}"#).unwrap_err();
        assert_eq!(error.code(), error_code::INVALID_REQUEST);
    }

    #[test]
    fn response_with_both_members_is_rejected() {
        let error =
            decode(r#"{"jsonrpc":"2.0","id":"r1","result":{},"error":{"code":1,"message":"x"}}"#)
                .unwrap_err();
        assert_eq!(error.code(), error_code::INVALID_REQUEST);
    }

    #[test]
    fn parse_error_has_null_id() {
        let response = ProtocolError::EmptyFrame.to_response(None);
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["id"], Value::Null);
        assert_eq!(value["error"]["code"], json!(error_code::PARSE_ERROR));
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let line = r#"{"jsonrpc":"2.0","id":"r1","method":"shutdown","params":{},"future":true}"#;
        assert!(decode(line).is_ok());
    }
}
