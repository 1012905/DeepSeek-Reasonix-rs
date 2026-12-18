//! 泳道：把回合内的时间摊成「输入 / 模型 / 工具」三条区段
//!
//! 只认投影里的时刻：没有时间戳的回合不参与，整份投影都没有就返回 `None`，
//! 视图据此整块隐藏。切分口径是前端的定义，不追 provider 的细节事件：
//! 输入是回合开始到首个活动，工具是每次调用的起止，模型是剩下的部分

use tui_shell::{SessionProjection, TranscriptItem};

/// 一段时间：左闭右开，毫秒
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: u64,
    pub end: u64,
}

impl Span {
    fn new(start: u64, end: u64) -> Self {
        Self {
            start,
            end: end.max(start),
        }
    }
}

/// 三条泳道与它们共用的时间域
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Lanes {
    pub start: u64,
    pub end: u64,
    pub input: Vec<Span>,
    pub model: Vec<Span>,
    pub tool: Vec<Span>,
}

impl Lanes {
    /// 从投影摊出泳道；一条带时刻的条目都没有时给 `None`
    pub(crate) fn build(projection: &SessionProjection) -> Option<Self> {
        let mut lanes = Self::default();
        for turn in &projection.turns {
            let stamps: Vec<_> = turn
                .items
                .iter()
                .enumerate()
                .map(|(index, item)| (turn.stamp(index), item))
                .collect();
            let first = stamps.iter().find_map(|(stamp, _)| stamp.at_ms);
            let last = stamps
                .iter()
                .rev()
                .find_map(|(stamp, _)| stamp.end_ms.or(stamp.at_ms));
            let Some(start) = turn.started_at_ms.or(first) else {
                continue;
            };
            let end = turn.ended_at_ms.or(last).unwrap_or(start).max(start);

            let mut tool = Vec::new();
            for (stamp, item) in &stamps {
                let Some(at) = stamp.at_ms else {
                    continue;
                };
                let finish = match item {
                    // 还在跑就延到回合末条；结果已知但缺时刻的不猜，只留起点一格
                    TranscriptItem::ToolCall { result: None, .. } => stamp.end_ms.unwrap_or(end),
                    TranscriptItem::ToolCall { .. } | TranscriptItem::ToolResult { .. } => {
                        stamp.end_ms.unwrap_or(at)
                    }
                    _ => continue,
                };
                tool.push(Span::new(at, finish));
            }
            let activity = stamps
                .iter()
                .find_map(|(stamp, item)| match item {
                    TranscriptItem::User { .. }
                    | TranscriptItem::Notice { .. }
                    | TranscriptItem::Request { .. }
                    | TranscriptItem::Compaction { .. }
                    | TranscriptItem::Context { .. }
                    | TranscriptItem::Image { .. }
                    | TranscriptItem::FileRef { .. } => None,
                    _ => stamp.at_ms,
                })
                .map(|at| at.clamp(start, end));
            // 整回合没有活动条目（会话级压缩、只有请求）就不切输入段，也不补模型段
            if let Some(activity) = activity {
                if activity > start {
                    lanes.input.push(Span::new(start, activity));
                }
                lanes.model.extend(complement(activity, end, &tool));
            }
            lanes.tool.extend(tool);
        }
        merge(&mut lanes.input);
        merge(&mut lanes.model);
        merge(&mut lanes.tool);
        lanes.start = lanes
            .input
            .iter()
            .chain(&lanes.model)
            .chain(&lanes.tool)
            .map(|span| span.start)
            .min()?;
        lanes.end = lanes
            .input
            .iter()
            .chain(&lanes.model)
            .chain(&lanes.tool)
            .map(|span| span.end)
            .max()
            .unwrap_or(lanes.start);
        Some(lanes)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.input.is_empty() && self.model.is_empty() && self.tool.is_empty()
    }

    /// 一段在 `width` 格轨道上占的列区间；段首取整、段尾向上取整，至少一格
    pub(crate) fn cells(&self, span: Span, width: u16) -> (u16, u16) {
        if width == 0 {
            return (0, 0);
        }
        let total = u128::from(self.end.saturating_sub(self.start).max(1));
        let track = u128::from(width);
        let offset = |at: u64| u128::from(at.saturating_sub(self.start));
        let start = offset(span.start).saturating_mul(track) / total;
        let end = offset(span.end).saturating_mul(track).div_ceil(total);
        let start = u16::try_from(start).unwrap_or(u16::MAX).min(width - 1);
        let end = u16::try_from(end)
            .unwrap_or(u16::MAX)
            .max(start + 1)
            .min(width);
        (start, end)
    }
}

