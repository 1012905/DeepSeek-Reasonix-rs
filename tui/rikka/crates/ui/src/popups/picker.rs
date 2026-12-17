//! 模型/代理/思考等级选择器：屏幕级窗口，落地页与对话屏共用

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_model::{SessionId, caps};
use tui_render::{Constraint, Direction, Node, Rect, StackNode, Style, TextPoint, TextSpan};
use tui_shell::Action;
use tui_shell::{AppState, SessionEntry};

use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, SyncCx};
use crate::i18n::t;
use crate::shortcuts::{Entry, note};
use rikka_tui::button::{Item, Primary};
use rikka_tui::list::{ListCursor, hover_row, row_index};
use rikka_tui::select::SelectRow;
use rikka_tui::surface::{
    Anchor, Extent, Footer, Shell, Title, fit, inner_width, list_row, place, push_line,
    selectable_row, shell, strip_break, text_row,
};
use rikka_tui::theme::Theme;

const PICKER_CLOSE: &str = "picker:close";
/// 底栏主操作：与 Enter 同一条路，点它等于确认当前选中
const PICKER_CONFIRM: &str = "picker:confirm";
/// 面板除条目外的固定占高：上下边框、搜索行与两行底栏
const CHROME_ROWS: u16 = 5;
/// 可见正文最多几行；吸顶的组头也占这里的行
const VISIBLE_ROWS: usize = 12;

/// 一类选择器的静态形态：面板遮罩、行命中前缀、可选文字区域与三条文案。
/// 命中与遮罩都是 `'static` 切片，`outside` 直接借用，不再为每种目录各写一份常量
struct KindSpec {
    hits: &'static [&'static str],
    prefixes: &'static [&'static str],
    surfaces: &'static [&'static str],
    title: &'static str,
    loading: &'static str,
    empty: &'static str,
}

impl KindSpec {
    fn panel(&self) -> &'static str {
        self.hits[0]
    }

    fn prefix(&self) -> &'static str {
        self.prefixes[0]
    }

    fn surface(&self) -> &'static str {
        self.surfaces[0]
    }

    fn outside(&self) -> Outside {
        Outside {
            hits: self.hits,
            prefixes: self.prefixes,
            surfaces: self.surfaces,
        }
    }
}

const MODEL_KIND: KindSpec = KindSpec {
    hits: &["model-panel", PICKER_CLOSE, PICKER_CONFIRM],
    prefixes: &["model:"],
    surfaces: &["overlay-model"],
    title: "model.title",
    loading: "model.loading",
    empty: "model.empty",
};

const AGENT_KIND: KindSpec = KindSpec {
    hits: &["agent-panel", PICKER_CLOSE, PICKER_CONFIRM],
    prefixes: &["agent:"],
    surfaces: &["overlay-agents"],
    title: "agents.title",
    loading: "agents.loading",
    empty: "agents.empty",
};

const PERMISSION_KIND: KindSpec = KindSpec {
    hits: &["permission-panel", PICKER_CLOSE, PICKER_CONFIRM],
    prefixes: &["permission:"],
    surfaces: &["overlay-permission"],
    title: "permission.title",
    loading: "permission.loading",
    empty: "permission.empty",
};

const EFFORT_KIND: KindSpec = KindSpec {
    hits: &["effort-panel", PICKER_CLOSE, PICKER_CONFIRM],
    prefixes: &["effort:"],
    surfaces: &["overlay-effort"],
    title: "effort.title",
    loading: "effort.loading",
    empty: "effort.empty",
};

/// Screen-level picker for models, agents and thinking levels. `session` is `None`
/// on the landing page, where the choice only feeds the next `session.create`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Model,
    Agent,
    Permission,
    Effort,
}

