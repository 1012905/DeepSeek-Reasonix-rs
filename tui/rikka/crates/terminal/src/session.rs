//! Terminal lifecycle: raw mode, display mode, input modes and restore.

use std::env;
use std::fmt::Write as _;
use std::io::{self, IsTerminal, Stdout, Write};
use std::panic;
use std::sync::{Mutex, Once};

#[cfg(unix)]
use crossterm::terminal;
use ratatui::Terminal;
use ratatui::TerminalOptions as RatatuiOptions;
use ratatui::Viewport;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Position;

use std::sync::mpsc::RecvTimeoutError;

use tui_core::{Canvas, CursorRequest, Frame};
use tui_input::InputEvent;

use crate::UnderlineColorWriter;
use crate::blit;
#[cfg(feature = "media")]
use crate::caps::ImageSupport;
use crate::caps::{TerminalCaps, TerminalOptions};
use crate::clipboard::{self, ClipboardPath};
#[cfg(feature = "media")]
use crate::image::ImageLayer;
use crate::input::{InputMessage, InputReader, set_paused};
use crate::osc;
#[cfg(windows)]
use crate::seq::WIN32_INPUT_ENABLE;
use crate::seq::{
    ALT_SCREEN_ENTER, CURSOR_HIDE, CURSOR_SHOW, FOCUS_ENABLE, MOUSE_ENABLE, PASTE_ENABLE,
    SYNC_UPDATE_BEGIN, SYNC_UPDATE_END, cursor_style, restore_sequence,
};
#[cfg(unix)]
use crate::seq::{KITTY_KEYBOARD_ENABLE, MODIFY_OTHER_KEYS_ENABLE};

static PANIC_HOOK: Once = Once::new();
static PANIC_STATE: Mutex<Option<PanicState>> = Mutex::new(None);

struct PanicState {
    cleanup: String,
    #[cfg(windows)]
    console: Option<(u32, u32)>,
}

/// All state needed to undo the terminal changes made by `enter_with`.
struct RawState {
    modes: crate::EnabledModes,
    caps: TerminalCaps,
    /// 键盘增强探测结果。Unix 上探测会向终端查询并读 stdin，只能在输入泵
    /// 接管之前做一次，接管之后不能重做
    keyboard_enhancement: bool,
    #[cfg(windows)]
    console: Option<crate::win32::ConsoleModes>,
    finished: bool,
}

impl RawState {
    fn activate(options: &TerminalOptions) -> io::Result<Self> {
        #[cfg(windows)]
        let console = Some(crate::win32::ConsoleModes::enable_raw_vt()?);
        #[cfg(unix)]
        terminal::enable_raw_mode()?;

        #[cfg(windows)]
        let keyboard_enhancement = options.keyboard_enhancement;
        #[cfg(unix)]
        let keyboard_enhancement = options.keyboard_enhancement
            && terminal::supports_keyboard_enhancement().unwrap_or(false);

        let mut state = Self {
            modes: crate::EnabledModes::default(),
            caps: TerminalCaps::default(),
            keyboard_enhancement,
            #[cfg(windows)]
            console,
            finished: false,
        };
        state.enter_display(options)?;
        Ok(state)
    }

    /// 打开显示层模式。控制台 raw 模式不在这里：它属于输入泵的宿主
    fn enter_display(&mut self, options: &TerminalOptions) -> io::Result<()> {
        let mut caps = TerminalCaps {
            synchronized_update: true,
            osc52: true,
            truecolor: detect_truecolor(),
            ..TerminalCaps::default()
        };
        #[cfg(feature = "media")]
        {
            caps.image = ImageSupport::from_options(options);
        }

        self.write(ALT_SCREEN_ENTER, |modes| modes.alt_screen = true)?;
        if options.focus {
            self.write(FOCUS_ENABLE, |modes| modes.focus = true)?;
            caps.focus = true;
        }
        if options.bracketed_paste {
            self.write(PASTE_ENABLE, |modes| modes.bracketed_paste = true)?;
            caps.bracketed_paste = true;
        }
        if options.mouse {
            self.write(MOUSE_ENABLE, |modes| modes.mouse = true)?;
            caps.mouse = true;
        }
        if self.keyboard_enhancement {
            #[cfg(windows)]
            {
                self.write(WIN32_INPUT_ENABLE, |modes| modes.win32_input = true)?;
                caps.keyboard_enhancement = true;
                caps.win32_input = true;
            }
            #[cfg(unix)]
            {
                self.write(KITTY_KEYBOARD_ENABLE, |modes| modes.kitty_keyboard = true)?;
                self.write(MODIFY_OTHER_KEYS_ENABLE, |modes| {
                    modes.modify_other_keys = true;
                })?;
                caps.keyboard_enhancement = true;
            }
        }

        self.caps = caps;
        Ok(())
    }

