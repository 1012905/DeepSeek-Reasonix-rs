//! 子代理归属与子条目树：声明登记、委派挂载、子树配额。

use tui_model::ContentBlock;

use super::*;

impl SessionProjection {
    /// 子代理声明：只登记归属，不产生可见行。父卡由自己那张卡表达，再插一行节点会重复标题
    pub(super) fn declare_subagent(&mut self, id: &str, parent_call_id: Option<&str>) {
        let Some(parent) = parent_call_id else {
            return;
        };
        self.delegates.insert(id.to_owned(), parent.to_owned());
    }

    /// 归属包装：解到父卡，把里面的块写进那棵子树。父卡查不到就按顶层落地，内容不丢
    pub(super) fn push_delegated(
        &mut self,
        index: usize,
        delegate: &str,
        block: &ContentBlock,
        live: bool,
    ) {
        // 连包两层时继续往下解，不占树的层数
        if let ContentBlock::Delegated {
            delegate: inner_delegate,
            block: inner,
        } = block
        {
            self.push_delegated(index, inner_delegate, inner, live);
            return;
        }
        let Some(call_id) = self.delegates.get(delegate).cloned() else {
            self.push_block_at(index, block, live);
            return;
        };
        let children = call_children(&mut self.turns[index].items, &call_id, CHILD_DEPTH);
        let Some(children) = children else {
            self.push_block_at(index, block, live);
            return;
        };
        // 配额只拦新增子调用：既有子条目的结果与过程帧照常落卡，否则最后几步永远完不成
        if is_new_child_call(children, block) {
            let full = children.len() >= MAX_CHILDREN_PER_CALL
                || children.iter().map(item_cost).sum::<usize>() >= MAX_CHILD_BYTES_PER_CALL;
            if full {
                count_child_truncation(&mut self.turns[index].items, &call_id);
                self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
                return;
            }
        }
        let Some(delta) = push_child(children, block) else {
            return;
        };
        self.apply_bytes(delta);
        self.turns[index].revision = self.turns[index].revision.wrapping_add(1);
    }
}

/// 找某个调用自己的子条目表：先看顶层，再逐层往子树里找
fn call_children<'a>(
    items: &'a mut [TranscriptItem],
    call_id: &str,
    depth: usize,
) -> Option<&'a mut Vec<TranscriptItem>> {
    if depth == 0 {
        return None;
    }
    for item in items.iter_mut().rev() {
        let TranscriptItem::ToolCall {
            call_id: existing,
            children,
            ..
        } = item
        else {
            continue;
        };
        if existing == call_id {
            return Some(children);
        }
        if let Some(found) = call_children(children, call_id, depth - 1) {
            return Some(found);
        }
    }
    None
}

/// 记一次「子条目被配额挡掉」：卡片末尾据此画「还有 N 步」
fn count_child_truncation(items: &mut [TranscriptItem], call_id: &str) -> bool {
    for item in items.iter_mut().rev() {
        let TranscriptItem::ToolCall {
            call_id: existing,
            children,
            children_truncated,
            ..
        } = item
        else {
            continue;
        };
        if existing == call_id {
            *children_truncated = children_truncated.saturating_add(1);
            return true;
        }
        if count_child_truncation(children, call_id) {
            return true;
        }
    }
    false
}

/// 子表里同 `call_id` 的条目位置：同一调用可能重发，取最后一次
fn child_index(children: &[TranscriptItem], call_id: &str) -> Option<usize> {
    children.iter().rposition(
        |item| matches!(item, TranscriptItem::ToolCall { call_id: existing, .. } if existing == call_id),
    )
}

/// 这块是不是一条还没进树的新子调用：配额只拦它，已有子条目的结果与过程帧不拦
fn is_new_child_call(children: &[TranscriptItem], block: &ContentBlock) -> bool {
    match block {
        ContentBlock::ToolCall { call_id, .. } => child_index(children, call_id).is_none(),
        _ => false,
    }
}

/// 子条目只收上树的三类块：调用、过程帧与结果。文本、思考、通知、子代理声明以及
/// diff、图片、文件正文一律丢——它们不在树里画，收了只会占配额与内存。返回字节变化量
fn push_child(items: &mut Vec<TranscriptItem>, block: &ContentBlock) -> Option<i64> {
    match block {
        ContentBlock::ToolCall {
            call_id,
            name,
            arguments,
            key_field,
        } => {
            if let Some(index) = child_index(items, call_id) {
                let before = item_cost(&items[index]);
                let TranscriptItem::ToolCall {
                    name: existing_name,
                    arguments: existing_arguments,
                    key_field: existing_key,
                    ..
                } = &mut items[index]
                else {
                    return None;
                };
                *existing_name = name.clone();
                *existing_arguments = arguments.clone();
                *existing_key = key_field.clone();
                return Some(as_delta(item_cost(&items[index]), before));
            }
            items.push(TranscriptItem::ToolCall {
                call_id: call_id.clone(),
                name: name.clone(),
                arguments: arguments.clone(),
                key_field: key_field.clone(),
                result: None,
                progress: None,
                diffs: Vec::new(),
                file_contents: Vec::new(),
                images: Vec::new(),
                children: Vec::new(),
                children_truncated: 0,
            });
            items.last().map(|item| item_cost(item) as i64)
        }
        ContentBlock::ToolProgress { call_id, text } => {
            let index = child_index(items, call_id)?;
            let before = item_cost(&items[index]);
            let TranscriptItem::ToolCall { progress, .. } = &mut items[index] else {
                return None;
            };
            *progress = Some(text.clone());
            Some(as_delta(item_cost(&items[index]), before))
        }
        ContentBlock::ToolResult {
            call_id,
            output,
            is_error,
        } => {
            let index = child_index(items, call_id)?;
            let before = item_cost(&items[index]);
            let (output, truncated) = clip(output, MAX_CHILD_RESULT_BYTES);
            // 截断处补省略号，别让半截结果看起来像完整的
            let output = if truncated {
                format!("{output}…")
            } else {
                output.to_owned()
            };
            let TranscriptItem::ToolCall {
                result, progress, ..
            } = &mut items[index]
            else {
                return None;
            };
            *progress = None;
            *result = Some(ToolOutcome {
                output,
                is_error: *is_error,
            });
            Some(as_delta(item_cost(&items[index]), before))
        }
        _ => None,
    }
}

/// 记账差值：覆盖可能变小
fn as_delta(after: usize, before: usize) -> i64 {
    i64::try_from(after).unwrap_or(i64::MAX) - i64::try_from(before).unwrap_or(i64::MAX)
}
