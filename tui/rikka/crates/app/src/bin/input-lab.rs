//! L3 input lab: keymap, mouse routing, transcript selection, editor caret and
//! paste sanitization. `--smoke` runs the same semantics headlessly in CI.

use std::cell::Cell;
use std::env;
use std::error::Error;
use std::io::Write;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tui_input::EditCommand;
use tui_input::{
    Chord, CopyFailure, EDITOR, InputEvent, InputRouter, KeyCode, KeyEvent, Modifiers, MouseButton,
    MouseEvent, MouseEventKind, Point, RouteContext, SelectionMode, TRANSCRIPT,
};
use tui_render::{
    Align, BlockNode, Border, BorderSet, Color, Constraint, CursorIcon, CursorShape, CustomPaint,
    Direction, Frame, HitAction, HitRegion, Node, Padding, Painter, Rect, Renderer, ScrollState,
    Size, StackNode, Style, TextCache, TextNode, TextPoint, WrapMode, floor_boundary,
};
use tui_shell::Action;
use tui_terminal::{TerminalOptions, TerminalSession};

const TRANSCRIPT_LINES: usize = 80;
const EDITOR_ID: &str = "editor";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Keymap = 1,
    Mouse = 2,
    Transcript = 3,
    Editor = 4,
    Paste = 5,
    Clipboard = 6,
}

impl Page {
    const ALL: [Page; 6] = [
        Page::Keymap,
        Page::Mouse,
        Page::Transcript,
        Page::Editor,
        Page::Paste,
        Page::Clipboard,
    ];

    const fn context(self) -> &'static str {
        match self {
            Page::Keymap => "keymap",
            Page::Mouse => "mouse",
            Page::Transcript => TRANSCRIPT,
            Page::Editor => "editor",
            Page::Paste => "paste",
            // 借对话层的键位：Alt+V / Ctrl+V 由默认键位表解析成 `PasteImage`
            Page::Clipboard => "chat",
        }
    }

    const fn title(self) -> &'static str {
        match self {
            Page::Keymap => "keymap & contexts",
            Page::Mouse => "mouse & hit routing",
            Page::Transcript => "transcript selection",
            Page::Editor => "editor caret & IME",
            Page::Paste => "paste sanitizer",
            Page::Clipboard => "clipboard image",
        }
    }
}

/// 剪贴板图片页：触发计数、双触发去重与最后一次读取结果
#[derive(Default)]
struct ClipboardLab {
    last_trigger: Option<Instant>,
    attempts: u32,
    deduped: u32,
    last: Option<ClipboardOutcome>,
}

#[derive(Clone, Copy)]
enum ClipboardOutcome {
    Image { mime: &'static str, bytes: usize },
    Empty,
    Remote,
    TooLarge,
    Duplicated,
}

fn clipboard_message(outcome: ClipboardOutcome) -> String {
    match outcome {
        ClipboardOutcome::Image { mime, bytes } => format!("read {bytes} bytes · {mime}"),
        ClipboardOutcome::Empty => "no image in the clipboard".to_owned(),
        ClipboardOutcome::Remote => "remote session: local clipboard is not readable".to_owned(),
        ClipboardOutcome::TooLarge => {
            let limit = tui_terminal::MAX_IMAGE_BYTES / (1024 * 1024);
            format!("image exceeds {limit} MiB")
        }
        ClipboardOutcome::Duplicated => "duplicate trigger dropped".to_owned(),
    }
}

struct LabState {
    page: Page,
    router: InputRouter<tui_shell::Action>,
    renderer: Renderer,
    transcript_scroll: ScrollState,
    editor_text: String,
    editor_point: TextPoint,
    paste: Option<tui_input::CleanPaste>,
    clipboard: ClipboardLab,
    message: String,
    hover: Option<String>,
    last_key: Option<KeyEvent>,
    last_action: Option<Action>,
    viewport: u16,
    quit: bool,
}

impl LabState {
    fn new() -> Self {
        let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
        let mut keymap = router.keymap().clone();
        keymap
            .bind(
                EDITOR,
                Chord::new(KeyCode::Enter, Modifiers::NONE),
                Action::Edit(EditCommand::Newline),
            )
            .expect("editor Enter binding");
        *router.keymap_mut() = keymap;
        Self {
            page: Page::Keymap,
            router,
            renderer: Renderer::new(),
            transcript_scroll: ScrollState {
                offset: 0,
                sticky: false,
            },
            editor_text: "输入中文、emoji 与多行文本。\n点击定位 caret，拖选或双击选词。\nShift+click 从 caret 扩展。"
                .to_owned(),
            editor_point: TextPoint {
                region: EDITOR_ID.to_owned(),
                offset: 0,
            },
            paste: None,
            clipboard: ClipboardLab::default(),
            message: "ready".to_owned(),
            hover: None,
            last_key: None,
            last_action: None,
            viewport: 1,
            quit: false,
        }
    }

