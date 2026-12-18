//! Golden frames, layout and virtualization assertions for L2.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use tui_render::{
    Align, BlockNode, Border, BorderSet, CellRect, Column, Constraint, CustomPaint, Direction,
    Frame, HighlightSpan, HitRegion, ImageClass, ImageNode, ImageQuality, ImageSurface, Justify,
    Layer, LayersNode, ListItem, ListNode, Node, Padding, Painter, PixelRect, Rect, Renderer, Size,
    StackNode, Style, TableNode, TextBreak, TextCache, TextNode, TextSpan, VirtualNode,
    VirtualPosition, VirtualSource, VirtualState, WrapMode, measure_node,
};

fn render(width: u16, height: u16, root: &mut Node<'_>) -> Frame {
    Renderer::new().render(width, height, root)
}

struct Recorder {
    size: Size,
    rects: Rc<RefCell<Vec<Rect>>>,
}

impl Recorder {
    fn new(size: Size, rects: Rc<RefCell<Vec<Rect>>>) -> Self {
        Self { size, rects }
    }
}

impl CustomPaint for Recorder {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(
            self.size.width.min(max_width),
            self.size.height.min(max_height),
        )
    }

    fn paint(&self, rect: Rect, _painter: &mut Painter<'_>) {
        self.rects.borrow_mut().push(rect);
    }
}

#[test]
fn horizontal_stack_distributes_length_fill_and_percent() {
    let rects = Rc::new(RefCell::new(Vec::new()));
    let mut root = Node::Stack(
        StackNode::new(Direction::Horizontal)
            .child(
                Constraint::Length(4),
                Node::Custom(Box::new(Recorder::new(Size::new(4, 1), rects.clone()))),
            )
            .child(
                Constraint::Fill(1),
                Node::Custom(Box::new(Recorder::new(Size::ZERO, rects.clone()))),
            )
            .child(
                Constraint::Percent(25),
                Node::Custom(Box::new(Recorder::new(Size::ZERO, rects.clone()))),
            ),
    );
    render(20, 10, &mut root);
    assert_eq!(
        rects.borrow().as_slice(),
        [
            Rect::new(0, 0, 4, 10),
            Rect::new(4, 0, 11, 10),
            Rect::new(15, 0, 5, 10),
        ]
    );
}

#[test]
fn vertical_stack_honours_gap_and_justify() {
    let rects = Rc::new(RefCell::new(Vec::new()));
    let mut root = Node::Stack(
        StackNode::new(Direction::Vertical)
            .gap(1)
            .justify(Justify::End)
            .child(
                Constraint::Length(2),
                Node::Custom(Box::new(Recorder::new(Size::ZERO, rects.clone()))),
            )
            .child(
                Constraint::Length(2),
                Node::Custom(Box::new(Recorder::new(Size::ZERO, rects.clone()))),
            ),
    );
    render(10, 10, &mut root);
    assert_eq!(
        rects.borrow().as_slice(),
        [Rect::new(0, 5, 10, 2), Rect::new(0, 8, 10, 2)]
    );
}

#[test]
fn block_border_title_and_padding_are_golden() {
    let mut root = Node::Block(
        BlockNode::new()
            .border(Border::new(BorderSet::Single))
            .title("t")
            .padding(Padding::all(1))
            .child(Node::Text(TextNode::plain("hello world"))),
    );
    let frame = render(20, 6, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "┌─t────────────────┐");
    assert_eq!(lines[1], "│                  │");
    assert_eq!(lines[2], "│ hello world      │");
    assert_eq!(lines[5], "└──────────────────┘");
}

#[test]
fn block_background_survives_text() {
    let mut root = Node::Block(
        BlockNode::new()
            .style(Style::new().bg(tui_render::Color::Blue))
            .padding(Padding::symmetric(0, 1))
            .child(Node::Text(TextNode::styled(
                "hi",
                Style::new().fg(tui_render::Color::White),
            ))),
    );
    let frame = render(6, 1, &mut root);
    let cell = frame.canvas().get(1, 0).unwrap();
    assert_eq!(cell.symbol, "h");
    assert_eq!(cell.style.bg, Some(tui_render::Color::Blue));
    assert_eq!(cell.style.fg, Some(tui_render::Color::White));
}

#[test]
fn table_renders_header_cells_and_separator() {
    let mut table = TableNode::new(vec![
        Column::new(Constraint::Length(5)),
        Column::new(Constraint::Fill(1)),
    ]);
    table.header = vec!["name".to_owned(), "value".to_owned()];
    table.rows = vec![
        vec!["a".to_owned(), "1".to_owned()],
        vec!["long".to_owned(), "2".to_owned()],
    ];
    let mut root = Node::Table(table);
    let frame = render(20, 5, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "name│value");
    assert_eq!(lines[1], "────────────────────");
    assert_eq!(lines[2], "a   │1");
    assert_eq!(lines[3], "long│2");
    assert!(frame.canvas().get(0, 0).unwrap().style.bold);
}

