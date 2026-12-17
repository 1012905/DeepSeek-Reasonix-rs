//! 输入位：前缀、占位符、窗口与光标位置的唯一定义
//!
//! 组件只产出「节点 + caret 的点 + 显示映射」，文本状态仍在宿主的 `Editor` 里：
//! 对话草稿随会话存活，表单字段随请求创建，搜索词随屏存活，生命周期各不相同
//!
//! 单行输入走水平窗口（超宽时裁掉头部并在前导加省略号），多行输入走软换行，
//! 需要时由宿主交出 `FieldScroll` 做卡内滚动：窗口默认跟着 caret，被用户拉走后
//! 停在原处，光标自己动了才重新吸附。两种窗口共用一份 `FieldWindow`：
//! 它是「编辑器偏移 ↔ 窗口里的显示偏移」的唯一换算，双向都在窗口左界夹住

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use tui_input::DragEdge;
use tui_render::{
    BlockNode, Border, BorderSet, CursorShape, Node, Padding, Rect, ScrollNode, ScrollState, Size,
    Style, TextCache, TextNode, TextPoint, TextSpan, WrapMode, floor_boundary,
};

#[cfg(feature = "vim")]
use crate::editor::VimMode;
use crate::editor::{AtomTone, EditMode, Editor, LineMode};
#[cfg(feature = "vim")]
use crate::i18n::t;
use crate::node;
use crate::text::{self, ELLIPSIS};
use crate::theme::Theme;

/// 文本配色：草稿的提示符用强调色（失焦时随边框退成灰色），检索与重命名
/// 随正文一起弱化，审批面板的聚焦行整行强调
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldTone {
    Draft,
    Quiet,
    Accent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldFrame {
    /// 无边框，文本从给定宽度与高度里铺开
    Bare,
    /// 圆角边框 + 左右各 1 列内边距；聚焦取 `theme.focus`，否则取 `theme.border`
    Card { focused: bool },
}

/// 卡片左边框上的按钮：单列字形、整帧命中 id 与悬停态。命中语义由宿主解释，
/// 组件只负责画出按钮并把点击交回去
#[derive(Debug, Clone, Copy)]
pub struct FieldIcon<'a> {
    pub glyph: &'a str,
    pub hit: &'a str,
    pub hover: bool,
}

impl FieldIcon<'_> {
    /// 底色与命中区的列数：ASCII 字形落在格内；`⌸` 这类符号常不在等宽字体的
    /// 字符表里，回退字体把笔形画得比一格宽，边框那格右侧的内边距一起铺上才
    /// 盖得住溢出的半边（规则见 `docs/ui/design-spec.md`）
    fn columns(&self) -> u16 {
        if self.glyph.is_ascii() { 1 } else { 2 }
    }
}

/// 输入位头部状态标签的配色；都取主题里已有的语义色
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagTone {
    /// 普通模式：琥珀，提醒当前不直接收字符
    Warning,
    /// 插入模式：绿色，表示可以直接打字
    Success,
    /// 可视模式：金色，与 Vim 自己的选区提示同族
    Gold,
}

/// 搜索框的前缀固定三列：左留白、放大镜图标位、图标与正文之间一列
pub(crate) const SEARCH_PREFIX: &str = "   ";

/// 一个输入位的全部视图参数；`region` 同时是可选中文本的区域 id。
/// 面板里的字段区域带序号，所以它与前缀共用同一个生命周期
#[derive(Debug, Clone, Copy)]
pub struct FieldSpec<'a> {
    pub region: &'a str,
    pub prefix: &'a str,
    /// 正文前的状态标签：模式名与配色；定宽六列，切模式正文起点不跳
    pub tag: Option<(&'a str, TagTone)>,
    pub placeholder: &'a str,
    pub lines: LineMode,
    pub frame: FieldFrame,
    pub tone: FieldTone,
    /// 单行密文：正文逐字节显示为 `*`，caret 与窗口仍按原文偏移
    pub mask: bool,
    pub icon: Option<FieldIcon<'a>>,
}

/// 一帧的产物；`caret` 已经是区域文本里的字节偏移，交给 `Frame::texts` 定位
pub struct FieldView {
    pub node: Node<'static>,
    pub caret: TextPoint,
    window: FieldWindow,
}

impl FieldView {
    /// 这一帧的显示映射；宿主记住它才能跨帧换算点击落点与选区
    pub fn window(&self) -> FieldWindow {
        self.window
    }
}

/// 编辑器偏移与窗口里的显示偏移之间的换算
///
/// 单行窗口不向左裁时 `head` 为 0，正文紧跟提示符；裁过时前 `head` 个字节
/// 已经不在窗口里，显示串从 `body` 处开始才是正文。两个方向都在窗口左界
/// 夹住：落在提示符或省略号上的点击停在窗口首字节，包含被裁头部的选区停在
/// 正文起点——前缀与省略号永远不属于文本
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldWindow {
    head: usize,
    body: usize,
}

