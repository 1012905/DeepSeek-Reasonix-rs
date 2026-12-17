//! 对话屏的状态与固定组件：`ChatView`/`RowsKey`、草稿输入位、状态行（适配器
//! 左侧挂目标芯片）、待办条、提示行（运行指示）与 gutter
//!
//! 正文行由 `transcript` 提供；`rows_key` 决定何时重建，底部簇与右侧滚动轨也在这里拼

mod input;
mod layout;
mod request;
pub(crate) mod transcript;
pub(crate) mod view;

use std::cell::RefCell;
use std::collections::BTreeSet;
#[cfg(feature = "media")]
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use crate::attachment::Attachment;

use tui_input::DragEdge;
use tui_model::SessionId;
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_render::{
    Constraint, Direction, HitAction, Node, Rect, StackNode, Style, TextNode, TextSpan,
    VirtualState, WrapMode,
};
use tui_shell::{AppState, SessionEntry, TurnStatus};
use unicode_width::UnicodeWidthStr;

use crate::format::{compact_tokens, goal_phase};
use crate::i18n::{effort_label, status_key, t, tf};
use crate::input::FieldHost;
use crate::screens::chat::request::RequestPanel;
use crate::screens::chat::transcript::TranscriptRows;
use rikka_tui::button::{Button, ButtonNode};
use rikka_tui::editor::Editor;
use rikka_tui::field::FieldSpec;
use rikka_tui::node;
use rikka_tui::spinner;
use rikka_tui::theme::Theme;
use rikka_tui::tooltip::{Tooltip, Trigger};

pub const DRAFT_PREFIX: &str = "❯ ";
/// 命令形态的提示符：草稿是行首 `/命令`（补全的判据）时顶掉 `❯`。
/// 与 `❯ ` 同为两格，切进命令形态时正文不横跳；`⌘` 常缺字，回退字体把笔形
/// 画得比一格宽，后面那格空格正好接住溢出的右半边
pub const COMMAND_PREFIX: &str = "⌘ ";
/// 输入卡左沿的会话管理按钮：点它等同 `Ctrl+S`，进会话列表
pub const DRAFT_ICON: &str = "⌸";
pub const DRAFT_SESSIONS: &str = "chat-sessions";
/// 正文的选区 surface 后缀；行 id 是它接行号，两列对话靠会话前缀区分
pub const TRANSCRIPT_ID: &str = "transcript";

/// 对话草稿这个输入位的形态；落地页与全屏草稿之外的宿主都从这里取，
/// 提示符、模式标签、占位文案与区域名只在这一处对齐。区域名带会话前缀，由宿主给出
pub fn draft_field<'a>(region: &'a str, draft: &Editor) -> FieldSpec<'a> {
    FieldSpec::chat(region, draft_prefix(draft), t("editor.placeholder")).with_mode_tag(draft)
}

/// 这一帧的提示符：草稿以 `/` 开头就是命令形态，与补全的判据同源。
/// 只看整段草稿的首字符，光标在行间走动不换符号
pub fn draft_prefix(draft: &Editor) -> &'static str {
    if draft.text().starts_with('/') {
        COMMAND_PREFIX
    } else {
        DRAFT_PREFIX
    }
}
pub const DRAFT_ID: &str = "draft";
/// 全屏草稿的可选文本区；没有提示符，头部只有模式标签
pub const OVERLAY_DRAFT_ID: &str = "overlay-draft";
/// 状态行里模型、agent、权限与思考等级的命中 id；点击等同对应斜杠命令
pub const STATUS_MODEL: &str = "status-model";
pub const STATUS_AGENT: &str = "status-agent";
pub const STATUS_PERMISSION: &str = "status-permission";
pub const STATUS_EFFORT: &str = "status-effort";
/// 上下文用量字段的命中 id：点击时弹出 token 明细
pub const STATUS_CONTEXT: &str = "status-context";
/// 目标芯片的命中 id：点击弹目标详情窗
pub const GOAL_HIT: &str = "chat-goal";

