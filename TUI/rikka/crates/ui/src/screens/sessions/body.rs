//! 版面与拼装：顶部标题与搜索、两行一条的工作区栏、单行会话列表与底栏提示
//!
//! 只拼装，不自绘：每行是一段文本、底色与命中区各一层，焦点条与分隔列
//! 也都是文本层。行与列的位置在 [`Geometry`] 里算一次，滚动与绘制共用

use tui_model::{SessionStatus, caps};
use tui_render::{Align, HitAction, Node, Rect, Style, TextNode, TextSpan, WrapMode};
use tui_shell::Action;
use tui_shell::AppState;

use crate::i18n::{status_key, t};
use rikka_tui::button::{self, Button};
use rikka_tui::entry::TwoLine;
use rikka_tui::node;
use rikka_tui::text;
use rikka_tui::theme::Theme;

use super::items::{Item, Listing, age, selected_id};
use super::{Mode, Pane, SessionsView};

/// 标题与搜索之间至少留这么多列：放不下搜索就整块不画
const TITLE_RESERVE: u16 = 14;
/// 列表内容与分隔列之间空一列：选中条的左边不贴着竖线
const LIST_INSET: u16 = 1;
/// 列表行右侧留给元信息的空列：元信息贴右沿，标题与它之间至少留两列
const META_GAP: u16 = 2;
/// 元信息至少要有这么多列，标题才有可读空间；不够时整段让给标题
const META_MIN_TITLE: u16 = 6;

/// 会话屏的版面：滚动与绘制共用这一份，`page` 不会与可见行数错开
///
/// 只存相对间距；绝对位置由调用方的 `rect` 推出——拼装层拿到的是内容区坐标，
/// 搜索框等根层输入位拿到的是屏内坐标，两者不能共用同一份绝对值
#[derive(Debug, Clone, Copy)]
struct Geometry {
    rail_width: u16,
    /// 列表左沿相对内容矩形左沿的偏移：工作区栏宽 + 分隔列
    list_offset: u16,
    list_width: u16,
    /// 顶部标题行与分隔线各占的行数
    header_rows: u16,
    rule_rows: u16,
    /// 正文（工作区栏与列表）相对内容矩形顶沿的行偏移
    body_top: u16,
    body_height: u16,
    /// 工作区栏的标题行；列表的「新建会话」与它同一行
    rail_header: u16,
    /// 工作区栏除标题外的行数；每条占两行
    rail_rows: u16,
    create_row: u16,
    list_height: u16,
    /// 顶部搜索框宽度；0 表示排不下
    search: u16,
    /// 右侧让给子屏的列数；0 表示这一帧没有子屏
    inset: u16,
    page: usize,
    width: u16,
    height: u16,
}

impl Geometry {
    fn new(width: u16, height: u16, can_create: bool, inset: u16) -> Self {
        let header_rows = u16::from(height >= 3);
        let rule_rows = u16::from(height >= 5);
        let body_top = header_rows + rule_rows;
        let body_height = height.saturating_sub(body_top).saturating_sub(1);
        // 子屏占右侧「子屏宽 + 一列分隔」，标题行与搜索框不跟着让位
        let inner = width.saturating_sub(if inset > 0 { inset + 1 } else { 0 });
        let rail_width = if inner >= 84 && body_height >= 4 {
            (inner * 28 / 100).clamp(22, 34)
        } else {
            0
        };
        let list_offset = rail_width + u16::from(rail_width > 0);
        let list_width = inner.saturating_sub(list_offset);
        let rail_header = u16::from(rail_width > 0);
        let rail_rows = body_height.saturating_sub(rail_header);
        // 新建会话占列表首行：与工作区栏标题对齐，列表本身从下一行起
        let create_row = u16::from(can_create && body_height >= 2);
        let list_height = body_height.saturating_sub(create_row);
        let page = usize::from(list_height).max(1);
        let search = if header_rows > 0 {
            let desired = (width / 3).clamp(18, 36);
            let room = width.saturating_sub(TITLE_RESERVE);
            // 再窄就放不下占位文案，整块不画比画半截强
            if room >= 18 { desired.min(room) } else { 0 }
        } else {
            0
        };
        Self {
            rail_width,
            list_offset,
            list_width,
            header_rows,
            rule_rows,
            body_top,
            body_height,
            rail_header,
            rail_rows,
            create_row,
            list_height,
            search,
            inset,
            page,
            width,
            height,
        }
    }