impl FieldWindow {
    /// 没裁过的窗口：正文从提示符之后开始
    pub const fn new(prefix: usize) -> Self {
        Self {
            head: 0,
            body: prefix,
        }
    }

    /// 头部裁掉了 `head` 个字节：正文从显示串的 `body` 处开始
    pub const fn clipped(head: usize, body: usize) -> Self {
        Self { head, body }
    }

    /// 编辑器偏移换成显示偏移；被裁掉的那段停在正文起点
    pub fn display(self, offset: usize) -> usize {
        self.body.saturating_add(offset.saturating_sub(self.head))
    }

    /// 显示偏移换回编辑器偏移；提示符与省略号都落到窗口首字节
    pub fn editor(self, shown: usize) -> usize {
        self.head.saturating_add(shown.saturating_sub(self.body))
    }
}

/// 输入位的纵向窗口：默认跟随 caret，被用户拉走后停在原处
///
/// 单行输入用不上它（水平窗口没有纵向滚动），多行输入由宿主交给
/// `view_scrolled`。脱离跟随态后窗口一个字节都不动，光标滚出可见区也不追；
/// 只有光标自己动了、窗口滚回底部或宿主显式复位才重新吸附
#[derive(Debug)]
pub struct FieldScroll {
    /// 只承载视口偏移；`sticky` 不参与输入位，是否跟随由 `follow` 决定
    /// 与渲染节点共享：节点在绘制时夹取偏移，夹取结果要回写给宿主
    state: Rc<Cell<ScrollState>>,
    follow: bool,
    /// 上一帧窗口跟到的 caret 行：脱离态据此区分「用户滚了」与「光标动了」
    caret: usize,
}

impl Default for FieldScroll {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for FieldScroll {
    /// 克隆出的输入位自己滚，不共享宿主那一份偏移
    fn clone(&self) -> Self {
        Self {
            state: Rc::new(Cell::new(self.state.get())),
            follow: self.follow,
            caret: self.caret,
        }
    }
}

impl FieldScroll {
    pub fn new() -> Self {
        Self {
            state: Rc::new(Cell::new(ScrollState::new())),
            follow: true,
            caret: 0,
        }
    }

    /// 光标动作之后重新跟上窗口
    pub fn follow(&mut self) {
        self.follow = true;
    }

    /// 用户滚轮：把窗口拉走，滚到底重新跟随；返回窗口是否真的移动（贴边时为
    /// `false`，此时窗口原地不动，也不该有别的块替它滚）
    pub fn scroll_by(&mut self, lines: i32, rows: usize, visible: usize) -> bool {
        let max = rows.saturating_sub(visible.max(1));
        let mut state = self.state.get();
        let top = (state.offset as usize).min(max);
        let step = isize::try_from(lines).unwrap_or_default();
        let next = top.saturating_add_signed(step).min(max);
        state.offset = u32::try_from(next).unwrap_or(u32::MAX);
        self.state.set(state);
        self.follow = next >= max;
        next != top
    }

    /// 本帧窗口顶端；脱离态在光标移动时重新吸附，光标跟着窗口滚出去不算
    pub fn top(&mut self, caret_row: usize, visible: usize, rows: usize) -> usize {
        let visible = visible.max(1);
        let mut state = self.state.get();
        let top = (state.offset as usize).min(rows.saturating_sub(visible));
        let moved = caret_row != self.caret;
        let top = if self.follow || moved {
            self.follow = true;
            scroll_top(top, caret_row, visible, rows)
        } else {
            top
        };
        self.caret = caret_row;
        state.offset = u32::try_from(top).unwrap_or(0);
        self.state.set(state);
        top
    }

    pub fn offset(&self) -> usize {
        self.state.get().offset as usize
    }

    /// 交给渲染节点共享；节点只读偏移，绘制时的夹取会回写这里
    pub fn shared(&self) -> Rc<Cell<ScrollState>> {
        Rc::clone(&self.state)
    }
}

impl<'a> FieldSpec<'a> {
    /// 对话与落地页的草稿卡：软换行；默认按聚焦画紫边，调用方按列焦点覆盖
    pub const fn chat(region: &'a str, prefix: &'a str, placeholder: &'a str) -> Self {
        Self {
            region,
            prefix,
            tag: None,
            placeholder,
            lines: LineMode::Multi,
            frame: FieldFrame::Card { focused: true },
            tone: FieldTone::Draft,
            mask: false,
            icon: None,
        }
    }

    /// 列表上方的搜索行：单行、无边框，提示符与占位按弱化色；三格前缀
    /// 留给左留白、放大镜图标与图标到正文之间的一列
    pub const fn search(region: &'a str, placeholder: &'a str) -> Self {
        Self {
            region,
            prefix: SEARCH_PREFIX,
            tag: None,
            placeholder,
            lines: LineMode::Single,
            frame: FieldFrame::Bare,
            tone: FieldTone::Quiet,
            mask: false,
            icon: None,
        }
    }

