//! Render gallery: interactive L2 acceptance surface plus headless smoke and
//! release benchmark modes.

use std::cell::{Cell, RefCell};
use std::env;
use std::error::Error;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use rikka_tui::chip::{self, Chip};
use rikka_tui::highlight::{self, Language};
use rikka_tui::section::{self, Section};
use rikka_tui::theme::Theme;
use tui_input::{InputEvent, KeyCode};
use tui_render::{
    Align, BlockNode, Border, BorderSet, Column, Constraint, CursorShape, CustomPaint, Direction,
    HitAction, HitRegion, ImageNode, Layer, LayersNode, ListItem, ListNode, Node, Padding, Painter,
    Rect, Renderer, Size, StackNode, Style, TableNode, TextCache, TextNode, TextSpan, VirtualNode,
    VirtualPosition, VirtualSource, VirtualState, WrapMode,
};
use tui_shell::Action;
use tui_terminal::{TerminalOptions, TerminalSession};

const TRANSCRIPT_LINES: usize = 100_000;
const LIST_ITEMS: u32 = 200;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Text = 1,
    Blocks = 2,
    ListTable = 3,
    HitCursor = 4,
    Image = 5,
    Transcript = 6,
    Code = 7,
    Tooltip = 8,
    SectionChip = 9,
}

impl Page {
    const ALL: [Page; 9] = [
        Page::Text,
        Page::Blocks,
        Page::ListTable,
        Page::HitCursor,
        Page::Image,
        Page::Transcript,
        Page::Code,
        Page::Tooltip,
        Page::SectionChip,
    ];

    const fn title(self) -> &'static str {
        match self {
            Page::Text => "text & wrap",
            Page::Blocks => "blocks & borders",
            Page::ListTable => "list & table",
            Page::HitCursor => "hit & cursor",
            Page::Image => "image placeholder",
            Page::Transcript => "10 万行 transcript",
            Page::Code => "syntax highlight",
            Page::Tooltip => "tooltip panels",
            Page::SectionChip => "section & chip",
        }
    }
}

struct SyntheticLines {
    len: usize,
    painted: Cell<usize>,
}

impl SyntheticLines {
    fn flat(len: usize) -> Self {
        Self {
            len,
            painted: Cell::new(0),
        }
    }
}

impl VirtualSource for SyntheticLines {
    fn len(&self) -> usize {
        self.len
    }

    fn measure(&self, _index: usize, _width: u16, _cache: &mut tui_render::TextCache) -> u16 {
        1
    }

    fn paint(&self, index: usize, rect: Rect, painter: &mut Painter<'_>) {
        self.painted.set(self.painted.get() + 1);
        painter.text(
            rect,
            &format!("transcript line {index:06}"),
            Style::default(),
            WrapMode::NoWrap,
            Align::Left,
        );
    }
}

struct GalleryState {
    page: Page,
    renderer: Renderer,
    transcript: Rc<RefCell<VirtualState>>,
    source: Rc<SyntheticLines>,
    list_scroll: u32,
    last_frame_ms: f64,
    last_painted: usize,
}

impl GalleryState {
    fn new() -> Self {
        Self {
            page: Page::Text,
            renderer: Renderer::new(),
            transcript: Rc::new(RefCell::new(VirtualState::bottom())),
            source: Rc::new(SyntheticLines::flat(TRANSCRIPT_LINES)),
            list_scroll: 0,
            last_frame_ms: 0.0,
            last_painted: 0,
        }
    }
}