#[test]
fn table_cells_wrap_at_the_painted_cell_width() {
    let mut table = TableNode::new(vec![
        Column::new(Constraint::Length(5)),
        Column::new(Constraint::Length(5)),
    ]);
    table.header = vec!["abcde".to_owned(), "x".to_owned()];
    table.rows = vec![vec!["1".to_owned(), "2".to_owned()]];
    let mut root = Node::Table(table);
    let frame = render(20, 6, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "abcd│x");
    assert_eq!(lines[1], "e   │");
    assert_eq!(lines[2], "─".repeat(10));
    assert_eq!(lines[3], "1   │2");
}

#[test]
fn table_min_and_max_columns_size_to_their_content() {
    let mut table = TableNode::new(vec![
        Column::new(Constraint::Min(2)),
        Column::new(Constraint::Max(10)),
    ]);
    table.header = vec!["name".to_owned(), "id".to_owned()];
    table.rows = vec![vec!["abc".to_owned(), "1".to_owned()]];
    let mut cache = TextCache::default();
    let mut root = Node::Table(table);
    assert_eq!(measure_node(&root, 40, 10, &mut cache).width, 7);

    let frame = render(40, 6, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "name│id");
    assert_eq!(lines[1], "─".repeat(7));
    assert_eq!(lines[2], "abc │1");
}

#[test]
fn table_max_column_wraps_at_its_cap() {
    let mut table = TableNode::new(vec![
        Column::new(Constraint::Length(4)),
        Column::new(Constraint::Max(4)),
    ]);
    table.header = vec!["id".to_owned(), "name".to_owned()];
    table.rows = vec![vec!["1".to_owned(), "alice".to_owned()]];
    let mut root = Node::Table(table);
    let frame = render(20, 6, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "id │name");
    assert_eq!(lines[1], "─".repeat(8));
    assert_eq!(lines[2], "1  │alic");
    assert_eq!(lines[3], "   │e");
}

#[test]
fn an_empty_content_sized_column_resolves_to_nothing() {
    let mut table = TableNode::new(vec![
        Column::new(Constraint::Length(4)),
        Column::new(Constraint::Max(6)),
    ]);
    table.header = vec!["id".to_owned(), String::new()];
    table.rows = vec![vec!["1".to_owned(), String::new()]];
    let mut root = Node::Table(table);
    let frame = render(20, 4, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "id");
    assert_eq!(lines[1], "─".repeat(4));
    assert_eq!(lines[2], "1");
}

#[test]
fn image_placeholder_reserves_its_own_size() {
    let mut root = Node::Image(ImageNode::new("img", 8, 3).alt("photo"));
    let frame = render(12, 4, &mut root);
    assert_eq!(
        frame.images(),
        &[tui_render::ImagePlacement {
            id: "img".to_owned(),
            payload: None,
            rect: CellRect::new(0, 0, 8, 3),
            visible: Rect::new(0, 0, 8, 3),
            source: PixelRect::default(),
            z: 0,
        }]
    );
    assert!(frame.canvas().to_text().contains("photo"));
}

#[test]
fn image_surface_registers_pixels_for_the_placement() {
    let surface = Arc::new(ImageSurface {
        width: 8,
        height: 3,
        rgba: vec![0x20; 8 * 3 * 4],
    });
    let mut root = Node::Image(ImageNode::surface(
        "img",
        Arc::clone(&surface),
        ImageClass::Photo,
        8,
        3,
    ));
    let frame = render(12, 4, &mut root);
    assert_eq!(frame.images().len(), 1);
    let placement = &frame.images()[0];
    assert_eq!(placement.id, "img");
    assert_eq!(placement.payload.as_deref(), Some("img"));
    assert_eq!(placement.rect, CellRect::new(0, 0, 8, 3));
    assert_eq!(placement.visible, Rect::new(0, 0, 8, 3));
    assert_eq!(placement.source, PixelRect::full(&surface));
    assert!(placement.is_fully_visible(&surface));
    let payload = frame.image_payload("img").expect("payload");
    assert_eq!(payload.surface, surface);
    assert!(payload.encoded.is_none());
    assert!(frame.image_payload("missing").is_none());
}

#[test]
fn partially_visible_images_keep_the_full_rect_and_crop_the_source() {
    struct Scrolled(Arc<ImageSurface>);

    impl CustomPaint for Scrolled {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
            painter.with_translate(-2, |painter| {
                painter.image_surface(
                    "img",
                    Arc::clone(&self.0),
                    ImageClass::Photo,
                    ImageQuality::Photo,
                    Rect::new(0, 0, 8, 4),
                );
            });
        }
    }

    let surface = Arc::new(ImageSurface {
        width: 8,
        height: 4,
        rgba: vec![0x40; 8 * 4 * 4],
    });
    let mut root = Node::Custom(Box::new(Scrolled(Arc::clone(&surface))));
    let frame = render(10, 5, &mut root);
    let placement = &frame.images()[0];
    assert_eq!(placement.rect, CellRect::new(0, -2, 8, 4));
    assert_eq!(placement.visible, Rect::new(0, 0, 8, 2));
    assert_eq!(
        placement.source,
        PixelRect {
            x: 0,
            y: 2,
            width: 8,
            height: 2,
        },
        "隐藏的上半部分必须从源矩形里扣掉"
    );
    assert!(!placement.is_fully_visible(&surface));
}