    /// 列表左沿（相对内容区）
    const fn list_x(&self) -> u16 {
        self.list_offset
    }

    /// 列表首行（相对内容区）
    const fn list_top(&self) -> u16 {
        self.body_top.saturating_add(self.create_row)
    }

    /// 工作区可见条数：名称与路径两行一条
    const fn rail_items(&self) -> u16 {
        self.rail_rows / 2
    }

    /// 搜索框左沿（相对内容区）
    const fn search_x(&self) -> u16 {
        self.width.saturating_sub(self.search)
    }

    /// 子屏槽位（相对内容区）：分隔列右侧、与正文同高的一段
    fn slot(&self) -> Option<Rect> {
        (self.inset > 0).then(|| {
            Rect::new(
                self.width.saturating_sub(self.inset),
                self.body_top,
                self.inset,
                self.body_height,
            )
        })
    }
}

pub struct SessionsPaint {
    listing: Listing,
    state: Snapshot,
    geometry: Geometry,
    theme: Theme,
    /// 非焦点列：底栏提示行退一档
    faint: bool,
}

/// 拼装之外还要铺输入位的两块矩形：搜索框与重命名行
pub struct Chrome {
    pub search: Option<Rect>,
    pub rename: Option<Rect>,
    /// 子屏槽位：有子屏时交给列合成落位
    pub slot: Option<Rect>,
}

struct Snapshot {
    selected: usize,
    hover: Option<usize>,
    group_hover: Option<usize>,
    /// 工作区窗口起点：键盘跟选中行，滚轮滚开后停在自己那里
    rail_start: usize,
    /// 底栏按钮的悬停命中 id
    button_hover: Option<String>,
    focus: Pane,
    /// 搜索词是否拿着键盘：拿着时光标与过滤提示都算它的
    search: bool,
    mode: Mode,
    offset: usize,
    now: u64,
    can_create: bool,
    can_interrupt: bool,
    can_delete: bool,
    can_rename: bool,
}

impl Snapshot {
    /// 越靠右越先被 `fit` 丢掉；首项与返回留到最后。方向键类的提示只说明
    /// 键位，点它没有确定方向，所以留在纯文本里
    fn hint_parts(&self, rail: bool, theme: &Theme) -> Vec<button::Item<'static>> {
        let search = self.search;
        let list = !search && self.focus == Pane::List;
        let mut parts = Vec::new();
        // 单键动作只作用于列表选中项，别的栏聚焦时它们不成立，提示跟着收起
        if list {
            if self.can_create {
                parts.push(hint("new", t("sessions.key_new"), theme));
            }
            if self.can_interrupt {
                parts.push(hint("interrupt", t("sessions.key_interrupt"), theme));
            }
            if self.can_delete {
                parts.push(hint("delete", t("sessions.key_delete"), theme));
            }
            if self.can_rename {
                parts.push(hint("rename", t("sessions.key_rename"), theme));
            }
            parts.push(hint("trace", t("sessions.key_trace"), theme));
        }
        if rail {
            parts.push(hint("focus", t("sessions.key_focus"), theme));
            if !search {
                parts.push(button::Item::label(t("sessions.key_workspace")));
            }
        }
        parts.push(hint("back", t("sessions.key_back"), theme));
        parts
    }
}

/// 底栏按钮：点击走与对应按键相同的落点，语义由 id 决定
fn hint(name: &str, text: &'static str, theme: &Theme) -> button::Item<'static> {
    button::Item::button(Button::new(
        format!("hint:sessions:{name}"),
        text,
        theme.dim(),
    ))
}

/// 整屏的层：底色、文字与命中区按绘制顺序铺开
fn body_node(paint: &SessionsPaint) -> Node<'static> {
    let theme = paint.theme;
    let geometry = paint.geometry;
    let state = &paint.state;
    let width = geometry.width;
    let rail = geometry.rail_width > 0;

    let mut layers = Vec::new();
    if geometry.header_rows > 0 {
        layers.extend(header_layers(paint));
    }
    if geometry.rule_rows > 0 {
        layers.extend(rule_layers(paint));
    }
    if rail {
        layers.extend(rail_layers(paint));
    }
    if geometry.inset > 0 {
        layers.push(inset_rule(paint));
    }
    if geometry.body_height > 0 {
        layers.push(node::hit(
            Rect::new(
                geometry.list_x(),
                geometry.list_top(),
                geometry.list_width,
                geometry.list_height,
            ),
            "sessions-list",
        ));
        if geometry.create_row > 0 {
            layers.extend(create_layers(paint));
        }
        layers.extend(session_layers(paint));
    }

    // 重命名行由输入位组件铺在底栏上方，这里不再画那一段
    let footer_y = geometry.height.saturating_sub(1);
    if state.mode != Mode::Rename {
        let items = button::fit(state.hint_parts(rail, &theme), width);
        layers.push(Node::Area {
            rect: Rect::new(0, footer_y, width, 1),
            child: Box::new(button::row_node(
                items,
                state.button_hover.as_deref(),
                theme,
                paint.faint,
            )),
        });
    }
    node::layers(layers)
}

