//! Builds the argument object a permission gate reads for a host-subject tool
//! (Go `host_subject.go`).
//!
//! Only fields the tool's own schema declares survive, plus the one subject
//! key the host supplies: an undeclared field is model-invented and must not
//! reach a rule.

use serde_json::{Map, Value};

/// `args` narrowed to the declared properties, with `key` set to `subject`
/// when that is non-empty.
pub fn host_subject_args(schema: &Value, args: &Value, key: &str, subject: &str) -> Value {
    let declared = schema.get("properties").and_then(Value::as_object);
    let mut fields = Map::new();
    if let (Some(declared), Some(sent)) = (declared, args.as_object()) {
        for (name, value) in sent {
            if declared.contains_key(name) && name != key {
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    if !subject.is_empty() {
        fields.insert(key.to_owned(), Value::String(subject.to_owned()));
    }
    Value::Object(fields)
}