#[test]
fn shared_payloads_keep_distinct_placements_without_overwriting_pixels() {
    struct Icons(Arc<ImageSurface>);

    impl CustomPaint for Icons {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
            painter.image_surface_with_payload(
                "icon:first",
                "icon",
                Arc::clone(&self.0),
                ImageClass::Photo,
                ImageQuality::Photo,
                Rect::new(0, 0, 2, 2),
            );
            painter.image_surface_with_payload(
                "icon:second",
                "icon",
                Arc::clone(&self.0),
                ImageClass::Photo,
                ImageQuality::Photo,
                Rect::new(3, 0, 2, 2),
            );
        }
    }

    let surface = Arc::new(ImageSurface {
        width: 2,
        height: 2,
        rgba: vec![0x80; 2 * 2 * 4],
    });
    let mut root = Node::Custom(Box::new(Icons(Arc::clone(&surface))));
    let frame = render(10, 4, &mut root);
    assert_eq!(frame.images().len(), 2);
    assert_eq!(frame.images()[0].id, "icon:first");
    assert_eq!(frame.images()[1].id, "icon:second");
    assert_eq!(frame.images()[0].payload.as_deref(), Some("icon"));
    assert_eq!(frame.images()[1].payload.as_deref(), Some("icon"));
    assert_eq!(
        frame
            .image_payload("icon")
            .map(|payload| payload.surface.as_ref()),
        Some(surface.as_ref())
    );
}

#[test]
fn images_occluded_by_an_opaque_layer_leave_a_blocker() {
    let surface = Arc::new(ImageSurface {
        width: 4,
        height: 2,
        rgba: vec![0x10; 4 * 2 * 4],
    });
    let mut root = Node::Layers(LayersNode {
        layers: vec![
            Layer {
                node: Node::Image(ImageNode::surface(
                    "img",
                    Arc::clone(&surface),
                    ImageClass::Photo,
                    4,
                    2,
                )),
                opaque: None,
            },
            Layer {
                node: Node::Text(TextNode::plain("overlay")),
                opaque: Some(Rect::new(0, 0, 6, 3)),
            },
        ],
    });
    let frame = render(10, 5, &mut root);
    let placement = &frame.images()[0];
    assert!(
        frame
            .hits()
            .blockers()
            .any(|blocker| blocker.z > placement.z
                && !blocker.rect.intersect(placement.visible).is_empty()),
        "遮挡层要在图片之上留下 blocker，终端据此不发射"
    );
}

#[test]
fn hit_regions_and_blockers_follow_the_painter_z() {
    struct Overlay;
    impl CustomPaint for Overlay {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
            painter.with_z(0, |painter| {
                painter.add_hit(HitRegion::new("base", Rect::new(0, 0, 10, 5)));
                painter.request_cursor(5, 4, tui_render::CursorShape::Block);
            });
            painter.with_z(10, |painter| {
                painter.block(Rect::new(0, 0, 10, 5));
                painter.add_hit(HitRegion::new("overlay", Rect::new(1, 1, 3, 1)));
                painter.request_cursor(2, 2, tui_render::CursorShape::Bar);
            });
            let _ = rect;
        }
    }

    let mut root = Node::Custom(Box::new(Overlay));
    let frame = render(10, 5, &mut root);
    assert!(frame.hits().hit_test(5, 4).is_none());
    assert_eq!(frame.hits().hit_test(1, 1).unwrap().id, "overlay");
    let cursor = frame.cursor().unwrap();
    assert_eq!(
        (cursor.x, cursor.y, cursor.shape),
        (2, 2, tui_render::CursorShape::Bar)
    );
}

#[test]
fn a_popup_layer_covers_content_stacked_below_it() {
    struct HitOnly(&'static str);

    impl CustomPaint for HitOnly {
        fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
            Size::new(max_width, max_height)
        }

        fn paint(&self, _rect: Rect, painter: &mut Painter<'_>) {
            painter.add_hit(HitRegion::new(self.0, Rect::new(0, 0, 10, 5)));
        }
    }

    let stacked = Node::Layers(LayersNode {
        layers: (0..30)
            .map(|_| Layer {
                node: Node::Custom(Box::new(HitOnly("base"))),
                opaque: None,
            })
            .collect(),
    });
    let mut root = Node::Layers(LayersNode {
        layers: vec![
            Layer {
                node: stacked,
                opaque: None,
            },
            Layer {
                node: Node::Custom(Box::new(HitOnly("popup"))),
                opaque: Some(Rect::new(0, 0, 10, 5)),
            },
        ],
    });
    let frame = render(10, 5, &mut root);
    assert_eq!(
        frame.hits().hit_test(1, 1).map(|hit| hit.id.as_str()),
        Some("popup")
    );
}