    /// 提示符后挂当前输入模式（vim 的 NORMAL/INSERT/可视）：定宽六列，
    /// 切模式只换字色，正文起点不动
    #[cfg(feature = "vim")]
    pub fn with_mode_tag(mut self, editor: &Editor) -> Self {
        self.tag = vim_tag(editor);
        self
    }

    /// 非 vim 构建没有模式可标：原样返回，宿主不用按 feature 分叉
    #[cfg(not(feature = "vim"))]
    pub fn with_mode_tag(self, _editor: &Editor) -> Self {
        self
    }

    /// 卡片是否按聚焦态画边框：分屏焦点在别的列时退回灰色边框
    pub fn with_focus(mut self, focused: bool) -> Self {
        if let FieldFrame::Card { focused: slot } = &mut self.frame {
            *slot = focused;
        }
        self
    }

    /// 卡片是否失焦：只有卡片有焦点态，无边框的输入位按聚焦算
    fn blurred(&self) -> bool {
        matches!(self.frame, FieldFrame::Card { focused: false })
    }

    /// 卡片左边框上挂一个可点击图标：压在首行的边框格里，不占文本宽度
    pub fn with_icon(mut self, icon: FieldIcon<'a>) -> Self {
        self.icon = Some(icon);
        self
    }

    /// 卡内文本宽度：边框 2 列 + 左右内边距各 1 列
    pub fn inner_width(&self, width: u16) -> u16 {
        match self.frame {
            FieldFrame::Bare => width,
            FieldFrame::Card { .. } => width.saturating_sub(4),
        }
    }

    /// 提示符与标签拼成的头部；正文从这里开始
    fn head_len(&self) -> usize {
        self.prefix.len() + tag_len(self.tag)
    }

    fn push_head(&self, out: &mut String) {
        out.push_str(self.prefix);
        if let Some((label, _)) = self.tag {
            out.push_str(label);
            out.push(' ');
        }
    }

    /// 头部本身：单行窗口裁头时整段带上，标签不会留在被裁掉的那一侧
    fn head(&self) -> String {
        let mut head = String::with_capacity(self.head_len());
        self.push_head(&mut head);
        head
    }

    /// 显示串：提示符 + 模式标签 + 正文；正文为空时用占位文案
    pub fn display(&self, editor: &Editor) -> String {
        let body = if editor.is_empty() {
            self.placeholder.to_owned()
        } else if self.mask {
            "*".repeat(editor.text().len())
        } else {
            editor.text().to_owned()
        };
        let mut text = String::with_capacity(self.head_len() + body.len());
        self.push_head(&mut text);
        text.push_str(&body);
        text
    }

    /// 未窗口化时的显示映射：正文紧跟提示符与标签
    pub fn window(&self) -> FieldWindow {
        FieldWindow::new(self.head_len())
    }

    /// 多行输入位里 caret 在显示串中的字节偏移
    pub fn caret_offset(&self, editor: &Editor) -> usize {
        self.head_len() + editor.caret()
    }

    /// 显示偏移换回编辑器偏移
    pub fn editor_offset(&self, shown: usize) -> usize {
        self.window().editor(shown)
    }

    /// 贴边拖选：窗口推进一行，caret 扩到新露出来的那一行
    ///
    /// `inner` 是卡内文本宽度、`visible` 是卡内可见行数；滚不动（已经是首/末行）
    /// 也照样把 caret 扩到边界，选区不会卡在半路
    pub fn drag(
        &self,
        editor: &mut Editor,
        inner: u16,
        visible: usize,
        scroll: &mut FieldScroll,
        edge: DragEdge,
        cache: &mut TextCache,
    ) {
        let visible = visible.max(1);
        let text = self.display(editor);
        let wrapped = cache.wrap(&text, inner.max(1), WrapMode::Wrap);
        let rows = usize::from(wrapped.height());
        if rows == 0 {
            return;
        }
        let step = match edge {
            DragEdge::Up => -1,
            DragEdge::Down => 1,
        };
        scroll.scroll_by(step, rows, visible);
        let top = scroll.offset();
        let row = match edge {
            DragEdge::Up => top,
            DragEdge::Down => top.saturating_add(visible).saturating_sub(1),
        }
        .min(rows.saturating_sub(1));
        let Some(range) = wrapped.row_range(row) else {
            return;
        };
        let offset = match edge {
            DragEdge::Up => range.start,
            DragEdge::Down => range.end,
        };
        editor.move_to(self.editor_offset(offset), true);
    }

    /// 排版前问行数：多行要按实际宽度量，单行恒 1
    pub fn rows(&self, editor: &Editor, width: u16, cache: &mut TextCache) -> u16 {
        match self.lines {
            LineMode::Single => 1,
            LineMode::Multi => {
                let text = self.display(editor);
                let inner = self.inner_width(width).max(1);
                cache.wrap(&text, inner, WrapMode::Wrap).height()
            }
        }
    }

