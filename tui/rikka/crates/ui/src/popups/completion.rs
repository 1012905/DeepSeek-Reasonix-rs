//! 补全窗口：候选、替换与输入卡上方的短列表
//!
//! 候选来自前端命令与适配器命令；文件补全等适配器回包，候选可以暂时为空。
//! 命令按名字、别名与描述做大小写不敏感的子序列匹配：名字/别名前缀命中
//! 翻倍，描述只在两者都没命中时兜底；有查询时按分排序并截断
//!
//! 宿主可以是对话屏，也可以是落地页：前者从会话取适配器命令，后者没有会话，
//! 会话级命令因此不出现。版面只认输入位的矩形，两个屏各自算出自己那块

use tui_input::{Chord, EditCommand, KeyCode, KeyEvent, Modifiers, Motion};
use tui_model::{ResolvedCapabilities, caps};
use tui_render::{Constraint, Direction, Node, Rect, StackNode, Style, TextPoint, TextSpan};
use tui_shell::Action;
use tui_shell::{SessionEntry, action_available};

use super::{
    Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, SyncCx, TextSlot, dismisses,
};
use crate::KernelEntry;
use crate::i18n::{t, tf};
use crate::shortcuts::{Entry, note};
use rikka_tui::editor::Editor;
use rikka_tui::list::{ClickEntry, ListCursor, click_row, hover_row};
use rikka_tui::select::SelectRow;
use rikka_tui::surface::{Anchor, Extent, Shell, inner_width, list_row, place, shell, text_row};
use rikka_tui::theme::Theme;

/// 补全列表整块矩形的命中 id；滚轮落在这里归列表，点击也不会穿透到下层
const COMPLETION_PANEL: &str = "completion-panel";
/// 补全项命中 id 的前缀
const COMPLETION_ITEM: &str = "completion:";
/// 列表整块的可选文字区域
const COMPLETION_SURFACE: &str = "overlay-completion";
/// 列表一次最多露出这么多行，再多靠滚轮
const VISIBLE_ROWS: usize = 8;
/// 列表宽度上限：宽终端里不铺成一条长带
const MAX_WIDTH: u16 = 64;
/// 有查询时最多给出的候选条数；空查询不截，敲 `/` 时还能翻到全部命令
const MAX_CANDIDATES: usize = 10;

pub(super) fn outside() -> Outside {
    Outside {
        hits: &[COMPLETION_PANEL],
        prefixes: &[COMPLETION_ITEM],
        surfaces: &[COMPLETION_SURFACE],
    }
}

pub(crate) fn completion_target(target: Option<&str>) -> bool {
    target.is_some_and(|id| id == COMPLETION_PANEL || id.starts_with(COMPLETION_ITEM))
}