/// 标题行：左边「会话」，右边搜索框；搜索的输入位由根层铺，这里只让位
fn header_layers(paint: &SessionsPaint) -> Vec<Node<'static>> {
    let theme = paint.theme;
    let geometry = paint.geometry;
    let room = geometry
        .width
        .saturating_sub(geometry.search)
        .saturating_sub(2);
    let text = TextNode::styled(t("sessions.title"), theme.accent_bold()).wrap(WrapMode::NoWrap);
    vec![node::text(Rect::new(0, 0, room, 1), text)]
}

/// 标题下的分隔线；搜索聚焦时框下那一段换成聚焦色
fn rule_layers(paint: &SessionsPaint) -> Vec<Node<'static>> {
    let theme = paint.theme;
    let geometry = paint.geometry;
    let y = geometry.header_rows;
    let rule = "─".repeat(usize::from(geometry.width));
    let mut layers = vec![node::text(
        Rect::new(0, y, geometry.width, 1),
        TextNode::styled(rule, theme.border()).wrap(WrapMode::NoWrap),
    )];
    if geometry.search > 0 && paint.state.search {
        let segment = "─".repeat(usize::from(geometry.search));
        layers.push(node::text(
            Rect::new(geometry.search_x(), y, geometry.search, 1),
            TextNode::styled(segment, theme.focus()).wrap(WrapMode::NoWrap),
        ));
    }
    layers
}

/// 工作区栏：标题、两行一条的条目与右侧分隔列
///
/// 每条由 [`TwoLine`] 画：上行名称与右对齐计数，下行主 checkout 路径；底色与
/// 命中区都铺满两行，点哪一行都落在同一个工作区上
fn rail_layers(paint: &SessionsPaint) -> Vec<Node<'static>> {
    let theme = paint.theme;
    let geometry = paint.geometry;
    let state = &paint.state;
    let rail_width = geometry.rail_width;
    let top = geometry.body_top;
    let mut layers = vec![
        node::fill(
            Rect::new(0, top, rail_width, geometry.body_height),
            theme.surface_muted(),
        ),
        node::hit(
            Rect::new(0, top, rail_width, geometry.body_height),
            "sessions-rail",
        ),
    ];
    if geometry.rail_header > 0 {
        // 标题就是键盘焦点指示：亮起时上下键切的是工作区
        let style = if state.focus == Pane::Rail && !state.search {
            theme.accent_bold()
        } else {
            theme.dim()
        };
        let room = rail_width.saturating_sub(1);
        layers.push(node::text(
            Rect::new(0, top, room, 1),
            TextNode::styled(text::truncate(t("sessions.workspace"), room), style)
                .wrap(WrapMode::NoWrap),
        ));
    }
    let rows = usize::from(geometry.rail_items());
    let offset = paint.state.rail_start.min(paint.listing.groups.len());
    for (slot, (index, group)) in paint
        .listing
        .groups
        .iter()
        .enumerate()
        .skip(offset)
        .take(rows)
        .enumerate()
    {
        let slot = u16::try_from(slot).unwrap_or(u16::MAX);
        let y = top
            .saturating_add(geometry.rail_header)
            .saturating_add(slot.saturating_mul(2));
        let selected = index == paint.listing.group;
        let hovered = !selected && state.group_hover == Some(index);
        let count = group.indices.len().to_string();
        let fill = if selected {
            Some(theme.accent_soft())
        } else if hovered {
            Some(theme.hover())
        } else {
            None
        };
        let title_style = if selected {
            theme.accent_bold()
        } else if hovered {
            theme.body()
        } else {
            theme.dim()
        };
        let subtitle_style = if selected { theme.dim() } else { theme.faint() };
        let room = TwoLine::subtitle_room(rail_width);
        let hit = format!("sessions-group:{index}");
        layers.push(
            TwoLine {
                hit: &hit,
                title: &group.label,
                subtitle: &fit_path(&group.path_label, room),
                marker: if selected { "▌" } else { "" },
                trailing: &count,
                fill,
                title_style,
                subtitle_style,
                trailing_style: if selected { theme.dim() } else { theme.faint() },
                marker_style: theme.accent(),
            }
            .node(Rect::new(0, y, rail_width, 2)),
        );
    }
    // 分隔列：整列一根 `│`
    let mut divider = String::new();
    for row in 0..geometry.body_height {
        if row > 0 {
            divider.push('\n');
        }
        divider.push('│');
    }
    layers.push(node::text(
        Rect::new(rail_width, top, 1, geometry.body_height),
        TextNode::styled(divider, theme.border()).wrap(WrapMode::NoWrap),
    ));
    layers
}