/// 状态行：左侧模型、思考等级、agent 与适配器给出的状态字段，右端适配器名与版本；
/// 目标芯片紧挨适配器左侧，只画阶段，点它弹目标详情窗（缺 `goal.state` 时不画）
pub fn status_node(
    app: &AppState,
    session: &SessionEntry,
    theme: &Theme,
    width: u16,
    hover: Option<&str>,
    namespace: &str,
    faint: bool,
) -> Node<'static> {
    let max = usize::from(width);
    // 非焦点列的状态行整行退一档：模型、思考等级与 agent 段仍可点，但不再抢焦点列的视线
    let tone = |style: Style| if faint { theme.faint() } else { style };
    // 目标只认能力位与快照：缺能力时不显示，哪怕适配器早先发过
    let goal = session
        .goal
        .as_ref()
        .filter(|_| app.has(tui_model::caps::GOAL_STATE));
    let mut fields: Vec<&tui_model::StatusField> = if app.has(tui_model::caps::STATUS_FIELDS) {
        session.status_fields.iter().collect()
    } else {
        Vec::new()
    };
    fields.sort_by_key(|field| std::cmp::Reverse(field.priority));
    let mut left: Vec<(String, Style)> = Vec::new();
    let mut model_index = None;
    let mut agent_index = None;
    let mut permission_index = None;
    let mut context_index = None;
    if app.has(tui_model::caps::MODELS_LIST)
        && let Some(model) = session.meta.model.as_deref()
    {
        let label = app
            .models
            .iter()
            .find(|entry| entry.id == model)
            .map_or(model, |entry| entry.label.as_str());
        model_index = Some(left.len());
        left.push((label.to_owned(), tone(crate::theme::model_style(*theme))));
    }
    // 思考等级紧跟模型：档位决定颜色，越往上越醒目；跟随默认的会话这一段直接不出现
    let mut effort_index = None;
    if app.has(tui_model::caps::MODELS_EFFORT)
        && let Some(effort) = session.meta.effort.as_deref()
    {
        effort_index = Some(left.len());
        left.push((
            effort_label(effort).to_owned(),
            tone(crate::theme::effort_style(*theme, effort)),
        ));
    }
    // 适配器没报 agent（opencode 自带的欢迎会话就不存）时按目录里的默认项算：
    // 这类会话执行时用的就是默认 agent，浮层与 Shift+Tab 也按同一规则取当前项
    let effective_agent = session.meta.agent.as_deref().or_else(|| {
        app.agents
            .iter()
            .find(|entry| entry.is_default)
            .map(|entry| entry.id.as_str())
    });
    if app.has(tui_model::caps::AGENTS_LIST)
        && let Some(agent) = effective_agent
    {
        let label = app
            .agents
            .iter()
            .find(|entry| entry.id == agent)
            .map_or(agent, |entry| entry.label.as_str());
        agent_index = Some(left.len());
        left.push((label.to_owned(), tone(theme.accent())));
    }
    // 权限档位跟着会话快照走：当前档没在档位表里时先显示 id，等下一次快照修正
    if app.has(tui_model::caps::INTERACTION_PERMISSION)
        && let Some(permission) = session.meta.permission.as_ref()
    {
        let fallback = permission
            .modes
            .iter()
            .find(|mode| mode.id == permission.mode)
            .map_or(permission.mode.as_str(), |mode| mode.label.as_str());
        let label = crate::i18n::permission_label(&permission.mode, fallback);
        permission_index = Some(left.len());
        left.push((label.to_owned(), tone(theme.accent())));
    }
    for field in &fields {
        if is_context_field(&field.id) {
            context_index = Some(left.len());
        }
        left.push((
            format!("{} {}", field.label, field.value),
            tone(crate::theme::tone(*theme, field.tone)),
        ));
    }
    if left.is_empty() {
        left.push((
            format!(
                "{} · {}",
                t(status_key(session.meta.status)),
                session.meta.title
            ),
            tone(theme.dim()),
        ));
    }
    // token 浮层要同时有 `status.usage` 能力和适配器声明的统计口径；缺一个就
    // 保持纯文本。口径声明了但数据还没到也照样开浮层，值显示破折号
    let usage = if app.has(tui_model::caps::STATUS_USAGE) {
        session
            .usage_mode
            .map(|mode| (mode, session.usage_summary()))
    } else {
        None
    };
    let pending = session.pending_requests.len();
    let mut adapter = format!("{} {}", app.adapter.name, app.adapter.version);
    if pending > 0 {
        adapter.push_str(&format!(" · {} {}", pending, t("status.pending")));
    }
    // 目标芯片挂在适配器左侧：只画阶段，进度与附注都收进点击弹窗
    const GOAL_SEP: &str = " · ";
    let goal_style = goal.map(|goal| {
        tone(match goal.phase {
            tui_model::GoalPhase::Active => theme.accent(),
            tui_model::GoalPhase::Paused => theme.warning(),
            tui_model::GoalPhase::Blocked => theme.error(),
            tui_model::GoalPhase::Complete => theme.dim(),
        })
    });
    let goal_words = goal.map(goal_phase);
    let goal_width = goal.map_or(0, |goal| usize::from(goal_chip_width(goal)));

    while left.len() > 1 {
        let left_text = join_parts(&left);
        let gap = 2;
        let right_width = goal_width
            + if goal.is_some() {
                display_width(GOAL_SEP)
            } else {
                0
            }
            + display_width(&adapter);
        if display_width(&left_text) + right_width + gap <= max {
            break;
        }
        left.pop();
    }
    let left_text = join_parts(&left);
    let left_width = display_width(&left_text);
    // 空间不够时先撤左侧状态字段（上面的循环），再截适配器；芯片本身不截，
    // 连芯片都放不下才整枚让位
    let room = max.saturating_sub(left_width).saturating_sub(1);
    let chip_shown = goal_width > 0 && goal_width <= room;
    let reserved = if chip_shown {
        goal_width + display_width(GOAL_SEP)
    } else {
        0
    };
    let budget = room.saturating_sub(reserved);
    let adapter = if display_width(&adapter) > budget {
        truncate_width(&adapter, budget)
    } else {
        adapter
    };
    // 适配器整段让位时分隔符也不画，芯片自己贴住右沿
    let right_width = if chip_shown {
        goal_width
            + if adapter.is_empty() {
                0
            } else {
                display_width(GOAL_SEP)
            }
            + display_width(&adapter)
    } else {
        display_width(&adapter)
    };
    let gap = max.saturating_sub(left_width).saturating_sub(right_width);

    let mut spans = Vec::with_capacity(left.len() * 2 + 4);
    let mut hits: Vec<StatusHit> = Vec::new();
    let mut cursor = 0;
    for (index, (text, style)) in left.into_iter().enumerate() {
        if index > 0 {
            spans.push(TextSpan::new(" · ", tone(theme.dim())));
            cursor += display_width(" · ");
        }
        // 模型、思考等级、agent 与上下文字段可点；上下文段点击弹 token 明细，
        // 其余状态字段不占命中区，点到它们不会误开浮层
        let width = display_width(&text);
        let is_context = context_index == Some(index);
        let action = if model_index == Some(index) {
            Some((STATUS_MODEL, tui_shell::Action::OpenModel))
        } else if effort_index == Some(index) {
            Some((STATUS_EFFORT, tui_shell::Action::OpenEffort))
        } else if agent_index == Some(index) {
            Some((STATUS_AGENT, tui_shell::Action::OpenAgents))
        } else if permission_index == Some(index) {
            Some((STATUS_PERMISSION, tui_shell::Action::OpenPermission))
        } else {
            None
        };
        // 上下文字段只有适配器声明了统计口径才是按钮；没有口径就保持纯文本，
        // 不登记命中区，悬停也不亮底色
        let tip = if is_context {
            usage.as_ref().map(|(mode, summary)| {
                let mode = *mode;
                let summary = summary.clone();
                Tooltip::new(Trigger::click(), move |theme| {
                    tokens_tooltip(mode, summary.as_ref(), theme)
                })
            })
        } else {
            None
        };
        let (hit_id, action) = match action {
            Some((id, action)) => (id, Some(action)),
            None => (STATUS_CONTEXT, None),
        };
        if action.is_some() || tip.is_some() {
            hits.push(StatusHit {
                id: format!("{namespace}{hit_id}"),
                offset: cursor,
                width,
                action,
                tip,
            });
        }
        cursor += width;
        spans.push(TextSpan::new(text, style));
    }
    // 左侧与右簇之间留空；芯片紧贴着适配器，点它弹目标详情窗
    spans.push(TextSpan::new(" ".repeat(gap), tone(theme.dim())));
    cursor += gap;
    if let (true, Some(style), Some(words)) = (chip_shown, goal_style, goal_words) {
        hits.push(StatusHit {
            id: format!("{namespace}{GOAL_HIT}"),
            offset: cursor,
            width: goal_width,
            action: None,
            tip: None,
        });
        spans.push(TextSpan::new(GOAL_PREFIX, style));
        spans.push(TextSpan::new(words.to_owned(), style));
        if !adapter.is_empty() {
            spans.push(TextSpan::new(GOAL_SEP, tone(theme.dim())));
        }
    }
    if !adapter.is_empty() {
        spans.push(TextSpan::new(adapter, tone(theme.dim())));
    }
    let text = TextNode::from_spans(spans).wrap(WrapMode::NoWrap);
    if hits.is_empty() {
        return Node::Text(text);
    }
    let mut layers = Vec::new();
    for hit in &hits {
        if hover == Some(hit.id.as_str())
            && let Some(area) = hit.rect()
        {
            layers.push(node::fill(area, theme.hover()));
        }
    }
    layers.push(Node::Text(text));
    for hit in hits {
        let Some(area) = hit.rect() else {
            continue;
        };
        let region = match (hit.action, hit.tip) {
            (Some(action), _) => node::hit_action(area, hit.id, HitAction::new(action)),
            (None, Some(tip)) => node::hit_tooltip(area, hit.id, tip),
            (None, None) => node::hit(area, hit.id),
        };
        layers.push(region);
    }
    node::layers(layers)
}