    fn apply(&mut self, effects: Vec<tui_ui::Effect>, session: &mut TerminalSession) {
        for effect in effects {
            match effect {
                tui_ui::Effect::Action(action) => self.apply_action(&action),
                tui_ui::Effect::Key(key) => self.apply_key(key),
                tui_ui::Effect::Scroll { lines, .. } => {
                    if self.page == Page::Transcript {
                        self.scroll_by(lines);
                    }
                }
                tui_ui::Effect::Caret { point, .. } => {
                    if self.page == Page::Editor {
                        self.editor_point = point;
                    }
                }
                tui_ui::Effect::Paste(clean) => {
                    // 空粘贴是图片粘贴的第二条触发：终端自己吃掉 Ctrl+V 时只回一个空粘贴
                    if clean.text.is_empty() && self.page == Page::Clipboard {
                        self.paste = Some(clean);
                        self.read_clipboard();
                        continue;
                    }
                    self.paste = Some(clean.clone());
                    if self.page == Page::Editor {
                        self.router.selection_mut().clear();
                        self.insert_at_caret(&clean.text);
                        self.message = format!("pasted {} chars", clean.chars);
                    } else {
                        self.message = format!(
                            "paste {} lines · {} chars · clipped {}",
                            clean.lines, clean.chars, clean.clipped
                        );
                    }
                }
                tui_ui::Effect::Drag { .. } => {}
                tui_ui::Effect::CopyText(text) => {
                    let chars = text.chars().count();
                    match session.copy_to_clipboard(&text) {
                        Ok(path) => self.message = format!("copied {chars} chars via {path:?}"),
                        Err(error) => self.message = format!("copy failed: {error}"),
                    }
                }
                tui_ui::Effect::CopyRefused(failure) => {
                    self.message = format!("copy refused: {failure:?}");
                }
                // 输入位没有选区可复制：lab 的编辑页只有 caret，没有选区模型
                tui_ui::Effect::CopyFocus => {
                    self.message = "input field has no selection".to_owned();
                }
                tui_ui::Effect::Hit { id, action, .. } => {
                    if let Some(action) =
                        action.as_ref().and_then(|payload| payload.get::<Action>())
                    {
                        self.apply_action(action);
                    }
                    self.message = format!("hit {id}");
                }
                tui_ui::Effect::Hover(target) => self.hover = target,
                tui_ui::Effect::SelectionChanged
                | tui_ui::Effect::SelectionDrag { .. }
                | tui_ui::Effect::ControlC
                | tui_ui::Effect::Focus(_)
                | tui_ui::Effect::Resize { .. }
                | tui_ui::Effect::Press { .. }
                | tui_ui::Effect::DragOver { .. }
                | tui_ui::Effect::Drop { .. }
                | tui_ui::Effect::DragCancel
                | tui_ui::Effect::Mouse(_) => {}
            }
        }
    }

    fn apply_action(&mut self, action: &Action) {
        self.last_action = Some(action.clone());
        match action {
            Action::PageUp => self.scroll_by(-i32::from(self.viewport)),
            Action::PageDown => self.scroll_by(i32::from(self.viewport)),
            Action::ScrollUp => self.scroll_by(-1),
            Action::ScrollDown => self.scroll_by(1),
            Action::ScrollTop => self.transcript_scroll.offset = 0,
            Action::ScrollBottom => {
                let total = TRANSCRIPT_LINES as u32;
                self.transcript_scroll
                    .to_bottom(total, self.viewport.max(1));
            }
            Action::Edit(EditCommand::Newline) if self.page == Page::Editor => {
                self.router.selection_mut().clear();
                self.insert_at_caret("\n");
            }
            Action::PasteImage => self.read_clipboard(),
            Action::Edit(EditCommand::ClearSelection) => self.router.selection_mut().clear(),
            _ => {}
        }
    }

    /// 读一次系统剪贴板：键位与空粘贴两条触发在 500ms 内只算一次
    fn read_clipboard(&mut self) {
        let now = Instant::now();
        if self
            .clipboard
            .last_trigger
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(500))
        {
            self.clipboard.deduped += 1;
            self.message = clipboard_message(ClipboardOutcome::Duplicated);
            return;
        }
        self.clipboard.last_trigger = Some(now);
        self.clipboard.attempts += 1;
        let outcome = match tui_terminal::read_image() {
            Ok(image) => ClipboardOutcome::Image {
                mime: image.mime,
                bytes: image.bytes.len(),
            },
            Err(tui_terminal::ClipboardImageError::Unavailable) => ClipboardOutcome::Empty,
            Err(tui_terminal::ClipboardImageError::Remote) => ClipboardOutcome::Remote,
            Err(tui_terminal::ClipboardImageError::TooLarge) => ClipboardOutcome::TooLarge,
        };
        self.clipboard.last = Some(outcome);
        self.message = clipboard_message(outcome);
    }