impl PickerKind {
    fn spec(self) -> &'static KindSpec {
        match self {
            Self::Model => &MODEL_KIND,
            Self::Agent => &AGENT_KIND,
            Self::Permission => &PERMISSION_KIND,
            Self::Effort => &EFFORT_KIND,
        }
    }

    /// Whether the picker can act here: switching an attached session needs the
    /// switch capability; the landing page only stores a pending choice.
    pub fn available(self, app: &AppState, attached: bool) -> bool {
        match self {
            Self::Model => {
                app.has(caps::MODELS_LIST) && (!attached || app.has(caps::MODELS_SWITCH))
            }
            Self::Agent => {
                app.has(caps::AGENTS_LIST) && (!attached || app.has(caps::AGENTS_SWITCH))
            }
            // 权限档位只属于已附着的会话，落地页没有可选对象
            Self::Permission => attached && app.has(caps::INTERACTION_PERMISSION),
            Self::Effort => app.has(caps::MODELS_EFFORT),
        }
    }

    fn loading_flag(self, app: &AppState) -> bool {
        match self {
            Self::Model | Self::Effort => app.models_loading,
            Self::Agent => app.agents_loading,
            Self::Permission => false,
        }
    }

    pub(crate) fn outside(self) -> Outside {
        self.spec().outside()
    }
}

/// One catalog row; models, agents and effort levels flatten into this shape.
#[derive(Debug, Clone, Copy)]
struct PickerRow<'a> {
    id: &'a str,
    label: &'a str,
    description: Option<&'a str>,
    /// 模型所属供应商；有值时按供应商分节，模型行不再重复供应商
    provider: Option<&'a str>,
    /// 目录没有“当前”时预选的那一项：模型与 agent 看目录默认，等级看默认档
    is_default: bool,
}

impl PickerRow<'_> {
    fn matches(&self, needle: &str) -> bool {
        // 目录 id 可能带供应商前缀（`provider/model`）：去掉它，
        // 过滤只认模型自己，供应商名不把整组拉进来
        let id = self
            .provider
            .and_then(|provider| self.id.strip_prefix(provider))
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(self.id);
        rikka_tui::text::contains_lower(id, needle)
            || rikka_tui::text::contains_lower(self.label, needle)
            || self
                .description
                .is_some_and(|description| rikka_tui::text::contains_lower(description, needle))
    }
}

#[derive(Debug, Clone)]
pub struct PickerOverlay {
    pub kind: PickerKind,
    pub session: Option<SessionId>,
    /// 选中项与悬停；窗口由 `window`/`follow`/`budget` 按行算，组头也占行，
    /// `ListCursor` 的条目窗口在这里不适用
    pub cursor: ListCursor,
    pub filter: String,
    pub current: Option<String>,
    /// 思考等级所属的模型；只有 `Effort` 用得上，其余种类为空
    pub model: Option<String>,
    /// 组头占行，窗口按行算：`follow` 时由选中项重新对齐，滚轮脱钩后停在 `window`
    window: usize,
    follow: bool,
    /// 上次排版给正文窗口的行预算；吸顶组头占的行已经从这里扣掉
    budget: usize,
}

impl PickerOverlay {
    pub fn new(
        kind: PickerKind,
        session: Option<SessionId>,
        current: Option<String>,
        model: Option<String>,
        app: &AppState,
        query: String,
    ) -> Self {
        let filter = query.trim().to_owned();
        let mut overlay = Self {
            kind,
            session,
            cursor: ListCursor::default(),
            filter,
            current,
            model,
            window: 0,
            follow: true,
            budget: VISIBLE_ROWS,
        };
        let items = rows(app, &overlay);
        let selected = overlay
            .current
            .as_ref()
            .and_then(|id| items.iter().position(|item| item.id == id))
            .or_else(|| items.iter().position(|item| item.is_default))
            .unwrap_or(0);
        overlay.cursor.select(selected, items.len());
        overlay
    }

    /// 滚轮只有落在面板上才归列表；面板外滚下层正文
    pub fn owns_scroll(&self, target: Option<&str>) -> bool {
        let spec = self.kind.spec();
        target.is_some_and(|id| id == spec.panel() || id.starts_with(spec.prefix()))
    }
}

#[derive(Debug, Default)]
pub struct PickerOutcome {
    pub apply: Option<String>,
    pub close: bool,
}

