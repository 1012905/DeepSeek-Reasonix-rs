//! 装配驱动：复用已完成的 turn 行，只重建被改写的那几条

use std::collections::BTreeSet;
#[cfg(feature = "media")]
use std::sync::Arc;

use tui_model::{SessionStatus, caps};
use tui_render::{TextNode, WrapMode};
use tui_shell::{AppState, SessionEntry, TurnEntry, TurnStatus};

use crate::i18n::t;
#[cfg(feature = "media")]
use crate::media::MediaStore;
use rikka_tui::theme::Theme;

use super::{HeaderKey, RowBuilder, RowOptions, TranscriptRows};
use crate::screens::chat::transcript::{
    FooterShape, FooterUsage, TurnShape, has_user_message, message_end,
};

/// 一条消息组的落款位置与聚合值：组内只有最后一个回合画一次
fn footer_shapes(turns: &[TurnEntry]) -> Vec<Option<FooterShape>> {
    let mut shapes = vec![None; turns.len()];
    let mut start = 0;
    while start < turns.len() {
        let end = message_end(turns, start);
        let terminal = &turns[end];
        // 等待回灌时下一回合还没定性（可能续上，也可能另起）：先不画，
        // 免得落款在组末闪一下又消失
        let waiting = terminal.awaiting_continuation;
        if terminal.status != TurnStatus::Running && !waiting {
            shapes[end] = Some(FooterShape {
                start: turns[start].turn.clone(),
                anchor: turns[start..=end]
                    .iter()
                    .find(|turn| has_user_message(turn))
                    .map(|turn| turn.turn.clone()),
                usage: total_usage(&turns[start..=end]),
                ended_at_ms: terminal.ended_at_ms,
            });
        }
        start = end + 1;
    }
    shapes
}

/// 组内各回合用量求和；一条都没有就不显示
fn total_usage(turns: &[TurnEntry]) -> Option<FooterUsage> {
    let mut total: Option<FooterUsage> = None;
    for turn in turns {
        let Some(usage) = &turn.usage else {
            continue;
        };
        let total = total.get_or_insert(FooterUsage {
            input: 0,
            output: 0,
        });
        total.input = total.input.saturating_add(usage.input_tokens);
        total.output = total.output.saturating_add(usage.output_tokens);
    }
    total
}

/// `previous` 提供已完成的 turn 行；调用方只在投影未截断、未整体替换时传入
#[allow(clippy::too_many_arguments)]
pub fn build_rows(
    app: &AppState,
    session: &SessionEntry,
    theme: &Theme,
    previous: Option<&TranscriptRows>,
    options: RowOptions<'_>,
    expanded: &BTreeSet<String>,
    #[cfg(feature = "media")] dirty_turns: &BTreeSet<usize>,
    #[cfg(feature = "media")] media: Arc<MediaStore>,
) -> TranscriptRows {
    let rewind_enabled = app.has(caps::SESSIONS_REWIND)
        && !matches!(
            session.meta.status,
            SessionStatus::Working | SessionStatus::Waiting
        );
    // 落款按钮跟着状态与能力位变；开关一变就整份重建，不能复用带旧按钮的行
    let previous = previous.filter(|previous| previous.rewind_enabled == rewind_enabled);
    let header = HeaderKey {
        adapter: app.adapter.name.clone(),
        version: app.adapter.version.clone(),
        title: session.meta.title.clone(),
        status: session.meta.status,
        incomplete: session.incomplete,
        gaps: session.gaps,
        logo: options.logo,
    };
    let header_reused = previous.and_then(|previous| previous.header.as_ref()) == Some(&header);
    #[cfg(feature = "media")]
    let mut builder = RowBuilder::new(
        theme,
        &app.resolved,
        Arc::clone(&media),
        session.meta.id.clone(),
        rewind_enabled,
        options,
    );
    #[cfg(not(feature = "media"))]
    let mut builder = RowBuilder::new(theme, &app.resolved, rewind_enabled, options);
    let header_rows = if header_reused {
        let previous = previous.expect("header reuse needs a previous build");
        builder
            .rows
            .extend(previous.rows[..previous.header_rows].iter().cloned());
        previous.header_rows
    } else {
        if options.logo {
            builder.logo(app, session);
        }
        if session.incomplete || session.gaps > 0 {
            builder.push(
                TextNode::styled(t("chat.history_incomplete"), theme.warning()),
                WrapMode::Wrap,
                0,
                None,
                0,
            );
        }
        builder.rows.len()
    };
    let Some(projection) = session.projection.as_ref() else {
        builder.push(
            TextNode::styled(t("chat.empty"), theme.dim()),
            WrapMode::Wrap,
            0,
            None,
            0,
        );
        let stable_prefix = if header_reused { header_rows } else { 0 };
        return builder.finish(
            Vec::new(),
            Vec::new(),
            header_rows,
            Some(header),
            stable_prefix,
        );
    };

    let turns = &projection.turns;
    let shapes = footer_shapes(turns);
    let reuse = previous.map_or(0, |previous| {
        if previous.header_rows != header_rows {
            return 0;
        }
        let limit = previous
            .turn_starts
            .len()
            .min(turns.len().saturating_sub(1));
        // 只复用前缀：第一条被原地改写的回合之后都重建，避免行号错位
        (0..limit)
            .take_while(|&index| {
                previous.turn_shapes.get(index).is_some_and(|shape| {
                    turns[index].items.len() == shape.items
                        && turns[index].revision == shape.revision
                        && shape.footer.as_ref() == shapes[index].as_ref()
                })
            })
            .count()
    });
    let previous = previous.filter(|previous| previous.header_rows == header_rows);
    #[cfg(feature = "media")]
    let copied: BTreeSet<usize> = (0..reuse)
        .filter(|index| !dirty_turns.contains(index))
        .collect();
    #[cfg(not(feature = "media"))]
    let copied: BTreeSet<usize> = (0..reuse).collect();
    #[cfg(feature = "media")]
    if let Some(previous) = previous.filter(|_| !copied.is_empty()) {
        for (key, turns) in &previous.media_turns {
            for turn in turns {
                if copied.contains(turn) {
                    builder.media_turns.entry(*key).or_default().insert(*turn);
                }
            }
        }
    }
    let mut turn_starts = Vec::with_capacity(turns.len());
    let mut turn_shapes = Vec::with_capacity(turns.len());
    let mut stable_prefix = if header_reused { header_rows } else { 0 };
    let mut stable = header_reused;
    for (index, turn) in turns.iter().enumerate() {
        let start = builder.rows.len();
        if copied.contains(&index)
            && let Some(previous) = previous
        {
            let from = previous.turn_starts[index];
            let to = previous
                .turn_starts
                .get(index + 1)
                .copied()
                .unwrap_or(previous.rows.len());
            builder.rows.extend(previous.rows[from..to].iter().cloned());
        } else {
            stable = false;
            #[cfg(feature = "media")]
            {
                builder.current_turn = index;
            }
            builder.turn(turn, expanded, shapes[index].as_ref());
        }
        turn_starts.push(start);
        turn_shapes.push(TurnShape {
            items: turn.items.len(),
            revision: turn.revision,
            footer: shapes[index].clone(),
        });
        if stable {
            stable_prefix = builder.rows.len();
        }
    }
    builder.finish(
        turn_starts,
        turn_shapes,
        header_rows,
        Some(header),
        stable_prefix,
    )
}