    fn write(
        &mut self,
        sequence: &str,
        apply: impl FnOnce(&mut crate::EnabledModes),
    ) -> io::Result<()> {
        write_stdout(sequence)?;
        apply(&mut self.modes);
        Ok(())
    }

    /// 补齐控制台 raw 模式。conhost 会在备用屏切换后异步把它改回行输入
    fn ensure_raw(&self) {
        #[cfg(windows)]
        if let Some(console) = self.console.as_ref() {
            let _ = console.ensure_raw_vt();
        }
    }

    /// 交还终端：关闭显示层模式、写收尾序列、恢复控制台模式
    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let modes = std::mem::take(&mut self.modes);
        let _ = write_stdout(&restore_sequence(modes));
        #[cfg(windows)]
        if let Some(console) = self.console.as_mut() {
            let _ = console.restore();
        }
        #[cfg(unix)]
        let _ = terminal::disable_raw_mode();
    }
}

fn write_stdout(sequence: &str) -> io::Result<()> {
    let mut out = io::stdout();
    out.write_all(sequence.as_bytes())?;
    out.flush()
}

impl Drop for RawState {
    fn drop(&mut self) {
        self.finish();
    }
}

fn detect_truecolor() -> bool {
    env::var("COLORTERM")
        .map(|value| value.contains("truecolor") || value.contains("24bit"))
        .unwrap_or(false)
}

fn open_terminal() -> io::Result<Terminal<CrosstermBackend<UnderlineColorWriter<Stdout>>>> {
    let backend = CrosstermBackend::new(UnderlineColorWriter::new(io::stdout()));
    Terminal::with_options(
        backend,
        RatatuiOptions {
            viewport: Viewport::Fullscreen,
        },
    )
}

pub struct TerminalSession {
    terminal: Terminal<CrosstermBackend<UnderlineColorWriter<Stdout>>>,
    options: TerminalOptions,
    input: InputReader,
    raw: RawState,
    #[cfg(feature = "media")]
    image: ImageLayer,
    dirty: bool,
    restored: bool,
    suspended: bool,
    /// 已经发出去的窗口标题：同一个标题不重复写 OSC，外部程序回来后重发
    title: Option<String>,
}

impl TerminalSession {
    pub fn enter() -> io::Result<Self> {
        Self::enter_with(TerminalOptions::default())
    }

    pub fn enter_with(options: TerminalOptions) -> io::Result<Self> {
        if !io::stdout().is_terminal() {
            return Err(io::Error::other("stdout is not a terminal"));
        }
        if !io::stdin().is_terminal() {
            return Err(io::Error::other("stdin is not a terminal"));
        }

        let raw = RawState::activate(&options)?;
        let mut terminal = open_terminal()?;
        terminal.clear()?;
        terminal.hide_cursor()?;

        install_panic_hook();
        let input = InputReader::attach();
        // 每次进入会话都从干净队列开始：进程内重启时上一屏收尾期间缓冲的输入
        // 不能漏进新界面
        input.drain();
        #[cfg(feature = "media")]
        if options.probes_image_caps() {
            input
                .image_probe()
                .begin(raw.caps.image, options.image_protocol.is_some());
        }
        register_panic_state(&raw);
        let _ = crate::signal::install();
        crate::signal::set_active(true);
        #[cfg(feature = "media")]
        let image = ImageLayer::with_policy(
            raw.caps.image.protocol,
            options.effective_cell_px(&raw.caps.image),
            options.image_policy,
        );
        #[cfg_attr(not(feature = "media"), allow(unused_mut))]
        let mut session = Self {
            terminal,
            options,
            input,
            raw,
            #[cfg(feature = "media")]
            image,
            dirty: true,
            restored: false,
            suspended: false,
            title: None,
        };
        #[cfg(feature = "media")]
        session.probe_images()?;
        Ok(session)
    }