/// 当前目录摊平成行：模型按供应商分节，agent 与思考等级平铺
fn rows<'a>(app: &'a AppState, picker: &PickerOverlay) -> Vec<PickerRow<'a>> {
    let needle = picker.filter.trim().to_lowercase();
    let mut rows: Vec<PickerRow<'a>> = match picker.kind {
        PickerKind::Model => app
            .models
            .iter()
            .map(|model| PickerRow {
                id: &model.id,
                label: &model.label,
                description: model.description.as_deref(),
                provider: model.provider.as_deref(),
                is_default: model.is_default,
            })
            .collect(),
        PickerKind::Agent => app
            .agents
            .iter()
            .map(|agent| PickerRow {
                id: &agent.id,
                label: &agent.label,
                description: agent.description.as_deref(),
                provider: None,
                is_default: agent.is_default,
            })
            .collect(),
        PickerKind::Permission => permissions(app, picker),
        PickerKind::Effort => efforts(app, picker),
    };
    rows.retain(|row| row.matches(&needle));
    if picker.kind == PickerKind::Model {
        rows = by_provider(rows);
    }
    rows
}

/// 同一个供应商的模型收进一节，节序与节内顺序都取目录第一次出现的次序；
/// 没有供应商的行没有组头，排在最前
fn by_provider<'a>(rows: Vec<PickerRow<'a>>) -> Vec<PickerRow<'a>> {
    let mut sections: Vec<(Option<&'a str>, Vec<PickerRow<'a>>)> = Vec::new();
    for row in rows {
        match sections
            .iter_mut()
            .find(|(provider, _)| *provider == row.provider)
        {
            Some((_, section)) => section.push(row),
            None => sections.push((row.provider, vec![row])),
        }
    }
    // 没有供应商的行出不了组头，统一放最前；留在原处会接在别的供应商节后面，
    // 看起来像那一家的模型
    sections.sort_by_key(|(provider, _)| provider.is_some());
    sections
        .into_iter()
        .flat_map(|(_, section)| section)
        .collect()
}

/// 选择器的一行：供应商组头不参与选中，条目按目录下标回指
#[derive(Debug, Clone, Copy)]
enum PickerLine<'a> {
    Group(&'a str),
    Item(usize),
}

fn lines<'a>(items: &[PickerRow<'a>], kind: PickerKind) -> Vec<PickerLine<'a>> {
    let mut lines = Vec::with_capacity(items.len());
    let mut section: Option<&str> = None;
    for (index, item) in items.iter().enumerate() {
        if kind == PickerKind::Model {
            match item.provider {
                Some(provider) if section != Some(provider) => {
                    lines.push(PickerLine::Group(provider));
                    section = Some(provider);
                }
                Some(_) => {}
                None => section = None,
            }
        }
        lines.push(PickerLine::Item(index));
    }
    lines
}

fn line_of(lines: &[PickerLine<'_>], item: usize) -> Option<usize> {
    lines
        .iter()
        .position(|line| matches!(line, PickerLine::Item(index) if *index == item))
}

/// 选中项所在节的起点：组头那一行，没有组头时就是首条
fn section_start(lines: &[PickerLine<'_>], line: usize) -> usize {
    let mut start = line;
    while start > 0 {
        match lines[start - 1] {
            PickerLine::Item(_) => start -= 1,
            PickerLine::Group(_) => return start - 1,
        }
    }
    start
}

/// 窗口首行落在节中间时，把这一节的组头吸在顶上
fn sticky_at<'a>(lines: &[PickerLine<'a>], start: usize) -> Option<&'a str> {
    match lines.get(start) {
        Some(PickerLine::Item(_)) => {}
        _ => return None,
    }
    let section = section_start(lines, start);
    match lines.get(section) {
        Some(PickerLine::Group(provider)) if section < start => Some(*provider),
        _ => None,
    }
}