enum Command {
    Interactive,
    Smoke,
    Bench,
    Help,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("render-gallery: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    match parse_args(&env::args().skip(1).collect::<Vec<_>>())? {
        Command::Interactive => interactive(),
        Command::Smoke => smoke(),
        Command::Bench => bench(),
        Command::Help => {
            print_help();
            Ok(())
        }
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    match args.first().map(String::as_str) {
        None => Ok(Command::Interactive),
        Some("--smoke") => Ok(Command::Smoke),
        Some("--bench") => Ok(Command::Bench),
        Some("-h") | Some("--help") => Ok(Command::Help),
        Some(other) => Err(format!("unknown argument `{other}`; run --help")),
    }
}

fn print_help() {
    println!("render-gallery");
    println!("usage: render-gallery [--smoke | --bench | --help]");
    println!("  (no flag)  interactive gallery");
    println!("  --smoke    headless page and virtualization assertions");
    println!("  --bench    release scroll benchmark (16 ms / frame budget)");
}

fn interactive() -> Result<(), Box<dyn Error>> {
    let mut session = TerminalSession::enter_with(TerminalOptions::default())?;
    session.set_title("Agent TUI · render gallery")?;
    let mut state = GalleryState::new();

    loop {
        let (width, height) = session.size()?;
        state.source.painted.set(0);
        let (elapsed_ms, painted) = {
            let GalleryState {
                page,
                renderer,
                transcript,
                source,
                list_scroll,
                last_frame_ms,
                last_painted,
            } = &mut state;
            let mut root = page_node(
                *page,
                transcript,
                source,
                *list_scroll,
                *last_frame_ms,
                *last_painted,
            );
            let started = Instant::now();
            let frame = renderer.render(width, height, &mut root);
            let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
            let painted = source.painted.get();
            session.draw_frame(&frame)?;
            drop(root);
            (elapsed_ms, painted)
        };
        state.last_frame_ms = elapsed_ms;
        state.last_painted = painted;

        let event = session.read_event()?;
        if handle_event(&event, &mut state, width, height) {
            break;
        }
    }

    Ok(())
}

fn handle_event(event: &InputEvent, state: &mut GalleryState, width: u16, height: u16) -> bool {
    let InputEvent::Key(key) = event else {
        return false;
    };
    if key.modifiers.ctrl && matches!(key.code, KeyCode::Char('c')) {
        return true;
    }
    let viewport = height.saturating_sub(2);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return true,
        KeyCode::Char('1') => state.page = Page::Text,
        KeyCode::Char('2') => state.page = Page::Blocks,
        KeyCode::Char('3') => state.page = Page::ListTable,
        KeyCode::Char('4') => state.page = Page::HitCursor,
        KeyCode::Char('5') => state.page = Page::Image,
        KeyCode::Char('6') => state.page = Page::Transcript,
        KeyCode::Char('7') => state.page = Page::Code,
        KeyCode::Char('8') => state.page = Page::Tooltip,
        KeyCode::Char('9') => state.page = Page::SectionChip,
        KeyCode::Char('j') | KeyCode::Down => scroll(state, 1, width, viewport),
        KeyCode::Char('k') | KeyCode::Up => scroll(state, -1, width, viewport),
        KeyCode::PageDown => scroll(state, 10, width, viewport),
        KeyCode::PageUp => scroll(state, -10, width, viewport),
        KeyCode::Home => jump(state, 0),
        KeyCode::End => jump(state, u32::MAX),
        KeyCode::Char('s') if state.page == Page::Transcript => {
            let mut transcript = state.transcript.borrow_mut();
            transcript.position = if transcript.at_bottom() {
                VirtualPosition::Row { index: 0, cut: 0 }
            } else {
                VirtualPosition::Bottom
            };
        }
        KeyCode::Char('r') => {
            *state.transcript.borrow_mut() = VirtualState::bottom();
            state.list_scroll = 0;
        }
        _ => {}
    }
    false
}

fn scroll(state: &mut GalleryState, delta: i32, width: u16, viewport: u16) {
    match state.page {
        Page::ListTable => {
            state.list_scroll = state
                .list_scroll
                .saturating_add_signed(delta)
                .min(LIST_ITEMS.saturating_sub(1));
        }
        Page::Transcript => state.transcript.borrow_mut().scroll_lines(
            delta,
            state.source.as_ref(),
            width,
            viewport,
            state.renderer.cache(),
        ),
        _ => {}
    }
}

fn jump(state: &mut GalleryState, offset: u32) {
    match state.page {
        Page::ListTable => state.list_scroll = offset.min(LIST_ITEMS.saturating_sub(1)),
        Page::Transcript => {
            state.transcript.borrow_mut().position = if offset == u32::MAX {
                VirtualPosition::Bottom
            } else {
                VirtualPosition::Row {
                    index: offset as usize,
                    cut: 0,
                }
            };
        }
        _ => {}
    }
}

