//! 条目预算与字节核算：记账、裁剪、回退、长度截断。

use tui_model::{BlobRef, CompactionState};

use super::host::host_outcome_cost;
use super::*;

impl SessionProjection {
    /// 字节记账：追加加、覆盖减，别让反复改写把预算撑爆
    pub(super) fn apply_bytes(&mut self, delta: i64) {
        self.bytes = if delta >= 0 {
            self.bytes.saturating_add(delta.unsigned_abs() as usize)
        } else {
            self.bytes.saturating_sub(delta.unsigned_abs() as usize)
        };
    }

    pub(super) fn insert_item(&mut self, index: usize, at: usize, item: TranscriptItem) {
        self.items = self.items.saturating_add(1);
        self.bytes = self.bytes.saturating_add(item_cost(&item));
        self.turns[index].items.insert(at, item);
        self.turns[index].stamps.insert(
            at,
            ItemStamp {
                at_ms: self.current_at_ms,
                end_ms: None,
            },
        );
    }

    pub(super) fn add_item(&mut self, index: usize, item: TranscriptItem) {
        self.items = self.items.saturating_add(1);
        self.bytes = self.bytes.saturating_add(item_cost(&item));
        self.turns[index].items.push(item);
        self.turns[index].stamps.push(ItemStamp {
            at_ms: self.current_at_ms,
            end_ms: None,
        });
    }

    pub(super) fn trim(&mut self) {
        if self.items <= MAX_ITEMS && self.bytes <= MAX_BYTES {
            return;
        }
        loop {
            self.recount();
            if self.items <= MAX_ITEMS && self.bytes <= MAX_BYTES {
                return;
            }
            let removable = self
                .turns
                .iter()
                .position(|entry| self.open_turn.as_ref() != Some(&entry.turn));
            if let Some(index) = removable {
                let removed = self.turns.remove(index);
                self.trimmed_usage.add(&removed);
                self.truncated_turns = self.truncated_turns.saturating_add(1);
                continue;
            }
            let Some(first) = self.turns.first_mut() else {
                return;
            };
            if first.items.is_empty() {
                return;
            }
            first.items.remove(0);
            first.stamps.remove(0);
            self.dropped_items = self.dropped_items.saturating_add(1);
        }
    }
    /// 从 `at` 这一轮开始截掉，保留更早的回合。找不到该回合说明投影里没有
    /// 它（例如已被裁掉的旧历史），返回 `false`，调用方按无变化处理
    pub fn truncate_from(&mut self, at: &TurnId) -> bool {
        let Some(index) = self.turns.iter().position(|entry| &entry.turn == at) else {
            return false;
        };
        // 先按被截掉的回合撤回估算：重算会把已裁掉旧回合的估算一起丢掉
        self.unfold_estimate_from(index);
        self.turns.truncate(index);
        if self
            .open_turn
            .as_ref()
            .is_some_and(|open| self.turns.iter().all(|entry| &entry.turn != open))
        {
            self.open_turn = None;
        }
        self.recount();
        true
    }

    fn recount(&mut self) {
        let mut items = 0usize;
        let mut bytes = 0usize;
        for turn in &self.turns {
            for item in &turn.items {
                items = items.saturating_add(1);
                bytes = bytes.saturating_add(item_cost(item));
            }
        }
        self.items = items;
        self.bytes = bytes;
    }
}

/// 按字节上限截断，落点退到字符边界
pub(crate) fn clip(text: &str, limit: usize) -> (&str, bool) {
    if text.len() <= limit {
        return (text, false);
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

pub(crate) fn item_cost(item: &TranscriptItem) -> usize {
    ITEM_OVERHEAD
        + match item {
            TranscriptItem::User {
                text, attachments, ..
            } => text.len() + attachments.iter().map(blob_cost).sum::<usize>(),
            TranscriptItem::Text { text } => text.len(),
            TranscriptItem::Thinking { text, .. } => text.len(),
            TranscriptItem::ToolCall {
                call_id,
                name,
                arguments,
                key_field,
                result,
                progress,
                diffs,
                file_contents,
                images,
                children,
                ..
            } => {
                call_id.len()
                    + name.len()
                    + arguments.len()
                    + key_field.as_ref().map_or(0, String::len)
                    + result.as_ref().map_or(0, |result| result.output.len())
                    + progress.as_ref().map_or(0, String::len)
                    + diffs.iter().map(diff_cost).sum::<usize>()
                    + file_contents.iter().map(file_content_cost).sum::<usize>()
                    + images.iter().map(blob_cost).sum::<usize>()
                    + children.iter().map(item_cost).sum::<usize>()
            }
            TranscriptItem::ToolResult {
                call_id, output, ..
            } => call_id.len() + output.len(),
            TranscriptItem::Diff { file } => diff_cost(file),
            TranscriptItem::FileContent { file } => file_content_cost(file),
            TranscriptItem::Image { blob } => blob_cost(blob),
            TranscriptItem::FileRef { path } => path.len(),
            TranscriptItem::Notice { code, params } => {
                code.len()
                    + params
                        .iter()
                        .map(|(key, value)| key.len() + value.len())
                        .sum::<usize>()
            }
            TranscriptItem::Request { request, .. } => request.title.len() + request.body.len(),
            TranscriptItem::Compaction { compaction } => compaction_bytes(compaction),
            TranscriptItem::Context { source, text } => source.len() + text.len(),
            TranscriptItem::HostCall {
                id,
                tool,
                body,
                outcome,
            } => id.len() + tool.len() + body.len() + outcome.as_ref().map_or(0, host_outcome_cost),
        }
}

/// 图片条目的正文成本
fn blob_cost(blob: &BlobRef) -> usize {
    blob.id.len() + blob.mime.len() + blob.name.as_deref().map_or(0, str::len)
}

/// 文件变更条目的正文成本
pub(crate) fn diff_cost(file: &DiffFile) -> usize {
    file.path.len() + file.patch.len()
}

/// 文件正文条目的成本
fn file_content_cost(file: &FileContent) -> usize {
    file.path.len() + file.text.len()
}

/// 压缩条目的正文成本，不含条目开销
pub(crate) fn compaction_bytes(compaction: &CompactionState) -> usize {
    compaction.id.len()
        + compaction.summary.as_deref().map_or(0, str::len)
        + compaction
            .error
            .as_ref()
            .map_or(0, |error| error.message.len())
}
