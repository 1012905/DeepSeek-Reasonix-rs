//! 内容块落地：正文、思考、工具调用与结果、文件变更与正文、图片。

use tui_model::{BlobRef, ContentBlock, TurnId};

use super::*;

impl SessionProjection {
    pub(super) fn push_block(&mut self, turn: &TurnId, block: &ContentBlock, live: bool) {
        if matches!(
            block,
            ContentBlock::Thinking {
                text,
                elapsed_ms: None,
                ..
            } if text.is_empty()
        ) {
            return;
        }
        let index = self.ensure_turn(turn);
        self.push_block_at(index, block, live);
    }

    pub(super) fn push_block_at(&mut self, index: usize, block: &ContentBlock, live: bool) {
        match block {
            ContentBlock::Text { text } => self.feed_text(index, text, live),
            ContentBlock::Thinking {
                segment,
                text,
                elapsed_ms,
            } => self.apply_thinking(index, segment, text, *elapsed_ms),
            ContentBlock::ToolCall {
                call_id,
                name,
                arguments,
                key_field,
            } => self.push_tool_call(index, call_id, name, arguments, key_field.as_deref()),
            ContentBlock::ToolResult {
                call_id,
                output,
                is_error,
            } => self.push_tool_result(index, call_id, output, *is_error),
            ContentBlock::ToolProgress { call_id, text } => {
                self.push_tool_progress(index, call_id, text)
            }
            ContentBlock::Diff {
                call_id,
                path,
                patch,
                status,
                additions,
                deletions,
            } => self.push_diff(
                index,
                call_id.as_deref(),
                DiffFile {
                    path: path.clone(),
                    patch: patch.clone(),
                    status: *status,
                    additions: *additions,
                    deletions: *deletions,
                    truncated: false,
                },
            ),
            ContentBlock::Image { blob, call_id } => match call_id {
                Some(call_id) if self.push_tool_image(index, call_id, blob) => {}
                _ => {
                    self.add_item(index, TranscriptItem::Image { blob: blob.clone() });
                }
            },
            ContentBlock::FileRef { path } => {
                self.add_item(index, TranscriptItem::FileRef { path: path.clone() })
            }
            ContentBlock::FileContent {
                call_id,
                path,
                text,
                start_line,
                truncated,
            } => {
                let (text, clipped) = clip(text, MAX_FILE_CONTENT_BYTES);
                let file = FileContent {
                    path: path.clone(),
                    text: text.to_owned(),
                    start_line: start_line.unwrap_or(1).max(1),
                    truncated: truncated.unwrap_or(false) || clipped,
                };
                match call_id {
                    Some(call_id) if self.push_file_content(index, call_id, &file) => {}
                    _ => self.add_item(index, TranscriptItem::FileContent { file }),
                }
            }
            ContentBlock::Notice { code, params } => self.add_item(
                index,
                TranscriptItem::Notice {
                    code: code.clone(),
                    params: params.clone(),
                },
            ),
            ContentBlock::Context { source, text } => self.add_item(
                index,
                TranscriptItem::Context {
                    source: source.clone(),
                    text: text.clone(),
                },
            ),
            ContentBlock::Subagent { id, parent_call_id } => {
                self.declare_subagent(id, parent_call_id.as_deref())
            }
            ContentBlock::Delegated { delegate, block } => {
                self.push_delegated(index, delegate, block, live)
            }
        }
    }

    pub(super) fn append_text(&mut self, index: usize, text: &str) {
        let appendable = matches!(
            self.turns[index].items.last(),
            Some(TranscriptItem::Text { .. })
        );
        if appendable
            && let Some(TranscriptItem::Text { text: existing }) =
                self.turns[index].items.last_mut()
        {
            existing.push_str(text);
            self.items = self.items.max(1);
            self.bytes = self.bytes.saturating_add(text.len());
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
            return;
        }
        self.add_item(
            index,
            TranscriptItem::Text {
                text: text.to_owned(),
            },
        );
    }