/// 选中项的落点：整节放得下就连组头一起亮出来，否则占满窗口最后一行
fn start_for_selection(lines: &[PickerLine<'_>], selected: usize, budget: usize) -> usize {
    let budget = budget.max(1);
    let max = lines.len().saturating_sub(budget);
    let line = line_of(lines, selected).unwrap_or(0);
    let section = section_start(lines, line);
    let start = if line.saturating_sub(section) < budget {
        section
    } else {
        line.saturating_sub(budget - 1)
    };
    start.min(max)
}

fn window_start(picker: &PickerOverlay, lines: &[PickerLine<'_>]) -> usize {
    let max = lines.len().saturating_sub(picker.budget.max(1));
    if picker.follow {
        start_for_selection(lines, picker.cursor.selected(), picker.budget)
    } else {
        picker.window.min(max)
    }
}

/// 指针下的条目随窗口平移：旧悬停不在窗口里、新位置落到组头或越界就清掉
fn shifted_hover(
    hover: Option<usize>,
    lines: &[PickerLine<'_>],
    from: usize,
    budget: usize,
    shift: i64,
) -> Option<usize> {
    let line = hover.and_then(|item| line_of(lines, item))?;
    if line < from || line >= from.saturating_add(budget) {
        return None;
    }
    let target = usize::try_from(line as i64 + shift).ok()?;
    match lines.get(target)? {
        PickerLine::Item(index) => Some(*index),
        PickerLine::Group(_) => None,
    }
}

fn permissions<'a>(app: &'a AppState, picker: &PickerOverlay) -> Vec<PickerRow<'a>> {
    let Some(session) = picker.session.as_ref() else {
        return Vec::new();
    };
    let Some(entry) = app.sessions.get(session) else {
        return Vec::new();
    };
    let Some(permission) = entry.meta.permission.as_ref() else {
        return Vec::new();
    };
    permission
        .modes
        .iter()
        .map(|mode| PickerRow {
            id: &mode.id,
            label: crate::i18n::permission_label(&mode.id, &mode.label),
            description: mode.description.as_deref(),
            provider: None,
            is_default: false,
        })
        .collect()
}

fn efforts<'a>(app: &'a AppState, picker: &PickerOverlay) -> Vec<PickerRow<'a>> {
    // 目录晚到时落地页还没记下模型：按目录默认项列档位，别把已经打开的浮层定死在空列表
    let model = match picker.model.as_deref() {
        Some(model) => Some(model),
        None if picker.session.is_none() => app
            .models
            .iter()
            .find(|entry| entry.is_default)
            .map(|entry| entry.id.as_str()),
        None => None,
    };
    let Some(levels) = model
        .and_then(|id| app.models.iter().find(|entry| entry.id == id))
        .map(|entry| entry.efforts.as_slice())
    else {
        return Vec::new();
    };
    levels
        .iter()
        .map(|id| PickerRow {
            id,
            label: crate::i18n::effort_label(id),
            description: None,
            provider: None,
            is_default: id == tui_model::DEFAULT_EFFORT,
        })
        .collect()
}

pub fn clamp_picker(picker: &mut PickerOverlay, app: &AppState) {
    let count = rows(app, picker).len();
    picker.cursor.clamp(count);
}