/// `[from, to)` 里挖掉 `holes` 之后剩下的区间
fn complement(from: u64, to: u64, holes: &[Span]) -> Vec<Span> {
    if from >= to {
        return Vec::new();
    }
    let mut holes = holes.to_vec();
    holes.sort_by_key(|span| span.start);
    let mut out = Vec::new();
    let mut cursor = from;
    for hole in holes {
        if hole.end <= cursor {
            continue;
        }
        if hole.start >= to {
            break;
        }
        if hole.start > cursor {
            out.push(Span::new(cursor, hole.start));
        }
        cursor = cursor.max(hole.end);
    }
    if cursor < to {
        out.push(Span::new(cursor, to));
    }
    out
}

/// 同一泳道里相邻或重叠的段合并；输入乱序也照办
fn merge(spans: &mut Vec<Span>) {
    if spans.len() < 2 {
        return;
    }
    spans.sort_by_key(|span| span.start);
    let mut out: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        match out.last_mut() {
            Some(last) if span.start <= last.end => last.end = last.end.max(span.end),
            _ => out.push(span),
        }
    }
    *spans = out;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_model::{
        AdapterEvent, CompactionReason, CompactionState, CompactionStatus, ContentBlock,
        PromptDelivery, Seq, SessionId, TurnId,
    };

    fn session() -> SessionId {
        SessionId::new("s-1")
    }

    fn delta(session: &SessionId, turn: &TurnId, block: ContentBlock) -> AdapterEvent {
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: Seq(1),
            block,
        }
    }

    /// 一轮：用户 T0、思考 T1、工具 T2→T4、正文 T5、结束 T6
    fn one_turn() -> SessionProjection {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        for (at, event) in [
            (
                Some(0u64),
                AdapterEvent::TurnStarted {
                    session: session.clone(),
                    turn: turn.clone(),
                },
            ),
            (
                Some(0),
                AdapterEvent::UserMessage {
                    session: session.clone(),
                    turn: turn.clone(),
                    text: "跑一下".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                    skills: Vec::new(),
                },
            ),
            (
                Some(1_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::Thinking {
                        segment: "seg".to_owned(),
                        text: "想".to_owned(),
                        elapsed_ms: None,
                    },
                ),
            ),
            (
                Some(2_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::ToolCall {
                        call_id: "c-1".to_owned(),
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                        key_field: None,
                    },
                ),
            ),
            (
                Some(4_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::ToolResult {
                        call_id: "c-1".to_owned(),
                        output: "ok".to_owned(),
                        is_error: false,
                    },
                ),
            ),
            (
                Some(5_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::Text {
                        text: "好了".to_owned(),
                    },
                ),
            ),
        ] {
            projection.apply_event(&event, at);
        }
        projection.apply_event(
            &AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn,
                usage: None,
                ended_at_ms: Some(6_000),
            },
            Some(6_000),
        );
        projection
    }

    #[test]
    fn a_turn_splits_into_input_model_and_tool() {
        let lanes = Lanes::build(&one_turn()).expect("有时间戳");
        assert_eq!(lanes.start, 0);
        assert_eq!(lanes.end, 6_000);
        assert_eq!(lanes.input, vec![Span::new(0, 1_000)]);
        assert_eq!(lanes.tool, vec![Span::new(2_000, 4_000)]);
        // 工具之前的思考与工具之后的正文各成一段，工具段被挖掉
        assert_eq!(
            lanes.model,
            vec![Span::new(1_000, 2_000), Span::new(4_000, 6_000)]
        );
    }

    #[test]
    fn a_turn_without_timestamps_contributes_nothing() {
        let mut projection = SessionProjection::new();
        projection.apply_event(
            &AdapterEvent::TurnStarted {
                session: session(),
                turn: TurnId::new("t-1"),
            },
            None,
        );
        assert!(Lanes::build(&projection).is_none());
    }

    #[test]
    fn a_running_tool_ends_at_the_turn_edge() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        for (at, event) in [
            (
                Some(0u64),
                AdapterEvent::TurnStarted {
                    session: session.clone(),
                    turn: turn.clone(),
                },
            ),
            (
                Some(1_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::ToolCall {
                        call_id: "c-1".to_owned(),
                        name: "run".to_owned(),
                        arguments: "{}".to_owned(),
                        key_field: None,
                    },
                ),
            ),
            (
                Some(2_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::Text {
                        text: "…".to_owned(),
                    },
                ),
            ),
        ] {
            projection.apply_event(&event, at);
        }
        let lanes = Lanes::build(&projection).expect("有时间戳");
        assert_eq!(
            lanes.tool,
            vec![Span::new(1_000, 2_000)],
            "没有结果就到末条"
        );
    }

    #[test]
    fn a_turn_without_activity_paints_nothing() {
        // 空闲压缩走会话级合成分桶：只有 Compaction，没有文本/思考/工具，整段不该出泳道
        let mut projection = one_turn();
        let session = session();
        let compaction = |status| AdapterEvent::Compaction {
            session: session.clone(),
            compaction: CompactionState {
                id: "cp-1".to_owned(),
                reason: CompactionReason::Auto,
                status,
                summary: None,
                tokens_before: None,
                tokens_after: None,
                error: None,
            },
        };
        projection.apply_event(&compaction(CompactionStatus::Running), Some(8_000));
        projection.apply_event(&compaction(CompactionStatus::Completed), Some(9_000));
        let lanes = Lanes::build(&projection).expect("前一轮有时间戳");
        assert_eq!(lanes.end, 6_000, "压缩不占泳道");
        assert_eq!(lanes.input, vec![Span::new(0, 1_000)]);
    }

    #[test]
    fn a_result_without_a_time_keeps_the_tool_at_its_start() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        for (at, event) in [
            (
                Some(0u64),
                AdapterEvent::TurnStarted {
                    session: session.clone(),
                    turn: turn.clone(),
                },
            ),
            (
                Some(1_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::ToolCall {
                        call_id: "c-1".to_owned(),
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                        key_field: None,
                    },
                ),
            ),
            (
                None,
                delta(
                    &session,
                    &turn,
                    ContentBlock::ToolResult {
                        call_id: "c-1".to_owned(),
                        output: "ok".to_owned(),
                        is_error: false,
                    },
                ),
            ),
            (
                Some(3_000),
                delta(
                    &session,
                    &turn,
                    ContentBlock::Text {
                        text: "好了".to_owned(),
                    },
                ),
            ),
        ] {
            projection.apply_event(&event, at);
        }
        projection.apply_event(
            &AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn,
                usage: None,
                ended_at_ms: Some(4_000),
            },
            Some(4_000),
        );
        let lanes = Lanes::build(&projection).expect("有时间戳");
        assert_eq!(
            lanes.tool,
            vec![Span::new(1_000, 1_000)],
            "结果缺时刻就到起点为止，不往回合末延"
        );
    }

    #[test]
    fn a_backwards_clock_never_produces_a_negative_span() {
        assert_eq!(Span::new(9_000, 4_000), Span::new(9_000, 9_000));
        let mut projection = one_turn();
        let entry = &mut projection.turns[0];
        entry.ended_at_ms = Some(0);
        let lanes = Lanes::build(&projection).expect("有时间戳");
        assert!(lanes.end >= lanes.start);
        for span in lanes.tool.iter().chain(&lanes.model) {
            assert!(span.end >= span.start);
        }
    }

    #[test]
    fn overlapping_spans_merge_within_a_lane() {
        let mut spans = vec![
            Span::new(0, 2_000),
            Span::new(1_000, 3_000),
            Span::new(5_000, 6_000),
        ];
        merge(&mut spans);
        assert_eq!(spans, vec![Span::new(0, 3_000), Span::new(5_000, 6_000)]);
    }

    #[test]
    fn a_zero_length_span_still_takes_one_cell() {
        let lanes = Lanes {
            start: 0,
            end: 10_000,
            ..Lanes::default()
        };
        assert_eq!(lanes.cells(Span::new(5_000, 5_000), 32), (16, 17));
        assert_eq!(lanes.cells(Span::new(0, 10_000), 32), (0, 32));
        assert_eq!(lanes.cells(Span::new(9_999, 10_000), 32), (31, 32));
    }
}
