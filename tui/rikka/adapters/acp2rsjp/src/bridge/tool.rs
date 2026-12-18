//! 工具调用 upsert 状态机
//!
//! ACP 的 `tool_call` 可先 pending、再多次 `tool_call_update`，`content` 每次整组
//! 替换；rikka 只有一次 `tool_call` 与一次 `tool_result`。这里合并 upsert，只在
//! 跨边界时产出内容块：先出现即发调用卡，跨到 completed/failed 发结果，diff 在
//! 首次见到时发

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use agent_client_protocol_schema::v1::{
    ContentBlock as AcpContent, ImageContent, ToolCall, ToolCallContent, ToolCallStatus,
    ToolCallUpdate, ToolCallUpdateFields,
};
use serde_json::Value;

use crate::protocol::{BlobRef, ContentBlock};

use super::{content, diff};

#[derive(Default)]
pub struct ToolBook {
    calls: BTreeMap<String, Tracked>,
}

struct Tracked {
    name: String,
    title: String,
    arguments: String,
    status: ToolCallStatus,
    content: Vec<ToolCallContent>,
    raw_output: Option<Value>,
    call_emitted: bool,
    result_emitted: bool,
    /// 已发出的 diff 摘要；只存哈希，避免把 patch 在状态里再留一份
    diffs: BTreeSet<u64>,
    /// 已发出的图片内容指纹；content 每次整组替换且会重发，按指纹先去重再解码
    images: BTreeSet<u64>,
}

impl Tracked {
    fn new(name: String, title: String) -> Self {
        Self {
            name,
            title,
            arguments: "{}".to_owned(),
            status: ToolCallStatus::Pending,
            content: Vec::new(),
            raw_output: None,
            call_emitted: false,
            result_emitted: false,
            diffs: BTreeSet::new(),
            images: BTreeSet::new(),
        }
    }

    /// 程序名优先；缺失时退回人类可读标题
    fn display_name(&self) -> String {
        if self.name.is_empty() {
            if self.title.is_empty() {
                "tool".to_owned()
            } else {
                self.title.clone()
            }
        } else {
            self.name.clone()
        }
    }

    fn terminal(&self) -> Option<bool> {
        match self.status {
            ToolCallStatus::Completed => Some(false),
            ToolCallStatus::Failed => Some(true),
            _ => None,
        }
    }
}

impl ToolBook {
    /// 一次新的 `tool_call`；同 id 重复到达按 upsert 处理
    pub fn apply(
        &mut self,
        call: ToolCall,
        blobs: &mut dyn FnMut(&ImageContent) -> Option<BlobRef>,
    ) -> Vec<ContentBlock> {
        let id = call.tool_call_id.to_string();
        let entry = self
            .calls
            .entry(id.clone())
            .or_insert_with(|| Tracked::new(String::new(), String::new()));
        if let Some(name) = call.name.clone() {
            entry.name = name;
        }
        entry.title = call.title;
        entry.status = call.status;
        entry.content = call.content;
        if call.raw_input.is_some() {
            entry.arguments = content::arguments(call.raw_input.as_ref());
        }
        if call.raw_output.is_some() {
            entry.raw_output = call.raw_output;
        }
        emit(&id, entry, blobs)
    }

    /// 一次 `tool_call_update`；从未见过调用时补一张卡，保持前端侧顺序合法
    pub fn update(
        &mut self,
        update: ToolCallUpdate,
        blobs: &mut dyn FnMut(&ImageContent) -> Option<BlobRef>,
    ) -> Vec<ContentBlock> {
        let id = update.tool_call_id.to_string();
        let fields = update.fields;
        let entry = self
            .calls
            .entry(id.clone())
            .or_insert_with(|| Tracked::new(String::new(), String::new()));
        merge(entry, fields);
        emit(&id, entry, blobs)
    }
}

fn merge(entry: &mut Tracked, fields: ToolCallUpdateFields) {
    if let Some(name) = fields.name {
        entry.name = name;
    }
    if let Some(title) = fields.title {
        entry.title = title;
    }
    if let Some(status) = fields.status {
        entry.status = status;
    }
    if let Some(content) = fields.content {
        entry.content = content;
    }
    if let Some(raw_input) = fields.raw_input {
        entry.arguments = content::arguments(Some(&raw_input));
    }
    if let Some(raw_output) = fields.raw_output {
        entry.raw_output = raw_output.into();
    }
}