#[test]
fn custom_nodes_measure_text_through_the_shared_cache() {
    struct Wrapped;
    impl CustomPaint for Wrapped {
        fn measure(&self, max_width: u16, max_height: u16, cache: &mut TextCache) -> Size {
            let wrapped = cache.wrap("abcdef", max_width, WrapMode::Wrap);
            Size::new(max_width, wrapped.height().min(max_height))
        }

        fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
            painter.text(
                rect,
                "abcdef",
                Style::default(),
                WrapMode::Wrap,
                Align::Left,
            );
        }
    }

    let mut root = Node::Stack(
        StackNode::new(Direction::Vertical)
            .child(Constraint::Min(0), Node::Custom(Box::new(Wrapped)))
            .child(Constraint::Min(0), Node::text("tail")),
    );
    let frame = render(4, 4, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "abcd");
    assert_eq!(lines[1], "ef");
    assert_eq!(lines[2], "tail");
}

#[test]
fn multi_span_text_keeps_each_span_style() {
    let mut root = Node::Text(TextNode::from_spans(vec![
        TextSpan::new("ab", Style::new().bold()),
        TextSpan::new("cd", Style::new().fg(tui_render::Color::Red)),
    ]));
    let frame = render(10, 2, &mut root);
    assert_eq!(frame.canvas().get(0, 0).unwrap().symbol, "a");
    assert!(frame.canvas().get(0, 0).unwrap().style.bold);
    assert_eq!(frame.canvas().get(2, 0).unwrap().symbol, "c");
    assert_eq!(
        frame.canvas().get(2, 0).unwrap().style.fg,
        Some(tui_render::Color::Red)
    );
}

/// 折行后的每一行只吃与本行相交的 span：首行折出的续行仍属首段，下一段不会提前渗入
#[test]
fn wrapped_rows_take_only_the_spans_they_intersect() {
    let red = Style::new().fg(tui_render::Color::Red);
    let blue = Style::new().fg(tui_render::Color::Blue);
    let mut root = Node::Text(TextNode::from_spans(vec![
        TextSpan::new("aaaa bbbb", red),
        TextSpan::new("\ncccc", blue),
    ]));
    let frame = render(4, 3, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines, ["aaaa", "bbbb", "cccc"]);
    let fg = |x, y| frame.canvas().get(x, y).unwrap().style.fg;
    assert_eq!(fg(0, 0), Some(tui_render::Color::Red));
    assert_eq!(fg(0, 1), Some(tui_render::Color::Red), "续行跟着首段的颜色");
    assert_eq!(fg(0, 2), Some(tui_render::Color::Blue));
}

/// 多段长文本：每行从自己那一段起画，段数再多也不串色、不漏段
#[test]
fn a_long_run_of_spans_starts_each_row_at_its_own_span() {
    let red = Style::new().fg(tui_render::Color::Red);
    let blue = Style::new().fg(tui_render::Color::Blue);
    let mut spans = vec![TextSpan::new("ab", red)];
    for index in 1..40 {
        spans.push(TextSpan::new(
            "\nab",
            if index % 2 == 0 { red } else { blue },
        ));
    }
    let mut root = Node::Text(TextNode::from_spans(spans));
    let frame = render(2, 6, &mut root);
    for y in 0..6u16 {
        let expected = if y % 2 == 0 {
            tui_render::Color::Red
        } else {
            tui_render::Color::Blue
        };
        assert_eq!(
            frame.canvas().get(0, y).unwrap().style.fg,
            Some(expected),
            "第 {y} 行"
        );
    }
}

#[test]
fn text_is_clipped_to_its_own_rect() {
    let mut root = Node::Stack(
        StackNode::new(Direction::Horizontal)
            .child(
                Constraint::Length(2),
                Node::Text(TextNode::plain("abcdef").wrap(WrapMode::NoWrap)),
            )
            .child(Constraint::Length(2), Node::Text(TextNode::plain("XY"))),
    );
    let frame = render(10, 1, &mut root);
    assert_eq!(frame.canvas().to_text(), "abXY");
}

struct OffsetText;