    /// 终端图片能力；异步探测期间返回当前已知值
    #[cfg(feature = "media")]
    pub fn image_support(&self) -> ImageSupport {
        if !self.options.probes_image_caps() {
            return self.raw.caps.image;
        }
        self.input.image_probe().snapshot()
    }

    /// 当前实际生效的单元格像素：配置覆盖、探测值或协议默认
    #[cfg(feature = "media")]
    pub fn cell_px(&self) -> (u16, u16) {
        self.options.effective_cell_px(&self.image_support())
    }

    pub fn caps(&self) -> TerminalCaps {
        #[cfg_attr(not(feature = "media"), allow(unused_mut))]
        let mut caps = self.raw.caps;
        #[cfg(feature = "media")]
        {
            caps.image = self.image_support();
        }
        caps
    }

    #[cfg(feature = "media")]
    fn probe_images(&mut self) -> io::Result<()> {
        if !self.options.probes_image_caps() {
            return Ok(());
        }
        // Windows 的输入泵有自定义 VT 解析器，能安全消费终端应答；
        // Unix 走 crossterm 事件源，无法截获应答，暂由环境变量兜底
        #[cfg(windows)]
        write_stdout("\x1b[c\x1b[16t\x1b[14t")?;
        Ok(())
    }

    /// 探测结果可能改变协议或单元格像素；变化时重建图像层并清掉旧 placement
    #[cfg(feature = "media")]
    fn refresh_image_layer(&mut self, canvas: &Canvas) -> io::Result<()> {
        let support = self.image_support();
        let cell_px = self.options.effective_cell_px(&support);
        if support.protocol == self.image.protocol() && cell_px == self.image.cell_px() {
            return Ok(());
        }
        let mut out = String::new();
        self.image.clear_all(&mut out, Some(canvas));
        if !out.is_empty() {
            write_stdout(&out)?;
        }
        self.image = ImageLayer::with_policy(support.protocol, cell_px, self.options.image_policy);
        Ok(())
    }

    /// 终端通知只在会话正常显示时发送；挂起/恢复期间静默
    pub fn notify(&mut self, title: &str, body: &str) -> std::io::Result<()> {
        if self.restored || self.suspended {
            return Ok(());
        }
        write_stdout(&crate::notification(title, body))
    }