/// 状态行各段的精确命中区：整行命中会让点用量也打开浮层；目标芯片只按 id 走
struct StatusHit {
    id: String,
    offset: usize,
    width: usize,
    action: Option<tui_shell::Action>,
    tip: Option<Tooltip>,
}

impl StatusHit {
    /// 命中区在整行里的矩形（相对行首）；列号越界时返回 `None`
    fn rect(&self) -> Option<Rect> {
        let (Ok(offset), Ok(width)) = (u16::try_from(self.offset), u16::try_from(self.width))
        else {
            return None;
        };
        (width > 0).then(|| Rect::new(offset, 0, width, 1))
    }
}

/// 上下文用量字段的稳定 id：opencode 用 `ctx`，其余适配器用 `context`
fn is_context_field(id: &str) -> bool {
    id == "ctx" || id == "context"
}

/// 上下文用量浮层：直接列输入、缓存与输出，缺失项一律破折号；
/// `estimate` 的输入/输出带「估计」后缀，缓存三行没有数据
fn tokens_tooltip(
    mode: tui_model::UsageMode,
    summary: Option<&tui_shell::UsageSummary>,
    theme: &Theme,
) -> Node<'static> {
    let partial = summary.is_some_and(|summary| summary.partial);
    let usage = summary.map(|summary| &summary.usage);
    let suffix = if mode == tui_model::UsageMode::Estimate {
        t("chat.tokens.estimated")
    } else {
        ""
    };
    let value = |value: Option<u64>| match value {
        Some(value) => format!("{}{suffix}", compact_tokens(value)),
        None => "—".to_owned(),
    };
    let rate = usage
        .and_then(cache_hit_rate)
        .map(|rate| format!("{rate:.1}%"))
        .unwrap_or_else(|| "—".to_owned());
    let rows = [
        (
            t("chat.tokens.input"),
            value(usage.map(|usage| usage.input_tokens)),
        ),
        (
            t("chat.tokens.cache_hit"),
            value(usage.and_then(|usage| usage.cache_hit_tokens)),
        ),
        (
            t("chat.tokens.cache_miss"),
            value(usage.and_then(|usage| usage.cache_miss_tokens)),
        ),
        (
            t("chat.tokens.output"),
            value(usage.map(|usage| usage.output_tokens)),
        ),
        (t("chat.tokens.rate"), rate),
    ];
    let label_width = rows
        .iter()
        .map(|(label, _)| display_width(label))
        .max()
        .unwrap_or(0);
    let mut spans = Vec::new();
    for (label, value) in rows {
        let pad = " ".repeat(label_width.saturating_sub(display_width(label)) + 2);
        spans.push(TextSpan::new(format!("{label}{pad}"), theme.dim()));
        spans.push(TextSpan::new(format!("{value}\n"), theme.body()));
    }
    if partial {
        spans.push(TextSpan::new(t("chat.tokens.partial"), theme.dim()));
    }
    Node::Text(TextNode::from_spans(spans).wrap(WrapMode::NoWrap))
}