    fn apply_key(&mut self, key: KeyEvent) {
        self.last_key = Some(key);
        if key.modifiers.alt && key.code == KeyCode::Char('n') {
            self.cycle_page(1);
            return;
        }
        if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) && key.modifiers == Modifiers::NONE
        {
            self.quit = true;
            return;
        }
        if key.modifiers == Modifiers::NONE {
            self.page = match key.code {
                KeyCode::Char('1') => Page::Keymap,
                KeyCode::Char('2') => Page::Mouse,
                KeyCode::Char('3') => Page::Transcript,
                KeyCode::Char('4') => Page::Editor,
                KeyCode::Char('5') => Page::Paste,
                KeyCode::Char('6') => Page::Clipboard,
                _ => self.page,
            };
            if matches!(key.code, KeyCode::Char('1' | '2' | '3' | '4' | '5' | '6')) {
                self.router.selection_mut().clear();
                return;
            }
        }
        if self.page == Page::Editor && !key.modifiers.ctrl && !key.modifiers.alt {
            self.edit_key(key);
        }
    }

    fn edit_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char(ch) if !key.modifiers.ctrl => {
                self.router.selection_mut().clear();
                self.insert_at_caret(&ch.to_string());
            }
            KeyCode::Backspace => {
                self.router.selection_mut().clear();
                let offset = floor_boundary(&self.editor_text, self.editor_point.offset);
                if let Some(previous) = previous_boundary(&self.editor_text, offset) {
                    self.editor_text.replace_range(previous..offset, "");
                    self.editor_point.offset = previous;
                }
            }
            KeyCode::Delete => {
                self.router.selection_mut().clear();
                let offset = floor_boundary(&self.editor_text, self.editor_point.offset);
                if let Some(next) = next_boundary(&self.editor_text, offset) {
                    self.editor_text.replace_range(offset..next, "");
                }
            }
            KeyCode::Left => self.move_caret(false),
            KeyCode::Right => self.move_caret(true),
            KeyCode::Home => {
                let offset = floor_boundary(&self.editor_text, self.editor_point.offset);
                let start = self.editor_text[..offset]
                    .rfind('\n')
                    .map(|index| index + 1)
                    .unwrap_or(0);
                self.editor_point.offset = start;
            }
            KeyCode::End => {
                let offset = floor_boundary(&self.editor_text, self.editor_point.offset);
                let end = self.editor_text[offset..]
                    .find('\n')
                    .map(|index| offset + index)
                    .unwrap_or(self.editor_text.len());
                self.editor_point.offset = end;
            }
            _ => {}
        }
    }

    fn move_caret(&mut self, forward: bool) {
        let offset = floor_boundary(&self.editor_text, self.editor_point.offset);
        self.editor_point.offset = if forward {
            next_boundary(&self.editor_text, offset).unwrap_or(offset)
        } else {
            previous_boundary(&self.editor_text, offset).unwrap_or(offset)
        };
    }

    fn insert_at_caret(&mut self, text: &str) {
        let offset = floor_boundary(&self.editor_text, self.editor_point.offset);
        self.editor_text.insert_str(offset, text);
        self.editor_point.offset = offset + text.len();
    }

    fn scroll_by(&mut self, lines: i32) {
        self.transcript_scroll
            .scroll_by(lines, TRANSCRIPT_LINES as u32, self.viewport.max(1));
    }

    fn cycle_page(&mut self, delta: i32) {
        let index = Page::ALL
            .iter()
            .position(|page| *page == self.page)
            .unwrap_or(0);
        let len = Page::ALL.len() as i32;
        let next = (index as i32 + delta).rem_euclid(len) as usize;
        self.page = Page::ALL[next];
        self.router.selection_mut().clear();
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("input-lab: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    match env::args().nth(1).as_deref() {
        None => interactive(),
        Some("--smoke") => smoke(),
        Some("--script") => script(),
        Some("-h") | Some("--help") => {
            print_help();
            Ok(())
        }
        Some(other) => Err(format!("unknown argument `{other}`; run --help").into()),
    }
}

fn print_help() {
    println!("input-lab");
    println!("usage: input-lab [--smoke | --script | --help]");
    println!("  (no flag)  interactive input lab");
    println!("  --smoke    headless keymap, mouse, selection, paste and caret assertions");
    println!("  --script   PTY-driven input session emitting INPUT_LAB_* markers");
}

