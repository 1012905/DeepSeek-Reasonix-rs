//! PTY regression for the real input path: terminal bytes -> VT parser ->
//! InputRouter. Windows ConPTY consumes raw SGR mouse and bracketed-paste markers
//! instead of forwarding them, and it degrades an escape-prefixed write from
//! outside into one `Vk=Sc=Cs=0` record per byte, so a bare Alt combination cannot
//! be driven there; those cases run on Unix only. A spelled-out `CSI … D` does
//! arrive, reassembled by the parser, so the Alt+arrow case runs on both.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};

const BIN: &str = env!("CARGO_BIN_EXE_input-lab");
const READY: Duration = Duration::from_secs(10);

struct KillOnDrop(Box<dyn Child + Send + Sync>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

struct Harness {
    _master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    receiver: Receiver<Vec<u8>>,
    output: String,
    child: KillOnDrop,
}

impl Harness {
    fn spawn(args: &[&str]) -> Self {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("open PTY");
        let mut command = CommandBuilder::new(BIN);
        for arg in args {
            command.arg(arg);
        }
        let child = pair.slave.spawn_command(command).expect("spawn input-lab");
        let child = KillOnDrop(child);
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        let writer = pair.master.take_writer().expect("take writer");
        let (sender, receiver) = channel();
        thread::spawn(move || {
            let mut buffer = [0u8; 2048];
            loop {
                match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        if sender.send(buffer[..read].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        Self {
            _master: pair.master,
            writer,
            receiver,
            output: String::new(),
            child,
        }
    }

    fn collect_until(&mut self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.output.contains(needle) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            match self.receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => {
                    let text = String::from_utf8_lossy(&chunk).to_string();
                    if text.contains("\x1b[6n") {
                        let _ = self.writer.write_all(b"\x1b[1;1R");
                        let _ = self.writer.flush();
                    }
                    self.output.push_str(&text);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return self.output.contains(needle);
                }
            }
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).expect("write input");
        self.writer.flush().expect("flush input");
    }

    /// 继续收一小会儿：marker 与紧随其后的重绘可能分在两个 chunk 里
    fn drain(&mut self, duration: Duration) {
        let deadline = Instant::now() + duration;
        while Instant::now() < deadline {
            match self.receiver.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => self.output.push_str(&String::from_utf8_lossy(&chunk)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    }

    fn finish(mut self) -> (String, ExitStatus) {
        if !self.output.contains("INPUT_LAB_DONE") {
            self.send(b"q");
            let _ = self.collect_until("INPUT_LAB_DONE", READY);
        }
        let status = self.child.0.wait().expect("wait input-lab");
        (self.output, status)
    }
}

#[cfg(unix)]
fn sgr(button: u8, x: u16, y: u16, release: bool) -> Vec<u8> {
    format!(
        "\x1b[<{button};{};{}{}",
        x + 1,
        y + 1,
        if release { 'm' } else { 'M' }
    )
    .into_bytes()
}

fn marker_payload<'a>(output: &'a str, marker: &str) -> Option<&'a str> {
    let start = output.find(marker)?;
    let rest = &output[start + marker.len()..];
    // The next frame's cursor writes can trail the marker on the same line.
    let end = rest.find(['\r', '\n', '\u{1b}']).unwrap_or(rest.len());
    Some(rest[..end].trim())
}

fn start() -> Harness {
    let mut harness = Harness::spawn(&["--script"]);
    assert!(
        harness.collect_until("INPUT_LAB_READY", READY),
        "lab did not start: {:?}",
        harness.output
    );
    harness
}

fn quit(harness: &mut Harness) {
    harness.send(b"q");
    assert!(
        harness.collect_until("INPUT_LAB_DONE", READY),
        "lab did not finish: {:?}",
        harness.output
    );
}

#[test]
fn keymap_action_reaches_the_router() {
    let mut harness = start();
    harness.send(b"\x12");
    assert!(
        harness.collect_until("INPUT_LAB_ACTION", READY),
        "no action marker: {:?}",
        harness.output
    );
    let payload = marker_payload(&harness.output, "INPUT_LAB_ACTION").expect("action payload");
    assert_eq!(payload, "OpenHistory");

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[cfg(unix)]
#[test]
fn right_click_copies_the_drag_selection_and_emits_osc52() {
    let mut harness = start();
    harness.send(&sgr(0, 0, 0, false));
    harness.send(&sgr(32, 9, 1, false));
    harness.send(&sgr(0, 9, 1, true));
    // 松开只结束手势：右键那一击才复制
    harness.send(&sgr(2, 9, 1, false));
    harness.send(&sgr(2, 9, 1, true));
    assert!(
        harness.collect_until("INPUT_LAB_COPY", READY),
        "no copy marker: {:?}",
        harness.output
    );
    let payload = marker_payload(&harness.output, "INPUT_LAB_COPY").expect("copy payload");
    assert!(payload.contains("你好世界 alpha"), "{payload:?}");
    assert!(payload.contains("beta line"), "{payload:?}");

    assert!(
        harness.collect_until("INPUT_LAB_CLIPBOARD", READY),
        "no clipboard marker: {:?}",
        harness.output
    );
    assert!(harness.output.contains("]52;c;"), "{:?}", harness.output);

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[cfg(unix)]
#[test]
fn double_click_selects_a_cjk_run() {
    let mut harness = start();
    harness.send(&sgr(0, 0, 0, false));
    harness.send(&sgr(0, 0, 0, true));
    thread::sleep(Duration::from_millis(30));
    harness.send(&sgr(0, 0, 0, false));
    harness.send(&sgr(0, 0, 0, true));
    harness.send(&sgr(2, 0, 0, false));
    assert!(
        harness.collect_until("INPUT_LAB_COPY", READY),
        "no copy marker: {:?}",
        harness.output
    );
    let payload = marker_payload(&harness.output, "INPUT_LAB_COPY").expect("copy payload");
    assert_eq!(payload, "\"你好世界\"");

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[cfg(unix)]
#[test]
fn bracketed_paste_is_sanitized() {
    let mut harness = start();
    harness.send(b"\x1b[200~\x1b[31mred\x1b[0m\tx\r\ny\x1b[201~");
    assert!(
        harness.collect_until("INPUT_LAB_PASTE", READY),
        "no paste marker: {:?}",
        harness.output
    );
    let payload = marker_payload(&harness.output, "INPUT_LAB_PASTE").expect("paste payload");
    assert_eq!(payload, "\"red    x\\ny\"");

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

/// Alt 系键的字节路径：列容器的 Alt+←/→、Alt+W、Alt+\ 都靠它们
///
/// `\x1b[1;3D` 在 `?9001h` 下被 conhost 拆成六条 Vk=Sc=Cs=0 记录，Alt 位却留在
/// `Cs=3` 里，所以解析器重组回序列才有 Left+alt；这里同时是那条路径的端到端门禁。
#[test]
fn alt_arrows_arrive_with_the_alt_modifier() {
    let mut harness = start();
    harness.send(b"\x1b[1;3D");
    assert!(
        harness.collect_until("INPUT_LAB_EVENT", READY),
        "no event marker: {:?}",
        harness.output
    );
    harness.drain(Duration::from_millis(200));
    assert!(
        harness
            .output
            .contains("INPUT_LAB_EVENT Key(KeyEvent { code: Left")
            && harness.output.contains("alt: true"),
        "{:?}",
        harness.output
    );

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

/// 门禁：同样的宿主降级把 `\x1bw` 拆成两条无修饰记录（Esc 与 `Char('w')`），
/// Alt 位在这个形状里根本不存在，产品无从判定；宿主真给 Alt 记录时的判定见
/// `vt::tests::win32_alt_records_keep_the_alt_modifier`
#[cfg(unix)]
#[test]
fn alt_letters_arrive_with_the_alt_modifier() {
    let mut harness = start();
    harness.send(b"\x1bw");
    assert!(
        harness.collect_until("INPUT_LAB_EVENT", READY),
        "no event marker: {:?}",
        harness.output
    );
    harness.drain(Duration::from_millis(200));
    assert!(
        harness
            .output
            .contains("INPUT_LAB_EVENT Key(KeyEvent { code: Char('w')")
            && harness.output.contains("alt: true"),
        "{:?}",
        harness.output
    );

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

/// 点击与滚轮带指针坐标：列容器靠坐标归列，跨列滚动靠坐标路由
#[cfg(unix)]
#[test]
fn a_click_reports_the_pointer_position() {
    let mut harness = start();
    harness.send(&sgr(0, 12, 5, false));
    assert!(
        harness.collect_until("INPUT_LAB_EVENT", READY),
        "no event marker: {:?}",
        harness.output
    );
    harness.drain(Duration::from_millis(200));
    assert!(
        harness
            .output
            .contains("Mouse(MouseEvent { kind: Down(Left)")
            && harness.output.contains("x: 12, y: 5"),
        "{:?}",
        harness.output
    );

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[cfg(unix)]
#[test]
fn a_wheel_reports_the_pointer_position() {
    let mut harness = start();
    // 64 = 滚轮上
    harness.send(&sgr(64, 7, 3, false));
    assert!(
        harness.collect_until("INPUT_LAB_EVENT", READY),
        "no event marker: {:?}",
        harness.output
    );
    harness.drain(Duration::from_millis(200));
    assert!(
        harness.output.contains("ScrollUp") && harness.output.contains("x: 7, y: 3"),
        "{:?}",
        harness.output
    );

    quit(&mut harness);
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}
