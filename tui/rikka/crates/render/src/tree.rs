//! Render tree nodes, layout constraints and scroll state.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use crate::{
    Align, Border, ImageClass, ImageQuality, ImageSurface, Padding, Painter, Rect, Size, Style,
    TextCache, TextNode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    SpaceBetween,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Constraint {
    Length(u16),
    Percent(u16),
    Fill(u16),
    /// At least the given size, growing to fit the measured content.
    Min(u16),
    /// At most the given size, shrinking to fit the measured content.
    Max(u16),
}

impl Constraint {
    pub const FILL: Self = Self::Fill(1);
}

pub enum Node<'a> {
    Empty,
    Text(TextNode),
    Block(BlockNode<'a>),
    Stack(StackNode<'a>),
    List(ListNode),
    Table(TableNode),
    Scroll(ScrollNode<'a>),
    Virtual(VirtualNode),
    /// Paints `child` at `rect`, an offset inside the rect the parent assigns,
    /// and clips to it. Measures as that rect's extent.
    Area {
        rect: Rect,
        child: Box<Node<'a>>,
    },
    /// 同一点绘制多个子节点，后面的层级覆盖前面的层级
    Layers(LayersNode<'a>),
    Image(ImageNode),
    Custom(Box<dyn CustomPaint + 'a>),
}

impl Node<'_> {
    pub fn text(text: impl Into<String>) -> Node<'static> {
        Node::Text(TextNode::plain(text))
    }

    pub fn styled_text(text: impl Into<String>, style: Style) -> Node<'static> {
        Node::Text(TextNode::styled(text, style))
    }

    pub fn empty() -> Node<'static> {
        Node::Empty
    }
}

pub struct StackNode<'a> {
    pub direction: Direction,
    pub gap: u16,
    pub justify: Justify,
    pub children: Vec<StackChild<'a>>,
}

impl<'a> StackNode<'a> {
    pub fn new(direction: Direction) -> Self {
        Self {
            direction,
            gap: 0,
            justify: Justify::Start,
            children: Vec::new(),
        }
    }

    pub fn child(mut self, size: Constraint, node: Node<'a>) -> Self {
        self.children.push(StackChild { size, node });
        self
    }

    pub const fn gap(mut self, gap: u16) -> Self {
        self.gap = gap;
        self
    }

    pub const fn justify(mut self, justify: Justify) -> Self {
        self.justify = justify;
        self
    }
}

pub struct StackChild<'a> {
    pub size: Constraint,
    pub node: Node<'a>,
}

pub struct BlockNode<'a> {
    pub padding: Padding,
    pub border: Option<Border>,
    pub title: Option<TextNode>,
    pub style: Style,
    pub child: Option<Box<Node<'a>>>,
}

impl<'a> BlockNode<'a> {
    pub fn new() -> Self {
        Self {
            padding: Padding::ZERO,
            border: None,
            title: None,
            style: Style::default(),
            child: None,
        }
    }

    pub const fn padding(mut self, padding: Padding) -> Self {
        self.padding = padding;
        self
    }

    pub const fn border(mut self, border: Border) -> Self {
        self.border = Some(border);
        self
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(TextNode::plain(title));
        self
    }

    pub fn title_node(mut self, title: TextNode) -> Self {
        self.title = Some(title);
        self
    }

    pub const fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    pub fn child(mut self, child: Node<'a>) -> Self {
        self.child = Some(Box::new(child));
        self
    }
}

impl Default for BlockNode<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// Cells reserved on the left of every list row for the selection marker.
pub(crate) const LIST_MARKER_WIDTH: u16 = 2;

pub struct ListItem {
    pub text: TextNode,
    pub style: Style,
}

pub struct ListNode {
    pub items: Vec<ListItem>,
    pub scroll: u32,
    pub selected: Option<usize>,
    pub style: Style,
    pub selected_style: Style,
}

impl ListNode {
    pub fn new(items: Vec<ListItem>) -> Self {
        Self {
            items,
            scroll: 0,
            selected: None,
            style: Style::default(),
            selected_style: Style::default(),
        }
    }

