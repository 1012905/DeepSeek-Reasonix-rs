//! 系统提示词、上下文估算与用量累计。

use tui_model::Usage;

use super::*;

/// 估算模式的累计值。只在有已结算回合时对外给出，避免把空会话说成 0 token
#[derive(Debug, Clone, Default)]
pub(super) struct UsageEstimate {
    usage: Usage,
    /// 已计入的已结算回合数
    turns: usize,
    /// 下一回合开始前的上下文估算
    context: u64,
    /// 系统提示词占的 token；换文本时从 `context` 里换掉旧值
    system: u64,
}

/// 一个回合计入估算的量：输入（含当时的上文）、输出，以及它给上下文加的部分。
/// 回退时按这份记录撤回，不再从条目重算
#[derive(Debug, Clone, Copy)]
pub(super) struct EstimateFold {
    input: u64,
    output: u64,
    content: u64,
}

/// 累加 `turn_completed.usage` 的中间量；已结算回合数与实际报了 usage 的
/// 回合数分开记，用来判断累计值是否只覆盖了一部分回合
#[derive(Debug, Clone)]
pub(super) struct UsageTotals {
    input: u64,
    output: u64,
    hit: Option<u64>,
    miss: Option<u64>,
    reported: usize,
    settled: usize,
}

impl Default for UsageTotals {
    fn default() -> Self {
        Self {
            input: 0,
            output: 0,
            hit: Some(0),
            miss: Some(0),
            reported: 0,
            settled: 0,
        }
    }
}

impl UsageTotals {
    pub(super) fn add(&mut self, turn: &TurnEntry) {
        if !settled_turn(turn) {
            return;
        }
        self.settled = self.settled.saturating_add(1);
        let Some(usage) = turn.usage.as_ref() else {
            return;
        };
        self.reported = self.reported.saturating_add(1);
        self.input = self.input.saturating_add(usage.input_tokens);
        self.output = self.output.saturating_add(usage.output_tokens);
        self.hit = match (self.hit, usage.cache_hit_tokens) {
            (Some(sum), Some(value)) => Some(sum.saturating_add(value)),
            _ => None,
        };
        self.miss = match (self.miss, usage.cache_miss_tokens) {
            (Some(sum), Some(value)) => Some(sum.saturating_add(value)),
            _ => None,
        };
    }

    fn summary(&self) -> Option<(Usage, bool)> {
        if self.reported == 0 {
            return None;
        }
        Some((
            Usage {
                input_tokens: self.input,
                cache_hit_tokens: self.hit,
                cache_miss_tokens: self.miss,
                output_tokens: self.output,
                cost_usd: None,
            },
            self.reported < self.settled,
        ))
    }
}

/// 已结算且留下内容的回合：运行中的回合和没有任何条目的失败回合都不算。
/// 会话累计与估算共用这条判定，免得一边跳过、一边当成缺 usage
fn settled_turn(turn: &TurnEntry) -> bool {
    match turn.status {
        TurnStatus::Running => false,
        TurnStatus::Failed => !turn.items.is_empty(),
        TurnStatus::Completed => true,
    }
}

impl SessionProjection {
    /// 估算模式的会话累计；没有已结算回合时 `None`，由调用方显示破折号
    pub fn estimated_usage(&self) -> Option<Usage> {
        (self.estimate.turns > 0).then(|| self.estimate.usage.clone())
    }

    /// 累加所有已结算回合的 `turn_completed.usage`；被裁掉的旧回合也算。
    /// 返回 `(累计值, 是否有回合缺 usage)`，一个都没报时返回 `None`
    pub fn accumulated_usage(&self) -> Option<(Usage, bool)> {
        let mut totals = self.trimmed_usage.clone();
        for turn in &self.turns {
            totals.add(turn);
        }
        totals.summary()
    }