fn interactive() -> Result<(), Box<dyn Error>> {
    let mut session = TerminalSession::enter_with(TerminalOptions::default())?;
    session.set_title("Agent TUI · input lab")?;
    let mut state = LabState::new();

    while !state.quit {
        let (width, height) = session.size()?;
        state.viewport = height.saturating_sub(2);
        let mut frame = {
            let LabState {
                page,
                renderer,
                transcript_scroll,
                editor_text,
                paste,
                clipboard,
                message,
                hover,
                last_key,
                last_action,
                ..
            } = &mut state;
            let mut root = page_node(PageView {
                page: *page,
                scroll: transcript_scroll,
                editor_text,
                message,
                paste: paste.as_ref(),
                clipboard,
                hover: hover.as_deref(),
                last_key: last_key.as_ref(),
                last_action: last_action.as_ref(),
            });
            let frame = renderer.render(width, height, &mut root);
            drop(root);
            frame
        };

        let spans = state.router.selection().spans(frame.texts());
        if !spans.is_empty() {
            frame.highlight(&spans, Style::new().reverse());
        }
        if state.page == Page::Editor {
            let point = state.editor_point.clone();
            if let Some(rect) = frame.texts().cell_for_offset(&point) {
                frame.set_cursor(rect.x, rect.y, CursorShape::Bar);
            }
        }
        session.draw_frame(&frame)?;

        let event = session.read_event()?;
        let caret = if state.page == Page::Editor {
            Some(state.editor_point.clone())
        } else {
            None
        };
        let context = RouteContext {
            overlays: &[],
            screen: state.page.context(),
            editing: state.page == Page::Editor,
            edit_keys: false,
            allow_hover: state.page != Page::Editor,
            caret: caret.as_ref(),
        };
        let effects = state
            .router
            .handle(&event, &frame, &context, Instant::now());
        state.apply(effects, &mut session);
    }
    Ok(())
}

fn script() -> Result<(), Box<dyn Error>> {
    let mut session = TerminalSession::enter_with(TerminalOptions::default())?;
    session.set_title("Agent TUI · input lab script")?;
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    let mut renderer = Renderer::new();
    let mut frame = draw_script(&mut session, &mut renderer, &router)?;
    marker("INPUT_LAB_READY page=script")?;

    loop {
        let Some(event) = session.poll_event(Duration::from_millis(50))? else {
            continue;
        };
        let context = RouteContext {
            overlays: &[],
            screen: "script",
            editing: false,
            edit_keys: false,
            allow_hover: true,
            caret: None,
        };
        marker(&format!("INPUT_LAB_EVENT {event:?}"))?;
        let effects = router.handle(&event, &frame, &context, Instant::now());
        let mut quit = false;
        frame = draw_script(&mut session, &mut renderer, &router)?;
        for effect in effects {
            match effect {
                tui_ui::Effect::CopyText(text) => {
                    marker(&format!("INPUT_LAB_COPY {}", serde_json::to_string(&text)?))?;
                    let path = session.copy_to_clipboard(&text)?;
                    marker(&format!("INPUT_LAB_CLIPBOARD {path:?}"))?;
                }
                tui_ui::Effect::Paste(clean) => {
                    marker(&format!(
                        "INPUT_LAB_PASTE {}",
                        serde_json::to_string(&clean.text)?
                    ))?;
                }
                tui_ui::Effect::Caret { point, .. } => {
                    marker(&format!("INPUT_LAB_CARET {}", point.offset))?;
                }
                tui_ui::Effect::Scroll { target, lines, .. } => {
                    marker(&format!("INPUT_LAB_SCROLL target={target:?} lines={lines}"))?;
                }
                tui_ui::Effect::CopyRefused(failure) => {
                    marker(&format!("INPUT_LAB_COPY_REFUSED {failure:?}"))?;
                }
                tui_ui::Effect::Action(action) => {
                    marker(&format!("INPUT_LAB_ACTION {action:?}"))?;
                }
                tui_ui::Effect::Key(key)
                    if matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
                        && key.modifiers == Modifiers::NONE =>
                {
                    quit = true;
                }
                _ => {}
            }
        }
        if quit {
            break;
        }
    }
    session.clear_title()?;
    session.restore()?;
    marker("INPUT_LAB_DONE")?;
    Ok(())
}

fn draw_script(
    session: &mut TerminalSession,
    renderer: &mut Renderer,
    router: &InputRouter<tui_shell::Action>,
) -> Result<Frame, Box<dyn Error>> {
    let (width, height) = session.size()?;
    let mut root = script_page();
    let mut frame = renderer.render(width, height, &mut root);
    let spans = router.selection().spans(frame.texts());
    if !spans.is_empty() {
        frame.highlight(&spans, Style::new().reverse());
    }
    session.draw_frame(&frame)?;
    Ok(frame)
}

fn script_page() -> Node<'static> {
    let mut stack = StackNode::new(Direction::Vertical);
    for (index, text) in ["你好世界 alpha", "beta line", "gamma line"]
        .iter()
        .enumerate()
    {
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(TextNode::plain(*text).wrap(WrapMode::NoWrap).selectable_in(
                "script",
                format!("script-{index}"),
                index as u32,
            )),
        );
    }
    Node::Stack(stack)
}

fn marker(text: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout();
    write!(out, "\r\n{text}\r\n")?;
    out.flush()
}

struct PageView<'a> {
    page: Page,
    scroll: &'a mut ScrollState,
    editor_text: &'a str,
    message: &'a str,
    paste: Option<&'a tui_input::CleanPaste>,
    clipboard: &'a ClipboardLab,
    hover: Option<&'a str>,
    last_key: Option<&'a KeyEvent>,
    last_action: Option<&'a Action>,
}