pub fn handle_picker(
    picker: &mut PickerOverlay,
    app: &AppState,
    effect: &crate::Effect,
) -> PickerOutcome {
    let mut outcome = PickerOutcome::default();
    match effect {
        crate::Effect::Action(Action::Escape) => {
            outcome.close = true;
        }
        crate::Effect::Action(Action::SendPrompt) => {
            apply_picker(picker, app, &mut outcome);
        }
        crate::Effect::Action(Action::ScrollUp) => scroll_picker(picker, app, -1),
        crate::Effect::Action(Action::ScrollDown) => scroll_picker(picker, app, 1),
        crate::Effect::Action(Action::PageUp) => move_picker(picker, app, -10),
        crate::Effect::Action(Action::PageDown) => move_picker(picker, app, 10),
        crate::Effect::Action(_) => {}
        crate::Effect::Key(key) => match key.code {
            KeyCode::Esc => {
                outcome.close = true;
            }
            KeyCode::Enter => apply_picker(picker, app, &mut outcome),
            KeyCode::Up => move_picker(picker, app, -1),
            KeyCode::Down => move_picker(picker, app, 1),
            KeyCode::Backspace if !key.modifiers.ctrl && !key.modifiers.alt => {
                picker.filter.pop();
                picker.cursor.reset();
                picker.follow = true;
                picker.window = 0;
            }
            KeyCode::Char(ch) if !key.modifiers.ctrl && !key.modifiers.alt => {
                picker.filter.push(ch);
                picker.cursor.reset();
                picker.follow = true;
                picker.window = 0;
            }
            _ => {}
        },
        // 点条目：单击落实选中并确认；点关闭按钮收起。点在面板留白与别处
        // 已由 `outside` 统一判定，这里只剩自己的命中区
        crate::Effect::Hit { id, .. } => {
            let prefix = picker.kind.spec().prefix();
            if id == PICKER_CLOSE {
                outcome.close = true;
            } else if id == PICKER_CONFIRM {
                apply_picker(picker, app, &mut outcome);
            } else {
                // 长度与取项共用同一份过滤结果，一次点击只扫一遍目录；
                // 点中的行在眼前，窗口保持原地
                let items = rows(app, picker);
                let lines = lines(&items, picker.kind);
                let start = window_start(picker, &lines);
                if let Some(index) = row_index(id, prefix, items.len()) {
                    picker.cursor.select(index, items.len());
                    picker.follow = false;
                    picker.window = start;
                    apply_picker_items(picker, &items, &mut outcome);
                }
            }
        }
        crate::Effect::Paste(paste) => {
            picker
                .filter
                .push_str(&paste.text.replace(['\r', '\n'], " "));
            picker.cursor.reset();
            picker.follow = true;
            picker.window = 0;
        }
        // 只有落在面板上的滚轮会送到这里：滚窗口，选中项不动
        crate::Effect::Scroll { lines, .. } => scroll_picker(picker, app, lines.signum()),
        crate::Effect::Hover(target) => {
            let count = rows(app, picker).len();
            let hover = hover_row(target.as_deref(), picker.kind.spec().prefix(), count);
            picker.cursor.set_hover(hover, count);
        }
        crate::Effect::Caret { .. }
        | crate::Effect::CopyText(_)
        | crate::Effect::CopyRefused(_)
        | crate::Effect::CopyFocus
        | crate::Effect::SelectionChanged
        | crate::Effect::ControlC
        | crate::Effect::Mouse(_)
        | crate::Effect::Press { .. }
        | crate::Effect::Drag { .. }
        | crate::Effect::SelectionDrag { .. }
        | crate::Effect::Focus(_)
        | crate::Effect::Resize { .. }
        | crate::Effect::DragOver { .. }
        | crate::Effect::Drop { .. }
        | crate::Effect::DragCancel => {}
    }
    outcome
}

fn move_picker(picker: &mut PickerOverlay, app: &AppState, delta: i32) {
    let items = rows(app, picker);
    let len = items.len();
    if len == 0 || delta == 0 {
        return;
    }
    let lines = lines(&items, picker.kind);
    let before = window_start(picker, &lines);
    let hover = picker.cursor.hover();
    let selected = picker.cursor.selected();
    let next = if delta < 0 {
        selected.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        selected.saturating_add(delta as usize).min(len - 1)
    };
    picker.cursor.set_selected(next, len);
    // 键盘把窗口重新挂到选中项上；悬停跟着窗口位移，指针不动
    picker.follow = true;
    let after = window_start(picker, &lines);
    picker.window = after;
    let hover = shifted_hover(
        hover,
        &lines,
        before,
        picker.budget,
        after as i64 - before as i64,
    );
    picker.cursor.set_hover(hover, len);
}

fn scroll_picker(picker: &mut PickerOverlay, app: &AppState, delta: i32) {
    let items = rows(app, picker);
    let len = items.len();
    if len == 0 || delta == 0 {
        return;
    }
    let lines = lines(&items, picker.kind);
    let before = window_start(picker, &lines);
    let max = lines.len().saturating_sub(picker.budget.max(1));
    let next = i32::try_from(before)
        .unwrap_or(i32::MAX)
        .saturating_add(delta)
        .clamp(0, i32::try_from(max).unwrap_or(i32::MAX)) as usize;
    if next == before {
        return;
    }
    let hover = picker.cursor.hover();
    picker.follow = false;
    picker.window = next;
    let hover = shifted_hover(
        hover,
        &lines,
        before,
        picker.budget,
        next as i64 - before as i64,
    );
    picker.cursor.set_hover(hover, len);
}

