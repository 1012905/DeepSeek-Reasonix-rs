//! ACP elicitation → rikka 表单请求
//!
//! 只支持扁平 primitive schema（字符串/数字/整数/布尔）；数组与未知类型无法用
//! 前端的四类控件表达，整条请求回 decline。url 模式同样不支持

use std::collections::BTreeMap;

use agent_client_protocol_schema::v1::{
    CreateElicitationRequest, ElicitationContentValue, ElicitationMode, ElicitationPropertySchema,
};
use serde_json::Value;

use crate::protocol::{UiField, UiFieldKind, UiOption};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerKind {
    Text,
    Integer,
    Number,
    Bool,
    Select,
}

#[derive(Debug, Clone)]
pub struct Form {
    pub title: String,
    pub body: String,
    pub fields: Vec<UiField>,
    kinds: BTreeMap<String, AnswerKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    Url,
    Field(String),
}

/// 把 elicitation 请求翻译成表单描述
pub fn form(request: &CreateElicitationRequest) -> Result<Form, Unsupported> {
    let ElicitationMode::Form(mode) = &request.mode else {
        return Err(match request.mode {
            ElicitationMode::Url(_) => Unsupported::Url,
            _ => Unsupported::Field("unknown elicitation mode".to_owned()),
        });
    };
    let schema = &mode.requested_schema;
    let required: Vec<&str> = schema
        .required
        .as_ref()
        .map(|items| items.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let title = schema
        .title
        .clone()
        .unwrap_or_else(|| "Input requested".to_owned());

    let mut fields = Vec::with_capacity(schema.properties.len());
    let mut kinds = BTreeMap::new();
    for (id, property) in &schema.properties {
        let required = required.contains(&id.as_str());
        let field = match property {
            ElicitationPropertySchema::String(item) => {
                let options = enum_options(item);
                if options.is_empty() {
                    (
                        UiField {
                            id: id.clone(),
                            label: item.title.clone().unwrap_or_else(|| id.clone()),
                            kind: UiFieldKind::Text,
                            required,
                            default: item.default.clone().map(Value::String),
                            options,
                            placeholder: None,
                            max_len: item.max_length,
                            multiple: false,
                            custom: false,
                            description: item.description.clone(),
                        },
                        AnswerKind::Text,
                    )
                } else {
                    (
                        UiField {
                            id: id.clone(),
                            label: item.title.clone().unwrap_or_else(|| id.clone()),
                            kind: UiFieldKind::Select,
                            required,
                            default: item.default.clone().map(Value::String),
                            options,
                            placeholder: None,
                            max_len: None,
                            multiple: false,
                            custom: false,
                            description: item.description.clone(),
                        },
                        AnswerKind::Select,
                    )
                }
            }
            ElicitationPropertySchema::Boolean(item) => (
                UiField {
                    id: id.clone(),
                    label: item.title.clone().unwrap_or_else(|| id.clone()),
                    kind: UiFieldKind::Bool,
                    required,
                    default: item.default.map(Value::Bool),
                    options: Vec::new(),
                    placeholder: None,
                    max_len: None,
                    multiple: false,
                    custom: false,
                    description: item.description.clone(),
                },
                AnswerKind::Bool,
            ),
            ElicitationPropertySchema::Integer(item) => (
                number_field(id, item.title.clone(), item.description.clone(), required),
                AnswerKind::Integer,
            ),
            ElicitationPropertySchema::Number(item) => (
                number_field(id, item.title.clone(), item.description.clone(), required),
                AnswerKind::Number,
            ),
            _ => {
                return Err(Unsupported::Field(id.clone()));
            }
        };
        fields.push(field.0);
        kinds.insert(id.clone(), field.1);
    }

    Ok(Form {
        title,
        body: request.message.clone(),
        fields,
        kinds,
    })
}

fn enum_options(item: &agent_client_protocol_schema::v1::StringPropertySchema) -> Vec<UiOption> {
    if let Some(one_of) = &item.one_of {
        return one_of
            .iter()
            .map(|option| UiOption {
                id: option.value.clone(),
                label: option.title.clone(),
                description: option.description.clone(),
                destructive: false,
            })
            .collect();
    }
    item.enum_values
        .as_ref()
        .map(|values| {
            values
                .iter()
                .map(|value| UiOption {
                    id: value.clone(),
                    label: value.clone(),
                    description: None,
                    destructive: false,
                })
                .collect()
        })
        .unwrap_or_default()
}

fn number_field(
    id: &str,
    title: Option<String>,
    description: Option<String>,
    required: bool,
) -> UiField {
    UiField {
        id: id.to_owned(),
        label: title.unwrap_or_else(|| id.to_owned()),
        kind: UiFieldKind::Text,
        required,
        default: None,
        options: Vec::new(),
        placeholder: None,
        max_len: None,
        multiple: false,
        custom: false,
        description,
    }
}

/// 用户提交的表单答案：形状、必填或字段类型不对都算无效参数
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InvalidAnswer {
    NotAnObject,
    MissingField(String),
    InvalidField(String),
}

impl std::fmt::Display for InvalidAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAnObject => f.write_str("form answer must be an object"),
            Self::MissingField(id) => write!(f, "missing required field `{id}`"),
            Self::InvalidField(id) => write!(f, "invalid value for field `{id}`"),
        }
    }
}

