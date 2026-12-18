//! Terminal lab: interactive acceptance surface and a scripted mode for PTY
//! regression tests.

use std::env;
use std::error::Error;
use std::io::{self, IsTerminal, Read, Write};
use std::process::ExitCode;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use tui_core::{Color, CursorRequest, CursorShape, Style};
use tui_input::{InputEvent, KeyCode};
use tui_terminal::{ImageProbe, ImageSupport, TerminalOptions, TerminalSession};

#[derive(Debug, Default)]
struct LabOptions {
    script: bool,
    panic_after_ready: bool,
    probe_images: bool,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("terminal-lab: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let options = parse_args()?;
    if options.probe_images {
        return probe_images();
    }
    let mut session = TerminalSession::enter_with(TerminalOptions {
        image_probe: false,
        ..TerminalOptions::default()
    })?;
    session.set_title("Agent TUI · terminal lab")?;

    let mut frame = 0u64;
    let mut last_event = "none".to_owned();
    let mut last_activity = Instant::now();
    let mut show_cursor = false;
    let interactive = !options.script;
    draw(&mut session, frame, &last_event, show_cursor)?;

    if options.script {
        marker(&format!("LAB_READY caps={:?}", session.caps()))?;
    }

    if options.panic_after_ready {
        marker("LAB_PANIC")?;
        panic!("terminal-lab requested panic");
    }

    loop {
        match session.poll_event(Duration::from_millis(50))? {
            Some(InputEvent::Key(key)) if should_quit(&key) => break,
            Some(InputEvent::Key(key)) if interactive && key.code == KeyCode::Char('p') => {
                panic!("terminal-lab requested panic");
            }
            Some(InputEvent::Key(key))
                if key.modifiers.ctrl && matches!(key.code, KeyCode::Char('c')) =>
            {
                let path = session.copy_to_clipboard(&format!("terminal-lab frame {frame}"))?;
                last_event = format!("clipboard {path:?}");
                frame += 1;
                show_cursor = interactive;
                last_activity = Instant::now();
                draw(&mut session, frame, &last_event, show_cursor)?;
                if options.script {
                    marker(&format!("LAB_CLIPBOARD {path:?}"))?;
                }
            }
            Some(event @ InputEvent::Resize { .. }) => {
                last_event = format!("{event:?}");
                frame += 1;
                show_cursor = interactive;
                last_activity = Instant::now();
                draw(&mut session, frame, &last_event, show_cursor)?;
                if options.script {
                    marker(&format!("LAB_RESIZE {event:?}"))?;
                }
            }
            Some(event) => {
                last_event = format!("{event:?}");
                frame += 1;
                show_cursor = interactive;
                last_activity = Instant::now();
                draw(&mut session, frame, &last_event, show_cursor)?;
                if options.script {
                    marker(&format!("LAB_EVENT {event:?}"))?;
                    if let InputEvent::Paste(raw) = &event {
                        let clean = tui_input::sanitize_paste(raw);
                        marker(&format!("LAB_PASTE {:?}", clean.text))?;
                    }
                }
            }
            None => {
                if interactive
                    && show_cursor
                    && last_activity.elapsed() >= Duration::from_millis(500)
                {
                    show_cursor = false;
                    draw(&mut session, frame, &last_event, show_cursor)?;
                }
            }
        }
    }

    session.clear_title()?;
    session.restore()?;
    if options.script {
        marker("LAB_DONE")?;
    }
    Ok(())
}

/// 一次性探测终端图片能力：发 DA1 与单元格/窗口像素查询，收集响应后退出
fn probe_images() -> Result<(), Box<dyn Error>> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err("--probe-images requires a terminal on stdin/stdout".into());
    }

    #[cfg(windows)]
    let _console = tui_terminal::win32::ConsoleModes::enable_raw_vt()?;
    #[cfg(unix)]
    crossterm::terminal::enable_raw_mode()?;

    let probe = ImageProbe::new(ImageSupport::default(), false);
    let mut out = io::stdout();
    out.write_all(b"\x1b[c\x1b[16t\x1b[14t")?;
    out.flush()?;

    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut stdin = io::stdin();
        let mut buffer = [0u8; 256];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    if sender.send(buffer[..read].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let deadline = Instant::now() + Duration::from_millis(500);
    let mut raw = Vec::new();
    let mut last_data = None;
    while Instant::now() < deadline {
        match receiver.recv_timeout(Duration::from_millis(60)) {
            Ok(chunk) => {
                raw.extend_from_slice(&chunk);
                probe.feed_raw(&chunk);
                last_data = Some(Instant::now());
                if probe.snapshot().cell_px.is_some() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if last_data.is_some_and(|time| time.elapsed() >= Duration::from_millis(300)) {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    #[cfg(unix)]
    let _ = crossterm::terminal::disable_raw_mode();

    write!(
        out,
        "PROBE_RAW {:?}\r\nPROBE_SUPPORT {:?}\r\n",
        String::from_utf8_lossy(&raw),
        probe.snapshot()
    )?;
    out.flush()?;
    Ok(())
}

fn parse_args() -> Result<LabOptions, Box<dyn Error>> {
    let mut options = LabOptions::default();
    let args = env::args().skip(1);
    for arg in args {
        match arg.as_str() {
            "--script" => options.script = true,
            "--panic" => options.panic_after_ready = true,
            "--probe-images" => options.probe_images = true,
            "-h" | "--help" => {
                println!("terminal-lab [--script] [--panic] [--probe-images]");
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument `{other}`").into()),
        }
    }
    Ok(options)
}

fn should_quit(key: &tui_input::KeyEvent) -> bool {
    matches!(key.code, KeyCode::Esc | KeyCode::Char('q'))
}

fn draw(
    session: &mut TerminalSession,
    frame: u64,
    last_event: &str,
    show_cursor: bool,
) -> Result<(), Box<dyn Error>> {
    let size = crossterm::terminal::size().unwrap_or((80, 24));
    let caps = session.caps();
    let dropped = session.dropped_events();
    session.draw_with_cursor(|canvas| {
        canvas.clear(Style::default().bg(Color::Black));
        let title = Style::new().fg(Color::Cyan).bold();
        let label = Style::new().fg(Color::Green);
        let dim = Style::new().fg(Color::DarkGray);
        let value = Style::new().fg(Color::White);

        canvas.put_str(2, 1, "Agent TUI · terminal lab", title);
        canvas.put_str(2, 3, "size", label);
        canvas.put_str(10, 3, &format!("{}x{}", size.0, size.1), value);
        canvas.put_str(2, 4, "frame", label);
        canvas.put_str(10, 4, &frame.to_string(), value);
        canvas.put_str(2, 5, "caps", label);
        canvas.put_str(10, 5, &format!("{caps:?}"), value);
        canvas.put_str(2, 7, "last event", label);
        canvas.put_str(14, 7, last_event, value);
        canvas.put_str(2, 11, "dropped", label);
        canvas.put_str(12, 11, &dropped.to_string(), value);
        canvas.put_str(2, 13, "q / esc exit · ctrl+c copy", dim);
        canvas.put_str(2, 14, "mouse, wheel, paste, focus and resize are live", dim);

        if show_cursor {
            let x = 15 + last_event.chars().count() as u16;
            Some(CursorRequest {
                x,
                y: 7,
                visible: true,
                shape: CursorShape::Bar,
            })
        } else {
            None
        }
    })?;
    Ok(())
}

/// 写一行屏幕文本，同时把同一段文本放进窗口标题
///
/// 直接写在最后一行下方的文本可能被重绘覆盖，所以回归测试认标题里的 OSC 信号，
/// 屏幕文本只给人看
fn marker(text: &str) -> io::Result<()> {
    let mut out = io::stdout();
    write!(out, "\x1b]0;{text}\x07\r\n{text}\r\n")?;
    out.flush()
}