#[derive(Debug, Clone)]
pub struct CompletionItemView {
    pub value: String,
    pub label: String,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CompletionOverlay {
    pub items: Vec<CompletionItemView>,
    pub cursor: ListCursor,
    pub anchor: usize,
    pub file_mode: bool,
    /// 这一版候选对应的查询；查询一变，排序就可能变，选中项要回第一行
    pub query: String,
    /// 文件候选还在等适配器回包：列表先占一行写“正在补全”，
    /// 不让旧候选替进新 token
    pub waiting: bool,
}

fn compose(
    completion: &mut CompletionOverlay,
    bounds: Rect,
    input: Rect,
    theme: &Theme,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    let room = usize::from(input.y.saturating_sub(bounds.y));
    // 列表只往上长：输入位上方放不下就连可见行一起收，收不进一行就不画。
    // 对话屏的输入卡贴着底边，这个上限永远轮不到它。
    // 空候选也占一行：等待回包或无匹配时面板必须画出来，否则窗口还握着键盘，
    // 用户看不见谁在收键
    let rows = completion.items.len().max(1);
    let count = rows.min(VISIBLE_ROWS).min(room.saturating_sub(2));
    if count == 0 {
        return None;
    }
    completion.cursor.set_visible(count);
    completion.cursor.clamp(completion.items.len());
    let start = completion.cursor.start(completion.items.len());
    let picked = completion.cursor.selected();
    let hover = completion.cursor.hover();
    // 列表贴在输入位上沿贴左：卡片自己居中摆放时，列表不从卡片中间起，
    // 永远与光标那一侧对齐
    let height = u16::try_from(count + 2).unwrap_or(10);
    let rect = place(
        Extent {
            width: input
                .width
                .saturating_sub(2)
                .min(MAX_WIDTH)
                .min(bounds.width),
            height,
        },
        Anchor::AboveInputLeft,
        bounds,
        input,
    );
    let inner = inner_width(rect.width);
    let mut stack = StackNode::new(Direction::Vertical);
    if completion.items.is_empty() {
        let text = t(if completion.waiting {
            "overlay.completing"
        } else {
            "overlay.no_matches"
        });
        let spans: Vec<TextSpan> = vec![
            SelectRow::new(text, theme.dim())
                .prefix("  ")
                .text_span(inner),
        ];
        stack = stack.child(Constraint::Length(1), text_row(spans));
    }
    for (offset, item) in completion.items.iter().skip(start).take(count).enumerate() {
        let index = start + offset;
        let selected = index == picked;
        let hovered = !selected && hover == Some(index);
        let text = format!("{} · {}", item.label, item.detail.as_deref().unwrap_or(""));
        let style = if selected {
            Style::new().fg(theme.text)
        } else {
            theme.body()
        };
        let mut row = SelectRow::new(&text, style).prefix("  ");
        if selected {
            row = row.fill(theme.accent_soft());
        } else if hovered {
            row = row.fill(theme.hover());
        }
        let spans: Vec<TextSpan> = vec![row.text_span(inner)];
        stack = stack.child(
            Constraint::Length(1),
            list_row(
                COMPLETION_SURFACE,
                format!("{COMPLETION_SURFACE}#{index}"),
                index,
                inner,
                row.fill_style(),
                Some(format!("{COMPLETION_ITEM}{index}")),
                spans,
            ),
        );
    }
    // 列表自己遮住矩形内的下层；条目命中区比遮罩高一层，点击仍可选中
    Some((
        shell(
            rect,
            Shell::new(theme.overlay_border()).shield(COMPLETION_PANEL),
            theme,
            Node::Stack(stack),
        ),
        None,
    ))
}

fn handle(
    overlay: &mut CompletionOverlay,
    effect: &crate::Effect,
    draft: &mut Editor,
    outcome: &mut PopupOutcome,
) {
    match effect {
        _ if dismisses(effect) => outcome.close = true,
        // 点列表项：单击落实选中并补全；点在别处收起已由 `outside` 统一判定
        crate::Effect::Hit { id, count, .. } => {
            if click_row(
                &mut overlay.cursor,
                id,
                COMPLETION_ITEM,
                overlay.items.len(),
                *count,
                ClickEntry::Single,
            )
            .is_some_and(|(_, entered)| entered)
            {
                apply_completion(draft, overlay, outcome);
            }
        }
        // 只有落在列表上的滚轮会送到这里：滚窗口，选中项不动
        crate::Effect::Scroll { lines, .. } => {
            overlay.cursor.scroll(lines.signum(), overlay.items.len());
        }
        crate::Effect::Hover(target) => {
            let len = overlay.items.len();
            let hover = hover_row(target.as_deref(), COMPLETION_ITEM, len);
            overlay.cursor.set_hover(hover, len);
        }
        crate::Effect::Action(Action::QueueFollowUp | Action::SendPrompt | Action::Confirm)
        | crate::Effect::Key(KeyEvent {
            code: KeyCode::Tab | KeyCode::Enter,
            ..
        }) => apply_completion(draft, overlay, outcome),
        crate::Effect::Key(key) => match key.code {
            KeyCode::Up | KeyCode::Down => {
                let delta = if key.code == KeyCode::Up { -1 } else { 1 };
                overlay.cursor.move_selection(delta, overlay.items.len());
            }
            // 列表开着仍要能改命令文本：左右、行首行尾与前向删除走编辑器
            KeyCode::Left | KeyCode::Right | KeyCode::Home | KeyCode::End
                if !key.modifiers.ctrl && !key.modifiers.alt =>
            {
                let motion = match key.code {
                    KeyCode::Left => Motion::GraphemeBack,
                    KeyCode::Right => Motion::GraphemeForward,
                    KeyCode::Home => Motion::LineStart,
                    KeyCode::End => Motion::LineEnd,
                    _ => unreachable!(),
                };
                draft.apply(EditCommand::Move {
                    motion,
                    extend: key.modifiers.shift,
                });
            }
            KeyCode::Delete if !key.modifiers.ctrl && !key.modifiers.alt => {
                draft.apply(EditCommand::Delete);
            }
            // 删掉 token 后由刷新决定关闭，补全不在这里猜
            KeyCode::Backspace => {
                draft.apply(EditCommand::Backspace);
            }
            KeyCode::Char(ch) if !key.modifiers.ctrl && !key.modifiers.alt => {
                draft.insert_text(&ch.to_string());
            }
            _ => {}
        },
        crate::Effect::Paste(paste) => {
            draft.paste(&paste.text);
        }
        _ => {}
    }
}

fn apply_completion(
    draft: &mut Editor,
    overlay: &mut CompletionOverlay,
    outcome: &mut PopupOutcome,
) {
    let Some(item) = overlay.items.get(overlay.cursor.selected()) else {
        outcome.close = true;
        return;
    };
    let text = draft.text().to_owned();
    let start = overlay.anchor.min(text.len());
    let end = text[start..]
        .find(char::is_whitespace)
        .map(|offset| start + offset)
        .unwrap_or(text.len());
    let token = &text[start..end];
    // 候选与已经敲进去的完全一样，或选中的正是当前命名空间的入口行（`/skill:` 对
    // 已敲全的 `/skill`）：这一下回车就是发送，别再白吃一次
    let namespace = !overlay.file_mode && item.value.strip_suffix(':') == Some(token);
    if item.value == token || namespace {
        outcome.close = true;
        outcome.submit = true;
        return;
    }
    let mut next = String::new();
    next.push_str(&text[..start]);
    next.push_str(&item.value);
    next.push_str(&text[end..]);
    draft.clear();
    draft.insert_text(&next);
    draft.set_caret(start + item.value.len());
    // 命名空间入口（`/skill:`）采纳后还有第二段：留着列表，下一帧就换成技能候选
    outcome.close = !item.value.ends_with(':');
}

/// 取草稿中当前斜杠命令或路径的起点，供补全替换
pub fn token_anchor(text: &str, caret: usize) -> usize {
    let prefix = &text[..caret.min(text.len())];
    prefix
        .rfind(char::is_whitespace)
        .map(|index| index + 1)
        .unwrap_or(0)
}

/// 行首的 `/命令` 起点；句中出现的 `/` 不弹命令补全
fn command_anchor(text: &str, caret: usize) -> Option<usize> {
    let anchor = token_anchor(text, caret);
    let at_line_start = anchor == 0 || text[..anchor].ends_with('\n');
    (at_line_start && text[anchor..].starts_with('/')).then_some(anchor)
}

/// 当前草稿该不该弹出命令列表：只认行首 `/` 前缀，候选为空就不弹。
/// 两个屏共用这一条判据，差别只在手里有没有会话
pub fn open_commands(
    draft: &Editor,
    capabilities: &ResolvedCapabilities,
    session: Option<&SessionEntry>,
    dir_skills: &[tui_model::SkillSpec],
    kernels: &[KernelEntry],
) -> Option<CompletionOverlay> {
    let anchor = command_anchor(draft.text(), draft.caret())?;
    let items = command_items(capabilities, session, dir_skills, draft, kernels);
    if items.is_empty() {
        return None;
    }
    Some(CompletionOverlay {
        items,
        cursor: ListCursor::default(),
        anchor,
        file_mode: false,
        query: draft.text()[anchor..].trim_start_matches('/').to_owned(),
        waiting: false,
    })
}

/// 按当前草稿重算补全候选；返回它是否该收起，宿主决定怎么关
///
/// 命令补全不依赖会话；文件补全必须带会话，缺少会话时直接收起
fn refresh(
    completion: &mut CompletionOverlay,
    draft: &Editor,
    session: Option<&SessionEntry>,
    dir_skills: &[tui_model::SkillSpec],
    capabilities: &ResolvedCapabilities,
    kernels: &[KernelEntry],
) -> bool {
    let anchor = token_anchor(draft.text(), draft.caret());
    let query = if completion.file_mode {
        draft.text()[anchor..].trim().to_owned()
    } else {
        let Some(anchor) = command_anchor(draft.text(), draft.caret()) else {
            return true;
        };
        completion.anchor = anchor;
        draft.text()[anchor..].trim_start_matches('/').to_owned()
    };
    // 查询一变，候选的排序就可能跟着变；高亮留在旧行号会指向另一条命令
    if completion.query != query {
        completion.cursor.reset();
        completion.query = query.clone();
    }
    if completion.file_mode {
        // 文件补全只可能来自会话；落地页没有会话，也就没有这条路径
        let Some(session) = session else {
            return true;
        };
        if query.is_empty() {
            return true;
        }
        completion.anchor = anchor;
        // 文件补全等适配器回包，候选暂时为空也要留着；token 空了才关
        completion.waiting = session.completion_query.as_deref() != Some(query.as_str());
        completion.items = if completion.waiting {
            Vec::new()
        } else {
            file_items(session)
        };
    } else {
        completion.waiting = false;
        completion.items = command_items(capabilities, session, dir_skills, draft, kernels);
        if completion.items.is_empty() {
            return true;
        }
    }
    completion.cursor.clamp(completion.items.len());
    false
}

fn file_items(session: &SessionEntry) -> Vec<CompletionItemView> {
    session
        .completions
        .iter()
        .map(|item| CompletionItemView {
            value: item.value.clone(),
            label: item.label.clone(),
            detail: item.detail.clone(),
        })
        .collect()
}

/// 前端命令候选的前提：不满足的命令不出现，而不是列出来却按不动
#[derive(Clone, Copy)]
enum Need {
    Always,
    /// 需要握手能力
    Cap(&'static str),
    /// 需要已 attach 的会话：压缩的是会话历史，落地页没有可压缩的对象
    Session(&'static str),
    /// 需要已 attach 的会话，但不要求能力位：轨迹跟着会话走
    HasSession,
    /// 需要能发提示词：会话里直接发；落地页得能新建一个会话当收信人
    SendPrompt,
    /// 目标：会话里看状态；落地页只能用设定形态，先建会话再 set
    Goal,
    /// 管理面：供应商目录或模型编辑任一可用
    Manage,
}

/// 前端命令候选：名字、说明文案、前提。适配器命令另有来源，不在这张表里
const SHELL_COMMANDS: &[(&str, &str, Need)] = &[
    ("/help", "completion.help", Need::Always),
    ("/settings", "completion.settings", Need::Always),
    ("/sessions", "completion.sessions", Need::Always),
    ("/trace", "completion.trajectory", Need::HasSession),
    ("/files", "completion.files", Need::Always),
    ("/doctor", "completion.doctor", Need::Always),
    ("/provide", "completion.provide", Need::Manage),
    ("/editor", "completion.editor", Need::Always),
    ("/quit", "completion.quit", Need::Always),
    ("/new", "completion.new", Need::Always),
    ("/model", "completion.model", Need::Cap(caps::MODELS_SWITCH)),
    ("/agents", "completion.agents", Need::Cap(caps::AGENTS_LIST)),
    (
        "/permission",
        "completion.permission",
        Need::Session(caps::INTERACTION_PERMISSION),
    ),
    (
        "/effort",
        "completion.effort",
        Need::Cap(caps::MODELS_EFFORT),
    ),
    (
        "/compact",
        "completion.compact",
        Need::Session(caps::SESSIONS_COMPACT),
    ),
    (
        "/rewind",
        "completion.rewind",
        Need::Session(caps::SESSIONS_REWIND),
    ),
    ("/goal", "completion.goal", Need::Goal),
    ("/rikkatui", "completion.rikkatui", Need::SendPrompt),
    #[cfg(feature = "vim")]
    ("/vim", "completion.vim", Need::Always),
];

impl Need {
    fn met(self, capabilities: &ResolvedCapabilities, has_session: bool) -> bool {
        match self {
            Self::Always => true,
            Self::Cap(cap) => capabilities.has(cap),
            Self::Session(cap) => has_session && capabilities.has(cap),
            Self::HasSession => has_session,
            Self::SendPrompt => {
                action_available(capabilities, &Action::SendPrompt)
                    && (has_session || capabilities.has(caps::SESSIONS_CREATE))
            }
            // 会话里看状态只要求快照事件；落地页没有目标可看，只剩「建会话并设定」
            Self::Goal => {
                (has_session && capabilities.has(caps::GOAL_STATE))
                    || (!has_session
                        && capabilities.has(caps::GOAL_CONTROL)
                        && capabilities.has(caps::SESSIONS_CREATE))
            }
            Self::Manage => {
                capabilities.has(caps::PROVIDERS_LIST) || capabilities.has(caps::MODELS_EDIT)
            }
        }
    }
}

/// 候选排序的档次与分数；`Ord` 越大越靠前
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// 0 描述兜底，1 名字或别名命中
    tier: u8,
    score: u32,
}

const NAME_TIER: u8 = 1;
const DETAIL_TIER: u8 = 0;

/// 大小写不敏感的按序子序列匹配：字符按顺序出现即可，允许不连续；不匹配返回 `None`
fn subsequence_score(query: &str, target: &str) -> Option<u32> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() {
        return None;
    }
    let hay: Vec<char> = target.chars().flat_map(char::to_lowercase).collect();
    let mut score = 0u32;
    let mut streak = 0u32;
    let mut cursor = 0usize;
    let mut previous: Option<usize> = None;
    for ch in needle {
        let index = hay[cursor..].iter().position(|item| *item == ch)? + cursor;
        // 命中在名字首字符、以及连续命中的段落，都额外加分
        if index == 0 {
            score += 3;
        }
        if previous.is_some_and(|last| last + 1 == index) {
            streak += 1;
            score += streak.saturating_mul(2);
        } else {
            streak = 0;
        }
        score += 1;
        previous = Some(index);
        cursor = index + 1;
    }
    Some(score)
}

/// 名字或别名：前缀命中把分数翻倍，其余只算子序列分
fn key_score(query: &str, target: &str) -> Option<u32> {
    let score = subsequence_score(query, target)?;
    let prefix = target.to_lowercase().starts_with(&query.to_lowercase());
    Some(if prefix {
        score.saturating_mul(2)
    } else {
        score
    })
}

/// 一条候选的分数：名字/别名优先，两者都没命中时才看描述；
/// 描述只兜底，不跟名字同权，免得说明文字把无关命令顶上来
fn item_rank(query: &str, name: &str, aliases: &[&str], detail: Option<&str>) -> Option<Rank> {
    let mut best: Option<u32> = None;
    for key in std::iter::once(name).chain(aliases.iter().copied()) {
        if let Some(score) = key_score(query, key) {
            best = Some(best.map_or(score, |current| current.max(score)));
        }
    }
    if let Some(score) = best {
        return Some(Rank {
            tier: NAME_TIER,
            score,
        });
    }
    Some(Rank {
        tier: DETAIL_TIER,
        score: subsequence_score(query, detail?)?,
    })
}

/// 技能命名空间：`/skill:<name>` 的第二段候选，`/` 的第一段里只露一行入口
const SKILL_PREFIX: &str = "skill:";

/// 补全候选：前端命令 + 适配器命令 + 技能。`session` 为空表示宿主没有会话
/// （落地页）：适配器命令无从取得，技能改用目录级目录 `dir_skills`
fn command_items(
    capabilities: &ResolvedCapabilities,
    session: Option<&SessionEntry>,
    dir_skills: &[tui_model::SkillSpec],
    draft: &Editor,
    kernels: &[KernelEntry],
) -> Vec<CompletionItemView> {
    let text = draft.text();
    let token = &text[token_anchor(text, draft.caret())..];
    let query = token.trim_start_matches('/');
    let has_session = session.is_some();
    let (skills, commands) = match session {
        Some(entry) => (entry.skills.as_slice(), entry.commands.as_slice()),
        None => (dir_skills, &[][..]),
    };
    // 第二段：冒号之后只列技能名，别的命令一概不出现
    if let Some(rest) = query.strip_prefix(SKILL_PREFIX) {
        return skill_items(capabilities, skills, commands, rest, !kernels.is_empty());
    }
    let mut ranked: Vec<(Rank, CompletionItemView)> = Vec::new();
    for &(name, detail, need) in SHELL_COMMANDS {
        if !need.met(capabilities, has_session) {
            continue;
        }
        let label = name.to_owned();
        // 落地页的 `/goal` 只剩设定形态，说明要换成「建会话并设定」
        let detail = if matches!(need, Need::Goal) && !has_session {
            t("completion.goal_start")
        } else {
            t(detail)
        };
        let detail = detail.to_owned();
        let rank = if query.is_empty() {
            Some(Rank::default())
        } else {
            let aliases: Vec<&str> = tui_shell::aliases_of(name)
                .map(|alias| alias.trim_start_matches('/'))
                .collect();
            item_rank(query, name.trim_start_matches('/'), &aliases, Some(&detail))
        };
        let Some(rank) = rank else {
            continue;
        };
        ranked.push((
            rank,
            CompletionItemView {
                value: label.clone(),
                label,
                detail: Some(detail),
            },
        ));
    }
    // `/kernel` 只在启动配置有有效组时存在；它不是静态保留命令，不占常量表
    if !kernels.is_empty() {
        let detail = t("completion.kernel").to_owned();
        let rank = if query.is_empty() {
            Some(Rank::default())
        } else {
            item_rank(query, "kernel", &[], Some(&detail))
        };
        if let Some(rank) = rank {
            ranked.push((
                rank,
                CompletionItemView {
                    value: "/kernel".to_owned(),
                    label: "/kernel".to_owned(),
                    detail: Some(detail),
                },
            ));
        }
    }
    if let Some(session) = session
        && capabilities.has(caps::COMMANDS_LIST)
    {
        for command in &session.commands {
            let name = format!("/{}", command.name);
            // 与前端命令重名的适配器命令不可达，不给候选；启动组存在时 `/kernel` 也算
            if tui_shell::is_reserved_command(&name)
                || (!kernels.is_empty() && command.name == "kernel")
            {
                continue;
            }
            let detail = command.description.clone();
            let rank = if query.is_empty() {
                Some(Rank::default())
            } else {
                item_rank(query, command.name.as_str(), &[], Some(&detail))
            };
            let Some(rank) = rank else {
                continue;
            };
            ranked.push((
                rank,
                CompletionItemView {
                    value: name.clone(),
                    label: name,
                    detail: Some(detail),
                },
            ));
        }
    }
    // 技能别名不占行；第一段只在有查询时用 `/skill:<name>` 指路，
    // 空查询不铺技能行，免得把命令挤出候选
    if !query.is_empty() && capabilities.has(caps::SKILLS_LIST) {
        for skill in skills {
            if !crate::skill_name_addressable(&skill.name) {
                continue;
            }
            let detail = skill_detail(skill);
            let Some(rank) = item_rank(query, &skill.name, &[], Some(&detail)) else {
                continue;
            };
            let value = format!("/skill:{}", skill.name);
            ranked.push((
                rank,
                CompletionItemView {
                    value: value.clone(),
                    label: value,
                    detail: Some(detail),
                },
            ));
        }
    }
    // `/skill:` 是第二段的入口：空查询只露这一行，有查询时照常参与匹配。
    // 落地页也能用：`/skill:<name>` 先建会话再触发
    if capabilities.has(caps::SKILLS_LIST) {
        let name = "skill:";
        let rank = if query.is_empty() {
            Some(Rank::default())
        } else {
            item_rank(query, name, &[], Some(t("completion.skill")))
        };
        if let Some(rank) = rank {
            ranked.push((
                rank,
                CompletionItemView {
                    value: "/skill:".to_owned(),
                    label: "/skill:".to_owned(),
                    detail: Some(t("completion.skill").to_owned()),
                },
            ));
        }
    }
    // 空查询保持声明顺序，敲 `/` 时还能翻到全部命令；有查询才按分排序并截断
    if !query.is_empty() {
        ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        ranked.truncate(MAX_CANDIDATES);
    }
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// 技能说明：`when_to_use` 有就追加在后面
fn skill_detail(skill: &tui_model::SkillSpec) -> String {
    match skill.when_to_use.as_deref() {
        None | Some("") => skill.description.clone(),
        Some(when) => format!("{} · {when}", skill.description),
    }
}

/// 第二段候选：当前作用域里已有的技能，按冒号后的部分过滤。
/// 没声明 `skills.list` 时不列——按不动的入口不给
fn skill_items(
    capabilities: &ResolvedCapabilities,
    skills: &[tui_model::SkillSpec],
    commands: &[tui_model::CommandSpec],
    query: &str,
    kernel_available: bool,
) -> Vec<CompletionItemView> {
    if !capabilities.has(caps::SKILLS_LIST) {
        return Vec::new();
    }
    let aliases = crate::skill_aliases(skills, commands, kernel_available);
    let mut ranked: Vec<(Rank, CompletionItemView)> = Vec::new();
    for (skill, state) in skills.iter().zip(&aliases) {
        // `/skill:` 后面按首个空白切名：名字带空白的技能用这个形态敲不出来
        if !crate::skill_name_addressable(&skill.name) {
            continue;
        }
        let mut detail = skill_detail(skill);
        // 名字能用但被占：说清楚为什么别名不出现，别让人以为技能坏了
        if *state == crate::AliasState::Taken {
            detail = format!(
                "{detail} · {}",
                tf("completion.skill_alias_taken", &[("name", &skill.name)])
            );
        }
        let rank = if query.is_empty() {
            Some(Rank::default())
        } else {
            item_rank(query, &skill.name, &[], Some(&detail))
        };
        let Some(rank) = rank else {
            continue;
        };
        let value = format!("/skill:{}", skill.name);
        ranked.push((
            rank,
            CompletionItemView {
                value: value.clone(),
                label: value,
                detail: Some(detail),
            },
        ));
    }
    if !query.is_empty() {
        ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
        ranked.truncate(MAX_CANDIDATES);
    }
    ranked.into_iter().map(|(_, item)| item).collect()
}

impl Overlay for CompletionOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::COMPLETION
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        if let Some(draft) = cx.draft.as_deref_mut() {
            handle(self, effect, draft, &mut outcome);
        }
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        compose(self, cx.layout.content, cx.layout.input, cx.theme)
    }

