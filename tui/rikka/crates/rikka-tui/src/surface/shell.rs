//! 窗口外壳：标题嵌进上边框，内容与底栏分两段
//!
//! `decor` 只出外框、标题带与底栏，谁给矩形谁摆；浮层再经 `shell` 加定位与
//! 遮罩，屏内窗口（请求面板）直接用 `decor`。标题不进内容区，画在上边框那一
//! 行，省一行高度；底栏是一行分隔线加一行键位与主操作

use tui_render::{
    Border, BorderSet, Constraint, CustomPaint, Direction, HitRegion, Layer, LayersNode, Node,
    Padding, Painter, Rect, Size, StackNode, Style, TextCache, TextNode, TextSpan, WrapMode,
};

use crate::button::{Item, Primary, primary, row};
use crate::text;
use crate::theme::Theme;

/// 底栏占的行数：分隔线 1 + 键位与主操作 1
pub const FOOTER_ROWS: u16 = 2;

/// 弹层面板的遮罩：挡住下层文字选择与命中区，并给面板内留白一个落点
///
/// 它只是留白兜底：面板里画在遮罩之上的可选文字（输入位）仍拿得到落点
pub struct PanelShield(pub &'static str);

impl CustomPaint for PanelShield {
    fn measure(&self, _max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::ZERO
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        painter.block(rect);
        painter.add_hit(HitRegion::new(self.0, rect).fallback());
    }
}

/// 只画一圈边框、不铺底：叠在已有内容上的高亮框用它
///
/// `Block` 会先铺整块底色，盖在输入卡上就把下层抹平了；这里只落边线
pub fn frame(border: Border) -> Node<'static> {
    Node::Custom(Box::new(Frame { border }))
}

struct Frame {
    border: Border,
}

impl CustomPaint for Frame {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, max_height)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        painter.border(rect, self.border);
    }
}

/// 上边框那一行：左侧标签，右侧元信息与关闭
///
/// 标签说明这是什么窗口；右侧留给元信息与关闭，左端只放得下多少画多少
#[derive(Debug, Clone)]
pub struct Title {
    label: String,
    meta: String,
    close: Option<&'static str>,
}

impl Title {
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            meta: String::new(),
            close: None,
        }
    }

    /// 右端元信息：数量、剩余时间一类，不参与交互
    pub fn meta(mut self, meta: impl Into<String>) -> Self {
        self.meta = meta.into();
        self
    }

    /// 右端可点的 `esc`，命中 id 由窗口给
    pub fn close(mut self, id: &'static str) -> Self {
        self.close = Some(id);
        self
    }
}

/// 底栏：左侧键位说明，右侧至多一个主操作
#[derive(Debug, Clone)]
pub struct Footer {
    pub hints: Vec<Item<'static>>,
    pub primary: Option<Primary>,
}

impl Footer {
    pub fn hints(hints: Vec<Item<'static>>) -> Self {
        Self {
            hints,
            primary: None,
        }
    }

    pub fn primary(mut self, primary: Primary) -> Self {
        self.primary = Some(primary);
        self
    }
}

/// 窗口外壳：边框颜色、标题、底栏、悬停与是否压遮罩
pub struct Shell {
    /// 默认 `theme.overlay_border()`；确认框用 `theme.warning()`
    pub border: Style,
    /// 面板矩形的命中阻断；`Some` 时面板内留白与下层都不响应点击，
    /// 面板里画在遮罩之上的输入位仍拿得到落点
    pub shield: Option<&'static str>,
    pub title: Option<Title>,
    pub footer: Option<Footer>,
    pub hover: Option<String>,
}

impl Shell {
    pub fn new(border: Style) -> Self {
        Self {
            border,
            shield: None,
            title: None,
            footer: None,
            hover: None,
        }
    }

    pub fn shield(mut self, id: &'static str) -> Self {
        self.shield = Some(id);
        self
    }

    pub fn title(mut self, title: Title) -> Self {
        self.title = Some(title);
        self
    }

    pub fn footer(mut self, footer: Footer) -> Self {
        self.footer = Some(footer);
        self
    }

    pub fn hover(mut self, hover: Option<&str>) -> Self {
        self.hover = hover.map(str::to_owned);
        self
    }
}

/// 面板内单行文本：按显示宽度截断，不折行，行数等于逻辑行数
pub fn fit(text: &str, width: u16) -> String {
    text::truncate(text, width)
}