fn page_node(
    page: Page,
    transcript: &Rc<RefCell<VirtualState>>,
    source: &Rc<SyntheticLines>,
    list_scroll: u32,
    frame_ms: f64,
    painted: usize,
) -> Node<'static> {
    let footer = if page == Page::Transcript {
        let state = transcript.borrow();
        format!(
            " offset {} · measured {} · painted {} · {frame_ms:.2} ms ",
            state.top(),
            state.measured_count(),
            painted
        )
    } else {
        format!(" {frame_ms:.2} ms ")
    };
    let content = match page {
        Page::Text => page_text(),
        Page::Blocks => page_blocks(),
        Page::ListTable => page_list_table(list_scroll),
        Page::HitCursor => Node::Custom(Box::new(HitDemo)),
        Page::Image => page_images(),
        Page::Transcript => Node::Virtual(VirtualNode {
            source: source.clone() as Rc<dyn VirtualSource>,
            state: Rc::clone(transcript),
        }),
        Page::Code => page_code(),
        Page::Tooltip => page_tooltip(),
        Page::SectionChip => page_section_chip(),
    };
    chrome(
        format!(
            " L2 render gallery · {} · 1-9 switch · j/k scroll · s sticky · r reset · q quit ",
            page.title()
        ),
        footer,
        content,
    )
}

fn chrome(title: String, footer_text: String, content: Node<'static>) -> Node<'static> {
    Node::Stack(
        StackNode::new(Direction::Vertical)
            .child(Constraint::Length(1), header(title))
            .child(Constraint::Fill(1), content)
            .child(Constraint::Length(1), footer(footer_text)),
    )
}

fn header(text: String) -> Node<'static> {
    Node::Block(
        BlockNode::new()
            .style(Style::new().bg(tui_render::Color::Blue))
            .padding(Padding::symmetric(0, 1))
            .child(Node::Text(TextNode::styled(
                text,
                Style::new().fg(tui_render::Color::White).bold(),
            ))),
    )
}

fn footer(text: String) -> Node<'static> {
    Node::Block(
        BlockNode::new()
            .padding(Padding::symmetric(0, 1))
            .child(Node::Text(TextNode::styled(text, Style::new().dim()))),
    )
}

/// 代码高亮页：每种语言一段，最后一段是认不得的 `text`，与卡片共用同一套分词
const CODE_SAMPLES: &[(&str, Option<Language>, &str)] = &[
    (
        "rust",
        Some(Language::Rust),
        "fn main() {\n    let n: u32 = 42;",
    ),
    (
        "python",
        Some(Language::Python),
        "def greet(name):\n    return name",
    ),
    (
        "javascript",
        Some(Language::JavaScript),
        "const x = `tpl ${y}`;",
    ),
    (
        "typescript",
        Some(Language::TypeScript),
        "const n: number = 1;",
    ),
    (
        "json",
        Some(Language::Json),
        "{\"name\": \"rikka\", \"ok\": true}",
    ),
    (
        "toml",
        Some(Language::Toml),
        "[package]\nname = \"rikka-tui\"",
    ),
    ("yaml", Some(Language::Yaml), "enabled: true  # 说明"),
    ("bash", Some(Language::Bash), "if [ -f \"$HOME/x\" ]; then"),
    ("markdown", Some(Language::Markdown), "# 标题 · `cargo`"),
    ("unknown", None, "plain text stays plain"),
];

fn page_code() -> Node<'static> {
    let theme = Theme::purple();
    let mut lines = StackNode::new(Direction::Vertical);
    for (label, language, sample) in CODE_SAMPLES {
        lines = lines.child(
            Constraint::Min(1),
            Node::Text(TextNode::styled(*label, theme.dim()).wrap(WrapMode::NoWrap)),
        );
        let spans = highlight::spans_or(sample, *language, &theme, theme.body());
        lines = lines.child(
            Constraint::Min(1),
            Node::Text(TextNode::from_spans(spans).wrap(WrapMode::NoWrap)),
        );
    }
    Node::Stack(lines)
}