/// 路径按列宽从中间省略：开头留着盘符与顶层目录，结尾整段留本级目录
///
/// 尾段从最后一个分隔符往前收，收不下就退到按字符裁；两头的省略号只花一列
fn fit_path(path: &str, room: u16) -> String {
    if text::width(path) <= room {
        return path.to_owned();
    }
    if room == 0 {
        return String::new();
    }
    let budget = room.saturating_sub(text::width(text::ELLIPSIS));
    let mut tail = "";
    for (index, _) in path.match_indices('/').rev() {
        let segment = &path[index..];
        if text::width(segment) > budget {
            break;
        }
        tail = segment;
    }
    let (head_room, tail) = if tail.is_empty() {
        (0, text::tail(path, budget))
    } else {
        (budget.saturating_sub(text::width(tail)), tail)
    };
    // 头段切在段中就退到上一级目录：`C:/Use…` 不如 `C:…` 干净
    let head = text::head(path, head_room);
    let head = match head.rfind('/') {
        Some(index) if index > 0 => &head[..index],
        _ => head,
    };
    format!("{head}{}{tail}", text::ELLIPSIS)
}

/// 子屏与本体之间的一条竖线：与工作区栏那条同源，只是没有底色
fn inset_rule(paint: &SessionsPaint) -> Node<'static> {
    let geometry = paint.geometry;
    let x = geometry
        .width
        .saturating_sub(geometry.inset)
        .saturating_sub(1);
    let mut divider = String::new();
    for row in 0..geometry.body_height {
        if row > 0 {
            divider.push('\n');
        }
        divider.push('│');
    }
    node::text(
        Rect::new(x, geometry.body_top, 1, geometry.body_height),
        TextNode::styled(divider, paint.theme.border()).wrap(WrapMode::NoWrap),
    )
}

/// 列表首行的新建入口：与工作区栏标题同一行，悬停铺底色
fn create_layers(paint: &SessionsPaint) -> Vec<Node<'static>> {
    let theme = paint.theme;
    let geometry = paint.geometry;
    let y = geometry.body_top;
    let list_x = geometry.list_x();
    let id = "sessions-new";
    let mut layers = vec![node::hit_action(
        Rect::new(list_x, y, geometry.list_width, 1),
        id,
        HitAction::new(Action::NewSession),
    )];
    if paint.state.button_hover.as_deref() == Some(id) {
        layers.push(node::fill(
            Rect::new(list_x, y, geometry.list_width, 1),
            theme.hover(),
        ));
    }
    let room = geometry.list_width.saturating_sub(LIST_INSET + 2);
    layers.push(node::text(
        Rect::new(list_x + LIST_INSET + 2, y, room, 1),
        TextNode::styled(text::truncate(t("sessions.new"), room), theme.accent())
            .wrap(WrapMode::NoWrap),
    ));
    layers
}