    /// 补全只遮挡自己的矩形
    fn covers(&self) -> bool {
        false
    }

    fn owns_scroll(&self, target: Option<&str>) -> bool {
        completion_target(target)
    }

    fn outside(&self) -> Option<Outside> {
        Some(outside())
    }

    fn text_slot(&self, _session: Option<&SessionEntry>) -> Option<TextSlot> {
        None
    }

    /// 候选跟着草稿重算：token 不再是前缀或没有候选就收起。
    /// 落地页没有会话，命令补全照样按草稿重算
    fn sync(&mut self, cx: &SyncCx<'_>) -> bool {
        let Some(draft) = cx.draft else {
            return false;
        };
        refresh(
            self,
            draft,
            cx.session,
            &cx.app.dir_skills.skills,
            &cx.app.resolved,
            cx.kernels,
        )
    }

    /// 文件补全的查询跟着草稿走；命令补全在本地重算
    fn completion_query(&self, draft: &Editor) -> Option<String> {
        if !self.file_mode {
            return None;
        }
        let anchor = token_anchor(draft.text(), draft.caret());
        let query = draft.text()[anchor..].trim_start().to_owned();
        (!query.is_empty()).then_some(query)
    }

    fn claims(&self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc
            | KeyCode::Enter
            | KeyCode::Tab
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Delete
            | KeyCode::Backspace => true,
            KeyCode::Char(_) => !key.modifiers.ctrl && !key.modifiers.alt,
            _ => false,
        }
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        vec![
            Entry::new(
                vec![bare(KeyCode::Up), bare(KeyCode::Down)],
                t("shortcut.move").to_owned(),
            ),
            Entry::new(
                vec![bare(KeyCode::Tab), bare(KeyCode::Enter)],
                t("shortcut.adopt").to_owned(),
            ),
            Entry::key(KeyCode::Esc, t("shortcut.close").to_owned()),
            note(t("shortcut.filter").to_owned()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use tui_model::CapabilitySet;

    use super::*;

    /// 测试夹具：补齐硬前置后解析；阻断用例直接构造 `ResolvedCapabilities`
    fn fixture(capabilities: CapabilitySet) -> ResolvedCapabilities {
        ResolvedCapabilities::resolve(&capabilities.with_hard_deps())
    }

    fn typed(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.insert_text(text);
        editor
    }

    fn names(items: &[CompletionItemView]) -> Vec<&str> {
        items.iter().map(|item| item.value.as_str()).collect()
    }

    /// 启动配置为空时 `/kernel` 不出现；有启动组时作为动态命令参与匹配
    #[test]
    fn the_kernel_command_needs_startup_groups() {
        let kernels = [KernelEntry {
            id: "work".to_owned(),
            description: Some("工作环境".to_owned()),
        }];
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/ker"),
            &kernels,
        );
        assert_eq!(names(&items), ["/kernel"]);
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/ker"),
            &[],
        );
        assert!(items.is_empty(), "{:?}", names(&items));
    }