    /// 同一 `segment` 的帧归成一块：delta 追加增量，带 `elapsed_ms` 的收尾帧
    /// 写入耗时并用完整文本校准（`text` 为空则沿用已收到的增量）
    /// 按段查找，收尾帧与正文/工具条目的先后顺序不影响归属。
    /// 新段落在迟到时仍要排到本次响应的正文之前：适配器可能只在 `message`
    /// 收尾帧里才给出推理（中途附着或宿主缓冲推理），此时正文已经画出来了。
    /// 落点只在正文正在收尾时才会插队，其余一律追加，见 `response_start`
    fn apply_thinking(&mut self, index: usize, segment: &str, text: &str, elapsed_ms: Option<u64>) {
        {
            let items = &mut self.turns[index].items;
            if let Some(TranscriptItem::Thinking {
                text: existing,
                elapsed_ms: open,
                ..
            }) = items.iter_mut().rev().find(
                |item| matches!(item, TranscriptItem::Thinking { segment: s, .. } if s == segment),
            ) {
                if open.is_some() {
                    return;
                }
                if elapsed_ms.is_some() {
                    if !text.is_empty() && existing.as_str() != text {
                        self.bytes = self
                            .bytes
                            .saturating_sub(existing.len())
                            .saturating_add(text.len());
                        *existing = text.to_owned();
                    }
                    *open = elapsed_ms;
                } else if !text.is_empty() {
                    existing.push_str(text);
                    self.bytes = self.bytes.saturating_add(text.len());
                }
                self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
                return;
            }
        }
        let at = self.response_start(index);
        self.insert_item(
            index,
            at,
            TranscriptItem::Thinking {
                text: text.to_owned(),
                segment: segment.to_owned(),
                elapsed_ms,
            },
        );
    }

    /// 迟到思考的落点：只有回合最后一条是正文（这段响应的工具调用还没到）时，
    /// 思考才插到它前面。正文后面已经跟着工具调用，说明那段正文属于上一次请求、
    /// 新思考是下一次响应刚开口，必须追加在末尾——否则每次工具轮后的思考都会被
    /// 提到上一轮正文前，几段思考叠成一摞
    fn response_start(&self, index: usize) -> usize {
        let items = &self.turns[index].items;
        match items.last() {
            Some(TranscriptItem::Text { .. }) => items.len() - 1,
            _ => items.len(),
        }
    }

    fn push_tool_call(
        &mut self,
        index: usize,
        call_id: &str,
        name: &str,
        arguments: &str,
        key_field: Option<&str>,
    ) {
        let existing = self.turns[index].items.iter().rposition(|item| {
            matches!(item, TranscriptItem::ToolCall { call_id: existing, .. } if existing == call_id)
        });
        if let Some(existing) = existing
            && let TranscriptItem::ToolCall {
                name: existing_name,
                arguments: existing_arguments,
                key_field: existing_key_field,
                ..
            } = &mut self.turns[index].items[existing]
        {
            *existing_name = name.to_owned();
            *existing_arguments = arguments.to_owned();
            *existing_key_field = key_field.map(str::to_owned);
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
            return;
        }
        self.add_item(
            index,
            TranscriptItem::ToolCall {
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                arguments: arguments.to_owned(),
                key_field: key_field.map(str::to_owned),
                result: None,
                progress: None,
                diffs: Vec::new(),
                file_contents: Vec::new(),
                images: Vec::new(),
                children: Vec::new(),
                children_truncated: 0,
            },
        );
    }