    /// 不滚动的输入位：单行一律用它，多行只有全屏草稿这类不需要跟随的宿主用它
    pub fn view(&self, editor: &Editor, size: Size, theme: &Theme) -> FieldView {
        let (text, caret, window, chips) = self.line(editor, size.width);
        let node = self.assemble(&text, editor.is_empty(), None, theme, &chips);
        FieldView {
            node,
            caret: TextPoint {
                region: self.region.to_owned(),
                offset: caret,
            },
            window,
        }
    }

    /// 需要卡内跟随光标的输入位：多行按软换行滚动，窗口只露出 caret 所在行附近
    pub fn view_scrolled(
        &self,
        editor: &Editor,
        size: Size,
        scroll: &mut FieldScroll,
        theme: &Theme,
        cache: &mut TextCache,
    ) -> FieldView {
        let (text, caret, window, chips) = self.line(editor, size.width);
        let chrome = match self.frame {
            FieldFrame::Bare => 0,
            FieldFrame::Card { .. } => 2,
        };
        let visible = usize::from(size.height.saturating_sub(chrome).max(1));
        let (rows, caret_row) = {
            let inner = self.inner_width(size.width).max(1);
            let wrapped = cache.wrap(&text, inner, WrapMode::Wrap);
            (usize::from(wrapped.height()), wrapped.row_at(caret))
        };
        scroll.top(caret_row, visible, rows);
        let node = self.assemble(
            &text,
            editor.is_empty(),
            Some(scroll.shared()),
            theme,
            &chips,
        );
        FieldView {
            node,
            caret: TextPoint {
                region: self.region.to_owned(),
                offset: caret,
            },
            window,
        }
    }

    /// 显示串、caret 在其中的偏移、两者的换算，以及多行显示串里的原子区间
    fn line(
        &self,
        editor: &Editor,
        width: u16,
    ) -> (String, usize, FieldWindow, Vec<(Range<usize>, AtomTone)>) {
        match self.lines {
            LineMode::Single => {
                let value = if editor.is_empty() {
                    self.placeholder
                } else {
                    editor.text()
                };
                // 密文只换字形不换字节长度：caret 与窗口仍按原文偏移换算
                let masked =
                    (self.mask && !editor.is_empty()).then(|| "*".repeat(editor.text().len()));
                let value = masked.as_deref().unwrap_or(value);
                // 卡片的边框与内边距也要从可用宽度里扣掉，否则窗口比正文宽几列
                let window =
                    line_window(&self.head(), value, editor.caret(), self.inner_width(width));
                // 单行窗口会裁头重排，原子区间不可直接套用；场景只用多行草稿
                (window.text, window.caret, window.window, Vec::new())
            }
            LineMode::Multi => (
                self.display(editor),
                self.caret_offset(editor),
                self.window(),
                self.chips(editor),
            ),
        }
    }

    /// 多行显示串里的原子区间（已加头部偏移）；单行修剪路径不切段
    fn chips(&self, editor: &Editor) -> Vec<(Range<usize>, AtomTone)> {
        let at = self.head_len();
        editor
            .atoms()
            .map(|atom| {
                let range = atom.range();
                (range.start + at..range.end + at, atom.tone())
            })
            .collect()
    }

    fn assemble(
        &self,
        text: &str,
        empty: bool,
        scroll: Option<Rc<Cell<ScrollState>>>,
        theme: &Theme,
        chips: &[(Range<usize>, AtomTone)],
    ) -> Node<'static> {
        let node = TextNode::from_spans(self.spans(text, empty, chips, theme))
            .wrap(match self.lines {
                LineMode::Single => WrapMode::NoWrap,
                LineMode::Multi => WrapMode::Wrap,
            })
            .selectable(self.region);
        let child = match scroll {
            Some(state) => Node::Scroll(ScrollNode {
                child: Box::new(Node::Text(node)),
                state,
            }),
            None => Node::Text(node),
        };
        match self.frame {
            FieldFrame::Bare => child,
            FieldFrame::Card { focused } => {
                let border = if focused {
                    theme.focus()
                } else {
                    theme.border()
                };
                // 卡片只靠边框成形，底色跟页面一致：Block 会把边框格一起铺满，
                // 而圆角弧线画在格心，单独铺一层输入底色就会在圆角外露出方角
                let card = Node::Block(
                    BlockNode::new()
                        .border(Border::new(BorderSet::Rounded).style(border))
                        .padding(Padding::new(0, 1, 0, 1))
                        .style(theme.surface())
                        .child(child),
                );
                match self.icon {
                    Some(icon) => self.icon_on_border(card, icon, theme),
                    None => card,
                }
            }
        }
    }