/// 参数里可做摘要的字段：ACP 各 agent 的键名不统一，按常见名取第一个存在的
fn key_field(arguments: &str) -> Option<String> {
    const CANDIDATES: &[&str] = &[
        "path",
        "filePath",
        "file_path",
        "command",
        "cmd",
        "pattern",
        "query",
        "url",
        "description",
    ];
    let object: serde_json::Map<String, Value> = serde_json::from_str(arguments).ok()?;
    for key in CANDIDATES {
        if object.contains_key(*key) {
            return Some((*key).to_owned());
        }
    }
    None
}

fn emit(
    id: &str,
    entry: &mut Tracked,
    blobs: &mut dyn FnMut(&ImageContent) -> Option<BlobRef>,
) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    if !entry.call_emitted {
        blocks.push(ContentBlock::ToolCall {
            call_id: id.to_owned(),
            name: entry.display_name(),
            arguments: entry.arguments.clone(),
            key_field: key_field(&entry.arguments),
        });
        entry.call_emitted = true;
    }

    for item in &entry.content {
        let ToolCallContent::Diff(item) = item else {
            continue;
        };
        let path = item.path.to_string_lossy().into_owned();
        let Some(file) = diff::file(&path, item.old_text.as_deref(), &item.new_text) else {
            continue;
        };
        // content 是整组替换，同一份 diff 会被反复重发；按内容去重
        let mut hasher = DefaultHasher::new();
        path.hash(&mut hasher);
        file.patch.hash(&mut hasher);
        if !entry.diffs.insert(hasher.finish()) {
            continue;
        }
        blocks.push(ContentBlock::Diff {
            call_id: Some(id.to_owned()),
            path: file.path,
            patch: file.patch,
            status: file.status,
            additions: Some(file.additions),
            deletions: Some(file.deletions),
        });
    }

    for item in &entry.content {
        let ToolCallContent::Content(content) = item else {
            continue;
        };
        let AcpContent::Image(image) = &content.content else {
            continue;
        };
        // 解码与哈希都不便宜，先用原始载荷的指纹挡掉重发的同一张图
        let mut hasher = DefaultHasher::new();
        image.mime_type.hash(&mut hasher);
        image.data.hash(&mut hasher);
        let fingerprint = hasher.finish();
        if entry.images.contains(&fingerprint) {
            continue;
        }
        let Some(blob) = blobs(image) else {
            continue;
        };
        entry.images.insert(fingerprint);
        blocks.push(ContentBlock::Image {
            blob,
            call_id: Some(id.to_owned()),
        });
    }

    if let Some(is_error) = entry.terminal()
        && !entry.result_emitted
    {
        blocks.push(ContentBlock::ToolResult {
            call_id: id.to_owned(),
            output: content::tool_output(&entry.content, entry.raw_output.as_ref(), entry.status),
            is_error,
        });
        entry.result_emitted = true;
    }

    // 调用卡与结果卡都已发出后，这些字段不再参与任何输出；长会话里 Diff 全文与
    // raw_output 是主要占用，留着会让 ToolBook 随会话无界增长
    if entry.call_emitted {
        entry.arguments.clear();
    }
    if entry.result_emitted {
        entry.content = Vec::new();
        entry.raw_output = None;
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol_schema::v1::{Content, Diff, ImageContent, ToolCallId};

    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn call(id: &str, status: ToolCallStatus) -> ToolCall {
        ToolCall::new(ToolCallId::new(id), "Run tests").status(status)
    }

    fn no_blobs(_: &ImageContent) -> Option<BlobRef> {
        None
    }

    #[test]
    fn key_field_uses_the_first_common_argument_key() {
        assert_eq!(key_field(r#"{"path":"a.rs"}"#), Some("path".to_owned()));
        assert_eq!(
            key_field(r#"{"filePath":"a.rs"}"#),
            Some("filePath".to_owned())
        );
        assert_eq!(key_field(r#"{"command":"ls"}"#), Some("command".to_owned()));
        assert_eq!(key_field("{}"), None);
        assert_eq!(key_field("[]"), None);
        assert_eq!(key_field("not json"), None);
    }

    #[test]
    fn call_is_emitted_once_and_result_closes_it() {
        let mut book = ToolBook::default();
        let first = book.apply(call("c1", ToolCallStatus::Pending), &mut no_blobs);
        assert_eq!(first.len(), 1);
        assert!(matches!(first[0], ContentBlock::ToolCall { .. }));

        let second = book.update(
            ToolCallUpdate::new(
                ToolCallId::new("c1"),
                ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
            ),
            &mut no_blobs,
        );
        assert!(second.is_empty());

        let third = book.update(
            ToolCallUpdate::new(
                ToolCallId::new("c1"),
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            ),
            &mut no_blobs,
        );
        assert_eq!(third.len(), 1);
        assert!(matches!(
            third[0],
            ContentBlock::ToolResult {
                is_error: false,
                ..
            }
        ));

        let again = book.update(
            ToolCallUpdate::new(
                ToolCallId::new("c1"),
                ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
            ),
            &mut no_blobs,
        );
        assert!(again.is_empty());
    }

    #[test]
    fn update_without_call_backfills_the_card() {
        let mut book = ToolBook::default();
        let blocks = book.update(
            ToolCallUpdate::new(
                ToolCallId::new("c2"),
                ToolCallUpdateFields::new()
                    .name("read")
                    .status(ToolCallStatus::Completed),
            ),
            &mut no_blobs,
        );
        assert_eq!(blocks.len(), 2);
        match &blocks[0] {
            ContentBlock::ToolCall { name, .. } => assert_eq!(name, "read"),
            other => panic!("expected tool call, got {other:?}"),
        }
        assert!(matches!(blocks[1], ContentBlock::ToolResult { .. }));
    }

    #[test]
    fn diff_is_emitted_before_result_and_deduplicated() {
        let mut book = ToolBook::default();
        let diff = ToolCallContent::Diff(Diff::new("a.txt", "b\n").old_text("a\n"));
        book.apply(
            call("c3", ToolCallStatus::InProgress).content(vec![diff.clone()]),
            &mut no_blobs,
        );
        let blocks = book.update(
            ToolCallUpdate::new(
                ToolCallId::new("c3"),
                ToolCallUpdateFields::new()
                    .content(vec![diff])
                    .status(ToolCallStatus::Completed),
            ),
            &mut no_blobs,
        );
        assert_eq!(blocks.len(), 1, "同一条 diff 不重复发");
        assert!(matches!(blocks[0], ContentBlock::ToolResult { .. }));

        let mut fresh = ToolBook::default();
        let blocks = fresh.apply(
            call("c4", ToolCallStatus::Completed).content(vec![ToolCallContent::Diff(
                Diff::new("a.txt", "b\n").old_text("a\n"),
            )]),
            &mut no_blobs,
        );
        assert_eq!(blocks.len(), 3);
        assert!(matches!(blocks[0], ContentBlock::ToolCall { .. }));
        assert!(matches!(blocks[1], ContentBlock::Diff { .. }));
        assert!(matches!(blocks[2], ContentBlock::ToolResult { .. }));
    }

    #[test]
    fn tool_image_is_attached_once() {
        let mut book = ToolBook::default();
        let image = ToolCallContent::Content(Content::new(AcpContent::Image(ImageContent::new(
            PIXEL,
            "image/png",
        ))));
        let mut resolve = |_: &ImageContent| {
            Some(BlobRef {
                id: "blob-1".to_owned(),
                mime: "image/png".to_owned(),
                size: 70,
                sha256: "0".repeat(64),
                name: None,
            })
        };
        let blocks = book.apply(
            call("c5", ToolCallStatus::Completed).content(vec![image.clone()]),
            &mut resolve,
        );
        assert_eq!(blocks.len(), 3, "调用卡、图片、结果");
        assert!(matches!(
            &blocks[1],
            ContentBlock::Image {
                call_id: Some(id),
                ..
            } if id == "c5"
        ));

        let again = book.update(
            ToolCallUpdate::new(
                ToolCallId::new("c5"),
                ToolCallUpdateFields::new()
                    .content(vec![image])
                    .status(ToolCallStatus::Completed),
            ),
            &mut resolve,
        );
        assert!(again.is_empty(), "同一张图不重复发");
    }
}