fn page_node<'a>(view: PageView<'a>) -> Node<'a> {
    let PageView {
        page,
        scroll,
        editor_text,
        message,
        paste,
        clipboard,
        hover,
        last_key,
        last_action,
    } = view;
    let footer = format!(
        " 1-6 pages · alt+n next · q quit · {} · hover {} · action {} · {} ",
        page.title(),
        hover.unwrap_or("-"),
        last_action.map_or_else(|| "-".to_owned(), |action| format!("{action:?}")),
        message
    );
    let content = match page {
        Page::Keymap => page_keymap(last_key, last_action),
        Page::Mouse => Node::Custom(Box::new(MouseDemo)),
        Page::Transcript => Node::Scroll(tui_render::ScrollNode {
            child: Box::new(transcript_lines()),
            state: Rc::new(Cell::new(*scroll)),
        }),
        Page::Editor => page_editor(editor_text),
        Page::Paste => page_paste(paste),
        Page::Clipboard => page_clipboard(clipboard),
    };
    chrome(
        format!(
            " L3 input lab · {} · 1-6 switch · alt+n next · q quit ",
            page.title()
        ),
        footer,
        content,
    )
}

fn chrome<'a>(title: String, footer_text: String, content: Node<'a>) -> Node<'a> {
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
            .style(Style::new().bg(Color::Blue))
            .padding(Padding::symmetric(0, 1))
            .child(Node::Text(TextNode::styled(
                text,
                Style::new().fg(Color::White).bold(),
            ))),
    )
}

fn footer(text: String) -> Node<'static> {
    Node::Block(
        BlockNode::new()
            .padding(Padding::symmetric(0, 1))
            .child(Node::Text(
                TextNode::styled(text, Style::new().dim()).wrap(WrapMode::NoWrap),
            )),
    )
}

fn page_keymap(last_key: Option<&KeyEvent>, last_action: Option<&Action>) -> Node<'static> {
    let last = last_key.map_or_else(
        || "last key: -".to_owned(),
        |key| format!("last key: {:?} {:?}", key.modifiers, key.code),
    );
    let action = last_action.map_or_else(
        || "resolved: -".to_owned(),
        |action| format!("resolved: {action:?}"),
    );
    let defaults = tui_shell::default_keymap();
    let mut bindings = String::new();
    for binding in defaults.iter() {
        bindings.push_str(&format!(
            "{:>10}  {:<6}  {:?}\n",
            chord_label(&binding.chord),
            binding.context,
            binding.action
        ));
    }
    let mut conflict_demo = tui_shell::default_keymap();
    let conflict = conflict_demo.rebind(
        &Action::OpenHistory,
        &[Chord::new(KeyCode::Char('r'), Modifiers::ctrl())],
    );
    bindings.push_str(&format!("\nrebind OpenHistory → ctrl+R: {conflict:?}\n"));
    let mut stack = StackNode::new(Direction::Vertical).gap(1);
    stack = stack.child(Constraint::Length(1), Node::Text(TextNode::plain(last)));
    stack = stack.child(Constraint::Length(1), Node::Text(TextNode::plain(action)));
    stack = stack.child(
        Constraint::Fill(1),
        Node::Text(TextNode::plain(bindings).wrap(WrapMode::Wrap)),
    );
    Node::Stack(stack)
}

struct MouseDemo;

impl CustomPaint for MouseDemo {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width.min(50), max_height.min(12))
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let button = Rect::new(rect.x, rect.y, rect.width.min(18), 1);
        painter.fill(button, Style::new().bg(Color::Blue));
        painter.text(
            button,
            " click → settings ",
            Style::new().fg(Color::White),
            WrapMode::NoWrap,
            Align::Left,
        );
        painter.add_hit(
            HitRegion::new("button", button)
                .action(HitAction::new(Action::OpenSettings))
                .cursor(CursorIcon::Pointer),
        );

        let disabled = Rect::new(rect.x, rect.y + 2, rect.width.min(18), 1);
        painter.fill(disabled, Style::new().bg(Color::DarkGray));
        painter.text(
            disabled,
            " disabled → no action ",
            Style::new().dim(),
            WrapMode::NoWrap,
            Align::Left,
        );
        painter.add_hit(
            HitRegion::new("disabled", disabled)
                .action(HitAction::new(Action::Quit))
                .enabled(false)
                .cursor(CursorIcon::Pointer),
        );

        let overlay = Rect::new(rect.x, rect.y + 5, rect.width.min(24), 3);
        painter.with_z(2, |painter| {
            painter.fill(overlay, Style::new().bg(Color::Magenta));
            painter.text(
                overlay,
                " overlay z=2 · wheel stops here ",
                Style::new().fg(Color::White),
                WrapMode::NoWrap,
                Align::Left,
            );
            painter.block(overlay);
            painter.add_hit(
                HitRegion::new("overlay", overlay)
                    .action(HitAction::new(Action::Escape))
                    .cursor(CursorIcon::Pointer),
            );
        });

        painter.text(
            Rect::new(rect.x, rect.y + 9, rect.width, 2),
            "drag text below, then right click to copy the selection;\nwheel over the overlay must not reach behind.",
            Style::new().dim(),
            WrapMode::Wrap,
            Align::Left,
        );
    }
}

