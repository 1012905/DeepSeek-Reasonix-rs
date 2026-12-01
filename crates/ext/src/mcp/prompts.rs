//! Prompts: a server's named message templates, surfaced as slash commands
//! (§25; Go `prompts.go`).
//!
//! A prompt body is the server's text entering the conversation as the user's
//! turn, so the name is what the host controls and the content is what the
//! server controls; nothing here interprets the body.

use std::collections::BTreeMap;

use serde_json::Value;

use super::naming::normalize_name;

/// The field a `prompts/list` answer carries its entries in.
pub const PROMPTS_LIST_FIELD: &str = "prompts";

/// The method that renders one prompt.
pub const PROMPTS_GET_METHOD: &str = "prompts/get";

/// One declared prompt argument.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptArg {
    pub name: String,
    pub description: String,
    pub required: bool,
}

/// A prompt a server exposed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prompt {
    /// The slash-command body: `mcp__<server>__<prompt>`.
    pub name: String,
    pub server: String,
    /// The original name, which is what `prompts/get` is called with.
    pub raw: String,
    pub description: String,
    pub args: Vec<PromptArg>,
}

/// The command a prompt surfaces as in chat.
pub fn prompt_command(server: &str, raw_name: &str) -> String {
    format!(
        "mcp__{}__{}",
        normalize_name(server),
        normalize_name(raw_name)
    )
}

/// Reads a `prompts/list` answer into the prompts it declares.
///
/// `server` is the host's name for the connection, never the server's account
/// of itself: the command has to be addressable after the peer renames.
pub fn list_prompts(server: &str, reply: &Value) -> Vec<Prompt> {
    reply
        .get(PROMPTS_LIST_FIELD)
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|entry| {
                    let raw = entry.get("name")?.as_str()?.to_string();
                    Some(Prompt {
                        name: prompt_command(server, &raw),
                        server: server.to_string(),
                        raw,
                        description: entry
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        args: prompt_args(entry.get("arguments")),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn prompt_args(value: Option<&Value>) -> Vec<PromptArg> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_object)
                .filter_map(|arg| {
                    Some(PromptArg {
                        name: arg.get("name")?.as_str()?.to_string(),
                        description: arg
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        required: arg
                            .get("required")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Maps space-separated positional arguments onto the declared ones, in order.
///
/// Extra words past the declared list are dropped rather than invented into a
/// parameter the server never named; a missing argument is simply absent.
pub fn positional_arguments(declared: &[PromptArg], words: &[&str]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (arg, word) in declared.iter().zip(words.iter()) {
        out.insert(arg.name.clone(), (*word).to_string());
    }
    out
}

/// The `prompts/get` params: the arguments key appears only when there are some.
pub fn prompt_get_params(name: &str, arguments: &BTreeMap<String, String>) -> Value {
    let mut params = serde_json::Map::new();
    params.insert("name".to_string(), Value::String(name.to_string()));
    if !arguments.is_empty() {
        params.insert(
            "arguments".to_string(),
            Value::Object(
                arguments
                    .iter()
                    .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                    .collect(),
            ),
        );
    }
    Value::Object(params)
}

/// Flattens a `prompts/get` answer into the one text block the model is sent.
///
/// Only non-empty text parts count; a message carrying an image or a resource
/// contributes nothing here, because the body of a command is text.
pub fn flatten_prompt_messages(reply: &Value) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if let Some(messages) = reply.get("messages").and_then(Value::as_array) {
        for message in messages {
            let text = message
                .get("content")
                .filter(|content| content.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|content| content.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_command_name_is_built_from_both_normalized_halves() {
        // Go's normalizeName keeps the case it was given and marks a changed
        // name with its short hash, so the command is stable across renames.
        assert_eq!(
            prompt_command("My Server", "Say Hello"),
            "mcp__My_Server_c077ed__Say_Hello_52a7f1"
        );
        assert_eq!(prompt_command("docs", "review"), "mcp__docs__review");
        let prompts = list_prompts(
            "Docs",
            &json!({"prompts": [{"name": "review diff", "description": "d", "arguments": [
                {"name": "path", "description": "where", "required": true},
                {"name": "depth"}
            ]}]}),
        );
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].name, "mcp__Docs__review_diff_639d13");
        assert_eq!(
            prompts[0].raw, "review diff",
            "the server's own name is what gets fetched"
        );
        assert_eq!(prompts[0].args[1].name, "depth");
        assert!(prompts[0].args[0].required);
        assert!(!prompts[0].args[1].required);
    }

    #[test]
    fn a_prompt_entry_without_a_name_is_dropped_not_named_after_nothing() {
        let prompts = list_prompts(
            "s",
            &json!({"prompts": [{"description": "x"}, {"name": "ok"}]}),
        );
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].raw, "ok");
        assert!(list_prompts("s", &json!({})).is_empty());
        assert!(list_prompts("s", &json!({"prompts": null})).is_empty());
    }

    #[test]
    fn positional_words_fill_the_declared_arguments_in_order() {
        let declared = vec![
            PromptArg {
                name: "a".to_string(),
                ..Default::default()
            },
            PromptArg {
                name: "b".to_string(),
                ..Default::default()
            },
        ];
        let given = positional_arguments(&declared, &["one", "two", "three"]);
        assert_eq!(given.get("a").map(String::as_str), Some("one"));
        assert_eq!(given.get("b").map(String::as_str), Some("two"));
        assert_eq!(
            given.len(),
            2,
            "a word past the declared list names nothing"
        );
        assert!(positional_arguments(&declared, &[]).is_empty());
    }

    #[test]
    fn the_get_params_carry_arguments_only_when_there_are_some() {
        let empty = BTreeMap::new();
        assert_eq!(
            prompt_get_params("go", &empty),
            json!({"name": "go"}),
            "an empty arguments object is not the same as none"
        );
        let mut given = BTreeMap::new();
        given.insert("path".to_string(), "src/main.rs".to_string());
        assert_eq!(
            prompt_get_params("go", &given),
            json!({"name": "go", "arguments": {"path": "src/main.rs"}})
        );
    }

    #[test]
    fn only_non_empty_text_messages_reach_the_model() {
        let reply = json!({"messages": [
            {"role": "user", "content": {"type": "text", "text": "first"}},
            {"role": "user", "content": {"type": "image", "data": "x"}},
            {"role": "user", "content": {"type": "text", "text": ""}},
            {"role": "assistant", "content": {"type": "text", "text": "second"}}
        ]});
        assert_eq!(flatten_prompt_messages(&reply), "first\n\nsecond");
        assert_eq!(flatten_prompt_messages(&json!({})), "");
    }
}