/// 缓存命中率：命中 ÷（命中 + 未命中）；任一分项缺失或分母为 0 时未知
fn cache_hit_rate(usage: &tui_model::Usage) -> Option<f64> {
    let hit = usage.cache_hit_tokens?;
    let miss = usage.cache_miss_tokens?;
    let total = hit.checked_add(miss)?;
    (total > 0).then(|| hit as f64 * 100.0 / total as f64)
}

/// 运行指示：字形按相位取，文案与秒数随帧更新
pub fn working_node(elapsed: u64, spin: u8, theme: &Theme) -> Node<'static> {
    Node::Text(
        TextNode::styled(working_text(elapsed, spin), theme.warning()).wrap(WrapMode::NoWrap),
    )
}

fn working_text(elapsed: u64, spin: u8) -> String {
    format!(
        "{} {} {}",
        spinner::glyph(spin),
        t("chat.working"),
        tf("time.duration_second", &[("s", &elapsed.to_string())])
    )
}

/// 离开底部的提示：整行靠右摆一个按钮，点它等同 Ctrl+End
pub fn pill_node(theme: &Theme, hover: Option<&str>, namespace: &str) -> Node<'static> {
    Node::Custom(Box::new(ButtonNode::new(
        Button::new(
            format!("{namespace}chat-back-to-bottom"),
            t("chat.pill"),
            theme.dim(),
        ),
        tui_render::Align::Right,
        hover,
        *theme,
    )))
}