    /// 图标压在首行左边框那一格：抹掉竖线再写字形。边框占位不变，卡内文本宽度
    /// 与落点换算都不用改；底色与命中区按字形宽度算，符号右边连内边距一起铺
    fn icon_on_border(
        &self,
        card: Node<'static>,
        icon: FieldIcon<'_>,
        theme: &Theme,
    ) -> Node<'static> {
        let cell = Rect::new(0, 1, 1, 1);
        let band = Rect::new(0, 1, icon.columns(), 1);
        let background = if icon.hover {
            theme.hover()
        } else {
            theme.surface()
        };
        let style = if icon.hover {
            theme.accent()
        } else {
            theme.dim()
        };
        node::layers(vec![
            card,
            node::fill(band, background),
            node::text(cell, TextNode::styled(icon.glyph, style)),
            node::hit(band, icon.hit),
        ])
    }

    /// 提示符一段、模式标签一段、正文按原子区间切段；占位文案随正文一起弱化，
    /// 原子段按色调取色
    fn spans(
        &self,
        text: &str,
        empty: bool,
        chips: &[(Range<usize>, AtomTone)],
        theme: &Theme,
    ) -> Vec<TextSpan> {
        let prefix_end = self.prefix.len().min(text.len());
        let at = self.head_len().min(text.len());
        let prefix_style = match self.tone {
            // 提示符与卡片同进退：失焦时跟着边框一起退成灰色
            FieldTone::Draft if self.blurred() => theme.dim(),
            FieldTone::Draft => theme.accent_bold(),
            FieldTone::Quiet => theme.dim(),
            FieldTone::Accent => theme.accent(),
        };
        let body_style = match self.tone {
            FieldTone::Accent => theme.accent(),
            _ if empty && !self.placeholder.is_empty() => theme.dim(),
            _ => theme.body(),
        };
        // 标签跟着卡片进退：失焦时也退成灰色，不跟正文抢视线
        let tag_style = match self.tag {
            None => body_style,
            Some(_) if self.blurred() => theme.faint(),
            Some((_, TagTone::Warning)) => theme.warning().bold(),
            Some((_, TagTone::Success)) => theme.success().bold(),
            Some((_, TagTone::Gold)) => theme.gold().bold(),
        };
        let mut spans = Vec::with_capacity(chips.len().saturating_mul(2).saturating_add(3));
        if prefix_end > 0 {
            spans.push(TextSpan::new(&text[..prefix_end], prefix_style));
        }
        if at > prefix_end {
            spans.push(TextSpan::new(&text[prefix_end..at], tag_style));
        }
        if chips.is_empty() {
            spans.push(TextSpan::new(&text[at..], body_style));
            return spans;
        }
        let mut cursor = at;
        for (range, tone) in chips {
            let start = range.start.max(at).min(text.len());
            let end = range.end.clamp(start, text.len());
            if start >= end {
                continue;
            }
            if cursor < start {
                spans.push(TextSpan::new(&text[cursor..start], body_style));
            }
            spans.push(TextSpan::new(&text[start..end], atom_style(*tone, theme)));
            cursor = end;
        }
        if cursor < text.len() {
            spans.push(TextSpan::new(&text[cursor..], body_style));
        }
        spans
    }
}

/// 原子色调到主题样式：强调与弱化两档，chip 由场景选择
fn atom_style(tone: AtomTone, theme: &Theme) -> Style {
    match tone {
        AtomTone::Accent => theme.accent(),
        AtomTone::Quiet => theme.dim(),
    }
}

/// 模式标签占的字节数：六列字面加一格空格
fn tag_len(tag: Option<(&str, TagTone)>) -> usize {
    tag.map_or(0, |(label, _)| label.len() + 1)
}

/// 没有提示符的草稿（全屏草稿）的头部窗口：标签之后就是正文
pub fn mode_tag_window(editor: &Editor) -> FieldWindow {
    #[cfg(feature = "vim")]
    {
        FieldWindow::new(tag_len(vim_tag(editor)))
    }
    #[cfg(not(feature = "vim"))]
    {
        let _ = editor;
        FieldWindow::new(0)
    }
}

/// 输入位的模式标签：四段都定宽六列，切模式时正文起点不跳
#[cfg(feature = "vim")]
fn vim_tag(editor: &Editor) -> Option<(&'static str, TagTone)> {
    Some(match editor.vim_mode()? {
        VimMode::Normal => (t("editor.vim_normal"), TagTone::Warning),
        VimMode::Insert => (t("editor.vim_insert"), TagTone::Success),
        VimMode::Visual => (t("editor.vim_visual"), TagTone::Gold),
        VimMode::VisualLine => (t("editor.vim_visual_line"), TagTone::Gold),
    })
}

/// 光标形状跟着持有 caret 的编辑器走：vim 普通/可视模式用块状，插入与替换
/// 之外的普通编辑仍按 `EditMode` 决定
pub fn cursor_shape(editor: &Editor) -> CursorShape {
    #[cfg(feature = "vim")]
    if let Some(mode) = editor.vim_mode() {
        return match mode {
            VimMode::Insert => CursorShape::Bar,
            VimMode::Normal | VimMode::Visual | VimMode::VisualLine => CursorShape::Block,
        };
    }
    match editor.mode() {
        EditMode::Insert => CursorShape::Bar,
        EditMode::Replace => CursorShape::Block,
    }
}