    pub fn size(&self) -> io::Result<(u16, u16)> {
        let size = self.terminal.size()?;
        Ok((size.width, size.height))
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// 图像发射统计：单帧字节与运行时编码耗时，供滚动跟随验收与调优
    #[cfg(feature = "media")]
    pub fn image_stats(&self) -> crate::ImageStats {
        self.image.stats()
    }

    /// 编码结果落地时返回 true：本轮有图像结论，调用方据此补一帧发射新载荷
    #[cfg(feature = "media")]
    pub fn poll_images(&mut self) -> bool {
        self.image.poll()
    }

    /// 本轮落地的编码结果，按 placement id 汇报一次；图标等非媒体图像由调用方忽略
    #[cfg(feature = "media")]
    pub fn take_image_events(&mut self) -> Vec<crate::ImageEvent> {
        self.image.take_events()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn draw(&mut self, paint: impl FnOnce(&mut Canvas)) -> io::Result<()> {
        self.draw_with_cursor(|canvas| {
            paint(canvas);
            None
        })
    }

    pub fn draw_if_dirty(&mut self, paint: impl FnOnce(&mut Canvas)) -> io::Result<bool> {
        if !self.dirty {
            return Ok(false);
        }
        self.draw(paint)?;
        Ok(true)
    }

    pub fn draw_with_cursor(
        &mut self,
        paint: impl FnOnce(&mut Canvas) -> Option<CursorRequest>,
    ) -> io::Result<()> {
        let area = self.terminal.size()?;
        let mut canvas = Canvas::new(area.width, area.height);
        let cursor = paint(&mut canvas);
        self.present(&canvas, None, cursor)
    }

    /// Draws a rendered frame: text diff, graphics layer, then the cursor.
    pub fn draw_frame(&mut self, frame: &tui_core::Frame) -> io::Result<()> {
        self.present(frame.canvas(), Some(frame), frame.cursor())
    }

    fn present(
        &mut self,
        canvas: &Canvas,
        frame: Option<&Frame>,
        cursor: Option<CursorRequest>,
    ) -> io::Result<()> {
        #[cfg(feature = "media")]
        self.refresh_image_layer(canvas)?;
        #[cfg(not(feature = "media"))]
        let _ = frame;
        let mut out = io::stdout();
        out.write_all(SYNC_UPDATE_BEGIN.as_bytes())?;

        let result = self.terminal.draw(|frame| {
            let area = frame.area();
            blit(canvas, frame.buffer_mut());
            if let Some(request) = cursor.filter(|request| request.visible) {
                let x = request.x.min(area.width.saturating_sub(1));
                let y = request.y.min(area.height.saturating_sub(1));
                frame.set_cursor_position(Position::new(x, y));
            }
        });

        #[cfg(feature = "media")]
        let image_result = {
            let mut images = String::new();
            self.image.present(&mut images, canvas, frame);
            if images.is_empty() {
                Ok(())
            } else {
                out.write_all(images.as_bytes())
            }
        };
        #[cfg(not(feature = "media"))]
        let image_result: io::Result<()> = Ok(());

        let cursor_result = match cursor.filter(|request| request.visible) {
            Some(request) => {
                let mut sequence = String::new();
                let _ = write!(
                    sequence,
                    "\x1b[{};{}H",
                    request.y.saturating_add(1),
                    request.x.saturating_add(1)
                );
                sequence.push_str(cursor_style(request.shape));
                sequence.push_str(CURSOR_SHOW);
                out.write_all(sequence.as_bytes())
            }
            None => out.write_all(CURSOR_HIDE.as_bytes()),
        };
        let end_result = out
            .write_all(SYNC_UPDATE_END.as_bytes())
            .and_then(|()| out.flush());

        result?;
        image_result?;
        cursor_result?;
        end_result?;
        self.dirty = false;
        Ok(())
    }

    #[cfg(feature = "media")]
    fn clear_images(&mut self) {
        let mut out = String::new();
        self.image.clear_all(&mut out, None);
        if !out.is_empty() {
            let _ = write_stdout(&out);
        }
    }

    pub fn read_event(&mut self) -> io::Result<InputEvent> {
        self.raw.ensure_raw();
        match self.input.recv() {
            Ok(InputMessage::Event(event)) => Ok(event),
            Ok(InputMessage::Error(error)) => Err(error),
            Err(_) => Err(io::Error::other("input reader stopped")),
        }
    }

    pub fn poll_event(&mut self, timeout: std::time::Duration) -> io::Result<Option<InputEvent>> {
        // 备用屏切换后 conhost 会异步把控制台退回行输入，重置落地比切换晚，
        // 所以每次取输入前幂等补一次；已经正确时不会写 SetConsoleMode
        self.raw.ensure_raw();
        match self.input.recv_timeout(timeout) {
            Ok(InputMessage::Event(event)) => Ok(Some(event)),
            Ok(InputMessage::Error(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(io::Error::other("input reader stopped")),
        }
    }

    pub fn dropped_events(&self) -> usize {
        self.input.dropped()
    }

    pub fn write_control(&mut self, sequence: &str) -> io::Result<()> {
        let mut out = io::stdout();
        out.write_all(sequence.as_bytes())?;
        out.flush()
    }

    /// 设置窗口标题（OSC 2）。同一标题只写一次，逐帧调用不会刷屏
    pub fn set_title(&mut self, text: &str) -> io::Result<()> {
        if self.title.as_deref() == Some(text) {
            return Ok(());
        }
        self.title = Some(text.to_owned());
        self.write_control(&osc::wrap_multiplexer(&osc::set_title(text)))
    }

    pub fn clear_title(&mut self) -> io::Result<()> {
        if self.title.is_none() {
            return Ok(());
        }
        self.title = None;
        self.write_control(&osc::wrap_multiplexer(&osc::clear_title()))
    }

    pub fn copy_to_clipboard(&mut self, text: &str) -> io::Result<ClipboardPath> {
        let mut out = io::stdout();
        clipboard::copy(text.to_owned(), &mut out)
    }

    /// 把终端交还给外部进程：暂停输入投递、恢复终端模式并离开备用屏
    /// 之后必须调用 [`Self::resume`]，否则界面不会再绘制
    pub fn suspend(&mut self) -> io::Result<()> {
        if self.suspended || self.restored {
            return Ok(());
        }
        crate::signal::set_active(false);
        set_paused(true);
        self.input.drain();
        let _ = self.terminal.flush();
        #[cfg(feature = "media")]
        self.clear_images();
        self.raw.finish();
        clear_panic_state();
        self.suspended = true;
        Ok(())
    }

    /// 外部进程退出后重新接管终端：沿用原视口清屏并丢掉旧帧缓存
    pub fn resume(&mut self) -> io::Result<()> {
        if !self.suspended {
            return Ok(());
        }
        self.input.drain();
        self.raw = RawState::activate(&self.options)?;
        #[cfg(feature = "media")]
        if self.options.probes_image_caps() {
            self.input
                .image_probe()
                .begin(self.raw.caps.image, self.options.image_protocol.is_some());
        }
        register_panic_state(&self.raw);
        crate::signal::set_active(true);
        #[cfg(feature = "media")]
        {
            self.image = ImageLayer::with_policy(
                self.raw.caps.image.protocol,
                self.options.effective_cell_px(&self.raw.caps.image),
                self.options.image_policy,
            );
        }
        self.terminal.clear()?;
        // cleanup 已把光标显出来，这里要重新隐藏，等下一帧按 caret 定位
        self.terminal.hide_cursor()?;
        set_paused(false);
        self.suspended = false;
        self.restored = false;
        // 外部程序可能改过标题：缓存清掉，下一帧按当前屏重发
        self.title = None;
        self.dirty = true;
        #[cfg(feature = "media")]
        self.probe_images()?;
        Ok(())
    }

    pub fn restore(&mut self) -> io::Result<()> {
        if self.restored {
            return Ok(());
        }
        self.restored = true;
        self.suspended = false;
        crate::signal::set_active(false);
        set_paused(false);
        let _ = self.clear_title();
        let _ = self.terminal.flush();
        #[cfg(feature = "media")]
        self.clear_images();
        self.raw.finish();
        clear_panic_state();
        Ok(())
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn register_panic_state(raw: &RawState) {
    let state = PanicState {
        cleanup: restore_sequence(raw.modes),
        // 只存模式值：持有一份 ConsoleModes 克隆的话，替换旧状态时它的 Drop
        // 会把控制台写回 cooked，备用屏切换会因此被动抖动控制台模式
        #[cfg(windows)]
        console: raw.console.as_ref().map(crate::win32::ConsoleModes::saved),
    };
    *PANIC_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(state);
}

fn clear_panic_state() {
    *PANIC_STATE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            restore_from_panic();
            previous(info);
        }));
    });
}

fn restore_from_panic() {
    crate::signal::set_active(false);
    let state = {
        let mut guard = PANIC_STATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.take()
    };
    let Some(state) = state else {
        return;
    };

    let mut out = io::stdout();
    let _ = out.write_all(state.cleanup.as_bytes());
    let _ = out.flush();

    #[cfg(windows)]
    if let Some((input, output)) = state.console {
        let _ = crate::win32::apply_modes(input, output);
    }
    #[cfg(unix)]
    let _ = terminal::disable_raw_mode();
}