fn transcript_lines() -> Node<'static> {
    let mut stack = StackNode::new(Direction::Vertical);
    for index in 0..TRANSCRIPT_LINES {
        let line = format!(
            "{index:02}  transcript line · 中文混排 · emoji 🙂 · {}",
            if index % 3 == 0 { "wrap me" } else { "plain" }
        );
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(TextNode::plain(line).wrap(WrapMode::NoWrap).selectable_in(
                "transcript",
                format!("transcript-{index}"),
                index as u32,
            )),
        );
    }
    Node::Stack(stack)
}

fn page_editor(text: &str) -> Node<'_> {
    Node::Block(
        BlockNode::new()
            .border(Border::new(BorderSet::Single))
            .title("editor · caret parked for IME")
            .padding(Padding::all(1))
            .child(Node::Text(
                TextNode::plain(text)
                    .wrap(WrapMode::Wrap)
                    .selectable(EDITOR_ID),
            )),
    )
}

fn page_paste(paste: Option<&tui_input::CleanPaste>) -> Node<'static> {
    let sample = "\u{1b}[31mred\u{1b}[0m\tcolumn\r\nnext line";
    let clean = tui_input::sanitize_paste(sample);
    let shown = paste.map_or_else(
        || "paste something with ctrl+shift+v or the terminal menu".to_owned(),
        |paste| {
            format!(
                "last paste: {} lines · {} chars · clipped {}\n\n{}",
                paste.lines, paste.chars, paste.clipped, paste.text
            )
        },
    );
    let mut stack = StackNode::new(Direction::Vertical).gap(1);
    stack = stack.child(
        Constraint::Length(2),
        Node::Text(TextNode::plain(format!(
            "sample raw: {sample:?}\nsample clean: {:?}",
            clean.text
        ))),
    );
    stack = stack.child(
        Constraint::Fill(1),
        Node::Text(TextNode::plain(shown).wrap(WrapMode::Wrap)),
    );
    Node::Stack(stack)
}

fn page_clipboard(state: &ClipboardLab) -> Node<'static> {
    let key = if cfg!(windows) { "alt+v" } else { "ctrl+v" };
    let per_image = tui_ui::MAX_ATTACHMENT_BYTES / (1024 * 1024);
    let total = tui_ui::MAX_ATTACHMENT_TOTAL_BYTES / (1024 * 1024);
    let last = state
        .last
        .map_or_else(|| "nothing read yet".to_owned(), clipboard_message);
    let body = format!(
        "trigger: {key} in the chat layer, or an empty paste\n\
         limits: {per_image} MiB per image · {} images and {total} MiB per draft\n\
         attempts: {} · duplicate triggers dropped: {}\n\n\
         last: {last}\n\n\
         the app reads the image in a worker; this page reads synchronously to inspect raw results",
        tui_ui::MAX_ATTACHMENTS,
        state.attempts,
        state.deduped
    );
    Node::Text(TextNode::plain(body).wrap(WrapMode::Wrap))
}

fn chord_label(chord: &tui_input::Chord) -> String {
    let mut label = String::new();
    let modifiers = chord.modifiers();
    if modifiers.ctrl {
        label.push_str("ctrl+");
    }
    if modifiers.alt {
        label.push_str("alt+");
    }
    if modifiers.shift {
        label.push_str("shift+");
    }
    label.push_str(&format!("{:?}", chord.code()));
    label
}

fn previous_boundary(text: &str, offset: usize) -> Option<usize> {
    if offset == 0 {
        return None;
    }
    let mut previous = offset - 1;
    while previous > 0 && !text.is_char_boundary(previous) {
        previous -= 1;
    }
    Some(previous)
}

fn next_boundary(text: &str, offset: usize) -> Option<usize> {
    if offset >= text.len() {
        return None;
    }
    let mut next = offset + 1;
    while next < text.len() && !text.is_char_boundary(next) {
        next += 1;
    }
    Some(next)
}

// ---------------------------------------------------------------------------
// Smoke

fn smoke() -> Result<(), Box<dyn Error>> {
    smoke_pages();
    smoke_keymap();
    smoke_drag_copy();
    smoke_double_click();
    smoke_wheel();
    smoke_paste();
    smoke_caret();
    smoke_selection_guards();
    println!("INPUT_SMOKE ok pages=6");
    Ok(())
}