/// 单行窗口：返回显示串、caret 在其中的字节偏移与显示映射
struct LineWindow {
    pub text: String,
    pub caret: usize,
    pub window: FieldWindow,
}

/// 单行输入超出宽度时以 caret 为界向左裁：先尽量留住之前的尾部，
/// 剩余宽度补上之后的头部，只在前导加省略号。窗口记下被裁掉的头部字节数，
/// 以及正文在显示串里的起点
fn line_window(prefix: &str, value: &str, caret: usize, width: u16) -> LineWindow {
    let caret = floor_boundary(value, caret);
    let room = width.saturating_sub(text::width(prefix));
    if text::width(value) <= room {
        return LineWindow {
            text: format!("{prefix}{value}"),
            caret: prefix.len() + caret,
            window: FieldWindow::new(prefix.len()),
        };
    }
    let room = room.saturating_sub(text::width(ELLIPSIS));
    let left = text::tail(&value[..caret], room);
    let right = text::head(&value[caret..], room.saturating_sub(text::width(left)));
    let start = caret - left.len();
    LineWindow {
        text: format!("{prefix}{ELLIPSIS}{left}{right}"),
        caret: prefix.len() + ELLIPSIS.len() + left.len(),
        window: FieldWindow::clipped(start, prefix.len() + ELLIPSIS.len()),
    }
}