impl CustomPaint for OffsetText {
    fn measure(&self, _max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(6, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        painter.text(
            Rect::new(rect.x.saturating_sub(1), rect.y, 6, 1),
            "abc",
            Style::default(),
            WrapMode::NoWrap,
            Align::Left,
        );
    }
}

#[test]
fn text_starting_left_of_the_clip_draws_the_visible_tail() {
    let mut root = Node::Block(
        BlockNode::new()
            .border(Border::new(BorderSet::Single))
            .child(Node::Custom(Box::new(OffsetText))),
    );
    let frame = render(10, 3, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[1], format!("│bc{}│", " ".repeat(6)));
}

#[test]
fn area_clips_its_child_to_the_given_rect() {
    let mut root = Node::Area {
        rect: Rect::new(0, 0, 4, 2),
        child: Box::new(Node::Text(TextNode::plain("hello"))),
    };
    let frame = render(10, 5, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "hell");
    assert_eq!(lines[1], "o");
    assert_eq!(lines[2], "");
}

#[test]
fn area_inside_a_content_sized_block_reserves_its_rect() {
    let mut cache = TextCache::default();
    let block = Node::Block(
        BlockNode::new()
            .border(Border::new(BorderSet::Single))
            .child(Node::Area {
                rect: Rect::new(0, 0, 6, 3),
                child: Box::new(Node::text("body")),
            }),
    );
    assert_eq!(measure_node(&block, 12, 8, &mut cache).height, 5);

    let mut root = Node::Stack(
        StackNode::new(Direction::Vertical)
            .child(Constraint::Min(0), block)
            .child(Constraint::Min(0), Node::text("tail")),
    );
    let frame = render(12, 8, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "┌──────────┐");
    assert_eq!(lines[1], format!("│body{}│", " ".repeat(6)));
    assert_eq!(lines[4], "└──────────┘");
    assert_eq!(lines[5], "tail");
}

#[test]
fn area_measures_the_extent_of_its_rect_from_the_parent_origin() {
    let mut cache = TextCache::default();
    let area = Node::Area {
        rect: Rect::new(1, 2, 4, 1),
        child: Box::new(Node::text("ab")),
    };
    assert_eq!(measure_node(&area, 10, 5, &mut cache), Size::new(5, 3));
}

#[test]
fn area_is_clipped_by_the_rect_its_parent_assigns() {
    let mut root = Node::Block(
        BlockNode::new()
            .border(Border::new(BorderSet::Single))
            .child(Node::Area {
                rect: Rect::new(0, 0, 6, 3),
                child: Box::new(Node::text("one\ntwo\nthree")),
            }),
    );
    let frame = render(10, 3, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "┌────────┐");
    assert!(lines[1].starts_with("│one"));
    assert_eq!(lines[2], "└────────┘");
    assert!(!text.contains("two"));
}

struct Lines {
    len: usize,
    heights: Vec<u16>,
    painted: Cell<usize>,
    last_width: Cell<u16>,
}

impl Lines {
    fn flat(len: usize) -> Self {
        Self {
            len,
            heights: vec![1; len],
            painted: Cell::new(0),
            last_width: Cell::new(0),
        }
    }

    fn with_first_height(len: usize, first: u16) -> Self {
        let mut heights = vec![1; len];
        heights[0] = first;
        Self {
            len,
            heights,
            painted: Cell::new(0),
            last_width: Cell::new(0),
        }
    }

    fn uniform(len: usize, height: u16) -> Self {
        Self {
            len,
            heights: vec![height; len],
            painted: Cell::new(0),
            last_width: Cell::new(0),
        }
    }
}

impl VirtualSource for Lines {
    fn len(&self) -> usize {
        self.len
    }

    fn measure(&self, index: usize, width: u16, _cache: &mut tui_render::TextCache) -> u16 {
        self.last_width.set(width);
        self.heights.get(index).copied().unwrap_or(1)
    }