/// 面板底色取工具卡那一档，与页面拉开一层明度差；浮层面板都走这里
pub fn panel<'a>(theme: &Theme, border: Style, child: Node<'a>) -> tui_render::BlockNode<'a> {
    tui_render::BlockNode::new()
        .border(Border::new(BorderSet::Rounded).style(border))
        .padding(Padding::new(0, 1, 0, 1))
        .style(Style::new().bg(theme.tool_background))
        .child(child)
}

/// 窗口主体：圆角边框、上边框标题带与底栏，只占宿主给的矩形
///
/// 浮层用 [`shell`] 定位并垫遮罩；屏内嵌的窗口（请求面板）直接用它，
/// 外框与标题带跟其他窗口同一套
pub fn decor<'a>(spec: &Shell, theme: &Theme, body: Node<'a>) -> Node<'a> {
    let body = Node::Block(panel(theme, spec.border, with_footer(theme, body, spec)));
    match spec.title.clone() {
        None => body,
        Some(title) => Node::Layers(LayersNode {
            layers: vec![
                Layer {
                    node: body,
                    opaque: None,
                },
                Layer {
                    node: Node::Custom(Box::new(TitleBand {
                        title,
                        hover: spec.hover.clone(),
                        theme: *theme,
                    })),
                    opaque: None,
                },
            ],
        }),
    }
}

/// 把一个面板体装成窗口：绝对定位，必要时垫遮罩
pub fn shell<'a>(rect: Rect, spec: Shell, theme: &Theme, body: Node<'a>) -> Node<'a> {
    let child = match spec.shield {
        None => decor(&spec, theme, body),
        Some(id) => {
            let body = decor(&spec, theme, body);
            Node::Layers(LayersNode {
                layers: vec![
                    Layer {
                        node: Node::Custom(Box::new(PanelShield(id))),
                        opaque: None,
                    },
                    Layer {
                        node: body,
                        opaque: None,
                    },
                ],
            })
        }
    };
    Node::Area {
        rect,
        child: Box::new(child),
    }
}

fn with_footer<'a>(theme: &Theme, body: Node<'a>, spec: &Shell) -> Node<'a> {
    let Some(footer) = spec.footer.as_ref() else {
        return body;
    };
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Fill(1), body);
    stack = stack.child(
        Constraint::Length(FOOTER_ROWS),
        footer_node(theme, footer, spec.hover.as_deref()),
    );
    Node::Stack(stack)
}

fn footer_node<'a>(theme: &Theme, footer: &Footer, hover: Option<&str>) -> Node<'a> {
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(
        Constraint::Length(1),
        Node::Custom(Box::new(Rule {
            style: theme.overlay_border(),
        })),
    );
    let mut row_stack = StackNode::new(Direction::Horizontal).gap(2);
    row_stack = row_stack.child(Constraint::Fill(1), hints_node(&footer.hints, hover, theme));
    if let Some(button) = footer.primary.clone() {
        row_stack = row_stack.child(Constraint::Length(button.width()), primary(button, hover));
    }
    stack = stack.child(Constraint::Length(1), Node::Stack(row_stack));
    Node::Stack(stack)
}

fn hints_node<'a>(items: &[Item<'static>], hover: Option<&str>, theme: &Theme) -> Node<'a> {
    let items = items.to_vec();
    Node::Custom(Box::new(Hints {
        items,
        hover: hover.map(str::to_owned),
        theme: *theme,
    }))
}

struct Hints {
    items: Vec<Item<'static>>,
    hover: Option<String>,
    theme: Theme,
}

impl CustomPaint for Hints {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        row(
            painter,
            rect,
            &self.items,
            self.hover.as_deref(),
            &self.theme,
            false,
        );
    }
}

/// 横贯内容宽度的一根细线：底栏与正文的分界
struct Rule {
    style: Style,
}

impl CustomPaint for Rule {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        if rect.width == 0 {
            return;
        }
        let line: String = "─".repeat(usize::from(rect.width));
        painter.put_str(rect.x, rect.y, &line, self.style);
    }
}

/// 标题带：画在边框那一行之上，先占右侧的关闭与元信息，剩下才是标签
struct TitleBand {
    title: Title,
    hover: Option<String>,
    theme: Theme,
}