/// 输入位的可见窗口：caret 已在窗口内就不动，越界时滚到刚好露出它
pub fn scroll_top(top: usize, caret_row: usize, visible: usize, rows: usize) -> usize {
    let visible = visible.max(1);
    let top = if caret_row < top {
        caret_row
    } else if caret_row >= top + visible {
        caret_row + 1 - visible
    } else {
        top
    };
    top.min(rows.saturating_sub(visible))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn the_window_only_moves_when_the_caret_leaves_it() {
        assert_eq!(scroll_top(0, 3, 8, 20), 0);
        assert_eq!(scroll_top(0, 8, 8, 20), 1);
        assert_eq!(scroll_top(12, 11, 8, 20), 11);
        assert_eq!(scroll_top(12, 19, 8, 20), 12);
        assert_eq!(scroll_top(12, 2, 8, 3), 0);
    }

    #[test]
    fn a_line_that_fits_keeps_its_prefix_and_caret() {
        let window = line_window(" / ", "query", 5, 40);
        assert_eq!(window.text, " / query");
        assert_eq!(window.caret, window.text.len());
        assert_eq!(window.window, FieldWindow::new(3));
    }

    #[test]
    fn a_long_line_keeps_the_caret_in_view_and_maps_back() {
        let text = "0123456789abcdefghij";
        let window = line_window(" / ", text, 15, 10);
        // 只裁头部：前导一个省略号，尾部是正文，不再补省略号
        assert_eq!(window.text, " / …9abcde");
        // 两个方向都对齐：caret 那一格在显示串与原文里是同一个位置
        assert_eq!(window.window.display(15), window.caret);
        assert_eq!(window.window.editor(window.caret), 15);
    }

    #[test]
    fn a_range_clipped_from_the_head_stops_at_the_body() {
        let text = "0123456789abcdefghij";
        let window = line_window(" / ", text, 15, 10);
        // 选区从 0 开始时，显示起点是正文首字节，不落在提示符或省略号上
        assert_eq!(window.window.display(0), " / …".len());
        // 落在提示符、省略号上的点击退到窗口首字节，而不是原文开头
        assert_eq!(window.window.editor(0), 9);
        assert_eq!(
            &text[window.window.editor(0)..window.window.editor(0) + 1],
            "9"
        );
    }

    #[test]
    fn wide_prefixes_are_measured_in_columns() {
        // 前缀 8 列 + 省略号 1 列 + 尾部 4 列；再放一个宽字符就越界了
        let window = line_window("重命名：", "会话名字很长很长", 24, 14);
        assert_eq!(text::width(&window.text), 13);
        assert_eq!(window.text, "重命名：…很长");
        assert_eq!(window.window.display(24), window.caret);
        assert_eq!(window.window.editor(window.caret), 24);
    }

    #[test]
    fn a_card_reserves_border_and_padding() {
        let spec = FieldSpec::chat("draft", "❯ ", "type");
        assert_eq!(spec.inner_width(40), 36);
        let bare = FieldSpec {
            frame: FieldFrame::Bare,
            ..spec
        };
        assert_eq!(bare.inner_width(40), 40);
    }

    #[test]
    fn focus_flips_the_card_border_and_dims_the_prompt() {
        let spec = FieldSpec::chat("draft", "❯ ", "type");
        assert_eq!(spec.frame, FieldFrame::Card { focused: true });
        let blurred = spec.with_focus(false);
        assert_eq!(blurred.frame, FieldFrame::Card { focused: false });
        assert_eq!(blurred.inner_width(40), spec.inner_width(40));
        let theme = Theme::default();
        let editor = Editor::default();
        let text = spec.display(&editor);
        assert_eq!(
            spec.spans(&text, true, &[], &theme)[0].style,
            theme.accent_bold()
        );
        assert_eq!(
            blurred.spans(&text, true, &[], &theme)[0].style,
            theme.dim(),
            "失焦时提示符跟着边框一起变灰"
        );
        let bare = FieldSpec {
            frame: FieldFrame::Bare,
            ..spec
        };
        assert_eq!(bare.with_focus(false).frame, FieldFrame::Bare);
        assert_eq!(
            bare.with_focus(false).spans(&text, true, &[], &theme)[0].style,
            theme.accent_bold(),
            "无边框的输入位没有失焦态"
        );
    }

    #[test]
    fn a_card_icon_sits_on_the_border_without_taking_text_columns() {
        let spec = FieldSpec::chat("draft", "❯ ", "type").with_icon(FieldIcon {
            glyph: "⌸",
            hit: "s-1:chat-sessions",
            hover: false,
        });
        assert_eq!(spec.inner_width(40), 36);
        // 图标是单独的节点，显示串与前缀换算都不变
        let editor = Editor::default();
        assert_eq!(spec.display(&editor), "❯ type");
        assert_eq!(spec.caret_offset(&editor), "❯ ".len());
    }

    #[test]
    fn an_icon_only_widens_its_band_for_symbols() {
        let icon = |glyph| FieldIcon {
            glyph,
            hit: "h",
            hover: false,
        };
        // 符号常缺字，回退字体会把笔形画出格：右边那列内边距一起铺才盖得住
        assert_eq!(icon("⌸").columns(), 2);
        // ASCII 落在格内，多铺一列会像图标右边多了一个空格
        assert_eq!(icon("Y").columns(), 1);
    }

    #[test]
    fn the_display_falls_back_to_the_placeholder() {
        let spec = FieldSpec::chat("draft", "❯ ", "type");
        let editor = Editor::default();
        assert_eq!(spec.display(&editor), "❯ type");
        assert_eq!(spec.window(), FieldWindow::new(4));
    }

    #[test]
    fn the_window_follows_the_caret_until_the_user_scrolls() {
        let mut scroll = FieldScroll::new();
        assert_eq!(
            scroll.top(19, 8, 20),
            12,
            "caret at the end shows the last rows"
        );
        // 用户上滚三行：光标没动，窗口就停在原地等它
        assert!(scroll.scroll_by(-3, 20, 8));
        assert_eq!(scroll.top(19, 8, 20), 9);
    }

    #[test]
    fn a_detached_window_re_attaches_when_the_caret_moves() {
        let mut scroll = FieldScroll::new();
        scroll.top(19, 8, 20);
        scroll.scroll_by(-12, 20, 8);
        // 落在窗口内的同一行：窗口不许跳
        assert_eq!(scroll.top(2, 8, 20), 0);
        // 光标走到窗口外才吸附，刚好把它露在最后一行
        assert_eq!(scroll.top(12, 8, 20), 5);
    }

    #[test]
    fn scrolling_back_to_the_bottom_re_attaches() {
        let mut scroll = FieldScroll::new();
        scroll.top(19, 8, 20);
        assert!(scroll.scroll_by(-20, 20, 8));
        assert_eq!(scroll.offset(), 0);
        assert!(scroll.scroll_by(20, 20, 8));
        assert_eq!(scroll.offset(), 12);
        assert_eq!(
            scroll.top(0, 8, 20),
            0,
            "a re-attached window follows the caret again"
        );
    }

    #[test]
    fn a_draft_that_fits_has_nowhere_to_scroll() {
        let mut scroll = FieldScroll::new();
        assert!(!scroll.scroll_by(-3, 3, 8));
        assert!(!scroll.scroll_by(3, 3, 8));
        assert_eq!(scroll.offset(), 0);
    }

    #[test]
    fn a_chip_span_takes_its_tone_and_the_rest_stays_body() {
        let mut editor = Editor::default();
        editor.insert_text("看 ");
        editor.insert_atom("[image]", AtomTone::Accent, Arc::new("payload"));
        editor.insert_atom("[paste]", AtomTone::Quiet, Arc::new("payload"));
        editor.insert_text(" 完");
        let spec = FieldSpec::chat("draft", "❯ ", "type");
        let theme = Theme::default();
        let text = spec.display(&editor);
        let spans = spec.spans(&text, false, &spec.chips(&editor), &theme);
        assert_eq!(spans.len(), 5);
        assert_eq!(spans[0].text, "❯ ");
        assert_eq!(spans[1].text, "看 ");
        assert_eq!(spans[1].style, theme.body());
        assert_eq!(spans[2].text, "[image]");
        assert_eq!(spans[2].style, theme.accent());
        assert_eq!(spans[3].text, "[paste]");
        assert_eq!(spans[3].style, theme.dim());
        assert_eq!(spans[4].text, " 完");
        assert_eq!(spans[4].style, theme.body());
        // 段首尾相接，总长等于显示串
        let total: usize = spans.iter().map(|span| span.text.len()).sum();
        assert_eq!(total, text.len());
    }

    #[test]
    fn a_chip_paints_its_tone_into_the_frame() {
        let mut editor = Editor::default();
        editor.insert_text("ab");
        editor.insert_atom("[chip]", AtomTone::Accent, Arc::new("payload"));
        let spec = FieldSpec {
            frame: FieldFrame::Bare,
            ..FieldSpec::chat("draft", "❯ ", "type")
        };
        let theme = Theme::default();
        let view = spec.view(&editor, Size::new(20, 1), &theme);
        let mut node = view.node;
        let frame = tui_render::Renderer::new().render(20, 1, &mut node);
        let snapshot = frame.snapshot();
        let row = &snapshot.rows[0];
        let start = usize::from(text::width("❯ ") + 2);
        let chip_cols = usize::from(text::width("[chip]"));
        for (offset, style) in row.styles[start..start + chip_cols].iter().enumerate() {
            let column = start + offset;
            assert_eq!(*style, theme.accent(), "第 {column} 列");
        }
    }

    #[cfg(feature = "vim")]
    #[test]
    fn a_vim_tag_sits_between_the_prompt_and_the_body() {
        use tui_input::{KeyCode, KeyEvent, Modifiers};

        let mut editor = Editor::default();
        editor.insert_text("abc");
        editor.move_to(0, false);
        editor.set_vim_enabled(true);
        let spec = FieldSpec::chat("draft", "❯ ", "type").with_mode_tag(&editor);
        assert_eq!(spec.display(&editor), "❯ NORMAL abc");
        // 头部 = 提示符 4 字节 + 六列标签 + 一空格；正文从第 11 字节起
        assert_eq!(spec.window(), FieldWindow::new(11));
        assert_eq!(spec.caret_offset(&editor), 11);
        // 落在标签上的点击停在正文首字节，正文首字节才是 1
        assert_eq!(spec.editor_offset(11), 0);
        assert_eq!(spec.editor_offset(12), 1);

        // 切到插入只换字面，头部宽度不变
        editor.vim_key(KeyEvent {
            code: KeyCode::Char('i'),
            modifiers: Modifiers::NONE,
        });
        let spec = FieldSpec::chat("draft", "❯ ", "type").with_mode_tag(&editor);
        assert_eq!(spec.display(&editor), "❯ INSERT abc");
        assert_eq!(spec.window(), FieldWindow::new(11));
    }

    #[cfg(feature = "vim")]
    #[test]
    fn a_prefixless_draft_windows_past_the_mode_tag() {
        assert_eq!(mode_tag_window(&Editor::default()), FieldWindow::new(0));

        let mut editor = Editor::default();
        editor.insert_text("abc");
        editor.move_to(0, false);
        editor.set_vim_enabled(true);
        // 全屏草稿没有提示符：正文从标签加一格空格之后起，点标签停在正文首字节
        let window = mode_tag_window(&editor);
        assert_eq!(window, FieldWindow::new(7));
        assert_eq!(window.editor(6), 0);
        assert_eq!(window.editor(8), 1);
    }

    #[cfg(feature = "vim")]
    #[test]
    fn a_vim_tag_takes_its_mode_color() {
        use tui_input::{KeyCode, KeyEvent, Modifiers};

        let theme = Theme::default();
        let mut editor = Editor::default();
        editor.set_vim_enabled(true);
        let spec = FieldSpec::chat("draft", "❯ ", "type").with_mode_tag(&editor);
        let text = spec.display(&editor);
        let spans = spec.spans(&text, true, &spec.chips(&editor), &theme);
        assert_eq!(spans[1].text, "NORMAL ");
        assert_eq!(spans[1].style, theme.warning().bold());

        editor.vim_key(KeyEvent {
            code: KeyCode::Char('i'),
            modifiers: Modifiers::NONE,
        });
        let spec = FieldSpec::chat("draft", "❯ ", "type").with_mode_tag(&editor);
        let text = spec.display(&editor);
        let spans = spec.spans(&text, true, &spec.chips(&editor), &theme);
        assert_eq!(spans[1].text, "INSERT ");
        assert_eq!(spans[1].style, theme.success().bold());
    }

    #[cfg(feature = "vim")]
    #[test]
    fn every_vim_tag_is_six_columns_wide() {
        use crate::i18n::{Lang, t_in};

        // 两种语言都量：正文起点不跳靠的就是四段等宽，只改 en-US 也得拦住
        for language in [Lang::ZhCn, Lang::EnUs] {
            for key in [
                "editor.vim_normal",
                "editor.vim_insert",
                "editor.vim_visual",
                "editor.vim_visual_line",
            ] {
                assert_eq!(text::width(t_in(language, key)), 6, "{key} {language:?}");
            }
        }
    }
}