fn drag_hello(router: &mut InputRouter<tui_shell::Action>, frame: &Frame, ctx: &RouteContext<'_>) {
    let now = Instant::now();
    send_mouse(
        router,
        frame,
        ctx,
        MouseEventKind::Down(MouseButton::Left),
        0,
        0,
        now,
    );
    send_mouse(
        router,
        frame,
        ctx,
        MouseEventKind::Drag(MouseButton::Left),
        5,
        0,
        now,
    );
    send_mouse(
        router,
        frame,
        ctx,
        MouseEventKind::Up(MouseButton::Left),
        5,
        0,
        now,
    );
}

fn smoke_selection_guards() {
    let old = single_text_frame("hello", 20, 2);
    let new = single_text_frame("WORLD", 20, 2);
    let ctx = lab_context();
    let now = Instant::now();

    // Replaced content is refused on release instead of being copied.
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    send_mouse(
        &mut router,
        &old,
        &ctx,
        MouseEventKind::Down(MouseButton::Left),
        0,
        0,
        now,
    );
    send_mouse(
        &mut router,
        &old,
        &ctx,
        MouseEventKind::Drag(MouseButton::Left),
        5,
        0,
        now,
    );
    let effects = send_mouse(
        &mut router,
        &new,
        &ctx,
        MouseEventKind::Up(MouseButton::Left),
        5,
        0,
        now,
    );
    assert_eq!(effects, vec![tui_ui::Effect::SelectionChanged]);
    assert!(router.selection().is_active(), "松开不复制");

    // 内容换了，右键也拒：拒绝发生在复制那一刻，不在松开时
    let effects = send_mouse(
        &mut router,
        &new,
        &ctx,
        MouseEventKind::Down(MouseButton::Right),
        5,
        0,
        now,
    );
    assert_eq!(
        effects,
        vec![
            tui_ui::Effect::CopyRefused(CopyFailure::Changed),
            tui_ui::Effect::SelectionChanged,
        ]
    );
    assert!(!router.selection().is_active());

    // Shift+click keeps the existing anchor even when a caret is supplied.
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    drag_hello(&mut router, &old, &ctx);
    let caret = TextPoint {
        region: "body".to_owned(),
        offset: 1,
    };
    let ctx = RouteContext {
        caret: Some(&caret),
        ..lab_context()
    };
    router.handle(
        &InputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            x: 5,
            y: 0,
            modifiers: Modifiers::shift(),
        }),
        &old,
        &ctx,
        now,
    );
    let effects = router.handle(
        &InputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::Up(MouseButton::Left),
            x: 5,
            y: 0,
            modifiers: Modifiers::NONE,
        }),
        &old,
        &ctx,
        now,
    );
    assert_eq!(effects, vec![tui_ui::Effect::SelectionChanged]);
    let effects = send_mouse(
        &mut router,
        &old,
        &ctx,
        MouseEventKind::Down(MouseButton::Right),
        5,
        0,
        now,
    );
    assert!(effects.contains(&tui_ui::Effect::CopyText("hello".to_owned())));

    // Keyboard extension changes the highlight, never the clipboard.
    let effects = router.handle(
        &InputEvent::Key(KeyEvent {
            code: KeyCode::Left,
            modifiers: Modifiers::shift(),
        }),
        &old,
        &ctx,
        now,
    );
    assert_eq!(effects, vec![tui_ui::Effect::SelectionChanged]);

    // A terminal-reported uppercase letter still resolves its binding.
    let effects = router.handle(
        &InputEvent::Key(KeyEvent {
            code: KeyCode::Char('E'),
            modifiers: Modifiers {
                shift: true,
                ctrl: true,
                alt: false,
            },
        }),
        &old,
        &ctx,
        now,
    );
    assert_eq!(effects, vec![tui_ui::Effect::Action(Action::ExpandDraft)]);
}

fn smoke_pages() {
    let clipboard = ClipboardLab::default();
    for page in Page::ALL {
        let mut scroll = ScrollState {
            offset: 0,
            sticky: false,
        };
        let mut root = page_node(PageView {
            page,
            scroll: &mut scroll,
            editor_text: "editor text",
            message: "smoke",
            paste: None,
            clipboard: &clipboard,
            hover: None,
            last_key: None,
            last_action: None,
        });
        let frame = Renderer::new().render(120, 40, &mut root);
        assert!(
            !frame.canvas().to_text().trim().is_empty(),
            "page {page:?} rendered empty"
        );
    }
}

fn smoke_keymap() {
    let frame = single_text_frame("body", 20, 2);
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    let ctx = lab_context();
    let effects = router.handle(
        &InputEvent::Key(KeyEvent {
            code: KeyCode::Char('r'),
            modifiers: Modifiers::ctrl(),
        }),
        &frame,
        &ctx,
        Instant::now(),
    );
    assert!(effects.contains(&tui_ui::Effect::Action(Action::OpenHistory)));
}