fn apply_picker(picker: &mut PickerOverlay, app: &AppState, outcome: &mut PickerOutcome) {
    let items = rows(app, picker);
    apply_picker_items(picker, &items, outcome);
}

fn apply_picker_items(
    picker: &mut PickerOverlay,
    items: &[PickerRow<'_>],
    outcome: &mut PickerOutcome,
) {
    let index = picker.cursor.selected();
    let Some(entry) = items.get(index) else {
        return;
    };
    outcome.apply = Some(entry.id.to_owned());
    outcome.close = true;
}

pub fn compose_picker(
    app: &AppState,
    picker: &mut PickerOverlay,
    content: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Node<'static> {
    let items = rows(app, picker);
    let body_lines = lines(&items, picker.kind);
    // 固定占高之外剩下的才是正文行
    let visible = usize::from(content.height.saturating_sub(CHROME_ROWS)).clamp(1, VISIBLE_ROWS);
    picker.cursor.clamp(items.len());
    // 吸顶的组头占一行正文：先按满行求窗口，会吸顶就把一行让给组头再排一次
    picker.budget = visible;
    let mut start = window_start(picker, &body_lines);
    let mut sticky = sticky_at(&body_lines, start);
    if sticky.is_some() {
        if visible > 1 {
            picker.budget = visible - 1;
            start = window_start(picker, &body_lines);
            sticky = sticky_at(&body_lines, start);
        } else {
            // 正文只剩一行时组头无处安放，让位给条目
            sticky = None;
        }
    }
    picker.window = start;
    let picked = picker.cursor.selected();
    let hovered_row = picker.cursor.hover();
    let empty = body_lines.is_empty();
    let body = if empty {
        1
    } else {
        body_lines.len().min(picker.budget) + usize::from(sticky.is_some())
    };
    let height = u16::try_from(body.saturating_add(usize::from(CHROME_ROWS)))
        .unwrap_or(u16::MAX)
        .min(content.height.max(1));
    let width = content.width.saturating_sub(2).clamp(1, 70);
    let rect = place(Extent { width, height }, Anchor::Center, content, content);
    let inner = inner_width(rect.width);
    let spec = picker.kind.spec();
    let mut search = Vec::new();
    // 搜索行只占一行：提示符退到最淡，输入正文保持原来的灰，下划线铺满内宽
    let label = fit(&format!("  {} ", t("picker.filter")), inner);
    let room = usize::from(inner).saturating_sub(usize::from(rikka_tui::text::width(&label)));
    let mut field = fit(&picker.filter, u16::try_from(room).unwrap_or(u16::MAX));
    let pad = room.saturating_sub(usize::from(rikka_tui::text::width(&field)));
    field.push_str(&" ".repeat(pad));
    search.push(TextSpan::new(
        label,
        theme
            .faint()
            .underline()
            .underline_color(theme.overlay_border),
    ));
    search.push(TextSpan::new(
        field,
        theme
            .dim()
            .underline()
            .underline_color(theme.overlay_border),
    ));
    let surface = spec.surface();
    // 正文按逻辑行分节点：窗口滚动只挪位置，行的可选 id 与文字不跟着重排
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), text_row(search));
    if empty {
        let mut spans = Vec::new();
        push_line(
            &mut spans,
            fit(
                &format!(
                    "  {}",
                    if picker.kind.loading_flag(app) {
                        t(spec.loading)
                    } else {
                        t(spec.empty)
                    }
                ),
                inner,
            ),
            theme.dim(),
            None,
        );
        strip_break(&mut spans);
        stack = stack.child(Constraint::Length(1), text_row(spans));
    } else {
        if let Some(provider) = sticky {
            let section = section_start(&body_lines, start);
            let mut spans = Vec::new();
            push_line(
                &mut spans,
                fit(&format!("  {provider}"), inner),
                theme.dim(),
                None,
            );
            strip_break(&mut spans);
            stack = stack.child(
                Constraint::Length(1),
                selectable_row(
                    surface,
                    format!("{surface}#group:{section}"),
                    section,
                    spans,
                ),
            );
        }
        for (offset, line) in body_lines
            .iter()
            .skip(start)
            .take(picker.budget)
            .enumerate()
        {
            let at = start + offset;
            match line {
                // 供应商是一级标题：暗色、不缩进进条目，也不参与选中与点击
                PickerLine::Group(provider) => {
                    let mut spans = Vec::new();
                    push_line(
                        &mut spans,
                        fit(&format!("  {provider}"), inner),
                        theme.dim(),
                        None,
                    );
                    strip_break(&mut spans);
                    stack = stack.child(
                        Constraint::Length(1),
                        selectable_row(surface, format!("{surface}#group:{at}"), at, spans),
                    );
                }
                PickerLine::Item(index) => {
                    let index = *index;
                    let item = &items[index];
                    let selected = index == picked;
                    let hovered = !selected && hovered_row == Some(index);
                    let current = picker.current.as_deref() == Some(item.id);
                    // 分节的模型只画名字（供应商已做组头），没有供应商的
                    // 目录仍把适配器给的 description 跟在名字后面
                    let text = match (picker.kind, item.provider, item.description) {
                        (PickerKind::Model, Some(_), _) => item.label.to_owned(),
                        (PickerKind::Model, None, Some(description)) => {
                            format!("{} · {description}", item.label)
                        }
                        _ => item.label.to_owned(),
                    };
                    // 当前生效项带实心点，其余行留出同样宽的空位
                    let prefix = if current { "  ● " } else { "    " };
                    let style = if selected {
                        Style::new().fg(theme.text)
                    } else if current {
                        theme.accent()
                    } else {
                        theme.body()
                    };
                    let mut row = SelectRow::new(&text, style).prefix(prefix);
                    if selected {
                        row = row.fill(theme.accent_soft());
                    } else if hovered {
                        row = row.fill(theme.hover());
                    }
                    let spans = vec![row.text_span(inner)];
                    stack = stack.child(
                        Constraint::Length(1),
                        list_row(
                            surface,
                            format!("{surface}#{}", item.id),
                            at,
                            inner,
                            row.fill_style(),
                            Some(format!("{}{index}", picker.kind.spec().prefix())),
                            spans,
                        ),
                    );
                }
            }
        }
    }
    let hints = vec![
        Item::label(t("picker.select")),
        Item::label(t("picker.filter_hint")),
    ];
    let footer =
        Footer::hints(hints).primary(Primary::solid(PICKER_CONFIRM, t("picker.confirm"), theme));
    // 面板自己遮住矩形内的下层；条目命中区比遮罩高一层，点击仍可选中
    shell(
        rect,
        Shell::new(theme.overlay_border())
            .shield(spec.panel())
            .title(Title::new(t(spec.title)).close(PICKER_CLOSE))
            .footer(footer)
            .hover(hover),
        theme,
        Node::Stack(stack),
    )
}