/// 会话列表：一行一条，标题靠左、状态与相对时间贴右沿
fn session_layers(paint: &SessionsPaint) -> Vec<Node<'static>> {
    let theme = paint.theme;
    let geometry = paint.geometry;
    let state = &paint.state;
    let list_x = geometry.list_x();
    let list_width = geometry.list_width;
    let list_top = geometry.list_top();
    let mut layers = Vec::new();
    let list = &paint.listing.visible;
    if list.is_empty() {
        let room = list_width.saturating_sub(LIST_INSET + 2);
        layers.push(node::text(
            Rect::new(list_x + LIST_INSET + 2, list_top, room, 1),
            TextNode::styled(text::truncate(t("sessions.empty"), room), theme.dim())
                .wrap(WrapMode::NoWrap),
        ));
        return layers;
    }
    let start = state.offset.min(list.len().saturating_sub(1));
    for (slot, index) in list.iter().skip(start).take(geometry.page).enumerate() {
        let item = &paint.listing.items[*index];
        let y = list_top.saturating_add(u16::try_from(slot).unwrap_or(u16::MAX));
        let position = slot + start;
        let selected = position == state.selected;
        let hovered = !selected && state.hover == Some(position);
        layers.push(node::hit_action(
            Rect::new(list_x, y, list_width, 1),
            format!("sessions-row:{position}"),
            HitAction::new(Action::SwitchSession(item.id.clone())),
        ));
        if selected {
            layers.push(node::fill(
                Rect::new(list_x, y, list_width, 1),
                theme.accent_soft(),
            ));
        } else if hovered {
            layers.push(node::fill(
                Rect::new(list_x, y, list_width, 1),
                theme.hover(),
            ));
        }
        // 焦点条压住选中行行首的空格：随选中行移动，列表失焦时不画
        if selected && state.focus == Pane::List && !state.search {
            layers.push(node::text(
                Rect::new(list_x + LIST_INSET, y, 1, 1),
                TextNode::styled("▌", theme.accent()).wrap(WrapMode::NoWrap),
            ));
        }
        let meta = meta_spans(item, state.now, &theme);
        let show_meta =
            meta.width > 0 && list_width >= meta.width + META_GAP + LIST_INSET + 2 + META_MIN_TITLE;
        let room = if show_meta {
            list_width
                .saturating_sub(LIST_INSET + 2)
                .saturating_sub(meta.width)
                .saturating_sub(META_GAP)
        } else {
            list_width.saturating_sub(LIST_INSET + 3)
        };
        let style = if selected {
            theme.accent_bold()
        } else if hovered {
            theme.body()
        } else {
            theme.dim()
        };
        layers.push(node::text(
            Rect::new(list_x + LIST_INSET + 2, y, room, 1),
            TextNode::styled(text::truncate(&item.title, room), style).wrap(WrapMode::NoWrap),
        ));
        if show_meta {
            layers.push(node::text(
                Rect::new(list_x, y, list_width.saturating_sub(1), 1),
                TextNode::from_spans(meta.spans)
                    .wrap(WrapMode::NoWrap)
                    .align(Align::Right),
            ));
        }
    }
    layers
}

struct Meta {
    spans: Vec<TextSpan>,
    width: u16,
}

/// 元信息：非空闲状态取状态色，空闲只留相对时间；未读与待处理跟在后面
fn meta_spans(item: &Item, now: u64, theme: &Theme) -> Meta {
    let mut spans = Vec::new();
    if item.status != SessionStatus::Idle {
        spans.push(TextSpan::new(
            t(status_key(item.status)),
            status_style(item.status, *theme),
        ));
        spans.push(TextSpan::new(" · ", theme.dim()));
    }
    spans.push(TextSpan::new(age(item.updated, now), theme.dim()));
    if item.unread > 0 {
        spans.push(TextSpan::new(" · ", theme.dim()));
        spans.push(TextSpan::new(
            format!("{} {}", item.unread, t("sessions.unread")),
            theme.gold(),
        ));
    }
    if item.pending > 0 {
        spans.push(TextSpan::new(" · ", theme.dim()));
        spans.push(TextSpan::new(
            format!("{} {}", item.pending, t("status.pending")),
            theme.warning(),
        ));
    }
    let width = spans
        .iter()
        .map(|span| text::width(&span.text))
        .fold(0, u16::saturating_add);
    Meta { spans, width }
}

fn status_style(status: SessionStatus, theme: Theme) -> Style {
    match status {
        SessionStatus::Idle => theme.dim(),
        SessionStatus::Working => theme.warning(),
        SessionStatus::Waiting => theme.info(),
        SessionStatus::Error => theme.error(),
    }
}

/// 拼装的输入：时钟、悬停、主题、非焦点列让一档，以及右侧让给子屏的列数
pub struct BodySpec {
    pub now: u64,
    pub hover: Option<String>,
    pub theme: Theme,
    pub faint: bool,
    /// 0 表示这一帧没有子屏，整条宽都给列表
    pub inset: u16,
}

