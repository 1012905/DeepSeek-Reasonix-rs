//! ACP 内容块 → rikka 内容块
//!
//! 首版只有文本：图片与资源链接不声明客户端能力，agent 正常不会发；
//! 真收到就丢掉并记 stderr，不伪造占位内容

use agent_client_protocol_schema::v1::{
    ContentBlock as AcpContent, ToolCallContent, ToolCallStatus,
};
use serde_json::Value;

/// 单条提示更新里的文本；非文本返回 `None`
pub fn chunk_text(block: &AcpContent) -> Option<&str> {
    match block {
        AcpContent::Text(text) => Some(&text.text),
        _ => None,
    }
}

/// 工具调用的参数：优先 `raw_input` 的紧凑 JSON
pub fn arguments(raw: Option<&Value>) -> String {
    let Some(raw) = raw else {
        return "{}".to_owned();
    };
    let text = serde_json::to_string(raw).unwrap_or_else(|_| raw.to_string());
    clip(text, MAX_ARGUMENTS)
}

/// 工具调用的结果文本：拼接全部文本 content，没有就退回 `raw_output`
pub fn tool_output(
    content: &[ToolCallContent],
    raw_output: Option<&Value>,
    status: ToolCallStatus,
) -> String {
    let text = content
        .iter()
        .filter_map(|item| match item {
            ToolCallContent::Content(content) => chunk_text(&content.content),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.trim_end();
    if !text.is_empty() {
        return clip(text.to_owned(), MAX_OUTPUT);
    }
    if let Some(raw) = raw_output {
        let rendered = match raw {
            Value::String(text) => text.clone(),
            other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
        };
        if !rendered.trim().is_empty() && rendered != "null" && rendered != "{}" {
            return clip(rendered, MAX_OUTPUT);
        }
    }
    if matches!(status, ToolCallStatus::Failed) {
        "tool call failed".to_owned()
    } else {
        "(no output)".to_owned()
    }
}

fn clip(text: String, limit: usize) -> String {
    if text.len() <= limit {
        return text;
    }
    // 按字符边界截断：多字节字符不能被切一半
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text;
    out.truncate(end);
    out.push_str("\n… (truncated)");
    out
}

const MAX_ARGUMENTS: usize = 16 * 1024;
const MAX_OUTPUT: usize = 256 * 1024;