pub fn todo_node(session: &SessionEntry, theme: &Theme) -> Node<'static> {
    let mut stack = StackNode::new(Direction::Vertical);
    for todo in session.todos.iter().take(3) {
        let (glyph, style, text) = match todo.status {
            tui_model::TodoStatus::Completed => ("✓", theme.accent(), todo.content.clone()),
            tui_model::TodoStatus::InProgress => (
                "●",
                theme.warning(),
                todo.active_form
                    .clone()
                    .unwrap_or_else(|| todo.content.clone()),
            ),
            tui_model::TodoStatus::Pending => ("○", theme.dim(), todo.content.clone()),
        };
        let line = TextNode::from_spans(vec![
            TextSpan::new(format!(" {glyph} "), style),
            TextSpan::new(text, style),
        ])
        .wrap(WrapMode::Truncate);
        stack = stack.child(Constraint::Length(1), Node::Text(line));
    }
    Node::Stack(stack)
}

/// 目标芯片的前缀：只画阶段，进度与附注都在点击弹窗里
const GOAL_PREFIX: &str = "◎ goal ";

/// 芯片文字的自然宽度：前缀加阶段词，状态行放不下才整枚让位
pub fn goal_chip_width(goal: &tui_model::GoalState) -> u16 {
    u16::try_from(display_width(GOAL_PREFIX) + display_width(goal_phase(goal))).unwrap_or(u16::MAX)
}

/// 滑块占用的行区间（起点与长度）：长度按视口在内容里的占比给，可滚范围线性
/// 映射到剩余行程
///
/// 内容装得下一屏时没有可滚内容，返回 `None`；贴底时 `offset` 给的是总高
/// （`VirtualState::top` 的约定），这里按可滚范围夹取，滑块自然落在最后一行
pub(crate) fn thumb_span(offset: u32, content: u32, rows: u16) -> Option<(u16, u16)> {
    let track = u64::from(rows);
    let content = u64::from(content);
    if track == 0 || content <= track {
        return None;
    }
    let max_offset = content - track;
    // 内容极长时至少留一格，滑块不会消失；内容仅比一屏多一行时也要留出行程，
    // 所以上限是轨道长度减一
    let cap = track.saturating_sub(1).max(1);
    let len = ((track * track + content / 2) / content).clamp(1, cap);
    let travel = track - len;
    let offset = u64::from(offset).min(max_offset);
    let start = (travel * offset + max_offset / 2) / max_offset;
    Some((
        u16::try_from(start).unwrap_or(0),
        u16::try_from(len).unwrap_or(1),
    ))
}

/// 滚动轨的节点形态：每行一格 `▕`，滑块用强调色，其余是边框色
pub fn rail_node(offset: u32, content: u32, viewport: u16, theme: Theme) -> Node<'static> {
    let rows = viewport;
    let thumb = thumb_span(offset, content, rows);
    let mut spans = Vec::with_capacity(usize::from(rows) * 2);
    for row in 0..rows {
        if row > 0 {
            spans.push(TextSpan::new("\n", Style::new()));
        }
        let style = match thumb {
            Some((start, len)) if row >= start && row < start.saturating_add(len) => theme.accent(),
            _ => theme.border(),
        };
        spans.push(TextSpan::new("▕", style));
    }
    node::text(
        Rect::new(0, 0, 1, rows),
        TextNode::from_spans(spans).wrap(WrapMode::NoWrap),
    )
}