    /// Width available to item text; the marker column is reserved on the left.
    pub(crate) fn text_width(&self, width: u16) -> u16 {
        width.saturating_sub(LIST_MARKER_WIDTH)
    }
}

/// A table column. `Min` / `Max` size to the widest cell in the column;
/// `Length` / `Percent` / `Fill` ignore the content.
pub struct Column {
    pub constraint: Constraint,
    pub align: Align,
}

impl Column {
    pub const fn new(constraint: Constraint) -> Self {
        Self {
            constraint,
            align: Align::Left,
        }
    }

    pub const fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }
}

pub struct TableNode {
    pub columns: Vec<Column>,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub header_style: Style,
    pub cell_style: Style,
    pub border_style: Style,
    pub separator: bool,
}

impl TableNode {
    pub fn new(columns: Vec<Column>) -> Self {
        Self {
            columns,
            header: Vec::new(),
            rows: Vec::new(),
            header_style: Style::new().bold(),
            cell_style: Style::default(),
            border_style: Style::default().dim(),
            separator: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScrollState {
    /// Offset in terminal rows.
    pub offset: u32,
    /// Follow the bottom when content grows; only cleared while the view is
    /// actually above the bottom.
    pub sticky: bool,
}

impl ScrollState {
    pub const fn new() -> Self {
        Self {
            offset: 0,
            sticky: false,
        }
    }

    pub const fn sticky() -> Self {
        Self {
            offset: 0,
            sticky: true,
        }
    }

    pub fn scroll_to(&mut self, offset: u32, content: u32, viewport: u16) {
        self.offset = offset.min(max_offset(content, viewport));
        self.sticky = self.is_at_bottom(content, viewport);
    }

    pub fn scroll_by(&mut self, delta: i32, content: u32, viewport: u16) {
        self.scroll_to(self.offset.saturating_add_signed(delta), content, viewport);
    }

    pub fn to_bottom(&mut self, content: u32, viewport: u16) {
        self.sticky = true;
        self.offset = max_offset(content, viewport);
    }

    /// Reconciles with a new content height or viewport: a stuck view follows
    /// the bottom, a detached one is clamped and re-attaches only when pushed
    /// past the bottom. Equal offsets prove nothing while rows are unmeasured
    /// estimates.
    pub fn clamp(&mut self, content: u32, viewport: u16) {
        let max = max_offset(content, viewport);
        if self.sticky {
            self.offset = max;
        } else if self.offset > max {
            self.offset = max;
            self.sticky = true;
        }
    }

    pub fn is_at_bottom(&self, content: u32, viewport: u16) -> bool {
        self.offset >= max_offset(content, viewport)
    }
}

pub const fn max_offset(content: u32, viewport: u16) -> u32 {
    content.saturating_sub(viewport as u32)
}

pub trait VirtualSource {
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn estimated_height(&self, _index: usize, _width: u16) -> u16 {
        1
    }

    fn measure(&self, index: usize, width: u16, cache: &mut TextCache) -> u16;

    fn paint(&self, index: usize, rect: Rect, painter: &mut Painter<'_>);
}

/// Rows covered by one entry of the height index. Block sums keep the index at
/// a few KB for a 100k-row list; a dense `u32` prefix would cost 400KB alone.
const HEIGHT_BLOCK: usize = 128;

/// 虚拟列表的滚动位置
///
/// 行高是懒测量的，只有锚在行上的位置在被测量之后依然成立：按绝对行数记的
/// 偏移会随上方行被测量而漂移，视口边沿就会空出几行，或者把末尾顶出去
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtualPosition {
    /// 第一条可见行，以及它被视口上沿挡住的行数
    Row { index: usize, cut: u16 },
    /// 贴底：新内容到达时视图跟着末尾走
    Bottom,
}

impl Default for VirtualPosition {
    fn default() -> Self {
        Self::Row { index: 0, cut: 0 }
    }
}

/// Row heights and their running total for one [`VirtualNode`].
///
/// Every row owns a `u16` slot — its estimate until it is measured — plus one
/// bit in `measured`. One `u32` sum per [`HEIGHT_BLOCK`] rows answers where a
/// row starts and is shifted in place on a measurement, so measuring never
/// rebuilds the whole index.
#[derive(Debug, Clone, Default)]
pub struct VirtualState {
    heights: Vec<u16>,
    measured: Vec<u64>,
    measured_count: usize,
    /// Fenwick tree over `heights` chunks; slot 0 is unused.
    block_sums: Vec<u32>,
    width: Option<u16>,
    pub position: VirtualPosition,
}

impl VirtualState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bottom() -> Self {
        Self {
            position: VirtualPosition::Bottom,
            ..Self::default()
        }
    }

    pub fn len(&self) -> usize {
        self.heights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    pub fn measured(&self, index: usize) -> Option<u16> {
        self.is_measured(index).then(|| self.heights[index])
    }

    /// Rows whose real height is known. Footers read this every frame, so it
    /// is maintained as a counter instead of a scan.
    pub fn measured_count(&self) -> usize {
        self.measured_count
    }

    /// 视图是否贴在末尾：新内容到达时跟着走，滚动轨据此隐藏提示
    pub fn at_bottom(&self) -> bool {
        matches!(self.position, VirtualPosition::Bottom)
    }

    /// 视口是否已经顶到内容第一行：贴边往上的推进到此为止
    ///
    /// 贴底时内容不高于一屏也算在顶，否则会一直往前推却永远不生效
    pub fn at_top(&self, viewport: u16) -> bool {
        match self.position {
            VirtualPosition::Row { index, cut } => index == 0 && cut == 0,
            VirtualPosition::Bottom => self.content_height() <= u32::from(viewport),
        }
    }

    /// 把当前视口顶端固化成具体行：卡片展开/收起时从这一行继续往下画，
    /// 上方内容不动，增减只发生在下方
    pub fn anchor_top(
        &mut self,
        source: &dyn VirtualSource,
        width: u16,
        viewport: u16,
        cache: &mut TextCache,
    ) {
        let (index, cut) = self.top_row(source, width, viewport, cache);
        self.position = VirtualPosition::Row { index, cut };
    }

    /// 把指定行放到视口顶端：收起卡片后回到它的首行
    pub fn anchor_row(&mut self, index: usize) {
        self.position = VirtualPosition::Row { index, cut: 0 };
    }

    /// 视口顶端所在的内容行号。贴底时末尾就在视口里，直接给总高度，
    /// 调用方（滚动轨）按 `content - viewport` 夹到可滚范围
    pub fn top(&self) -> u32 {
        match self.position {
            VirtualPosition::Bottom => self.content_height(),
            VirtualPosition::Row { index, cut } => {
                self.offset_of(index).saturating_add(u32::from(cut))
            }
        }
    }

    /// 按行滚动。行高未知时就地测量，走一行测一行，所以每次滚动都落在整行上，
    /// 不会因为估高和实高的差而漂移
    pub fn scroll_lines(
        &mut self,
        delta: i32,
        source: &dyn VirtualSource,
        width: u16,
        viewport: u16,
        cache: &mut TextCache,
    ) {
        if delta == 0 || source.is_empty() {
            return;
        }
        let (mut index, mut cut) = self.top_row(source, width, viewport, cache);
        if delta < 0 {
            for _ in 0..delta.unsigned_abs() {
                if cut > 0 {
                    cut -= 1;
                } else if index > 0 {
                    index -= 1;
                    cut = self
                        .height_of(index, source, width, cache)
                        .saturating_sub(1);
                } else {
                    break;
                }
            }
        } else {
            for _ in 0..delta.unsigned_abs() {
                let height = self.height_of(index, source, width, cache);
                if cut.saturating_add(1) < height {
                    cut += 1;
                } else if index + 1 < source.len() {
                    index += 1;
                    cut = 0;
                } else {
                    self.position = VirtualPosition::Bottom;
                    return;
                }
            }
        }
        self.position = VirtualPosition::Row { index, cut };
        self.settle_bottom(viewport, source, width, cache);
    }

    /// 视图已经落在最后一屏就改成贴底：滚轮把最后一行顶进视口时不会停在差一行的
    /// 位置；行重建后变矮，锚点越界或把底部顶出视口时也收回贴底，下方不留空。
    /// 判定只走一屏的行
    pub fn settle_bottom(
        &mut self,
        viewport: u16,
        source: &dyn VirtualSource,
        width: u16,
        cache: &mut TextCache,
    ) {
        let VirtualPosition::Row { index, cut } = self.position else {
            return;
        };
        let (bottom, bottom_cut) = self.bottom_row(source, width, viewport, cache);
        if index > bottom || (index == bottom && cut >= bottom_cut) {
            self.position = VirtualPosition::Bottom;
        }
    }

    pub(crate) fn is_measured(&self, index: usize) -> bool {
        index < self.heights.len() && self.measured[index / 64] & (1u64 << (index % 64)) != 0
    }

    /// Drops measurements from `index` on. The rows stay in the height table as
    /// estimates until they are measured again, so scroll offsets do not jump
    /// when a tail is rewritten.
    pub fn invalidate_from(&mut self, index: usize) {
        let index = index.min(self.heights.len());
        if index == 0 {
            self.measured.fill(0);
            self.measured_count = 0;
            return;
        }
        for row in index..self.heights.len() {
            let word = row / 64;
            let bit = 1u64 << (row % 64);
            if self.measured[word] & bit != 0 {
                self.measured[word] &= !bit;
                self.measured_count -= 1;
            }
        }
    }

    /// 行高，没测过就现场测
    pub(crate) fn height_of(
        &mut self,
        index: usize,
        source: &dyn VirtualSource,
        width: u16,
        cache: &mut TextCache,
    ) -> u16 {
        match self.measured(index) {
            Some(height) => height,
            None => {
                let height = source.measure(index, width, cache);
                self.set_height(index, height);
                height
            }
        }
    }

    /// Total height of every row, measured or estimated.
    pub fn content_height(&self) -> u32 {
        self.sum_blocks(self.blocks())
    }

    /// 高度表对齐到 `source` 之后的内容总高
    ///
    /// 行表只在绘制虚拟列表时 `sync`。滚动轨在组装节点之前就要总高，
    /// 首帧或行表刚重建时直接读 [`content_height`](Self::content_height) 会得到 0
    pub fn content_height_of(&mut self, source: &dyn VirtualSource, width: u16) -> u32 {
        self.sync(source, width);
        self.content_height()
    }

    /// Height above `index`, i.e. the sum of the rows before it.
    pub(crate) fn offset_of(&self, index: usize) -> u32 {
        let index = index.min(self.heights.len());
        let block = index / HEIGHT_BLOCK;
        let mut total = self.sum_blocks(block);
        for height in &self.heights[block * HEIGHT_BLOCK..index] {
            total = total.saturating_add(u32::from(*height));
        }
        total
    }

    /// 视口顶端所在的行与行内偏移；贴底时从末尾反推一屏
    fn top_row(
        &mut self,
        source: &dyn VirtualSource,
        width: u16,
        viewport: u16,
        cache: &mut TextCache,
    ) -> (usize, u16) {
        match self.position {
            VirtualPosition::Row { index, cut } => (index, cut),
            VirtualPosition::Bottom => self.bottom_row(source, width, viewport, cache),
        }
    }

    /// 贴底时视口顶端那一行：从末尾往上量够一屏
    pub(crate) fn bottom_row(
        &mut self,
        source: &dyn VirtualSource,
        width: u16,
        viewport: u16,
        cache: &mut TextCache,
    ) -> (usize, u16) {
        let mut index = source.len();
        let mut used = 0u32;
        while index > 0 && used < u32::from(viewport) {
            index -= 1;
            used = used.saturating_add(u32::from(self.height_of(index, source, width, cache)));
        }
        (
            index,
            u16::try_from(used.saturating_sub(u32::from(viewport))).unwrap_or(u16::MAX),
        )
    }

    /// Fits the cache to `source` at `width`. A new width or a shorter source
    /// drops every measurement; appending keeps the rows already measured.
    pub(crate) fn sync(&mut self, source: &dyn VirtualSource, width: u16) {
        let len = source.len();
        let refit = self.width != Some(width) || len < self.heights.len();
        if !refit && len == self.heights.len() {
            return;
        }
        if refit {
            self.heights.clear();
            self.measured.clear();
            self.measured_count = 0;
            self.width = Some(width);
        }
        self.heights
            .extend((self.heights.len()..len).map(|index| source.estimated_height(index, width)));
        self.measured.resize(self.heights.len().div_ceil(64), 0);
        self.reindex();
    }

    pub(crate) fn set_height(&mut self, index: usize, height: u16) -> bool {
        if index >= self.heights.len() {
            return false;
        }
        let measured = self.is_measured(index);
        if measured && self.heights[index] == height {
            return false;
        }
        let previous = self.heights[index];
        self.heights[index] = height;
        if !measured {
            self.measured[index / 64] |= 1u64 << (index % 64);
            self.measured_count += 1;
        }
        if previous != height {
            self.shift_block_sums(index, i32::from(height) - i32::from(previous));
        }
        true
    }

    fn blocks(&self) -> usize {
        self.heights.len().div_ceil(HEIGHT_BLOCK)
    }

    fn sum_blocks(&self, mut blocks: usize) -> u32 {
        let mut total = 0u32;
        while blocks > 0 {
            total = total.saturating_add(self.block_sums[blocks]);
            blocks -= lowest_bit(blocks);
        }
        total
    }

    fn shift_block_sums(&mut self, index: usize, delta: i32) {
        let blocks = self.blocks();
        let mut node = index / HEIGHT_BLOCK + 1;
        while node <= blocks {
            self.block_sums[node] = if delta >= 0 {
                self.block_sums[node].saturating_add(delta.unsigned_abs())
            } else {
                self.block_sums[node].saturating_sub(delta.unsigned_abs())
            };
            node += lowest_bit(node);
        }
    }

    /// Rebuilds the block index from `heights`; only runs when the row count or
    /// the width changes.
    fn reindex(&mut self) {
        let blocks = self.blocks();
        self.block_sums.clear();
        self.block_sums.resize(blocks + 1, 0);
        for (block, heights) in self.heights.chunks(HEIGHT_BLOCK).enumerate() {
            let sum = heights
                .iter()
                .map(|height| u32::from(*height))
                .fold(0u32, u32::saturating_add);
            let mut node = block + 1;
            while node <= blocks {
                self.block_sums[node] = self.block_sums[node].saturating_add(sum);
                node += lowest_bit(node);
            }
        }
    }
}

fn lowest_bit(value: usize) -> usize {
    value & value.wrapping_neg()
}

/// 叠加层：按顺序绘制，后面的盖住前面的
pub struct LayersNode<'a> {
    pub layers: Vec<Layer<'a>>,
}

pub struct Layer<'a> {
    pub node: Node<'a>,
    /// 该层遮住别的层时给出的遮挡面（屏幕坐标）。遮挡只让更低的 z 失效，
    /// 本层与更高层的命中区仍可点；`None` 表示只叠加、不遮挡
    pub opaque: Option<Rect>,
}

pub struct ScrollNode<'a> {
    pub child: Box<Node<'a>>,
    /// 节点只读这一帧的偏移；`Cell` 让绘制时的夹取回写给宿主
    pub state: Rc<Cell<ScrollState>>,
}

pub struct VirtualNode {
    /// 行来源随节点一起持有，节点因此不借屏状态
    pub source: Rc<dyn VirtualSource>,
    pub state: Rc<RefCell<VirtualState>>,
}

pub struct ImageNode {
    pub id: String,
    /// Pixels shared by several placements use the same payload id; `None`
    /// keeps the placement's own id as the payload.
    pub payload: Option<String>,
    pub width: u16,
    pub height: u16,
    pub alt: String,
    pub style: Style,
    /// Real pixels for the terminal image layer; `None` keeps the placeholder.
    pub surface: Option<Arc<ImageSurface>>,
    /// Pre-encoded payload from the media layer; the terminal reuses it only
    /// when the protocol matches and the image is not cropped.
    pub encoded: Option<Arc<str>>,
    /// Palette and dithering tier for the terminal encoder.
    pub quality: ImageQuality,
    /// Source budget class: which per-image ceiling the terminal applies.
    pub class: ImageClass,
}

impl ImageNode {
    pub fn new(id: impl Into<String>, width: u16, height: u16) -> Self {
        Self {
            id: id.into(),
            payload: None,
            width,
            height,
            alt: String::new(),
            style: Style::default(),
            surface: None,
            encoded: None,
            quality: ImageQuality::Photo,
            class: ImageClass::Photo,
        }
    }