impl Overlay for PickerOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::PICKER
    }

    /// 选择器排在会话窗口之上、确认框之下
    fn rank(&self) -> u8 {
        20
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let result = handle_picker(self, cx.app, effect);
        let mut outcome = PopupOutcome {
            close: result.close,
            ..PopupOutcome::default()
        };
        if let Some(id) = result.apply {
            outcome.picked = Some((self.kind, self.session.clone(), id));
        }
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        Some((
            compose_picker(cx.app, self, cx.layout.content, cx.theme, cx.hover),
            None,
        ))
    }

    fn owns_scroll(&self, target: Option<&str>) -> bool {
        PickerOverlay::owns_scroll(self, target)
    }

    fn outside(&self) -> Option<Outside> {
        Some(self.kind.outside())
    }

    /// 目录或能力位变了：画不出来就收起，否则按新目录夹游标
    fn sync(&mut self, cx: &SyncCx<'_>) -> bool {
        if self.kind.available(cx.app, self.session.is_some()) {
            clamp_picker(self, cx.app);
            false
        } else {
            true
        }
    }

    fn claims(&self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Esc | KeyCode::Enter | KeyCode::Up | KeyCode::Down | KeyCode::Backspace => {
                true
            }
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
            Entry::key(KeyCode::Enter, t("shortcut.confirm").to_owned()),
            Entry::key(KeyCode::Esc, t("shortcut.close").to_owned()),
            note(t("shortcut.filter").to_owned()),
        ]
    }
}