    /// 落地页没有会话：压缩这类只能作用于会话历史的命令不出现
    #[test]
    fn a_host_without_a_session_drops_session_commands() {
        let caps = CapabilitySet::new()
            .with(caps::MODELS_SWITCH)
            .with(caps::AGENTS_LIST)
            .with(caps::SESSIONS_COMPACT);
        let items = command_items(&fixture(caps), None, &[], &typed("/"), &[]);
        let names = names(&items);
        assert!(names.contains(&"/editor"), "{names:?}");
        assert!(names.contains(&"/model"), "{names:?}");
        assert!(!names.contains(&"/compact"), "{names:?}");
        assert!(!names.contains(&"/trace"), "{names:?}");
    }

    /// 轨迹和压缩不同：只要带着会话，不看能力位
    #[test]
    fn the_trace_command_needs_a_session() {
        assert!(Need::HasSession.met(&fixture(CapabilitySet::new()), true));
        assert!(!Need::HasSession.met(&fixture(CapabilitySet::new()), false));
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/trac"),
            &[],
        );
        assert!(items.is_empty(), "{:?}", names(&items));
    }

    /// 注入走提示词通道：会话里要能发；落地页要能新建一个收信人
    #[test]
    fn the_capability_command_needs_a_recipient_that_can_prompt() {
        let send = CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::PROMPT_SEND);
        let create = send.clone().with(caps::SESSIONS_CREATE);
        assert!(Need::SendPrompt.met(&fixture(send.clone()), true));
        assert!(!Need::SendPrompt.met(&fixture(send.clone()), false));
        assert!(Need::SendPrompt.met(&fixture(create.clone()), false));
        assert!(
            !Need::SendPrompt.met(&fixture(CapabilitySet::new().with(caps::CHAT_STREAM)), true),
            "没有 prompt.send 就发不出注入"
        );
        let items = command_items(&fixture(send), None, &[], &typed("/rik"), &[]);
        assert!(items.is_empty(), "{:?}", names(&items));
        let items = command_items(&fixture(create), None, &[], &typed("/rik"), &[]);
        assert_eq!(names(&items), ["/rikkatui"]);
    }

    /// 落地页的 `/goal` 只剩设定形态：能建会话，也要能设定；会话里仍只看快照
    #[test]
    fn the_goal_command_needs_control_and_a_new_session_on_the_launchpad() {
        let set = CapabilitySet::new()
            .with(caps::GOAL_STATE)
            .with(caps::GOAL_CONTROL)
            .with(caps::SESSIONS_CREATE);
        assert!(Need::Goal.met(&fixture(set.clone()), false));
        let no_create = CapabilitySet::new()
            .with(caps::GOAL_STATE)
            .with(caps::GOAL_CONTROL);
        assert!(!Need::Goal.met(&fixture(no_create), false));
        assert!(
            Need::Goal.met(&fixture(CapabilitySet::new().with(caps::GOAL_STATE)), true),
            "会话里看状态只要求 goal.state"
        );
        assert!(
            !Need::Goal.met(&fixture(CapabilitySet::new().with(caps::GOAL_STATE)), false),
            "只有快照能力时落地页没有可看的对象"
        );

        let items = command_items(&fixture(set.clone()), None, &[], &typed("/go"), &[]);
        assert_eq!(names(&items), ["/goal"]);
        assert_eq!(
            items[0].detail.as_deref(),
            Some(t("completion.goal_start")),
            "落地页的说明要写设定形态"
        );
        let items = command_items(&fixture(set), None, &[], &typed("/goal"), &[]);
        assert_eq!(
            items[0].detail.as_deref(),
            Some(t("completion.goal_start")),
            "查询态也保留设定说明"
        );
    }

    /// 能力位没报的命令也不出现：前提只有一条规则，不另设黑名单
    #[test]
    fn a_missing_capability_hides_its_command() {
        let items = command_items(&fixture(CapabilitySet::new()), None, &[], &typed("/"), &[]);
        let names = names(&items);
        assert!(names.contains(&"/help"), "{names:?}");
        assert!(!names.contains(&"/model"), "{names:?}");
        assert!(!names.contains(&"/agents"), "{names:?}");
    }

    /// 管理面命令按能力出现：供应商目录或模型编辑任一可用
    #[test]
    fn the_provide_command_needs_management_support() {
        let providers = fixture(CapabilitySet::new().with(caps::PROVIDERS_LIST));
        let items = command_items(&providers, None, &[], &typed("/pro"), &[]);
        assert_eq!(names(&items), ["/provide"]);

        let models = fixture(CapabilitySet::new().with(caps::MODELS_EDIT));
        let items = command_items(&models, None, &[], &typed("/pro"), &[]);
        assert_eq!(names(&items), ["/provide"]);

        let bare = fixture(CapabilitySet::new());
        let items = command_items(&bare, None, &[], &typed("/pro"), &[]);
        assert!(items.is_empty(), "{:?}", names(&items));
    }

    #[test]
    fn the_typed_prefix_filters_the_candidates() {
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/se"),
            &[],
        );
        assert_eq!(names(&items), ["/settings", "/sessions"]);
    }

    /// 前缀命中排在“末尾碰巧有个 s”的候选前面
    #[test]
    fn a_word_prefix_outranks_scattered_matches() {
        let items = command_items(
            &fixture(CapabilitySet::new().with(caps::AGENTS_LIST)),
            None,
            &[],
            &typed("/s"),
            &[],
        );
        let names = names(&items);
        assert_eq!(names[..2], ["/settings", "/sessions"], "{names:?}");
        assert!(names.contains(&"/files"), "{names:?}");
        assert!(names.contains(&"/agents"), "{names:?}");
    }

    #[test]
    fn a_subsequence_reaches_a_command_name() {
        let items = command_items(
            &fixture(CapabilitySet::new().with(caps::MODELS_SWITCH)),
            None,
            &[],
            &typed("/mdl"),
            &[],
        );
        assert_eq!(names(&items), ["/model"]);
    }

    #[test]
    fn matching_ignores_case() {
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/HE"),
            &[],
        );
        assert_eq!(names(&items), ["/help"]);
    }

    /// 子序列不是编辑距离：顺序错了就不算命中
    #[test]
    fn a_transposed_word_is_not_a_match() {
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/modles"),
            &[],
        );
        assert!(items.is_empty(), "{:?}", names(&items));
    }

    /// 别名参与匹配，但列表里只出现主名
    #[test]
    fn an_alias_is_searchable_without_its_own_row() {
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/ex"),
            &[],
        );
        assert_eq!(names(&items), ["/quit"]);
    }

    /// 描述能兜底找回命令：`/退` 命中 `/quit` 的“退出”
    #[test]
    fn the_description_is_a_fallback_key() {
        let items = command_items(
            &fixture(CapabilitySet::new()),
            None,
            &[],
            &typed("/退"),
            &[],
        );
        assert_eq!(names(&items), ["/quit"]);
    }

    /// 名字命中哪怕分数更低，也排在描述命中前面
    #[test]
    fn a_name_hit_outranks_a_description_hit() {
        let name = item_rank("ab", "axb", &[], Some("ab")).expect("name hit");
        let detail = item_rank("ab", "zzz", &[], Some("ab")).expect("detail hit");
        assert_eq!(name.tier, NAME_TIER);
        assert_eq!(detail.tier, DETAIL_TIER);
        assert!(name.score < detail.score, "档次优先于分数");
    }

    /// 空查询保持表里的顺序，敲 `/` 时不做排序
    #[test]
    fn an_empty_query_keeps_the_declared_order() {
        let items = command_items(&fixture(CapabilitySet::new()), None, &[], &typed("/"), &[]);
        #[cfg_attr(not(feature = "vim"), allow(unused_mut))]
        let mut expected = vec![
            "/help",
            "/settings",
            "/sessions",
            "/files",
            "/doctor",
            "/editor",
            "/quit",
            "/new",
        ];
        #[cfg(feature = "vim")]
        expected.push("/vim");
        assert_eq!(names(&items), expected);
    }

    fn skill_session(skills: Vec<tui_model::SkillSpec>) -> tui_shell::SessionTable {
        let mut table = tui_shell::SessionTable::default();
        let meta = tui_model::SessionMeta {
            id: tui_model::SessionId::new("s-1"),
            title: "s-1".to_owned(),
            cwd: None,
            status: tui_model::SessionStatus::Idle,
            updated_at_ms: 0,
            model: None,
            agent: None,
            effort: None,
            permission: None,
        };
        table
            .upsert_with(meta, tui_shell::Retention::Summary)
            .skills = skills;
        table
    }

    fn skills() -> Vec<tui_model::SkillSpec> {
        vec![
            tui_model::SkillSpec {
                name: "review".to_owned(),
                description: "按清单过一遍改动".to_owned(),
                when_to_use: Some("提交前".to_owned()),
                ..Default::default()
            },
            tui_model::SkillSpec {
                name: "docs".to_owned(),
                description: "整理文档".to_owned(),
                ..Default::default()
            },
        ]
    }

    fn skill_names(items: &[CompletionItemView]) -> Vec<&str> {
        items.iter().map(|item| item.value.as_str()).collect()
    }

    /// 冒号后只列技能；名字与说明都进候选，`when_to_use` 追加在说明后
    #[test]
    fn the_second_stage_lists_only_skills() {
        let table = skill_session(skills());
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);
        let items = command_items(&fixture(caps), session, &[], &typed("/skill:"), &[]);
        assert_eq!(skill_names(&items), ["/skill:review", "/skill:docs"]);
        assert_eq!(
            items[0].detail.as_deref(),
            Some("按清单过一遍改动 · 提交前")
        );
    }

    #[test]
    fn the_typed_skill_name_filters_the_second_stage() {
        let table = skill_session(skills());
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);
        let items = command_items(&fixture(caps), session, &[], &typed("/skill:rev"), &[]);
        assert_eq!(skill_names(&items), ["/skill:review"]);
    }

    /// 技能名（别名）的前缀把 `/skill:<name>` 指回第一段，别名本身仍不占行
    #[test]
    fn a_skill_prefix_points_at_its_canonical_command() {
        let mut skills = skills();
        skills.push(tui_model::SkillSpec {
            name: "download-by-mirror".to_owned(),
            description: "从镜像下载资源".to_owned(),
            ..Default::default()
        });
        let table = skill_session(skills);
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);
        let items = command_items(&fixture(caps.clone()), session, &[], &typed("/down"), &[]);
        assert_eq!(skill_names(&items), ["/skill:download-by-mirror"]);
        let items = command_items(&fixture(caps), session, &[], &typed("/review"), &[]);
        assert_eq!(skill_names(&items), ["/skill:review"]);
    }

    /// 被适配器命令占着的名字不注册别名，但要在第二段说明里讲清楚
    #[test]
    fn a_taken_alias_is_explained_in_the_second_stage() {
        let mut skills = skills();
        skills.push(tui_model::SkillSpec {
            name: "mock.todo".to_owned(),
            description: "刷新待办".to_owned(),
            ..Default::default()
        });
        let table = skill_session(skills);
        let entry = table.get(&tui_model::SessionId::new("s-1")).unwrap();
        // 直接把会话里的命令目录填成同名的适配器命令
        let mut table = skill_session(entry.skills.clone());
        table
            .get_mut(&tui_model::SessionId::new("s-1"))
            .unwrap()
            .commands = vec![tui_model::CommandSpec {
            name: "mock.todo".to_owned(),
            description: String::new(),
            args_hint: None,
        }];
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);

        let listed = command_items(&fixture(caps.clone()), session, &[], &typed("/"), &[]);
        let first = skill_names(&listed);
        assert!(!first.contains(&"/mock.todo"), "{first:?}");

        let items = command_items(&fixture(caps), session, &[], &typed("/skill:mock"), &[]);
        let detail = items[0].detail.as_deref().expect("detail");
        assert!(
            detail.ends_with(&tf(
                "completion.skill_alias_taken",
                &[("name", "mock.todo")]
            )),
            "{detail}"
        );
    }

    /// 第一段只露一行 `/skill:`；没有技能目录就一行都不露，第二段也整段为空
    #[test]
    fn the_namespace_row_shows_one_line_and_needs_the_catalog() {
        let table = skill_session(Vec::new());
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);
        let items = command_items(&fixture(caps), session, &[], &typed("/"), &[]);
        assert_eq!(skill_names(&items).last(), Some(&"/skill:"));

        let without = command_items(
            &fixture(CapabilitySet::new()),
            session,
            &[],
            &typed("/"),
            &[],
        );
        assert!(!skill_names(&without).contains(&"/skill:"));

        let blocked = command_items(
            &fixture(CapabilitySet::new()),
            session,
            &[],
            &typed("/skill:"),
            &[],
        );
        assert!(blocked.is_empty(), "{:?}", skill_names(&blocked));
    }

    /// 敲进去的已经等于候选：回车交给发送，不再采纳一次
    #[test]
    fn an_exact_candidate_submits_instead_of_adopting() {
        let mut draft = typed("/help");
        let mut overlay = open_commands(&draft, &fixture(CapabilitySet::new()), None, &[], &[])
            .expect("help candidate");
        let mut outcome = PopupOutcome::default();
        apply_completion(&mut draft, &mut overlay, &mut outcome);
        assert!(outcome.submit, "已经敲全的命令应该直接发送");
        assert!(outcome.close);
        assert_eq!(draft.text(), "/help");

        // 裸 `/skill` 也是一条完整命令：命名空间行只比它多一个冒号，同样直接发送
        let table = skill_session(Vec::new());
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);
        let mut draft = typed("/skill");
        let mut overlay =
            open_commands(&draft, &fixture(caps), session, &[], &[]).expect("namespace row");
        let index = overlay
            .items
            .iter()
            .position(|item| item.value == "/skill:")
            .expect("namespace row");
        overlay.cursor.select(index, overlay.items.len());
        let mut outcome = PopupOutcome::default();
        apply_completion(&mut draft, &mut overlay, &mut outcome);
        assert!(outcome.submit, "裸 `/skill` 应该直接列举");
        assert!(outcome.close);
        assert_eq!(draft.text(), "/skill");
    }

    /// 采纳命名空间入口后列表不收起：冒号后面还有第二段要选
    #[test]
    fn adopting_the_namespace_keeps_the_list_open() {
        let table = skill_session(skills());
        let session = table.get(&tui_model::SessionId::new("s-1"));
        let caps = CapabilitySet::new()
            .with(caps::SKILLS_INVOKE)
            .with(caps::SKILLS_LIST);
        let mut draft = typed("/sk");
        let mut overlay =
            open_commands(&draft, &fixture(caps), session, &[], &[]).expect("candidates");
        let index = overlay
            .items
            .iter()
            .position(|item| item.value == "/skill:")
            .expect("namespace row");
        overlay.cursor.select(index, overlay.items.len());
        let mut outcome = PopupOutcome::default();
        apply_completion(&mut draft, &mut overlay, &mut outcome);
        assert_eq!(draft.text(), "/skill:");
        assert!(!outcome.close, "第二段还没选完，列表要留着");

        // 普通命令照旧收起
        let mut draft = typed("/he");
        let mut overlay = open_commands(&draft, &fixture(CapabilitySet::new()), None, &[], &[])
            .expect("help candidate");
        let mut outcome = PopupOutcome::default();
        apply_completion(&mut draft, &mut overlay, &mut outcome);
        assert!(outcome.close);
    }

    /// 表里每个名字都得有动作，否则就是列出来按不动的假入口
    #[test]
    fn every_listed_command_resolves_to_an_action() {
        let session = tui_model::SessionId::new("s-1");
        for (name, _, _) in SHELL_COMMANDS {
            assert!(
                crate::reserved_command(name, Some(&session), tui_model::PromptDelivery::Steer)
                    .is_some(),
                "{name} 列在候选里却没有动作"
            );
        }
        for (alias, canonical) in tui_shell::COMMAND_ALIASES {
            assert!(
                SHELL_COMMANDS.iter().any(|(name, _, _)| name == canonical),
                "{alias} 指向的主名 {canonical} 不在候选表里"
            );
            assert!(
                crate::reserved_command(alias, Some(&session), tui_model::PromptDelivery::Steer)
                    .is_some(),
                "{alias} 是别名却没有动作"
            );
        }
    }
}