fn smoke_drag_copy() {
    let mut scroll = ScrollState {
        offset: 0,
        sticky: false,
    };
    let clipboard = ClipboardLab::default();
    let mut root = page_node(PageView {
        page: Page::Transcript,
        scroll: &mut scroll,
        editor_text: "",
        message: "",
        paste: None,
        clipboard: &clipboard,
        hover: None,
        last_key: None,
        last_action: None,
    });
    let mut renderer = Renderer::new();
    let frame = renderer.render(60, 12, &mut root);
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    let ctx = lab_context();
    let start = Instant::now();
    send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Down(MouseButton::Left),
        0,
        1,
        start,
    );
    send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Drag(MouseButton::Left),
        12,
        2,
        start,
    );
    let effects = send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Up(MouseButton::Left),
        12,
        2,
        start,
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, tui_ui::Effect::CopyText(_))),
        "松开只结束手势: {effects:?}"
    );
    let effects = send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Down(MouseButton::Right),
        12,
        2,
        start,
    );
    let text = effects
        .iter()
        .find_map(|effect| match effect {
            tui_ui::Effect::CopyText(text) => Some(text),
            _ => None,
        })
        .expect("right click copy");
    assert!(text.contains("00") && text.contains("01"), "{text:?}");
    assert!(!router.selection().is_active(), "复制后选区收起");
}

fn smoke_double_click() {
    let frame = single_text_frame("你好世界", 20, 1);
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    let ctx = lab_context();
    let start = Instant::now();
    send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Down(MouseButton::Left),
        0,
        0,
        start,
    );
    send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Up(MouseButton::Left),
        0,
        0,
        start,
    );
    send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Down(MouseButton::Left),
        0,
        0,
        start + Duration::from_millis(120),
    );
    let effects = send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Up(MouseButton::Left),
        0,
        0,
        start + Duration::from_millis(120),
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, tui_ui::Effect::CopyText(_))),
        "双击只选词: {effects:?}"
    );
    assert_eq!(router.selection().mode(), SelectionMode::Word);

    let effects = send_mouse(
        &mut router,
        &frame,
        &ctx,
        MouseEventKind::Down(MouseButton::Right),
        0,
        0,
        start + Duration::from_millis(120),
    );
    assert!(effects.contains(&tui_ui::Effect::CopyText("你好世界".to_owned())));
}

fn smoke_wheel() {
    let mut root = Node::Custom(Box::new(MouseDemo));
    let mut renderer = Renderer::new();
    let frame = renderer.render(60, 12, &mut root);
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    let effects = router.handle(
        &InputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            x: 2,
            y: 0,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &lab_context(),
        Instant::now(),
    );
    assert_eq!(
        effects,
        vec![tui_ui::Effect::Scroll {
            point: Point { x: 2, y: 0 },
            target: Some("button".to_owned()),
            lines: 3
        }]
    );
    let effects = router.handle(
        &InputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            x: 2,
            y: 5,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &lab_context(),
        Instant::now(),
    );
    assert_eq!(
        effects,
        vec![tui_ui::Effect::Scroll {
            point: Point { x: 2, y: 5 },
            target: Some("overlay".to_owned()),
            lines: 3
        }]
    );
}

fn smoke_paste() {
    let clean = tui_input::sanitize_paste("\u{1b}[31mred\u{1b}[0m\tx\r\ny");
    assert_eq!(clean.text, "red    x\ny");
    assert_eq!(clean.lines, 2);
    let clean = tui_input::sanitize_paste_with_limit("abcdef", 4);
    assert_eq!(clean.text, "abcd");
    assert!(clean.clipped);
}

fn smoke_caret() {
    let frame = single_text_frame("ab你", 4, 1);
    let point = TextPoint {
        region: "body".to_owned(),
        offset: 2,
    };
    assert_eq!(frame.texts().cell_for_offset(&point).unwrap().x, 2);
    let point = TextPoint {
        region: "body".to_owned(),
        offset: 5,
    };
    assert_eq!(frame.texts().cell_for_offset(&point).unwrap().x, 3);
}

fn single_text_frame(text: &'static str, width: u16, height: u16) -> tui_render::Frame {
    let mut root = Node::Text(
        TextNode::plain(text)
            .wrap(WrapMode::NoWrap)
            .selectable("body"),
    );
    Renderer::new().render(width, height, &mut root)
}

fn lab_context() -> RouteContext<'static> {
    RouteContext {
        overlays: &[],
        screen: "lab",
        editing: false,
        edit_keys: false,
        allow_hover: true,
        caret: None,
    }
}

fn send_mouse(
    router: &mut InputRouter<tui_shell::Action>,
    frame: &tui_render::Frame,
    context: &RouteContext<'_>,
    kind: MouseEventKind,
    x: u16,
    y: u16,
    now: Instant,
) -> Vec<tui_ui::Effect> {
    router.handle(
        &InputEvent::Mouse(MouseEvent {
            kind,
            x,
            y,
            modifiers: Modifiers::NONE,
        }),
        frame,
        context,
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_path_stays_green() {
        smoke().unwrap();
    }
}