/// 提示面板页：三种绑定的静态样子——悬浮在上方、贴顶翻到下方、点击常驻带按钮
fn page_section_chip() -> Node<'static> {
    let theme = Theme::purple();
    let mut layers = Vec::new();
    let mut place = |rect: Rect, child: Node<'static>| {
        layers.push(Layer {
            node: Node::Area {
                rect,
                child: Box::new(child),
            },
            opaque: None,
        });
    };
    place(
        Rect::new(2, 0, 100, 1),
        Node::Text(TextNode::styled(
            "分区头把一段表单收成一条边界：标签、可选计数，线补到右沿",
            theme.dim(),
        )),
    );
    place(
        Rect::new(2, 2, 62, 1),
        section::head(
            Section::new("连接", theme.dim().bold(), theme.border()).count(6, theme.faint()),
        ),
    );
    place(
        Rect::new(2, 4, 62, 1),
        section::head(
            Section::new("模型", theme.dim().bold(), theme.border()).count(9, theme.faint()),
        ),
    );
    place(Rect::new(2, 6, 100, 1), section::line(theme.border()));
    place(
        Rect::new(2, 8, 62, 1),
        Node::Text(TextNode::styled(
            "卡片抬头右侧的状态标签：底色由调用方给，右对齐成组",
            theme.dim(),
        )),
    );
    place(
        Rect::new(2, 9, 62, 1),
        chip::group(vec![
            Chip::new(
                "openai",
                Style::new().bg(theme.surface_muted).fg(theme.muted),
            ),
            Chip::new(
                "密钥已存",
                Style::new().bg(theme.surface_muted).fg(theme.success),
            ),
            Chip::new(
                "● 未保存",
                Style::new().bg(theme.accent_soft).fg(theme.warning),
            ),
        ]),
    );
    place(
        Rect::new(2, 11, 62, 1),
        Node::Text(TextNode::styled(
            "删除类动作退到右沿、走 error 色",
            theme.dim(),
        )),
    );
    place(
        Rect::new(40, 12, 24, 1),
        Node::Text(
            TextNode::styled("d 删除供应商", theme.error())
                .wrap(WrapMode::NoWrap)
                .align(Align::Right),
        ),
    );
    Node::Layers(LayersNode { layers })
}

fn page_tooltip() -> Node<'static> {
    let theme = Theme::purple();
    let bounds = Rect::new(0, 0, 118, 34);
    let mut layers = Vec::new();
    layers.push(Layer {
        node: Node::Area {
            rect: Rect::new(0, 0, 118, 2),
            child: Box::new(Node::Text(
                TextNode::styled(
                    "绑定即声明：Hover 停留显示、离开收起；Click 常驻、点外或 Esc 收起；内容可以是任意组件",
                    Style::new().dim(),
                )
                .wrap(WrapMode::Wrap),
            )),
        },
        opaque: None,
    });
    let anchors = [
        (Rect::new(10, 18, 22, 1), "[悬浮我 · 上方提示]"),
        (Rect::new(60, 3, 22, 1), "[悬浮我 · 翻到下方]"),
        (Rect::new(10, 31, 22, 1), "[点击我 · 常驻面板]"),
    ];
    for (anchor, label) in anchors {
        layers.push(Layer {
            node: Node::Area {
                rect: anchor,
                child: Box::new(Node::Text(TextNode::styled(label, theme.dim()))),
            },
            opaque: None,
        });
    }
    layers.push(tip_panel(
        &theme,
        Rect::new(10, 18, 22, 1),
        Size::new(44, 3),
        Node::Text(
            TextNode::styled("悬浮提示 · 默认停留 500ms 后贴在组件上方", theme.body())
                .wrap(WrapMode::Wrap),
        ),
        bounds,
    ));
    layers.push(tip_panel(
        &theme,
        Rect::new(60, 3, 22, 1),
        Size::new(44, 3),
        Node::Text(
            TextNode::styled("上方放不下就翻到下方，水平夹在帧内", theme.body())
                .wrap(WrapMode::Wrap),
        ),
        bounds,
    ));
    let action = rikka_tui::button::node(
        rikka_tui::button::Button::new("tooltip:demo", "执行动作", Style::new().fg(theme.info)),
        Align::Left,
        None,
        theme,
    );
    let body = Node::Stack(
        StackNode::new(Direction::Vertical)
            .gap(1)
            .child(
                Constraint::Length(1),
                Node::Text(TextNode::styled(
                    "点击固定 · 内容可为任意组件",
                    theme.body(),
                )),
            )
            .child(Constraint::Length(1), action),
    );
    layers.push(tip_panel(
        &theme,
        Rect::new(10, 31, 22, 1),
        Size::new(40, 5),
        body,
        bounds,
    ));
    Node::Layers(LayersNode { layers })
}

/// 按绑定面板的统一外观装一块提示，位置走与 ui 层同一份摆放算术
fn tip_panel(
    theme: &Theme,
    anchor: Rect,
    size: Size,
    body: Node<'static>,
    bounds: Rect,
) -> Layer<'static> {
    let rect = rikka_tui::tooltip::place(anchor, size, bounds);
    Layer {
        node: Node::Area {
            rect,
            child: Box::new(Node::Block(rikka_tui::surface::panel(
                theme,
                theme.overlay_border(),
                body,
            ))),
        },
        opaque: Some(rect),
    }
}