    pub fn surface(
        id: impl Into<String>,
        surface: Arc<ImageSurface>,
        class: ImageClass,
        width: u16,
        height: u16,
    ) -> Self {
        Self {
            id: id.into(),
            payload: None,
            width,
            height,
            alt: String::new(),
            style: Style::default(),
            surface: Some(surface),
            encoded: None,
            quality: ImageQuality::Photo,
            class,
        }
    }

    /// A full payload: pixels, optional pre-encoded content, quality tier and
    /// the source budget class.
    pub fn pixels(
        id: impl Into<String>,
        surface: Arc<ImageSurface>,
        encoded: Option<Arc<str>>,
        quality: ImageQuality,
        class: ImageClass,
        width: u16,
        height: u16,
    ) -> Self {
        Self {
            id: id.into(),
            payload: None,
            width,
            height,
            alt: String::new(),
            style: Style::default(),
            surface: Some(surface),
            encoded,
            quality,
            class,
        }
    }

    pub fn alt(mut self, alt: impl Into<String>) -> Self {
        self.alt = alt.into();
        self
    }

    /// Shares pixels with other placements while keeping this node's own id.
    pub fn payload(mut self, payload: impl Into<String>) -> Self {
        self.payload = Some(payload.into());
        self
    }

    pub const fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }
}