impl CustomPaint for TitleBand {
    fn measure(&self, _max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::ZERO
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        if rect.width < 8 {
            return;
        }
        let y = rect.y;
        // 圆角格在 `rect.right() - 1`，它左边再留一格空隙给标题带收尾
        let mut right = rect.right().saturating_sub(2);
        let gap = |painter: &mut Painter<'_>, x: u16| {
            painter.put_str(x, y, " ", self.theme.border());
        };
        if let Some(id) = self.title.close {
            let width = 3;
            if right.saturating_sub(width) > rect.x + 2 + 3 {
                let x = right.saturating_sub(width);
                let hovered = self.hover.as_deref() == Some(id);
                if hovered {
                    painter.fill(Rect::new(x, y, width, 1), self.theme.hover());
                }
                painter.put_str(
                    x,
                    y,
                    "Esc",
                    if hovered {
                        self.theme.body()
                    } else {
                        self.theme.faint()
                    },
                );
                painter.add_hit(
                    HitRegion::new(id, Rect::new(x, y, width, 1))
                        .cursor(tui_render::CursorIcon::Pointer),
                );
                gap(painter, right);
                right = x.saturating_sub(1);
                gap(painter, right);
            }
        }
        if !self.title.meta.is_empty() {
            let width = text::width(&self.title.meta);
            if right.saturating_sub(width) > rect.x + 2 + 3 {
                // 元信息与圆角之间收一格，字不贴边线
                gap(painter, right);
                right = right.saturating_sub(width);
                painter.put_str(right, y, &self.title.meta, self.theme.faint());
                right = right.saturating_sub(1);
                gap(painter, right);
            }
        }
        let left = rect.x.saturating_add(2);
        if right <= left {
            return;
        }
        let mut x = left;
        // 两侧各留一列空隙：标题不贴边线，边框看起来是被标题「截断」的
        gap(painter, x);
        x = x.saturating_add(1);
        let label = text::truncate(&self.title.label, right.saturating_sub(x));
        painter.put_str(x, y, &label, self.theme.body());
        gap(painter, x.saturating_add(text::width(&label)));
    }
}

pub fn push_line(spans: &mut Vec<TextSpan>, text: String, style: Style, hit: Option<String>) {
    let mut span = TextSpan::new(format!("{text}\n"), style);
    if let Some(id) = hit {
        span = span.hit(id);
    }
    spans.push(span);
}

/// 一行不参与选区的文字；调用方先用 [`strip_break`] 去掉行尾换行
pub fn text_row(spans: Vec<TextSpan>) -> Node<'static> {
    Node::Text(TextNode::from_spans(spans).wrap(WrapMode::NoWrap))
}

/// 一行列表：整行底色与命中在下，可选文字在上
///
/// 底色铺满 `width`，文字只占自己那段：补出来的空白不能进可选文字，
/// 否则拖到行尾会选中看不见的格子，反色高亮一压就是一条白带。
pub fn list_row(
    surface: &str,
    id: String,
    flow: usize,
    width: u16,
    fill: Option<Style>,
    hit: Option<String>,
    spans: Vec<TextSpan>,
) -> Node<'static> {
    let mut layers = Vec::new();
    if let Some(style) = fill {
        layers.push(crate::node::fill(Rect::new(0, 0, width, 1), style));
    }
    if let Some(hit_id) = hit {
        layers.push(crate::node::hit(Rect::new(0, 0, width, 1), hit_id));
    }
    layers.push(selectable_row(surface, id, flow, spans));
    crate::node::layers(layers)
}

/// 一行可选文字：`id` 认逻辑内容，`flow` 认它在完整列表里的行号
///
/// 会滚动的列表必须一行一个节点：窗口只挪位置，行的 id、文字与偏移都不变，
/// 选区才能跟着内容走，而不是跟着屏幕上的那一行走
pub fn selectable_row(
    surface: &str,
    id: String,
    flow: usize,
    spans: Vec<TextSpan>,
) -> Node<'static> {
    Node::Text(
        TextNode::from_spans(spans)
            .wrap(WrapMode::NoWrap)
            .selectable_in(surface, id, u32::try_from(flow).unwrap_or(u32::MAX)),
    )
}

/// `push_line` 与 `SelectRow::span` 都带行尾换行；拆成单行节点时不需要它
pub fn strip_break(spans: &mut Vec<TextSpan>) {
    if let Some(last) = spans.last_mut()
        && last.text.ends_with('\n')
    {
        last.text.pop();
    }
}