fn page_text() -> Node<'static> {
    let mut lines = StackNode::new(Direction::Vertical).gap(1);
    lines = lines.child(
        Constraint::Min(1),
        Node::Text(
            TextNode::styled(
                "ASCII wrap: the quick brown fox jumps over the lazy dog.",
                Style::default(),
            )
            .wrap(WrapMode::Wrap),
        ),
    );
    lines = lines.child(
        Constraint::Min(1),
        Node::Text(
            TextNode::styled(
                "CJK: 你好世界，这是一段用于验证换行的中文文本。",
                Style::new().fg(tui_render::Color::Cyan),
            )
            .wrap(WrapMode::Wrap),
        ),
    );
    lines = lines.child(
        Constraint::Min(1),
        Node::Text(
            TextNode::styled(
                "Mixed: 你好 hello 世界 world \u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
                Style::default(),
            )
            .wrap(WrapMode::Wrap),
        ),
    );
    lines = lines.child(
        Constraint::Min(1),
        Node::Text(
            TextNode::styled(
                "Truncate: this line is truncated with an ellipsis at the right edge.",
                Style::new().dim(),
            )
            .wrap(WrapMode::Truncate),
        ),
    );
    lines = lines.child(
        Constraint::Min(1),
        Node::Text(
            TextNode::styled(
                "NoWrap: a very long line stays on one row and is clipped by the block.",
                Style::new().italic(),
            )
            .wrap(WrapMode::NoWrap),
        ),
    );
    lines = lines.child(
        Constraint::Min(1),
        Node::Text(TextNode::from_spans(vec![
            TextSpan::new("spans: ", Style::new().dim()),
            TextSpan::new("bold", Style::new().bold()),
            TextSpan::new(" + ", Style::default()),
            TextSpan::new("red", Style::new().fg(tui_render::Color::Red)),
            TextSpan::new(" + ", Style::default()),
            TextSpan::new("underlined", Style::new().underline()),
        ])),
    );
    Node::Block(
        BlockNode::new()
            .border(Border::new(BorderSet::Single).style(Style::new().dim()))
            .title("text & wrap")
            .padding(Padding::all(1))
            .child(Node::Stack(lines)),
    )
}

fn page_blocks() -> Node<'static> {
    let mut stack = StackNode::new(Direction::Vertical).gap(1);
    for (index, set) in [
        BorderSet::Single,
        BorderSet::Double,
        BorderSet::Rounded,
        BorderSet::Dashed,
    ]
    .into_iter()
    .enumerate()
    {
        stack = stack.child(
            Constraint::Fill(1),
            Node::Block(
                BlockNode::new()
                    .border(Border::new(set).style(Style::new().fg(tui_render::Color::DarkGray)))
                    .title(match set {
                        BorderSet::Single => "Single",
                        BorderSet::Double => "Double",
                        BorderSet::Rounded => "Rounded",
                        BorderSet::Dashed => "Dashed",
                        BorderSet::Ascii => "Ascii",
                    })
                    .padding(Padding::symmetric(1, 2))
                    .child(Node::Text(TextNode::styled(
                        format!(
                            "block {} · border {:?} · padding 1×2 · the child is clipped to the inner rect",
                            index + 1,
                            set
                        ),
                        Style::new().fg(tui_render::Color::White),
                    ))),
            ),
        );
    }
    Node::Stack(stack)
}

