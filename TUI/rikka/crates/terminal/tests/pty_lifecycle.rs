//! Lifecycle regression under a real PTY on Windows and Linux.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

const BIN: &str = env!("CARGO_BIN_EXE_terminal-lab");

struct KillOnDrop(Box<dyn Child + Send + Sync>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

struct Harness {
    master: Box<dyn MasterPty + Send>,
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
        let child = pair
            .slave
            .spawn_command(command)
            .expect("spawn terminal-lab");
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
            master: pair.master,
            writer,
            receiver,
            output: String::new(),
            child,
        }
    }

    fn collect_until(&mut self, needle: &str, timeout: Duration) -> bool {
        self.collect_from(0, needle, timeout)
    }

    /// Collects until `needle` shows up at or after `start`, so a marker from an
    /// earlier run of the same screen cannot satisfy the wait.
    fn collect_from(&mut self, start: usize, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.output[start..].contains(needle) {
                return true;
            }
            if let Ok(chunk) = self.receiver.recv_timeout(Duration::from_millis(50)) {
                let text = String::from_utf8_lossy(&chunk).to_string();
                if text.contains("\x1b[6n") {
                    let _ = self.writer.write_all(b"\x1b[1;1R");
                    let _ = self.writer.flush();
                }
                self.output.push_str(&text);
            }
        }
        self.output[start..].contains(needle)
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).expect("write input");
        self.writer.flush().expect("flush input");
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("resize PTY");
    }

    fn finish(mut self) -> (String, portable_pty::ExitStatus) {
        if !self.output.contains("LAB_DONE") {
            self.send(b"q");
            let _ = self.collect_until("LAB_DONE", Duration::from_secs(10));
        }
        let status = self.child.0.wait().expect("wait terminal-lab");
        // 退出时的收尾块排在 LAB_DONE 之后，不等它到就返回，断言会随机漏判
        self.drain_to_eof(Duration::from_secs(5));
        (self.output, status)
    }

    fn wait_exit(&mut self) -> portable_pty::ExitStatus {
        self.child.0.wait().expect("wait terminal-lab")
    }

    /// 退出后把管道读到关断为止，上限只是兜底
    fn drain_to_eof(&mut self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match self.receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => self.output.push_str(&String::from_utf8_lossy(&chunk)),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// marker 之后到关断为止继续收，命中任一 needle 即算到达：收尾块的各个
    /// 片段常和最后一个 marker 分在两个 chunk 里，不等它们就断言会随机漏判，
    /// 而宿主也可能吃掉其中一条（ConPTY 吞 `?9001l`），所以要等「任一条到」
    fn collect_any_until(&mut self, needles: &[&str], timeout: Duration) -> bool {
        let arrived = |output: &str| needles.iter().any(|needle| output.contains(needle));
        let deadline = Instant::now() + timeout;
        while !arrived(&self.output) && Instant::now() < deadline {
            match self.receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => self.output.push_str(&String::from_utf8_lossy(&chunk)),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        arrived(&self.output)
    }
}

#[test]
fn image_probe_reports_capabilities_without_hanging() {
    let mut harness = Harness::spawn(&["--probe-images"]);
    assert!(
        harness.collect_until("PROBE_SUPPORT", Duration::from_secs(5)),
        "probe did not report support: {:?}",
        harness.output
    );
    assert!(harness.output.contains("graphics:"), "{:?}", harness.output);
    let status = harness.wait_exit();
    assert!(status.success(), "probe failed: {status:?}");
}

#[test]
fn fullscreen_enters_and_restores() {
    let mut harness = Harness::spawn(&["--script"]);
    assert!(
        harness.collect_until("LAB_READY", Duration::from_secs(10)),
        "lab did not start: {:?}",
        harness.output
    );
    harness.send(b"q");
    assert!(
        harness.collect_until("LAB_DONE", Duration::from_secs(10)),
        "lab did not finish: {:?}",
        harness.output
    );
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
    #[cfg(unix)]
    {
        assert!(
            output.contains("?1049h"),
            "alt screen was not entered: {output:?}"
        );
        assert!(
            output.contains("?1049l"),
            "alt screen was not left: {output:?}"
        );
        assert!(
            output.contains("?1000h"),
            "mouse was not enabled: {output:?}"
        );
        assert!(
            output.contains("?1000l"),
            "mouse was not disabled: {output:?}"
        );
        assert!(
            output.contains("?2004h"),
            "paste was not enabled: {output:?}"
        );
        assert!(
            output.contains("?2004l"),
            "paste was not disabled: {output:?}"
        );
    }
    #[cfg(windows)]
    {
        // ConPTY owns the alternate buffer and mouse modes, so the PTY stream
        // does not expose those DECSETs. Assert the modes the child did emit.
        assert!(
            output.contains("?9001h"),
            "win32 input was not enabled: {output:?}"
        );
        // ConPTY relays the 9001 enable but swallows the matching disable (and
        // 1004l): on Windows 11 26100's conhost the restore block arrives as
        // `?1049l ?1006l..?1000l ?2004l` with `?9001l` filtered out wherever it
        // sits in the write, and the tail stays empty even after the child exits
        // and the pipe is drained. The child-side behaviour is pinned by
        // `seq::tests::fullscreen_restore_leaves_alt_first_and_resets_last`, and
        // the `?2004l` below shows the same cleanup block did reach the host.
        assert!(
            output.contains("?2004h"),
            "paste was not enabled: {output:?}"
        );
        assert!(
            output.contains("?2004l"),
            "paste was not disabled: {output:?}"
        );
    }
    assert!(
        output.contains("?25h"),
        "cursor was not restored: {output:?}"
    );
}

#[test]
fn key_input_reaches_the_lab() {
    let mut harness = Harness::spawn(&["--script"]);
    assert!(
        harness.collect_until("LAB_READY", Duration::from_secs(10)),
        "lab did not start: {:?}",
        harness.output
    );
    harness.send(b"a");
    assert!(
        harness.collect_until("LAB_EVENT", Duration::from_secs(10)),
        "lab saw no key event: {:?}",
        harness.output
    );
    assert!(harness.output.contains("Char('a')"));
    harness.send(b"q");
    assert!(
        harness.collect_until("LAB_DONE", Duration::from_secs(10)),
        "lab did not finish: {:?}",
        harness.output
    );
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[test]
fn clipboard_writes_osc52_and_reports_path() {
    let mut harness = Harness::spawn(&["--script"]);
    assert!(
        harness.collect_until("LAB_READY", Duration::from_secs(10)),
        "lab did not start: {:?}",
        harness.output
    );
    harness.send(b"\x03");
    assert!(
        harness.collect_until("LAB_CLIPBOARD", Duration::from_secs(10)),
        "lab did not copy: {:?}",
        harness.output
    );
    assert!(
        harness.output.contains("]52;c;"),
        "OSC 52 was not emitted: {:?}",
        harness.output
    );
    assert!(
        harness.output.contains("Native") || harness.output.contains("Osc52"),
        "clipboard path missing: {:?}",
        harness.output
    );
    harness.send(b"q");
    assert!(harness.collect_until("LAB_DONE", Duration::from_secs(10)));
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[test]
fn resize_reaches_the_lab() {
    let mut harness = Harness::spawn(&["--script"]);
    assert!(
        harness.collect_until("LAB_READY", Duration::from_secs(10)),
        "lab did not start: {:?}",
        harness.output
    );
    harness.resize(30, 100);
    assert!(
        harness.collect_until("LAB_RESIZE", Duration::from_secs(10)),
        "lab saw no resize: {:?}",
        harness.output
    );
    assert!(harness.output.contains("width: 100"));
    assert!(harness.output.contains("height: 30"));
    harness.send(b"q");
    assert!(
        harness.collect_until("LAB_DONE", Duration::from_secs(10)),
        "lab did not finish: {:?}",
        harness.output
    );
    let (output, status) = harness.finish();
    assert!(status.success(), "lab failed: {status:?}\n{output:?}");
}

#[test]
fn panic_restores_terminal() {
    let mut harness = Harness::spawn(&["--script", "--panic"]);
    assert!(
        harness.collect_until("LAB_READY", Duration::from_secs(10)),
        "lab did not start: {:?}",
        harness.output
    );
    assert!(
        harness.collect_until("LAB_PANIC", Duration::from_secs(10)),
        "lab did not reach panic: {:?}",
        harness.output
    );
    let status = harness.child.0.wait().expect("wait terminal-lab");
    assert!(
        !status.success(),
        "panic lab exited successfully: {status:?}"
    );
    assert!(
        harness.collect_any_until(&["?9001l", "?25h"], Duration::from_secs(10)),
        "panic did not restore the terminal: {:?}",
        harness.output
    );
    #[cfg(unix)]
    assert!(
        harness.output.contains("?1049l"),
        "panic did not leave the alt screen: {:?}",
        harness.output
    );
}