/// A node that lays out and paints itself.
///
/// `measure` receives the renderer's shared [`TextCache`], so a custom widget
/// wraps text at the same cost as the built-in ones and its height stays
/// consistent with what [`Painter::text`] draws.
pub trait CustomPaint {
    fn measure(&self, max_width: u16, max_height: u16, cache: &mut TextCache) -> Size;

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(Vec<u16>);

    impl VirtualSource for Fixed {
        fn len(&self) -> usize {
            self.0.len()
        }

        fn estimated_height(&self, index: usize, _width: u16) -> u16 {
            self.0[index]
        }

        fn measure(&self, index: usize, _width: u16, _cache: &mut TextCache) -> u16 {
            self.0[index]
        }

        fn paint(&self, _index: usize, _rect: Rect, _painter: &mut Painter<'_>) {}
    }

    /// The block sums must answer offsets exactly like a plain running total,
    /// including across block boundaries and after heights change.
    #[test]
    fn block_index_matches_a_running_total() {
        let mut heights: Vec<u16> = (0..1000).map(|index| index % 6 + 1).collect();
        let mut state = VirtualState::new();
        state.sync(&Fixed(heights.clone()), 10);

        let updated = [0, 1, 127, 128, 129, 640, 999];
        for index in updated {
            heights[index] += 3;
            assert!(state.set_height(index, heights[index]));
        }
        assert_eq!(state.measured_count(), updated.len());

        let mut total = 0u32;
        for (index, height) in heights.iter().enumerate() {
            assert_eq!(state.offset_of(index), total, "offset of {index}");
            total += u32::from(*height);
        }
        assert_eq!(state.content_height(), total);
    }