    fn paint(&self, index: usize, rect: Rect, painter: &mut Painter<'_>) {
        self.painted.set(self.painted.get() + 1);
        painter.text(
            rect,
            &format!("line {index}"),
            Style::default(),
            WrapMode::NoWrap,
            Align::Left,
        );
    }
}

fn render_virtual(
    source: Rc<dyn VirtualSource>,
    state: &Rc<RefCell<VirtualState>>,
    width: u16,
    height: u16,
) -> Frame {
    let mut root = Node::Virtual(VirtualNode {
        source,
        state: Rc::clone(state),
    });
    Renderer::new().render(width, height, &mut root)
}

#[test]
fn virtual_list_paints_only_the_visible_window() {
    let source = Rc::new(Lines::flat(100_000));
    let state = Rc::new(RefCell::new(VirtualState::new()));
    let frame = render_virtual(source.clone(), &state, 20, 5);
    assert!(frame.canvas().to_text().contains("line 0"));
    assert!(
        source.painted.get() <= 20,
        "painted {}",
        source.painted.get()
    );
    assert_eq!(state.borrow().top(), 0);
}

#[test]
fn virtual_list_lays_out_measured_rows_on_the_first_frame() {
    let source = Rc::new(Lines::uniform(10, 3));
    let state = Rc::new(RefCell::new(VirtualState::new()));
    let first = render_virtual(source.clone(), &state, 20, 10)
        .canvas()
        .to_text();
    let lines: Vec<&str> = first.lines().collect();
    assert_eq!(lines[0], "line 0");
    assert_eq!(lines[1], "");
    assert_eq!(lines[2], "");
    assert_eq!(lines[3], "line 1");
    assert_eq!(lines[9], "line 3");
    assert_eq!(
        render_virtual(source.clone(), &state, 20, 10)
            .canvas()
            .to_text(),
        first
    );
}

#[test]
fn virtual_list_scrolls_to_the_requested_row() {
    let source = Rc::new(Lines::flat(100_000));
    let state = Rc::new(RefCell::new(VirtualState::new()));
    state.borrow_mut().position = VirtualPosition::Row { index: 50, cut: 0 };
    let frame = render_virtual(source.clone(), &state, 20, 5);
    assert!(frame.canvas().to_text().contains("line 50"));
    assert!(
        source.painted.get() <= 25,
        "painted {}",
        source.painted.get()
    );
}

#[test]
fn virtual_list_sticky_state_follows_the_bottom() {
    let source = Rc::new(Lines::flat(100_000));
    let state = Rc::new(RefCell::new(VirtualState::bottom()));
    let frame = render_virtual(source.clone(), &state, 20, 5);
    let text = frame.canvas().to_text();
    assert_eq!(text.lines().next(), Some("line 99995"), "{text}");
    assert!(text.contains("line 99999"), "{text}");
    assert!(state.borrow().at_bottom());
}

/// 首帧的行高全是估算：贴底必须从尾部反推。按估算算偏移会把视口落在中间，
/// 底部几行被顶出去，而且每帧都往下漂一行
#[test]
fn virtual_list_anchors_the_bottom_before_the_rows_are_measured() {
    let source = Rc::new(Lines::uniform(100, 2));
    let state = Rc::new(RefCell::new(VirtualState::bottom()));
    let first = render_virtual(source.clone(), &state, 20, 5)
        .canvas()
        .to_text();
    assert!(
        first.contains("line 99"),
        "bottom row missing:
{first}"
    );
    let second = render_virtual(source.clone(), &state, 20, 5)
        .canvas()
        .to_text();
    assert_eq!(first, second, "a stuck view must not drift between frames");
}

/// 按行滚动走一行测一行，落在整行上：滚上去再滚回来回到同一位置
#[test]
fn virtual_list_scrolls_whole_rows_and_returns_to_the_same_place() {
    let source = Rc::new(Lines::uniform(100, 3));
    let state = Rc::new(RefCell::new(VirtualState::bottom()));
    let mut cache = TextCache::new();
    render_virtual(source.clone(), &state, 20, 5);
    for _ in 0..6 {
        state
            .borrow_mut()
            .scroll_lines(-1, source.as_ref(), 20, 5, &mut cache);
    }
    assert_eq!(
        state.borrow().position,
        VirtualPosition::Row { index: 96, cut: 1 }
    );
    for _ in 0..6 {
        state
            .borrow_mut()
            .scroll_lines(1, source.as_ref(), 20, 5, &mut cache);
    }
    assert!(
        state.borrow().at_bottom(),
        "scrolling back must re-anchor the bottom"
    );
}

#[test]
fn virtual_list_keeps_the_anchor_when_rows_above_are_measured() {
    let source = Rc::new(Lines::with_first_height(100_000, 4));
    let state = Rc::new(RefCell::new(VirtualState::new()));
    state.borrow_mut().position = VirtualPosition::Row { index: 5, cut: 0 };
    render_virtual(source.clone(), &state, 20, 5);
    assert_eq!(
        state.borrow().position,
        VirtualPosition::Row { index: 5, cut: 0 },
        "measurement must not move the anchor row"
    );
}

#[test]
fn virtual_list_remeasures_after_a_width_change() {
    let source = Rc::new(Lines::flat(1_000));
    let state = Rc::new(RefCell::new(VirtualState::new()));
    render_virtual(source.clone(), &state, 20, 5);
    assert_eq!(source.last_width.get(), 20);
    let measured = state.borrow().measured_count();
    assert!(measured > 0);

    render_virtual(source.clone(), &state, 10, 5);
    assert_eq!(source.last_width.get(), 10);
    assert!(state.borrow().measured_count() > 0);
    assert_eq!(state.borrow().measured(0), Some(1));
}

#[test]
fn virtual_list_keeps_measured_rows_when_the_source_grows() {
    let source = Rc::new(Lines::flat(100));
    let state = Rc::new(RefCell::new(VirtualState::new()));
    render_virtual(source.clone(), &state, 20, 6);
    let measured = state.borrow().measured_count();
    assert!(measured > 0);

    let grown = Rc::new(Lines::flat(120));
    render_virtual(grown, &state, 20, 6);
    assert!(
        state.borrow().measured_count() >= measured && state.borrow().measured(0).is_some(),
        "growing the source must keep the rows measured so far"
    );
    assert_eq!(state.borrow().len(), 120);
}

#[test]
fn list_scroll_and_selection_are_offset_correctly() {
    let items = (0..10)
        .map(|index| ListItem {
            text: TextNode::plain(format!("line {index}")),
            style: Style::default(),
        })
        .collect();
    let mut list = ListNode::new(items);
    list.scroll = 5;
    list.selected = Some(5);
    let mut root = Node::List(list);
    let frame = render(20, 4, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "› line 5");
    assert_eq!(lines[1], "  line 6");
}

#[test]
fn list_items_wrap_at_the_text_width_left_of_the_marker() {
    let items = vec![ListItem {
        text: TextNode::plain("abcdefghij"),
        style: Style::default(),
    }];
    let mut root = Node::List(ListNode::new(items));
    let frame = render(10, 3, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "  abcdefgh");
    assert_eq!(lines[1], "  ij");
}

#[test]
fn list_selection_background_survives_item_text() {
    let items = vec![ListItem {
        text: TextNode::plain("x"),
        style: Style::default(),
    }];
    let mut list = ListNode::new(items);
    list.selected = Some(0);
    list.selected_style = Style::new().bg(tui_render::Color::Blue);
    let mut root = Node::List(list);
    let frame = render(6, 1, &mut root);

    let marker = frame.canvas().get(0, 0).unwrap();
    assert_eq!(marker.style.bg, Some(tui_render::Color::Blue));
    let text = frame.canvas().get(2, 0).unwrap();
    assert_eq!(text.symbol, "x");
    assert_eq!(text.style.bg, Some(tui_render::Color::Blue));
}

#[test]
fn selectable_text_registers_rows_and_maps_grapheme_offsets() {
    let mut root = Node::Text(
        TextNode::plain("ab你")
            .wrap(WrapMode::NoWrap)
            .selectable("body"),
    );
    let frame = render(6, 2, &mut root);
    let texts = frame.texts();
    let region = texts.region("body").expect("selectable region");
    assert_eq!(region.text.as_ref(), "ab你");
    assert_eq!(region.rows.len(), 1);
    assert_eq!(region.rows[0].range, 0..5);
    assert_eq!(region.rows[0].width, 4);
    assert_eq!(region.rows[0].break_after, TextBreak::Hard);

    assert_eq!(texts.point_at(0, 0).unwrap().offset, 0);
    assert_eq!(texts.point_at(2, 0).unwrap().offset, 2);
    // The right half of a wide glyph snaps to its end.
    assert_eq!(texts.point_at(3, 0).unwrap().offset, 5);
    assert!(texts.point_at(6, 0).is_none());
}

#[test]
fn selectable_text_marks_soft_and_hard_breaks() {
    let mut root = Node::Text(TextNode::plain("hello world\nnext").selectable("body"));
    let frame = render(6, 4, &mut root);
    let region = frame.texts().region("body").expect("selectable region");
    let breaks: Vec<TextBreak> = region.rows.iter().map(|row| row.break_after).collect();
    assert_eq!(breaks, [TextBreak::Soft, TextBreak::Hard, TextBreak::Hard]);
}

#[test]
fn highlight_patches_styles_without_clearing_glyphs() {
    let mut root = Node::Text(
        TextNode::styled("ab", Style::new().fg(tui_render::Color::Red)).selectable("body"),
    );
    let mut frame = render(4, 1, &mut root);
    frame.highlight(
        &[HighlightSpan {
            rect: Rect::new(1, 0, 1, 1),
            z: 0,
        }],
        Style::new().reverse(),
    );
    let first = frame.canvas().get(0, 0).unwrap();
    let second = frame.canvas().get(1, 0).unwrap();
    assert_eq!(first.symbol, "a");
    assert!(!first.style.reverse);
    assert_eq!(second.symbol, "b");
    assert!(second.style.reverse);
    assert_eq!(second.style.fg, Some(tui_render::Color::Red));
}

#[test]
fn highlight_does_not_bleed_through_an_opaque_layer() {
    let base = Node::Text(TextNode::styled(
        "body",
        Style::new().fg(tui_render::Color::Red),
    ));
    let toast = Node::Area {
        rect: Rect::new(0, 1, 6, 1),
        child: Box::new(Node::Text(TextNode::styled(
            "toast",
            Style::new().fg(tui_render::Color::Blue),
        ))),
    };
    let mut root = Node::Layers(LayersNode {
        layers: vec![
            Layer {
                node: base,
                opaque: None,
            },
            Layer {
                node: toast,
                // The toast covers columns 2..6 of row 1.
                opaque: Some(Rect::new(2, 1, 4, 1)),
            },
        ],
    });
    let mut frame = render(6, 2, &mut root);
    frame.highlight(
        &[
            HighlightSpan {
                rect: Rect::new(0, 0, 6, 1),
                z: 0,
            },
            HighlightSpan {
                rect: Rect::new(0, 1, 6, 1),
                z: 0,
            },
        ],
        Style::new().reverse(),
    );
    assert!(frame.canvas().get(0, 0).unwrap().style.reverse);
    // The uncovered left part still highlights; the toast part stays clean.
    assert!(frame.canvas().get(1, 1).unwrap().style.reverse);
    assert!(!frame.canvas().get(2, 1).unwrap().style.reverse);
    assert_eq!(
        frame.canvas().get(2, 1).unwrap().symbol,
        "a",
        "the toast glyph survives the clipped highlight"
    );
}

#[test]
fn clipped_text_keeps_full_row_mapping_for_selection() {
    let mut root = Node::Text(
        TextNode::plain("abcdef")
            .wrap(WrapMode::NoWrap)
            .selectable("body"),
    );
    let frame = render(4, 1, &mut root);
    let region = frame.texts().region("body").expect("selectable region");
    assert_eq!(region.rect, Rect::new(0, 0, 4, 1));
    assert_eq!(region.rows[0].width, 6);
    assert_eq!(frame.texts().point_at(3, 0).unwrap().offset, 3);
    assert!(frame.texts().point_at(4, 0).is_none());
}

#[test]
fn scroll_view_clamps_and_translates_content() {
    let children = (0..10)
        .map(|index| tui_render::StackChild {
            size: Constraint::Length(1),
            node: Node::Text(TextNode::plain(format!("line {index}"))),
        })
        .collect();
    let child = Node::Stack(StackNode {
        direction: Direction::Vertical,
        gap: 0,
        justify: Justify::Start,
        children,
    });
    let state = Rc::new(Cell::new(tui_render::ScrollState {
        offset: 6,
        sticky: false,
    }));
    let mut root = Node::Scroll(tui_render::ScrollNode {
        child: Box::new(child),
        state,
    });
    let frame = render(20, 4, &mut root);
    let text = frame.canvas().to_text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "line 6");
    assert_eq!(lines[3], "line 9");
}