    /// 系统提示词按覆盖语义更新：空文本表示清空，重发同一段不算变化
    pub(super) fn apply_system(&mut self, text: &str) -> bool {
        if text.is_empty() {
            let removed = self.system.take().is_some();
            if removed {
                self.estimate.context = self.estimate.context.saturating_sub(self.estimate.system);
                self.estimate.system = 0;
            }
            return removed;
        }
        let (text, truncated) = clip(text, MAX_SYSTEM_BYTES);
        if self
            .system
            .as_ref()
            .is_some_and(|record| record.text == text && record.truncated == truncated)
        {
            return false;
        }
        let tokens = estimate_text(text);
        self.estimate.context = self
            .estimate
            .context
            .saturating_sub(self.estimate.system)
            .saturating_add(tokens);
        self.estimate.system = tokens;
        self.system = Some(SystemRecord {
            text: text.to_owned(),
            at_ms: self.current_at_ms,
            truncated,
        });
        true
    }

    /// 把一个已结算回合计入估算累计；重复收尾、运行中的回合和没有任何条目的
    /// 失败回合都不计
    pub(super) fn fold_estimate(&mut self, index: usize) {
        let (input, output) = {
            let entry = &self.turns[index];
            if entry.estimated.is_some() || !settled_turn(entry) {
                return;
            }
            estimate_items(&entry.items)
        };
        let context = self.estimate.context;
        let folded = EstimateFold {
            input: context.saturating_add(input),
            output,
            content: input.saturating_add(output),
        };
        self.estimate.usage.input_tokens = self
            .estimate
            .usage
            .input_tokens
            .saturating_add(folded.input);
        self.estimate.usage.output_tokens = self
            .estimate
            .usage
            .output_tokens
            .saturating_add(folded.output);
        self.estimate.context = context.saturating_add(folded.content);
        self.estimate.turns = self.estimate.turns.saturating_add(1);
        self.turns[index].estimated = Some(folded);
    }

    /// 回退到 `index`：把这个位置及之后的回合从估算里减掉。按每回合折进来的量
    /// 撤回，已裁掉的旧回合的估算不会跟着缩水
    pub(super) fn unfold_estimate_from(&mut self, index: usize) {
        let mut input = 0u64;
        let mut output = 0u64;
        let mut content = 0u64;
        let mut turns = 0usize;
        for entry in &self.turns[index..] {
            let Some(folded) = entry.estimated else {
                continue;
            };
            input = input.saturating_add(folded.input);
            output = output.saturating_add(folded.output);
            content = content.saturating_add(folded.content);
            turns = turns.saturating_add(1);
        }
        self.estimate.usage.input_tokens = self.estimate.usage.input_tokens.saturating_sub(input);
        self.estimate.usage.output_tokens =
            self.estimate.usage.output_tokens.saturating_sub(output);
        self.estimate.context = self.estimate.context.saturating_sub(content);
        self.estimate.turns = self.estimate.turns.saturating_sub(turns);
    }
}

/// 粗估一段文本的 token：ASCII 按 4 字符一个，其余（CJK 等）按 1 字符一个。
/// 只在 `estimate` 模式下用，不追求模型分词器的精度。
fn estimate_text(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut wide = 0u64;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii.div_ceil(4) + wide
}

/// 回合条目的估算拆分：用户消息、上下文与工具结果是输入；正文、思考与工具
/// 参数是输出。图片、diff 与文件正文属于展示产物，先不计。
fn estimate_items(items: &[TranscriptItem]) -> (u64, u64) {
    let mut input = 0u64;
    let mut output = 0u64;
    for item in items {
        match item {
            TranscriptItem::User { text, .. } | TranscriptItem::Context { text, .. } => {
                input = input.saturating_add(estimate_text(text));
            }
            TranscriptItem::ToolResult { output: text, .. } => {
                input = input.saturating_add(estimate_text(text));
            }
            TranscriptItem::Text { text } | TranscriptItem::Thinking { text, .. } => {
                output = output.saturating_add(estimate_text(text));
            }
            TranscriptItem::ToolCall { arguments, .. } => {
                output = output.saturating_add(estimate_text(arguments));
            }
            _ => {}
        }
    }
    (input, output)
}