    #[test]
    fn a_new_width_refits_the_index_from_estimates() {
        let source = Fixed(vec![2; 300]);
        let mut state = VirtualState::new();
        state.sync(&source, 10);
        state.set_height(0, 9);
        assert_eq!(state.measured(0), Some(9));
        assert_eq!(state.content_height(), 9 + 299 * 2);

        state.sync(&source, 20);
        assert_eq!(state.measured(0), None);
        assert_eq!(state.content_height(), 300 * 2);
    }

    #[test]
    fn scrolling_content_that_fits_keeps_following_the_bottom() {
        let mut scroll = ScrollState::sticky();
        scroll.clamp(4, 10);
        scroll.scroll_by(-3, 4, 10);
        assert!(scroll.sticky);
        assert_eq!(scroll.offset, 0);

        scroll.scroll_to(0, 4, 10);
        assert!(scroll.sticky);
    }

    #[test]
    fn scrolling_back_onto_the_bottom_re_attaches() {
        let mut scroll = ScrollState::sticky();
        scroll.clamp(100, 10);

        scroll.scroll_by(-5, 100, 10);
        assert!(!scroll.sticky);
        assert_eq!(scroll.offset, 85);

        scroll.scroll_by(3, 100, 10);
        assert!(!scroll.sticky);

        scroll.scroll_by(5, 100, 10);
        assert!(scroll.sticky);
        assert_eq!(scroll.offset, 90);
    }