#[test]
fn span_hits_land_on_the_rows_the_text_is_painted_on() {
    let spans = vec![
        TextSpan::new("first\n", Style::default()),
        TextSpan::new("second line\n", Style::default()).hit("row-1"),
    ];
    let mut root = Node::Text(TextNode::from_spans(spans).selectable("body"));
    let frame = render(6, 4, &mut root);
    assert!(
        frame.hits().hit_test(0, 0).is_none(),
        "untagged rows stay selectable text only"
    );
    assert_eq!(frame.hits().hit_test(0, 1).unwrap().id, "row-1");
    assert_eq!(
        frame.hits().hit_test(0, 2).unwrap().id,
        "row-1",
        "a wrapped line reports one id per row"
    );
    assert_eq!(
        frame.hits().iter().filter(|hit| hit.id == "row-1").count(),
        2
    );
}

#[test]
fn two_hits_on_one_row_keep_their_own_columns() {
    let mut root = Node::Text(TextNode::from_spans(vec![
        TextSpan::new("ab", Style::default()).hit("left"),
        TextSpan::new(" · ", Style::default()),
        TextSpan::new("cd", Style::default()).hit("right"),
    ]));
    let frame = render(20, 1, &mut root);
    assert_eq!(frame.hits().hit_test(0, 0).unwrap().id, "left");
    assert_eq!(frame.hits().hit_test(1, 0).unwrap().id, "left");
    assert!(
        frame.hits().hit_test(2, 0).is_none(),
        "分隔符不属于任何按钮"
    );
    assert_eq!(frame.hits().hit_test(5, 0).unwrap().id, "right");
    let rect = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "right")
        .map(|hit| hit.rect)
        .unwrap();
    assert_eq!(rect, Rect::new(5, 0, 2, 1));
}

#[test]
fn layers_paint_in_order_and_opaque_surfaces_hide_lower_hits() {
    let base = Node::Text(TextNode::from_spans(vec![
        TextSpan::new("..........", Style::default()).hit("base"),
    ]));
    let panel = Node::Area {
        rect: Rect::new(2, 0, 5, 1),
        child: Box::new(Node::Text(TextNode::from_spans(vec![
            TextSpan::new("panel", Style::default()).hit("panel"),
        ]))),
    };
    let mut root = Node::Layers(LayersNode {
        layers: vec![
            Layer {
                node: base,
                opaque: None,
            },
            Layer {
                node: panel,
                opaque: Some(Rect::new(0, 0, 10, 1)),
            },
        ],
    });
    let frame = render(10, 1, &mut root);
    assert_eq!(
        frame.canvas().to_text().lines().next().unwrap(),
        "..panel..."
    );
    assert_eq!(frame.hits().hit_test(3, 0).unwrap().id, "panel");
    assert!(
        frame.hits().hit_test(0, 0).is_none(),
        "the opaque surface covers the layer below, not only the panel"
    );
}