fn page_list_table(list_scroll: u32) -> Node<'static> {
    let mut table = TableNode::new(vec![
        Column::new(Constraint::Length(12)),
        Column::new(Constraint::Fill(1)),
        Column::new(Constraint::Length(8)).align(Align::Right),
    ]);
    table.header = vec![
        "name".to_owned(),
        "description".to_owned(),
        "size".to_owned(),
    ];
    table.rows = vec![
        vec![
            "session-a".to_owned(),
            "idle · last viewed now".to_owned(),
            "12 kb".to_owned(),
        ],
        vec![
            "session-b".to_owned(),
            "working · streaming turn".to_owned(),
            "48 kb".to_owned(),
        ],
        vec![
            "session-c".to_owned(),
            "waiting · approval pending".to_owned(),
            "9 kb".to_owned(),
        ],
        vec![
            "session-d".to_owned(),
            "parked · background job".to_owned(),
            "31 kb".to_owned(),
        ],
        vec![
            "session-e".to_owned(),
            "idle · replay available".to_owned(),
            "17 kb".to_owned(),
        ],
    ];

    let items = (0..LIST_ITEMS)
        .map(|index| ListItem {
            text: TextNode::plain(format!("list item {index:03}")),
            style: Style::default(),
        })
        .collect();
    let mut list = ListNode::new(items);
    list.scroll = list_scroll;
    list.selected = Some(7);
    list.selected_style = Style::new().bg(tui_render::Color::Rgb(40, 60, 90));

    Node::Stack(
        StackNode::new(Direction::Vertical)
            .child(Constraint::Length(7), Node::Table(table))
            .child(Constraint::Fill(1), Node::List(list)),
    )
}

struct HitDemo;

impl CustomPaint for HitDemo {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, max_height)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let base = Rect::new(
            rect.x.saturating_add(2),
            rect.y.saturating_add(2),
            rect.width.saturating_sub(4),
            7,
        );
        painter.fill(base, Style::new().bg(tui_render::Color::Rgb(25, 35, 55)));
        painter.add_hit(HitRegion::new("base", base).action(HitAction::new(Action::Quit)));
        painter.text(
            Rect::new(
                base.x.saturating_add(1),
                base.y,
                base.width.saturating_sub(2),
                1,
            ),
            "base region · z=0 · hit_test returns this outside the overlay",
            Style::new().fg(tui_render::Color::White),
            WrapMode::Truncate,
            Align::Left,
        );

        let overlay = Rect::new(rect.x.saturating_add(12), rect.y.saturating_add(10), 34, 8);
        painter.with_z(10, |painter| {
            painter.block(overlay);
            painter.fill(overlay, Style::new().bg(tui_render::Color::Rgb(60, 40, 80)));
            painter.add_hit(
                HitRegion::new("overlay", overlay).action(HitAction::new(Action::OpenSettings)),
            );
            painter.request_cursor(
                overlay.x.saturating_add(1),
                overlay.y.saturating_add(1),
                CursorShape::Bar,
            );
            painter.text(
                Rect::new(
                    overlay.x.saturating_add(1),
                    overlay.y,
                    overlay.width.saturating_sub(2),
                    1,
                ),
                "overlay · z=10 · blocker hides lower regions",
                Style::new().fg(tui_render::Color::Yellow),
                WrapMode::Truncate,
                Align::Left,
            );
        });

        painter.text(
            Rect::new(
                rect.x.saturating_add(2),
                rect.y.saturating_add(20),
                rect.width.saturating_sub(4),
                1,
            ),
            "L3 routes these hit regions; L2 only records rect, z, cursor and blocker.",
            Style::new().dim(),
            WrapMode::NoWrap,
            Align::Left,
        );
    }
}

fn page_images() -> Node<'static> {
    Node::Stack(
        StackNode::new(Direction::Vertical)
            .gap(1)
            .child(
                Constraint::Length(6),
                Node::Image(
                    ImageNode::new("hero", 24, 6)
                        .alt("hero.png · 24×6 cells")
                        .style(Style::new().bg(tui_render::Color::Rgb(28, 32, 48))),
                ),
            )
            .child(
                Constraint::Length(4),
                Node::Image(
                    ImageNode::new("thumb", 12, 4)
                        .alt("thumb.png")
                        .style(Style::new().bg(tui_render::Color::Rgb(35, 40, 55))),
                ),
            )
            .child(
                Constraint::Fill(1),
                Node::Text(TextNode::styled(
                    "Images reserve cells and emit ImagePlacement; the real Sixel protocol is L6.",
                    Style::new().dim(),
                )),
            ),
    )
}