    #[test]
    fn clamping_shrunk_content_onto_the_bottom_re_attaches() {
        let mut scroll = ScrollState::sticky();
        scroll.clamp(100, 10);
        scroll.scroll_by(-5, 100, 10);
        assert!(!scroll.sticky);

        scroll.clamp(80, 10);
        assert!(scroll.sticky);
        assert_eq!(scroll.offset, 70);
    }

    #[test]
    fn anchoring_the_top_row_keeps_it_until_the_user_scrolls() {
        let source = Fixed(vec![1; 20]);
        let mut state = VirtualState::new();
        state.sync(&source, 10);
        let mut cache = TextCache::new();

        // 落在最后一屏顶端时，贴底吸附会把它拉回 Bottom
        state.position = VirtualPosition::Row { index: 10, cut: 0 };
        state.settle_bottom(10, &source, 10, &mut cache);
        assert!(state.at_bottom());

        // 锚住顶部后，内容增高时不再被吸附拉走
        state.position = VirtualPosition::Row { index: 5, cut: 0 };
        state.anchor_top(&source, 10, 10, &mut cache);
        state.settle_bottom(10, &source, 10, &mut cache);
        assert_eq!(state.position, VirtualPosition::Row { index: 5, cut: 0 });

        // 用户滚动后重新跟随贴底
        state.scroll_lines(30, &source, 10, 10, &mut cache);
        assert!(state.at_bottom());
    }