fn join_parts(parts: &[(String, Style)]) -> String {
    parts
        .iter()
        .map(|(text, _)| text.as_str())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// 按列宽截断并补省略号：结果不超过 `budget` 列，剩下的宽度留给前面的芯片
fn truncate_width(text: &str, budget: usize) -> String {
    if display_width(text) <= budget {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut width = 0;
    for ch in text.chars() {
        let next = width + UnicodeWidthStr::width(ch.to_string().as_str());
        if next > budget.saturating_sub(1) {
            break;
        }
        out.push(ch);
        width = next;
    }
    if budget > 0 {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 草稿是行首 `/命令` 时就换成命令提示符；两格同宽，切形态时正文不横跳
    #[test]
    fn a_slash_draft_wears_the_command_prefix() {
        use unicode_width::UnicodeWidthStr;

        let mut draft = Editor::default();
        assert_eq!(draft_prefix(&draft), DRAFT_PREFIX);
        draft.insert_text("/he");
        assert_eq!(draft_prefix(&draft), COMMAND_PREFIX);
        draft.clear();
        draft.insert_text("hello /help");
        assert_eq!(
            draft_prefix(&draft),
            DRAFT_PREFIX,
            "句中出现的 `/` 不是命令形态"
        );
        assert_eq!(COMMAND_PREFIX.width(), DRAFT_PREFIX.width());
    }

    #[test]
    fn truncation_never_outgrows_the_budget() {
        let text = "Mock 0.1.0";
        assert_eq!(truncate_width(text, 10), text);
        assert_eq!(truncate_width(text, 7), "Mock 0…");
        assert_eq!(truncate_width(text, 1), "…");
        assert_eq!(truncate_width(text, 0), "");
        for budget in 0..12 {
            assert!(display_width(&truncate_width(text, budget)) <= budget);
        }
    }

    #[test]
    fn the_rail_thumb_grows_with_the_viewport_share() {
        assert_eq!(thumb_span(0, 100, 40), Some((0, 16)));
        assert_eq!(thumb_span(0, 70, 40), Some((0, 23)));
        // 内容极长时退化成单格标记，内容只比一屏多一行时也不占满整条
        assert_eq!(thumb_span(0, 100_000, 40), Some((0, 1)));
        assert_eq!(thumb_span(0, 41, 40), Some((0, 39)));
        assert_eq!(thumb_span(0, 40, 40), None);
        assert_eq!(thumb_span(0, 10, 0), None);
    }

    #[test]
    fn the_thumb_ends_flush_with_the_track_bottom() {
        // 贴底时 top() 给的是总高，夹到可滚范围后末行就是轨道末行
        let (start, len) = thumb_span(100, 100, 40).expect("scrollable");
        assert_eq!((start, len), (24, 16));
        assert_eq!(start + len, 40);
    }

    #[test]
    fn one_row_of_scroll_moves_the_thumb_by_at_most_one_row() {
        // 修前贴底是 39，上滚一格直接掉到 23；现在只退一格
        assert_eq!(thumb_span(70, 70, 40), Some((17, 23)));
        assert_eq!(thumb_span(29, 70, 40), Some((16, 23)));
        assert_eq!(thumb_span(27, 70, 40), Some((15, 23)));
    }

    #[test]
    fn the_middle_of_the_range_sits_midway_on_the_track() {
        assert_eq!(thumb_span(30, 100, 40), Some((12, 16)));
        assert_eq!(thumb_span(15, 100, 40), Some((6, 16)));
    }

    #[test]
    fn a_one_row_track_stays_in_bounds() {
        assert_eq!(thumb_span(0, 10, 1), Some((0, 1)));
        assert_eq!(thumb_span(9, 10, 1), Some((0, 1)));
    }

    #[test]
    fn cache_hit_rate_needs_both_parts_and_a_positive_total() {
        let usage = tui_model::Usage {
            input_tokens: 3_780,
            cache_hit_tokens: Some(3_000),
            cache_miss_tokens: Some(780),
            output_tokens: 271,
            cost_usd: None,
        };
        let rate = cache_hit_rate(&usage).expect("both parts are known");
        assert!((rate - 79.365_079).abs() < 1e-6);

        let no_hit = tui_model::Usage {
            cache_hit_tokens: None,
            ..usage.clone()
        };
        assert_eq!(cache_hit_rate(&no_hit), None);
        let no_miss = tui_model::Usage {
            cache_miss_tokens: None,
            ..usage.clone()
        };
        assert_eq!(cache_hit_rate(&no_miss), None);
        let empty = tui_model::Usage {
            cache_hit_tokens: Some(0),
            cache_miss_tokens: Some(0),
            ..usage
        };
        assert_eq!(cache_hit_rate(&empty), None);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RowsKey {
    pub(crate) items: usize,
    pub(crate) bytes: usize,
    pub(crate) turns: usize,
    pub(crate) truncated: usize,
    pub(crate) dropped: usize,
    pub(crate) status: tui_model::SessionStatus,
    /// 投影内容版本：条数、字节数都不变的状态变化（思考块补耗时、请求结算）
    /// 也靠它触发重建
    pub(crate) revision: u64,
    /// 末回合状态：落款与失败行随它出现与消失
    pub(crate) last_turn: Option<TurnStatus>,
    pub(crate) title: String,
    pub(crate) todos: usize,
    /// 工具/思考的展开世代；变化时正文必须整块重建
    pub(crate) expanded: u64,
    /// 媒体结果世代；图片缩略图高度变化时重建行
    #[cfg(feature = "media")]
    pub(crate) media_rev: u64,
    /// 缩略图列数；终端变窄时按新宽度重新请求
    #[cfg(feature = "media")]
    pub(crate) media_cols: u16,
    /// 正文列数；卡片换行与块级公式栅格宽度随终端宽度变化
    pub(crate) content_width: u16,
    /// 代码是否按语言着色；配置切换时整块重建
    pub(crate) syntax: bool,
    /// 协议决定绘制路径；格像素单独下发，不参与本 key
    #[cfg(feature = "media")]
    pub(crate) protocol: ImageProtocol,
    /// 正文行里烘进了工具卡/代码块背景，换主题必须整块重建
    pub(crate) theme: Theme,
    /// 正文行里烘进了前端文案，换语言必须整块重建
    pub(crate) language: crate::i18n::Lang,
}

pub(crate) struct ChatView {
    /// 这一屏认的会话：命中 id、输入位与宿主窗口都按它对齐
    pub(crate) session: SessionId,
    /// 会话级 id 前缀：同一帧里两列对话的命中 id、可选区名都不能撞
    pub(crate) namespace: String,
    /// 草稿的文本区域名，带同一个前缀；`FieldSpec` 借它，所以随会话存
    pub(crate) draft_region: String,
    pub(crate) draft: Editor,
    /// 草稿里的图片附件：字节跟着草稿与撤销/重做快照里的 chip 存活
    pub(crate) attachments: Vec<Attachment>,
    /// 下一张 chip 的编号；没有任何引用残留时从 1 重来
    next_attachment: u64,
    /// 上一次触发读图的时刻：同一次物理粘贴的双触发按这个窗口去重
    last_image_request: Option<Instant>,
    /// 技能命令提交时收走的原文：适配器拒绝时放回草稿
    pub(crate) pending_skill: Option<String>,
    /// 带附件的提交：草稿与 chip 字节等适配器收下后才算发出；失败时整体放回
    pub(crate) pending_prompt: Option<(Editor, Vec<Attachment>)>,
    pub(crate) rows: Arc<TranscriptRows>,
    pub(crate) rows_key: Option<RowsKey>,
    /// 与渲染节点共享：节点在绘制时会测量行高，结果要留到下一帧
    pub(crate) virtual_state: Rc<RefCell<VirtualState>>,
    /// 草稿卡这一帧的几何、卡内滚动与贴边拖选；落地页草稿共用同一份宿主状态
    pub(crate) field: FieldHost,
    /// 正文拖选贴边：`Some` 时逐帧推进滚动，端点由输入层按新帧钉住
    pub(crate) transcript_drag: Option<DragEdge>,
    last_drag_ms: Option<u64>,
    /// 待答请求的面板；在时接管底部，草稿隐藏但保留
    pub(crate) panel: Option<RequestPanel>,
    pub(crate) last_build_ms: u64,
    pub(crate) last_viewport: u16,
    /// 正文列宽；滚轮按行滚动时要按同一个宽度测量行高
    pub(crate) last_transcript_width: u16,
    pub(crate) working_since: Option<u64>,
    /// 空稿关屏的确认时刻：窗口内再按一次 Ctrl+C 才真的关屏
    pub(crate) close_armed_at: Option<u64>,
    pub(crate) rendered_elapsed: u64,
    /// 上帧运行指示的帧序：相位变了才补帧
    pub(crate) rendered_spin: u8,
    /// 上帧画没画运行指示行：矮屏让位时不空转补帧
    pub(crate) working_shown: bool,
    pub(crate) rendered_countdown: Option<u64>,
    pub(crate) expanded: BTreeSet<String>,
    pub(crate) expanded_rev: u64,
    /// 被单击选中的消息；模型侧竖条按它出现，行本身只在绘制时读
    pub(crate) message_focus: Option<String>,
    #[cfg(feature = "media")]
    pub(crate) media_rev: u64,
    /// 块内路径覆盖：base key → 是否栅格
    #[cfg(feature = "media")]
    pub(crate) media_overrides: BTreeMap<u64, bool>,
    /// 收到媒体结果后需要重建的回合下标
    #[cfg(feature = "media")]
    pub(crate) media_dirty_turns: BTreeSet<usize>,
    /// 待预取的媒体请求：打开会话时排一遍，只落溢出池；关视图或换会话即作废
    #[cfg(feature = "media")]
    pub(crate) prefetch: VecDeque<tui_media::MediaRequest>,
    /// 这个会话排过预取没有：排过一次就不再排，否则每次重建行都会重算一遍
    #[cfg(feature = "media")]
    pub(crate) prefetched: bool,
}

impl ChatView {
    pub(crate) fn new(session: &SessionId, vim: bool) -> Self {
        // 命名空间就是会话 id：同一帧里两列对话的命中 id、可选区名都不能撞
        let namespace = format!("{}:", session.as_str());
        #[cfg_attr(not(feature = "vim"), allow(unused_mut))]
        let mut draft = Editor::default();
        #[cfg(feature = "vim")]
        draft.set_vim_enabled(vim);
        #[cfg(not(feature = "vim"))]
        let _ = vim;
        Self {
            session: session.clone(),
            draft_region: format!("{namespace}{DRAFT_ID}"),
            namespace,
            draft,
            attachments: Vec::new(),
            next_attachment: 1,
            last_image_request: None,
            pending_skill: None,
            pending_prompt: None,
            rows: Arc::new(TranscriptRows::default()),
            rows_key: None,
            virtual_state: Rc::new(RefCell::new(VirtualState::bottom())),
            field: FieldHost::new(),
            transcript_drag: None,
            last_drag_ms: None,
            panel: None,
            last_build_ms: 0,
            last_viewport: 1,
            last_transcript_width: 1,
            working_since: None,
            close_armed_at: None,
            rendered_elapsed: 0,
            rendered_spin: 0,
            working_shown: false,
            rendered_countdown: None,
            expanded: BTreeSet::new(),
            expanded_rev: 0,
            message_focus: None,
            #[cfg(feature = "media")]
            media_rev: 0,
            #[cfg(feature = "media")]
            media_overrides: BTreeMap::new(),
            #[cfg(feature = "media")]
            media_dirty_turns: BTreeSet::new(),
            #[cfg(feature = "media")]
            prefetch: VecDeque::new(),
            #[cfg(feature = "media")]
            prefetched: false,
        }
    }

    /// 开关草稿的 vim；已开的会话就地换模式，新建会话按新值落
    #[cfg(feature = "vim")]
    pub(crate) fn set_vim(&mut self, enabled: bool) {
        self.draft.set_vim_enabled(enabled);
    }

    /// 正文的选区 surface：行 id 与 flow 都由 `cards` 按这个前缀登记
    pub(crate) fn transcript_surface(&self) -> String {
        format!("{}{TRANSCRIPT_ID}", self.namespace)
    }

    /// 手势在别处收尾：抬鼠的 `None` 可能已经投给新焦点，旧方向到这里作废
    pub(crate) fn cancel_transcript_drag(&mut self, surface: &str) {
        if self.transcript_surface() == surface {
            self.transcript_drag = None;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn rows_key(
    entry: &SessionEntry,
    theme: Theme,
    expanded: u64,
    #[cfg(feature = "media")] media_rev: u64,
    #[cfg(feature = "media")] media_cols: u16,
    content_width: u16,
    syntax: bool,
    #[cfg(feature = "media")] protocol: ImageProtocol,
) -> RowsKey {
    let projection = entry.projection.as_ref();
    RowsKey {
        items: projection.map_or(0, |projection| projection.items),
        bytes: projection.map_or(0, |projection| projection.bytes),
        turns: projection.map_or(0, |projection| projection.turns.len()),
        truncated: projection.map_or(0, |projection| projection.truncated_turns),
        dropped: projection.map_or(0, |projection| projection.dropped_items),
        revision: projection.map_or(0, |projection| projection.revision),
        status: entry.meta.status,
        last_turn: projection
            .and_then(|projection| projection.turns.last().map(|turn| turn.status)),
        title: entry.meta.title.clone(),
        todos: entry.todos.len(),
        expanded,
        #[cfg(feature = "media")]
        media_rev,
        #[cfg(feature = "media")]
        media_cols,
        content_width,
        syntax,
        #[cfg(feature = "media")]
        protocol,
        theme,
        language: crate::i18n::current(),
    }
}