fn smoke() -> Result<(), Box<dyn Error>> {
    let mut renderer = Renderer::new();
    let source = Rc::new(SyntheticLines::flat(TRANSCRIPT_LINES));
    let transcript = Rc::new(RefCell::new(VirtualState::bottom()));

    for page in Page::ALL {
        source.painted.set(0);
        let mut root = page_node(page, &transcript, &source, 0, 0.0, 0);
        let frame = renderer.render(120, 40, &mut root);
        let text = frame.canvas().to_text();
        assert_eq!(
            frame.canvas().get(1, 0).unwrap().style.bg,
            Some(tui_render::Color::Blue),
            "{} header lost its background",
            page.title()
        );
        match page {
            Page::Text => {
                assert!(text.contains("ASCII wrap"), "text page missing ASCII block");
                assert!(text.contains("你好世界"), "text page missing CJK text");
                assert!(text.contains("spans:"), "text page missing span line");
            }
            Page::Blocks => {
                assert!(text.contains("Single"), "blocks page missing Single border");
                assert!(text.contains("Double"), "blocks page missing Double border");
            }
            Page::ListTable => {
                assert!(text.contains("name"), "table page missing header");
                assert!(
                    text.contains("list item 000"),
                    "list page missing first item"
                );
            }
            Page::HitCursor => {
                assert!(frame.hits().len() >= 2, "hit demo did not register regions");
                assert!(
                    frame.cursor().is_some(),
                    "hit demo did not request a cursor"
                );
                let overlay = frame
                    .hits()
                    .iter()
                    .find(|region| region.id == "overlay")
                    .expect("overlay region");
                assert_eq!(
                    frame
                        .hits()
                        .hit_test(overlay.rect.x, overlay.rect.y)
                        .map(|region| region.id.as_str()),
                    Some("overlay")
                );
            }
            Page::Image => {
                assert_eq!(
                    frame.images().len(),
                    2,
                    "image page expected two placements"
                );
            }
            Page::Transcript => {
                assert!(
                    text.contains("transcript line 099999"),
                    "sticky transcript missed the bottom"
                );
                assert!(
                    source.painted.get() <= 70,
                    "virtual list painted {} rows",
                    source.painted.get()
                );
            }
            Page::Code => {
                assert!(text.contains("fn main()"), "code page missing rust");
                assert!(text.contains("def greet"), "code page missing python");
                assert!(
                    text.contains("plain text stays plain"),
                    "code page missing the unknown-language sample"
                );
            }
            Page::Tooltip => {
                assert!(
                    text.contains("悬浮提示"),
                    "tooltip page missing the hover sample"
                );
                assert!(
                    text.contains("点击固定"),
                    "tooltip page missing the click sample"
                );
                assert!(
                    frame
                        .hits()
                        .iter()
                        .any(|region| region.id == "tooltip:demo"),
                    "tooltip content button did not register a hit"
                );
            }
            Page::SectionChip => {
                assert!(text.contains("连接 6"), "section page missing the count");
                assert!(text.contains("密钥已存"), "chip page missing a chip");
                assert!(
                    text.contains("d 删除供应商"),
                    "chip page missing the error action"
                );
            }
        }
    }

    println!("GALLERY_SMOKE ok pages=9");
    Ok(())
}

fn bench() -> Result<(), Box<dyn Error>> {
    let mut renderer = Renderer::new();
    let source = Rc::new(SyntheticLines::flat(TRANSCRIPT_LINES));
    let transcript = Rc::new(RefCell::new(VirtualState::new()));

    let first_start = Instant::now();
    {
        let mut root = page_node(Page::Transcript, &transcript, &source, 0, 0.0, 0);
        let _frame = renderer.render(120, 40, &mut root);
    }
    let first = first_start.elapsed();

    let mut samples = Vec::with_capacity(40);
    for index in 0..40u32 {
        let offset = (index.saturating_mul(2500)) % TRANSCRIPT_LINES as u32;
        transcript.borrow_mut().position = VirtualPosition::Row {
            index: offset as usize,
            cut: 0,
        };
        let started = Instant::now();
        let mut root = page_node(Page::Transcript, &transcript, &source, 0, 0.0, 0);
        let _frame = renderer.render(120, 40, &mut root);
        samples.push(started.elapsed());
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let p95 = samples[samples.len() * 95 / 100];

    println!(
        "GALLERY_BENCH first={:.2}ms p50={:.2}ms p95={:.2}ms",
        first.as_secs_f64() * 1000.0,
        p50.as_secs_f64() * 1000.0,
        p95.as_secs_f64() * 1000.0,
    );

    if !cfg!(debug_assertions) {
        assert!(
            p95 <= Duration::from_millis(16),
            "p95 scroll frame {p95:?} exceeds 16 ms"
        );
        assert!(
            first <= Duration::from_millis(100),
            "first frame {first:?} exceeds 100 ms"
        );
    } else {
        println!("GALLERY_BENCH debug build: timing is informational");
    }
    Ok(())
}