pub fn render_body(
    app: &AppState,
    state: &mut SessionsView,
    content: Rect,
    spec: BodySpec,
) -> (Node<'static>, Chrome) {
    let BodySpec {
        now,
        hover,
        theme,
        faint,
        inset,
    } = spec;
    let can_create = app.has(caps::SESSIONS_CREATE);
    let geometry = Geometry::new(content.width, content.height, can_create, inset);
    // 面板让位会撤掉工作区栏：可见集合从整组变成全部，光标却仍停在下标 0，
    // 选中项就漂到别的会话。撤栏/回栏这一帧按会话身份回锚，Enter 与 t 才
    // 指向同一条；回栏时它不在当前工作区，就把工作区带到它那组。
    let rail_changed = (geometry.rail_width > 0) != state.last_rail;
    if rail_changed {
        state.rail_detached = false;
    }
    let anchor = rail_changed.then(|| selected_id(app, state)).flatten();
    state.last_rail = geometry.rail_width > 0;
    state.last_search = geometry.search > 0;
    // 搜索栏放不下时过滤词无处可改，清掉免得列表莫名少了一半
    if !state.last_search && state.filter.leave() {
        state.cursor.reset();
    }
    // 版面装不下的栏不能留着焦点，否则按键落在一个看不见的地方
    state.focus = state.focus.available(state.last_rail);
    state.rail_items = usize::from(geometry.rail_items());
    state.cursor.set_visible(geometry.page);
    let mut listing = Listing::new(app, state);
    if let Some(id) = anchor {
        let item = listing.items.iter().position(|item| item.id == id);
        let mut index =
            item.and_then(|item| listing.visible.iter().position(|index| *index == item));
        if index.is_none()
            && state.last_rail
            && let Some(item) = item
            && let Some(group) = listing
                .groups
                .iter()
                .find(|group| group.indices.contains(&item))
        {
            state.group = Some(group.key.clone());
            listing = Listing::new(app, state);
            index = listing.visible.iter().position(|index| *index == item);
        }
        if let Some(index) = index {
            state.cursor.select(index, listing.visible.len());
        }
    }
    state.cursor.clamp(listing.visible.len());
    state.clamp_rail(listing.groups.len());
    let rail_start = state.rail_start(
        listing.group,
        usize::from(geometry.rail_items()),
        listing.groups.len(),
    );
    let selected = listing.position(state);
    let offset = state.cursor.start(listing.visible.len());
    let chrome = Chrome {
        search: (geometry.search > 0).then(|| {
            // 输入位铺在列根层，不是内容区的子树里，坐标要带上内容区原点
            Rect::new(
                content.x.saturating_add(geometry.search_x()),
                content.y,
                geometry.search,
                1,
            )
        }),
        rename: (state.mode == Mode::Rename).then(|| {
            Rect::new(
                content.x,
                content.y + content.height.saturating_sub(1),
                content.width,
                1,
            )
        }),
        slot: geometry.slot().map(|slot| {
            Rect::new(
                content.x.saturating_add(slot.x),
                content.y.saturating_add(slot.y),
                slot.width,
                slot.height,
            )
        }),
    };
    let paint = SessionsPaint {
        listing,
        state: Snapshot {
            selected,
            hover: state.cursor.hover(),
            group_hover: state.group_hover,
            rail_start,
            button_hover: hover,
            focus: state.focus,
            search: state.search_focused(),
            mode: state.mode,
            offset,
            now,
            can_create,
            can_interrupt: app.has(caps::SESSIONS_INTERRUPT),
            can_delete: app.has(caps::SESSIONS_DELETE),
            can_rename: app.has(caps::SESSIONS_TITLE),
        },
        geometry,
        theme,
        faint,
    };
    (body_node(&paint), chrome)
}

#[cfg(test)]
mod tests {
    use super::fit_path;

    #[test]
    fn paths_keep_both_ends_when_they_do_not_fit() {
        let path = "C:/Users/rikka/Desktop/Project/agent-tui";
        assert_eq!(fit_path(path, 40), path, "放得下就原样给全路径");
        assert_eq!(fit_path(path, 25), "C:…/Project/agent-tui");
        assert_eq!(fit_path(path, 1), "…");
        assert_eq!(fit_path(path, 0), "");
    }
}