    /// 把图片挂到对应调用上。调用不在本回合时返回 `false`，由调用方留成独立图片，
    /// 免得协议对不上时把图整张丢掉
    fn push_tool_image(&mut self, index: usize, call_id: &str, blob: &BlobRef) -> bool {
        let images = self.turns[index]
            .items
            .iter_mut()
            .rev()
            .find_map(|item| match item {
                TranscriptItem::ToolCall {
                    call_id: existing,
                    images,
                    ..
                } if existing == call_id => Some(images),
                _ => None,
            });
        let Some(images) = images else {
            return false;
        };
        images.push(blob.clone());
        // 条目数与字节数都可能没变，只能靠版本号让视图重建这一行
        self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// 把文件正文挂到对应调用上。调用不在本回合时返回 `false`，由调用方留成独立条目
    fn push_file_content(&mut self, index: usize, call_id: &str, file: &FileContent) -> bool {
        let contents = self.turns[index]
            .items
            .iter_mut()
            .rev()
            .find_map(|item| match item {
                TranscriptItem::ToolCall {
                    call_id: existing,
                    file_contents,
                    ..
                } if existing == call_id => Some(file_contents),
                _ => None,
            });
        let Some(contents) = contents else {
            return false;
        };
        if contents.iter().any(|existing| existing == file) {
            return true;
        }
        contents.push(file.clone());
        self.bytes = self
            .bytes
            .saturating_add(file.path.len())
            .saturating_add(file.text.len());
        self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// 把文件变更挂到对应调用上；调用不在本回合时留成独立 diff 卡，
    /// 免得协议对不上时把变更整条丢掉
    fn push_diff(&mut self, index: usize, call_id: Option<&str>, file: DiffFile) {
        let (patch, truncated) = clip(&file.patch, MAX_DIFF_BYTES_PER_FILE);
        let patch = patch.to_owned();
        let mut file = DiffFile {
            patch,
            truncated,
            ..file
        };
        let target = call_id.and_then(|call_id| {
            self.turns[index].items.iter().rposition(|item| {
                matches!(
                    item,
                    TranscriptItem::ToolCall { call_id: existing, .. } if existing == call_id
                )
            })
        });
        if let Some(item) = target {
            let attached_cost;
            {
                let TranscriptItem::ToolCall { diffs, .. } = &mut self.turns[index].items[item]
                else {
                    return;
                };
                if diffs.len() >= MAX_DIFF_FILES_PER_CALL {
                    return;
                }
                let used: usize = diffs.iter().map(diff_cost).sum();
                let remaining = MAX_DIFF_BYTES_PER_CALL.saturating_sub(used);
                // 预算用尽也留条目：path 还在，摘要里不会凭空少一个文件
                if file.patch.len() > remaining {
                    let (clipped, _) = clip(&file.patch, remaining);
                    file.patch = clipped.to_owned();
                    file.truncated = true;
                }
                attached_cost = diff_cost(&file);
                diffs.push(file);
            }
            self.bytes = self.bytes.saturating_add(attached_cost);
            // 文件变更可能不改条目数，只能靠版本号让视图重建这一行
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
            self.revision = self.revision.wrapping_add(1);
            return;
        }
        self.add_item(index, TranscriptItem::Diff { file });
    }

    /// 结果按覆盖语义落卡：同一 `call_id` 的后续帧替换旧值，过程帧同时清掉。
    /// 调用不在本回合时留成孤立结果条目，不补假卡
    fn push_tool_result(&mut self, index: usize, call_id: &str, output: &str, is_error: bool) {
        let target = self.turns[index].items.iter().rposition(|item| {
            matches!(item, TranscriptItem::ToolCall { call_id: existing, .. } if existing == call_id)
        });
        if let Some(item) = target {
            let replaced = match &mut self.turns[index].items[item] {
                TranscriptItem::ToolCall {
                    result, progress, ..
                } => {
                    let replaced = result.as_ref().map_or(0, |result| result.output.len())
                        + progress.as_ref().map_or(0, String::len);
                    *progress = None;
                    *result = Some(ToolOutcome {
                        output: output.to_owned(),
                        is_error,
                    });
                    replaced
                }
                _ => 0,
            };
            if let Some(stamp) = self.turns[index].stamps.get_mut(item) {
                stamp.end_ms = self.current_at_ms;
            }
            self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
            self.bytes = self
                .bytes
                .saturating_sub(replaced)
                .saturating_add(output.len());
            return;
        }
        self.add_item(
            index,
            TranscriptItem::ToolResult {
                call_id: call_id.to_owned(),
                output: output.to_owned(),
                is_error,
            },
        );
    }

    /// 过程帧只换折叠行的预览：卡还没有结果时视图显示它，终态到达就作废。
    /// 没有对应的卡就没有可改写的那一行，直接丢
    fn push_tool_progress(&mut self, index: usize, call_id: &str, text: &str) {
        let target = self.turns[index].items.iter().rposition(|item| {
            matches!(item, TranscriptItem::ToolCall { call_id: existing, .. } if existing == call_id)
        });
        let Some(item) = target else {
            return;
        };
        let TranscriptItem::ToolCall { progress, .. } = &mut self.turns[index].items[item] else {
            return;
        };
        if progress.as_deref() == Some(text) {
            return;
        }
        let replaced = progress.as_ref().map_or(0, String::len);
        *progress = Some(text.to_owned());
        self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
        self.bytes = self
            .bytes
            .saturating_sub(replaced)
            .saturating_add(text.len());
    }
}
