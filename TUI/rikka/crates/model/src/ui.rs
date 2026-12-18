//! 适配器向前端发起的 UI 请求及其校验

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids::{RequestId, TimestampMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Approval,
    Question,
    PlanReview,
    Select,
    Confirm,
    Form,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiOption {
    pub id: String,
    pub label: String,
    pub description: Option<String>,
    pub destructive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiFieldKind {
    Text,
    Multiline,
    Bool,
    Select,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiField {
    pub id: String,
    pub label: String,
    pub kind: UiFieldKind,
    pub required: bool,
    /// Pre-filled value; the JSON type follows the field kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<UiOption>,
    /// Prompt shown inside an empty input; the question itself goes in `description`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<u32>,
    /// `select` only: the answer is an array of option ids, with free text mixed in
    /// when `custom` is set.
    #[serde(default, skip_serializing_if = "is_false")]
    pub multiple: bool,
    /// A `select` also accepts answers outside `options`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom: bool,
    /// Supporting line drawn above the field's choices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl UiField {
    /// Whether `value` fits this field: a string for `text`/`multiline`
    /// (bounded by `max_len` characters), a boolean for `bool`, and an option
    /// id — or free text when `custom` — for `select`. A `multiple` select takes
    /// an array of those; an empty string or empty array means "not answered".
    pub fn accepts(&self, value: &Value) -> bool {
        match self.kind {
            UiFieldKind::Text | UiFieldKind::Multiline => value.as_str().is_some_and(|text| {
                self.max_len
                    .is_none_or(|max| text.chars().count() <= max as usize)
            }),
            UiFieldKind::Bool => value.is_boolean(),
            UiFieldKind::Select if self.multiple => match value {
                Value::Array(items) => items
                    .iter()
                    .all(|item| item.as_str().is_some_and(|text| self.choice_fits(text))),
                Value::String(text) => text.is_empty(),
                _ => false,
            },
            UiFieldKind::Select => value
                .as_str()
                .is_some_and(|text| text.is_empty() || self.choice_fits(text)),
        }
    }

    /// 选项 id，或 `custom` 下的任意非空自由回答
    fn choice_fits(&self, text: &str) -> bool {
        self.options.iter().any(|option| option.id == text)
            || (self.custom && !text.trim().is_empty())
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// 空串与空数组都算「没答」：必填校验按它判，`accepts` 也按它放行
fn unanswered(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UiRequest {
    pub id: RequestId,
    pub kind: RequestKind,
    pub title: String,
    pub body: String,
    pub options: Vec<UiOption>,
    /// 选项之外是否还能直接回答自由文本
    pub custom: bool,
    /// Flat field descriptors for `form` requests; empty for other kinds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<UiField>,
    /// Absolute Unix timestamp in milliseconds. The adapter is responsible for
    /// emitting `request_cancelled` when it expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<TimestampMs>,
}

impl UiRequest {
    /// Checks one `ui.response` value against this request. A `form` answer is
    /// an object keyed by field id; every other kind stays adapter-defined and
    /// passes through untouched. Dismissal never reaches this path: it travels
    /// as `ui.dismiss` and is settled by the adapter.
    pub fn validate_value(&self, value: &Value) -> Result<(), UiValueError> {
        if self.kind != RequestKind::Form {
            return Ok(());
        }
        let Some(answer) = value.as_object() else {
            return Err(UiValueError::NotAnObject);
        };
        if let Some(key) = answer
            .keys()
            .find(|key| !self.fields.iter().any(|field| &field.id == *key))
        {
            return Err(UiValueError::UnknownField(key.clone()));
        }
        for field in &self.fields {
            let Some(value) = answer.get(&field.id) else {
                if field.required {
                    return Err(UiValueError::MissingField(field.id.clone()));
                }
                continue;
            };
            // An empty answer is unfilled, not a type error.
            if field.required && unanswered(value) {
                return Err(UiValueError::MissingField(field.id.clone()));
            }
            if !field.accepts(value) {
                return Err(UiValueError::InvalidField(field.id.clone()));
            }
        }
        Ok(())
    }
}

/// Why a `ui.response` value was rejected. Reported per field so the shell can
/// point at the input that needs fixing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiValueError {
    NotAnObject,
    MissingField(String),
    UnknownField(String),
    InvalidField(String),
}

impl fmt::Display for UiValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAnObject => f.write_str("answer is not an object"),
            Self::MissingField(id) => write!(f, "missing field `{id}`"),
            Self::UnknownField(id) => write!(f, "unknown field `{id}`"),
            Self::InvalidField(id) => write!(f, "invalid value for field `{id}`"),
        }
    }
}