pub fn answer(
    form: &Form,
    value: &Value,
) -> Result<BTreeMap<String, ElicitationContentValue>, InvalidAnswer> {
    let Some(object) = value.as_object() else {
        return Err(InvalidAnswer::NotAnObject);
    };
    let mut content = BTreeMap::new();
    for field in &form.fields {
        let Some(raw) = object.get(&field.id) else {
            if field.required {
                return Err(InvalidAnswer::MissingField(field.id.clone()));
            }
            continue;
        };
        let Some(kind) = form.kinds.get(&field.id) else {
            continue;
        };
        match convert(*kind, raw) {
            Some(converted) => {
                content.insert(field.id.clone(), converted);
            }
            None => return Err(InvalidAnswer::InvalidField(field.id.clone())),
        }
    }
    Ok(content)
}

fn convert(kind: AnswerKind, value: &Value) -> Option<ElicitationContentValue> {
    match kind {
        AnswerKind::Text | AnswerKind::Select => value
            .as_str()
            .map(|text| ElicitationContentValue::String(text.to_owned())),
        AnswerKind::Bool => value.as_bool().map(ElicitationContentValue::Boolean),
        AnswerKind::Integer => match value {
            Value::Number(number) => number.as_i64().map(ElicitationContentValue::Integer),
            Value::String(text) => text.parse().ok().map(ElicitationContentValue::Integer),
            _ => None,
        },
        AnswerKind::Number => match value {
            Value::Number(number) => number.as_f64().map(ElicitationContentValue::Number),
            Value::String(text) => text.parse().ok().map(ElicitationContentValue::Number),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{
        BooleanPropertySchema, ElicitationFormMode, ElicitationSchema, ElicitationSessionScope,
        IntegerPropertySchema, StringPropertySchema,
    };

    fn request() -> CreateElicitationRequest {
        let schema = ElicitationSchema::new()
            .property("name", StringPropertySchema::new().title("Name"), true)
            .property("count", IntegerPropertySchema::new(), false)
            .property(
                "confirm",
                BooleanPropertySchema::new().default_value(true),
                false,
            );
        CreateElicitationRequest::new(
            ElicitationFormMode::new(ElicitationSessionScope::new("a-1"), schema),
            "Please fill in",
        )
    }

    #[test]
    fn primitive_schema_becomes_fields() {
        let form = form(&request()).expect("form");
        assert_eq!(form.fields.len(), 3);
        let confirm = form.fields.iter().find(|f| f.id == "confirm").unwrap();
        assert_eq!(confirm.kind, UiFieldKind::Bool);
        assert_eq!(confirm.default, Some(Value::Bool(true)));
    }

    #[test]
    fn answers_are_typed_back() {
        let form = form(&request()).expect("form");
        let value = serde_json::json!({ "name": "demo", "count": "3", "confirm": true });
        let Ok(content) = answer(&form, &value) else {
            panic!("accept");
        };
        assert_eq!(content["count"], ElicitationContentValue::Integer(3));
        assert_eq!(content["confirm"], ElicitationContentValue::Boolean(true));
    }

    #[test]
    fn bad_shape_is_an_invalid_answer() {
        let form = form(&request()).expect("form");
        assert_eq!(answer(&form, &Value::Null), Err(InvalidAnswer::NotAnObject));
        assert_eq!(
            answer(&form, &serde_json::json!([])),
            Err(InvalidAnswer::NotAnObject)
        );
        assert_eq!(
            answer(&form, &serde_json::json!({ "count": 1, "confirm": false })),
            Err(InvalidAnswer::MissingField("name".to_owned())),
            "缺必填字段"
        );
    }
}