    #[test]
    fn anchoring_the_top_still_recovers_a_row_past_the_end() {
        let source = Fixed(vec![1; 4]);
        let mut state = VirtualState::new();
        state.sync(&source, 10);
        let mut cache = TextCache::new();

        // 行数变短后锚点越界，吸附兜底不放过
        state.position = VirtualPosition::Row { index: 9, cut: 0 };
        state.anchor_top(&source, 10, 10, &mut cache);
        state.settle_bottom(10, &source, 10, &mut cache);
        assert!(state.at_bottom());
    }

    #[test]
    fn anchoring_the_top_falls_back_to_bottom_when_everything_fits() {
        let source = Fixed(vec![1; 4]);
        let mut state = VirtualState::new();
        state.sync(&source, 4);
        let mut cache = TextCache::new();

        state.position = VirtualPosition::Bottom;
        state.anchor_top(&source, 4, 10, &mut cache);
        state.settle_bottom(10, &source, 4, &mut cache);
        assert!(state.at_bottom());
    }

    /// 内容变矮后锚点已越过最后一屏：回贴底，别把末尾顶到视口上方留一片空
    #[test]
    fn a_shrunk_transcript_returns_to_the_bottom() {
        let tall = Fixed(vec![1; 30]);
        let short = Fixed(vec![1; 20]);
        let mut state = VirtualState::new();
        let mut cache = TextCache::new();
        state.sync(&tall, 10);

        state.anchor_row(12);
        state.settle_bottom(10, &tall, 10, &mut cache);
        assert_eq!(state.position, VirtualPosition::Row { index: 12, cut: 0 });

        state.sync(&short, 10);
        state.settle_bottom(10, &short, 10, &mut cache);
        assert!(state.at_bottom());
    }

    /// 锚点在最后一屏里但行内位置偏下：同样回贴底，补满最后一行
    #[test]
    fn an_overscrolled_anchor_snaps_back_to_fill_the_last_screen() {
        let source = Fixed(vec![2; 20]);
        let mut state = VirtualState::new();
        state.sync(&source, 10);
        let mut cache = TextCache::new();

        state.position = VirtualPosition::Row { index: 15, cut: 3 };
        state.settle_bottom(9, &source, 10, &mut cache);
        assert!(state.at_bottom());
    }
}
