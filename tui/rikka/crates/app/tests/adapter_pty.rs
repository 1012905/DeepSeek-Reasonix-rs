//! PTY acceptance for the L4 shell inspector: create, attach and prompt a
//! session through the real adapter process.
//!
//! 输出是差分帧，断言必须落在重放后的屏幕上，而不是 ANSI 字节流上

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use unicode_width::UnicodeWidthChar;

const BIN: &str = env!("CARGO_BIN_EXE_agent-tui");
const READY: Duration = Duration::from_secs(10);

struct KillOnDrop(Box<dyn Child + Send + Sync>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

#[derive(Clone)]
struct Cell {
    text: String,
    continuation: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            text: " ".to_owned(),
            continuation: false,
        }
    }
}

/// 最小 ANSI 屏幕：只实现渲染器会发出的光标、擦除与私有模式序列
struct Screen {
    rows: usize,
    cols: usize,
    grid: Vec<Vec<Cell>>,
    row: usize,
    col: usize,
    pending: Vec<u8>,
    wrap_pending: bool,
}

impl Screen {
    fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            grid: vec![vec![Cell::default(); cols]; rows],
            row: 0,
            col: 0,
            pending: Vec::new(),
            wrap_pending: false,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.extend_from_slice(bytes);
        let mut index = 0;
        while index < pending.len() {
            let byte = pending[index];
            if byte == 0x1b {
                match self.escape(&pending[index..]) {
                    Some(len) => index += len,
                    None => break,
                }
                continue;
            }
            if byte < 0x80 {
                index += 1;
                match byte {
                    b'\r' => {
                        self.col = 0;
                        self.wrap_pending = false;
                    }
                    b'\n' => self.line_feed(),
                    b'\t' => self.col = (self.col / 8 + 1) * 8,
                    0x08 => self.col = self.col.saturating_sub(1),
                    0x00..=0x1f => {}
                    byte => self.put_char(char::from(byte)),
                }
                continue;
            }
            match std::str::from_utf8(&pending[index..]) {
                Ok(text) => {
                    // 一次只消费一个字符：余下字节里可能还有 ESC 序列，
                    // 整段当文本会把手柄写进屏幕格子
                    let Some(ch) = text.chars().next() else {
                        break;
                    };
                    self.put_char(ch);
                    index += ch.len_utf8();
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    if valid > 0 {
                        let text = std::str::from_utf8(&pending[index..index + valid])
                            .expect("valid prefix");
                        let Some(ch) = text.chars().next() else {
                            break;
                        };
                        self.put_char(ch);
                        index += ch.len_utf8();
                    } else if let Some(invalid) = error.error_len() {
                        index += invalid;
                    } else {
                        break;
                    }
                }
            }
        }
        pending.drain(..index);
        self.pending = pending;
    }

    fn text(&self) -> String {
        let mut out = String::new();
        for (index, row) in self.grid.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            let mut line = String::new();
            for cell in row {
                if !cell.continuation {
                    line.push_str(&cell.text);
                }
            }
            out.push_str(line.trim_end());
        }
        out
    }

    fn blank(&mut self) {
        self.grid = vec![vec![Cell::default(); self.cols]; self.rows];
        self.row = 0;
        self.col = 0;
        self.wrap_pending = false;
    }

    fn line_feed(&mut self) {
        self.wrap_pending = false;
        if self.row + 1 >= self.rows {
            self.grid.remove(0);
            self.grid.push(vec![Cell::default(); self.cols]);
            self.row = self.rows - 1;
        } else {
            self.row += 1;
        }
    }

    fn put_char(&mut self, ch: char) {
        let width = UnicodeWidthChar::width(ch).unwrap_or(0);
        if width == 0 {
            if self.col > 0
                && let Some(cell) = self.grid[self.row].get_mut(self.col - 1)
                && !cell.continuation
            {
                cell.text.push(ch);
            }
            return;
        }
        // 行末最后一格写完不立刻换行：终端把换行挂到下一个可打印字符，
        // \r 或光标定位会取消它。提前换行会让紧随的 \r\n 多滚一行，后面
        // 用绝对坐标写入的差量帧就会和已画好的内容错开一行
        if self.wrap_pending || self.col + width > self.cols {
            self.line_feed();
            self.col = 0;
        }
        if width == 2 && self.col + 2 <= self.cols {
            self.grid[self.row][self.col] = Cell {
                text: ch.to_string(),
                continuation: false,
            };
            self.grid[self.row][self.col + 1] = Cell {
                text: String::new(),
                continuation: true,
            };
            self.col += 2;
        } else {
            self.grid[self.row][self.col] = Cell {
                text: ch.to_string(),
                continuation: false,
            };
            self.col += 1;
        }
        if self.col >= self.cols {
            self.wrap_pending = true;
            self.col = self.cols - 1;
        }
    }

    /// 返回消耗的字节数；序列不完整时返回 `None`，留给下一次 feed
    fn escape(&mut self, bytes: &[u8]) -> Option<usize> {
        let second = *bytes.get(1)?;
        match second {
            b'[' => {
                let mut index = 2;
                let mut private = false;
                if bytes.get(index) == Some(&b'?') {
                    private = true;
                    index += 1;
                }
                let start = index;
                while index < bytes.len() {
                    let byte = bytes[index];
                    if (0x40..=0x7e).contains(&byte) {
                        let raw = std::str::from_utf8(&bytes[start..index]).unwrap_or("");
                        self.csi(private, raw, byte);
                        return Some(index + 1);
                    }
                    index += 1;
                }
                None
            }
            b']' | b'P' | b'^' | b'_' => {
                let mut index = 2;
                while index < bytes.len() {
                    if bytes[index] == 0x07 {
                        return Some(index + 1);
                    }
                    if bytes[index] == 0x1b && bytes.get(index + 1) == Some(&b'\\') {
                        return Some(index + 2);
                    }
                    index += 1;
                }
                None
            }
            0x30..=0x7e => Some(2),
            _ => Some(2),
        }
    }

    fn csi(&mut self, private: bool, raw: &str, final_byte: u8) {
        if private {
            return;
        }
        if matches!(
            final_byte,
            b'H' | b'f' | b'A' | b'B' | b'C' | b'D' | b'G' | b'K' | b'J' | b'X'
        ) {
            self.wrap_pending = false;
        }
        let params: Vec<usize> = raw
            .split(';')
            .map(|part| {
                part.trim_matches(|ch: char| !ch.is_ascii_digit())
                    .parse()
                    .unwrap_or(0)
            })
            .collect();
        let first = params.first().copied().unwrap_or(1).max(1);
        match final_byte {
            b'H' | b'f' => {
                let row = params.first().copied().unwrap_or(1).max(1);
                let col = params.get(1).copied().unwrap_or(1).max(1);
                self.row = (row - 1).min(self.rows - 1);
                self.col = (col - 1).min(self.cols - 1);
            }
            b'A' => self.row = self.row.saturating_sub(first),
            b'B' => self.row = (self.row + first).min(self.rows - 1),
            b'C' => self.col = (self.col + first).min(self.cols - 1),
            b'D' => self.col = self.col.saturating_sub(first),
            b'G' => self.col = (first - 1).min(self.cols - 1),
            b'K' => match params.first().copied().unwrap_or(0) {
                0 => self.erase_to_end(),
                1 => {
                    for cell in &mut self.grid[self.row][..=self.col.min(self.cols - 1)] {
                        *cell = Cell::default();
                    }
                }
                _ => self.grid[self.row] = vec![Cell::default(); self.cols],
            },
            b'J' => match params.first().copied().unwrap_or(0) {
                0 => {
                    self.erase_to_end();
                    for row in self.row + 1..self.rows {
                        self.grid[row] = vec![Cell::default(); self.cols];
                    }
                }
                1 => {
                    for row in 0..self.row {
                        self.grid[row] = vec![Cell::default(); self.cols];
                    }
                    self.grid[self.row][..=self.col.min(self.cols - 1)]
                        .iter_mut()
                        .for_each(|cell| *cell = Cell::default());
                }
                _ => self.blank(),
            },
            b'X' => {
                let end = (self.col + first).min(self.cols);
                for cell in &mut self.grid[self.row][self.col..end] {
                    *cell = Cell::default();
                }
            }
            _ => {}
        }
    }

    fn erase_to_end(&mut self) {
        let end = self.col.min(self.cols);
        for cell in &mut self.grid[self.row][end..] {
            *cell = Cell::default();
        }
    }
}

/// PTY 基础配置：编译期嵌入，启动前写到每个用例自己的临时目录。
/// 仓库里的夹具只当模板，测试既不会读真实用户配置，也不会把它写回仓库
const BASE_CONFIG: &str = include_str!("fixtures/config.toml");

struct Harness {
    _master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    receiver: Receiver<Vec<u8>>,
    output: String,
    screen: Screen,
    child: KillOnDrop,
    /// 临时配置与数据目录：子进程活着时必须存在，随 Harness 一起清理
    _temp: tempfile::TempDir,
}

impl Harness {
    fn spawn(args: &[&str]) -> Self {
        Self::spawn_with_env(args, &[])
    }

    fn spawn_with_env(args: &[&str], env: &[(&str, &str)]) -> Self {
        Self::spawn_sized(args, env, 30, 100)
    }

    fn spawn_sized(args: &[&str], env: &[(&str, &str)], rows: u16, cols: u16) -> Self {
        let pty_system = native_pty_system();
        let size = PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = pty_system.openpty(size).expect("open PTY");
        let temp = tempfile::tempdir().expect("create PTY test dir");
        let config = temp.path().join("config.toml");
        fs::write(&config, BASE_CONFIG).expect("write PTY config");
        let data = temp.path().join("data");
        fs::create_dir_all(&data).expect("create PTY data dir");
        let mut command = CommandBuilder::new(BIN);
        for arg in args {
            command.arg(arg);
        }
        command.env("RIKKA_TUI_CONFIG", &config);
        // 数据目录也落临时目录：真实 inject 清单与 worktrees 不进 PTY 测试
        command.env("APPDATA", &data);
        command.env("XDG_CONFIG_HOME", &data);
        for (key, value) in env {
            command.env(key, value);
        }
        let child = pair.slave.spawn_command(command).expect("spawn agent-tui");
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
            screen: Screen::new(size.rows as usize, size.cols as usize),
            child,
            _temp: temp,
        }
    }

    fn collect_until(&mut self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.screen.text().contains(needle) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            match self.receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => self.feed(chunk),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return self.screen.text().contains(needle);
                }
            }
        }
    }

    /// 等屏幕上的一段文字满足条件：草稿与回显是同一份文本，只能按整体判断
    fn wait_until(&mut self, timeout: Duration, mut done: impl FnMut(&str) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if done(&self.screen.text()) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            match self.receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => self.feed(chunk),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return done(&self.screen.text());
                }
            }
        }
    }

    /// Waits for a raw escape sequence; screen replay cannot see protocol
    /// payloads because they never write cells.
    #[cfg(unix)]
    fn collect_output_until(&mut self, needle: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.output.contains(needle) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            match self.receiver.recv_timeout(Duration::from_millis(50)) {
                Ok(chunk) => self.feed(chunk),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return self.output.contains(needle);
                }
            }
        }
    }

    fn feed(&mut self, chunk: Vec<u8>) {
        let text = String::from_utf8_lossy(&chunk).to_string();
        if text.contains("\x1b[6n") {
            let _ = self.writer.write_all(b"\x1b[1;1R");
            let _ = self.writer.flush();
        }
        self.screen.feed(&chunk);
        self.output.push_str(&text);
    }

    fn send(&mut self, bytes: &[u8]) {
        self.writer.write_all(bytes).expect("write input");
        self.writer.flush().expect("flush input");
    }

    /// 一边收帧一边等进程退出；超时返回 `false`，由调用方决定再按一次还是报错
    fn settle(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if self.child.0.try_wait().expect("poll agent-tui").is_some() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            match self.receiver.recv_timeout(Duration::from_millis(20)) {
                Ok(chunk) => self.feed(chunk),
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn finish(mut self) -> (String, String, ExitStatus) {
        // Ctrl+D 是不受对话屏关屏确认影响的显式退出键；收尾统一走它，
        // 不要把 Ctrl+C 的二次确认算进测试的退出路径
        self.send(b"\x04");
        assert!(
            self.settle(READY),
            "agent-tui did not exit after ctrl+d: {:?}",
            self.output
        );
        let status = self.child.0.wait().expect("wait agent-tui");
        (self.output, self.screen.text(), status)
    }

    /// Waits for the process to exit without sending any more input.
    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        assert!(
            self.settle(timeout),
            "agent-tui did not exit: {:?}",
            self.output
        );
        self.child.0.wait().expect("wait agent-tui")
    }
}

fn mock_adapter() -> PathBuf {
    let name = if cfg!(windows) {
        "mock-adapter.exe"
    } else {
        "mock-adapter"
    };
    // 单元产物在 `target/<profile>/deps` 还是 `target/<profile>/build/<pkg>/<hash>/out`
    // 取决于 cargo 版本，只有 profile 目录一定装着构建出来的可执行文件：向上找到它
    let mut dir = std::env::current_exe()
        .expect("test exe")
        .parent()
        .expect("deps")
        .to_path_buf();
    for _ in 0..6 {
        let candidate = dir.join(name);
        if candidate.exists() {
            return candidate;
        }
        let Some(parent) = dir.parent() else {
            break;
        };
        dir = parent.to_path_buf();
    }
    panic!("mock-adapter 未构建：先 cargo build -p tui-mock-adapter，或用 cargo test --workspace");
}

#[test]
fn screen_replays_diff_frames() {
    let mut screen = Screen::new(3, 10);
    screen.feed(b"hello");
    screen.feed(b"\x1b[1;1H\x1b[2CXY");
    screen.feed(b"\x1b[1;5H\x1b[K");
    assert_eq!(screen.text().lines().next(), Some("heXY"));
}

#[test]
fn screen_defers_wrap_at_the_last_column() {
    let mut screen = Screen::new(3, 10);
    screen.feed(b"\x1b[2;1Habcdefghij\r\n\x1b[2;5HXY");
    assert_eq!(screen.text().lines().nth(1), Some("abcdXYghij"));
}

#[test]
fn inspector_creates_attaches_and_prompts() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"tool hello" {
        harness.send(&[*byte]);
    }
    assert!(
        harness.collect_until("tool hel", READY),
        "launchpad draft did not render: screen={:?} output={:?}",
        harness.screen.text(),
        harness.output
    );
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.echo", READY),
        "launchpad create-and-send did not stream: {:?}",
        harness.output
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

/// 落地页 `/goal <目标>`：新建会话并立刻设定目标，对话屏出现目标芯片，
/// 目标正文再由 `/goal` 的状态回执核对
#[test]
fn launchpad_goal_starts_a_session_with_the_goal() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    harness.send("/goal 收掉契约".as_bytes());
    harness.send(b"\r");
    assert!(
        harness.collect_until("◎ goal 进行中", READY),
        "goal chip did not render: screen={:?} output={:?}",
        harness.screen.text(),
        harness.output
    );
    // 芯片只画阶段，目标正文只在详情窗里；用 `/goal` 的状态回执确认正文
    // 真的随着落地页的设定到了会话。第一下回车接受补全，第二下才执行
    harness.send(b"/goal");
    harness.send(b"\r");
    harness.send(b"\r");
    assert!(
        harness.collect_until("收掉契约", READY),
        "goal objective did not reach the session: screen={:?} output={:?}",
        harness.screen.text(),
        harness.output
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

/// 会话目录里的命令在输入后被适配器执行，而不是当成提示词发给模型：
/// 效果只来自 `command.invoke` 的快照事件，正文里不会出现这条命令
#[test]
fn typed_adapter_command_runs_instead_of_reaching_the_model() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    // 待办条只在正文够高时才让位显示，所以这条测试要一个更高的窗口
    let mut harness = Harness::spawn_sized(&["--adapter", &mock, "--", "--serve"], &[], 40, 110);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    harness.send(b"tool hello");
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.echo", READY),
        "first prompt did not stream: {:?}",
        harness.output
    );

    // 带参数输入：命令补全在第一格空白处收起，回车直接发送
    harness.send("/mock.todo done".as_bytes());
    harness.send(b"\r");
    assert!(
        harness.collect_until("实现 S0 协议", READY),
        "todo snapshot did not arrive: screen={:?}",
        harness.screen.text()
    );
    let text = harness.screen.text();
    assert!(
        !text.contains("/mock.todo"),
        "命令被当成提示词留在了正文里: {text}"
    );

    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

/// `/skill:<name> <任务>` 走技能触发：任务照常落在用户消息上，命令本身不进正文
#[test]
fn typed_skill_command_starts_a_turn_with_the_task() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    harness.send(b"tool hello");
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.echo", READY),
        "first prompt did not stream: {:?}",
        harness.output
    );

    // 冒号一敲就有第二段候选
    harness.send(b"/skill:");
    assert!(
        harness.collect_until("按清单过一遍改动", READY),
        "skill candidates did not render: screen={:?}",
        harness.screen.text()
    );

    // 空白之后补全收起，回车直接发送
    harness.send("mock-review 看看这次改动".as_bytes());
    harness.send(b"\r");
    // 草稿与用户消息是同一段文字：只等「任务出现」会命中还没发的草稿，
    // 所以要连「命令已经不在屏幕上」一起等
    assert!(
        harness.wait_until(READY, |text| {
            !text.contains("/skill:") && text.contains("看看这次改动")
        }),
        "skill turn did not start: screen={:?}",
        harness.screen.text()
    );

    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

/// 裸 `/skill` 只做本地列举；关掉后 `/name` 别名能直达同一个技能
#[test]
fn bare_skill_lists_and_the_alias_reaches_the_skill() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    harness.send(b"tool hello");
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.echo", READY),
        "first prompt did not stream: {:?}",
        harness.output
    );

    // 裸 `/skill`：补全会列出 `/skill:` 入口，但敲全时回车属于发送；
    // 弹层底栏的「填入」是它独有的，候选行不会带
    harness.send(b"/skill");
    harness.send(b"\r");
    assert!(
        harness.wait_until(READY, |text| text.contains("填入")),
        "skill list did not open: screen={:?}",
        harness.screen.text()
    );
    harness.send(b"\x1b");
    // Esc 与后面的输入挤在一次读取里会被当成 Alt 组合，等它关掉再敲
    assert!(
        harness.wait_until(READY, |text| !text.contains("填入")),
        "skill list did not close: screen={:?}",
        harness.screen.text()
    );

    // 别名直达：`/mock-review` 与 `/skill:mock-review` 等价
    harness.send("/mock-review 看看别名".as_bytes());
    harness.send(b"\r");
    assert!(
        harness.wait_until(READY, |text| {
            !text.contains("/mock-review") && text.contains("看看别名")
        }),
        "alias did not reach the skill: screen={:?}",
        harness.screen.text()
    );

    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

/// 压缩只追加一条条目，压缩前的内容必须还在屏幕上
#[test]
fn compaction_keeps_the_earlier_transcript() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"tool hello" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.echo", READY),
        "launchpad create-and-send did not stream: {:?}",
        harness.output
    );
    for byte in b"/compact" {
        harness.send(&[*byte]);
    }
    // 第一下回车接受补全，第二下才把命令发出去
    harness.send(b"\r");
    harness.send(b"\r");
    assert!(
        harness.collect_until("压缩上下文", READY),
        "compaction did not render: screen={:?} output={:?}",
        harness.screen.text(),
        harness.output
    );
    let text = harness.screen.text();
    assert!(text.contains("mock.echo"), "压缩把之前的正文冲掉了: {text}");
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

/// 思考耗时只认适配器：屏幕上出现的一定是 mock 声明的 10 秒
#[test]
fn thinking_duration_comes_from_the_adapter() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"think hi" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("Thought for 10s", READY),
        "thinking duration missing: {:?}",
        harness.screen.text()
    );
    let screen = harness.screen.text();
    assert_eq!(
        screen.matches("Thought for").count(),
        1,
        "收尾帧排在正文之后也不该多出思考块: {screen:?}"
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "product UI failed: {status:?}\n{output:?}"
    );
}

#[test]
fn ctrl_c_exits_the_product_ui() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    harness.send(b"\x03");
    let status = harness.wait_exit(READY);
    assert!(
        status.success(),
        "ctrl+c did not exit cleanly: {status:?}\n{:?}",
        harness.output
    );
}

#[test]
fn approval_request_opens_at_the_chat_bottom_and_is_answered() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"approve" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("1. Allow", READY),
        "approval panel did not open: {:?}",
        harness.output
    );
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.response", READY),
        "approval answer did not resolve the request: {:?}",
        harness.output
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "approval UI failed: {status:?}\n{output:?}"
    );
}

#[cfg(feature = "media")]
#[test]
fn image_thumbnail_renders_in_chat() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&[
        "--adapter",
        &mock,
        "--image-protocol=halfblocks",
        "--",
        "--serve",
    ]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"image" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("▀", READY),
        "image thumbnail did not render: {:?}",
        harness.output
    );

    let (output, _, status) = harness.finish();
    assert!(status.success(), "image UI failed: {status:?}\n{output:?}");
}

/// ConPTY parses APC/DCS/OSC payloads instead of forwarding them verbatim, so
/// protocol bytes only survive a real Unix PTY.
#[cfg(all(unix, feature = "media"))]
#[test]
fn sixel_emits_in_fullscreen() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&[
        "--adapter",
        &mock,
        "--image-protocol=sixel",
        "--",
        "--serve",
    ]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "sixel UI did not start: {:?}",
        harness.output
    );
    for byte in b"image" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_output_until("\x1bP", READY),
        "sixel did not emit its payload: {:?}",
        harness.output
    );
    assert!(
        !harness.screen.text().contains("▀"),
        "sixel must not fall back to half blocks"
    );
    let (output, _, status) = harness.finish();
    assert!(status.success(), "sixel UI failed: {status:?}\n{output:?}");
}

#[test]
fn ctrl_g_without_an_editor_does_not_rebuild_the_screen() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn_with_env(
        &["--adapter", &mock, "--", "--serve"],
        &[("VISUAL", ""), ("EDITOR", "")],
    );
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"hi" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("Session 1", READY),
        "chat did not open: {:?}",
        harness.output
    );

    // 只看 Ctrl+G 之后的输出：整屏重绘会成批发 `[K`，没有编辑器时只该走差量帧
    let mark = harness.output.len();
    harness.send(b"\x07");
    assert!(
        harness.collect_until("VISUAL", READY),
        "missing editor notice: {:?}",
        harness.output
    );
    assert!(
        harness.output[mark..].matches("[K").count() < 10,
        "an unavailable editor repainted the whole screen"
    );
    let (output, _, status) = harness.finish();
    assert!(status.success(), "editor UI failed: {status:?}\n{output:?}");
}

#[cfg(unix)]
#[test]
fn ctrl_g_round_trips_through_the_external_editor() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let mock = mock_adapter();
    let dir = std::env::temp_dir().join(format!("agent-tui-editor-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("editor dir");
    let script = dir.join("editor.sh");
    fs::write(&script, "#!/bin/sh\nprintf 'edited draft' > \"$1\"\n").expect("editor script");
    let mut permissions = fs::metadata(&script).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script, permissions).expect("chmod editor");

    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn_with_env(
        &["--adapter", &mock, "--", "--serve"],
        &[("VISUAL", script.to_str().expect("editor path"))],
    );
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"draft" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("Session 1", READY),
        "chat did not open: {:?}",
        harness.output
    );
    harness.send(b"\x07");
    assert!(
        harness.collect_until("edited draft", READY),
        "external editor result did not reach the draft: {:?}",
        harness.output
    );
    let (output, _, status) = harness.finish();
    let _ = fs::remove_dir_all(&dir);
    assert!(status.success(), "editor UI failed: {status:?}\n{output:?}");
}

#[cfg(windows)]
#[test]
fn ctrl_g_round_trips_through_a_batch_editor() {
    let mock = mock_adapter();
    let dir = std::env::temp_dir().join(format!("agent-tui-editor-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("editor dir");
    let script = dir.join("editor.cmd");
    let trace = dir.join("trace.txt");
    let trace_text = trace.to_string_lossy().into_owned();
    std::fs::write(
        &script,
        format!(
            "@echo off\r\necho ARG={}%~1>> \"{}\"\r\nif exist \"%~1\" (echo EXISTS>> \"{}\") else (echo MISSING>> \"{}\")\r\n> \"%~1\" echo edited draft\r\n",
            "", trace_text, trace_text, trace_text
        ),
    )
    .expect("editor script");

    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn_sized(
        &["--adapter", &mock, "--", "--serve"],
        &[("VISUAL", script.to_str().expect("editor path"))],
        40,
        200,
    );
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"draft" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("Session 1", READY),
        "chat did not open: {:?}",
        harness.output
    );
    harness.send(b"\x07");
    let reached = harness.collect_until("edited draft", READY);
    println!(
        "PROBE_TRACE {:?}",
        std::fs::read_to_string(&trace).unwrap_or_default()
    );
    println!("PROBE_SCREEN\n{}", harness.screen.text());
    assert!(
        reached,
        "external editor result did not reach the draft: {:?}",
        harness.output
    );
    let (output, _, status) = harness.finish();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(status.success(), "editor UI failed: {status:?}\n{output:?}");
}

#[test]
fn ctrl_s_lists_sessions_and_enter_reattaches() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"tool hello" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("mock.echo", READY),
        "create-and-send did not stream: {:?}",
        harness.output
    );
    harness.send(b"\x13");
    assert!(
        harness.collect_until("会话", READY),
        "Ctrl+S did not open the session screen: {:?}",
        harness.output
    );
    harness.send(b"\r");
    // 状态行不再带会话 id；名片抬头的适配器行只在对话屏出现，用它认回到对话屏
    assert!(
        harness.collect_until("Adapter: Mock Adapter", READY),
        "Enter did not attach the highlighted session: {:?}",
        harness.output
    );
    let (output, _, status) = harness.finish();
    assert!(status.success(), "attach UI failed: {status:?}\n{output:?}");
}

#[test]
fn slash_model_switches_the_current_session() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"hello" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("Session 1", READY),
        "chat did not open with the default model: {:?}",
        harness.output
    );
    for byte in b"/model" {
        harness.send(&[*byte]);
    }
    // 候选与敲进去的一模一样：回车直接执行，不再先采纳一次
    harness.send(b"\r");
    assert!(
        harness.collect_until("模型选择", READY),
        "/model did not open the picker: {:?}",
        harness.output
    );
    harness.send(b"\x1b[B"); // Down
    harness.send(b"\r");
    // 状态行只画模型名，后面接 agent：换到 mock-2 后是「Mock 2 · Build」；
    // 选择器里的同名行跟的是供应商（「Mock 2 · 精确」），不会误中
    assert!(
        harness.collect_until("Mock 2 · Build", READY),
        "model.set did not update the session: {:?}",
        harness.screen.text()
    );
    let (output, _, status) = harness.finish();
    assert!(status.success(), "model UI failed: {status:?}\n{output:?}");
}

#[test]
fn slash_provide_opens_provider_management_with_the_mock_catalog() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"/provide" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("供应商管理", READY),
        "/provide did not open provider management: {:?}",
        harness.output
    );
    assert!(
        harness.collect_until("Mock Provider", READY),
        "providers.list did not reach the screen: {:?}",
        harness.screen.text()
    );
    harness.send(b"\r");
    assert!(
        harness.collect_until("Base URL", READY),
        "Enter did not open the provider form: {:?}",
        harness.screen.text()
    );
    // ID 只读，Down 到显示名称；编辑后回车提交
    harness.send(b"\x1b[B");
    harness.send(b"\r");
    harness.send(b" Edited");
    harness.send(b"\r");
    // 动作栏与正文分开：Tab 落到保存，回车提交
    harness.send(b"\t");
    harness.send(b"\r");
    assert!(
        harness.collect_until("已保存", READY),
        "provider.save did not report success: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("Mock Provider Edited", READY),
        "saved label did not reach the list: {:?}",
        harness.screen.text()
    );
    harness.send(b"\x04");
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "provider UI failed: {status:?}\n{output:?}"
    );
}

#[test]
fn slash_compact_settles_a_transcript_entry() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"hello" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    // 落地页草稿也带 `❯ `，只等 `❯ hello` 会在切屏前就通过，之后键入的
    // `/` 落进即将被丢弃的落地页草稿。先等对话屏状态行，再认转录条目
    assert!(
        harness.collect_until("Session 1", READY),
        "chat did not open: {:?}",
        harness.output
    );
    assert!(
        harness.collect_until("▌ hello", READY),
        "prompt did not reach the transcript: {:?}",
        harness.screen.text()
    );
    harness.send(b"/");
    assert!(
        harness.collect_until("⌘ /", READY),
        "slash did not reach the chat draft: {:?}",
        harness.screen.text()
    );
    for byte in b"compact" {
        harness.send(&[*byte]);
    }
    assert!(
        harness.collect_until("⌘ /compact", READY),
        "compact command was not typed: {:?}",
        harness.output
    );
    // 第一个 Enter 接受前端命令补全，第二个 Enter 才真正执行 /compact
    harness.send(b"\r");
    harness.send(b"\r");
    assert!(
        harness.collect_until("压缩上下文 · 手动 · 已完成", READY),
        "/compact did not settle a transcript entry: {:?}",
        harness.output
    );
    // 前端命令由前端消费，不能变成一条用户消息发给模型
    assert!(
        !harness.screen.text().contains("▌ /compact"),
        "前端命令泄漏成了提示词: {}",
        harness.screen.text()
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "compact UI failed: {status:?}
{output:?}"
    );
}

#[test]
#[ignore = "manual baseline: prints startup and idle RSS"]
fn idle_memory_and_startup_baseline() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    // 首次启动受系统冷缓存影响；取 3 次中的最快值，RSS 取最大值
    let mut best_startup = Duration::MAX;
    let mut max_rss = 0;
    for attempt in 0..3 {
        let started = Instant::now();
        let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
        assert!(
            harness.collect_until("Mock Adapter", READY),
            "product UI did not start: {:?}",
            harness.output
        );
        let startup = started.elapsed();
        let pid = harness.child.0.process_id().expect("agent-tui process id");
        let rss = process_rss_kb(pid).unwrap_or(0);
        println!(
            "BASELINE[{attempt}] startup={:.2}ms rss={}KB",
            startup.as_secs_f64() * 1000.0,
            rss
        );
        best_startup = best_startup.min(startup);
        max_rss = max_rss.max(rss);
        let (output, _, status) = harness.finish();
        assert!(
            status.success(),
            "baseline UI failed: {status:?}\n{output:?}"
        );
    }
    println!(
        "BASELINE startup={:.2}ms rss={}KB",
        best_startup.as_secs_f64() * 1000.0,
        max_rss
    );
    if !cfg!(debug_assertions) {
        assert!(
            best_startup <= Duration::from_millis(150),
            "startup {best_startup:?} exceeds the 150 ms gate"
        );
        assert!(
            max_rss <= 15 * 1024,
            "idle RSS {max_rss}KB exceeds the 15 MiB gate"
        );
    }
}

fn process_rss_kb(pid: u32) -> Option<u64> {
    #[cfg(windows)]
    {
        let output = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Process -Id {pid}).WorkingSet64"),
            ])
            .output()
            .ok()?;
        return String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u64>()
            .ok()
            .map(|bytes| bytes / 1024);
    }
    #[cfg(unix)]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        return String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<u64>()
            .ok();
    }
    #[allow(unreachable_code)]
    None
}

#[test]
fn steer_reaches_the_running_turn_and_queue_waits_for_the_next_one() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&[
        "--adapter",
        &mock,
        "--",
        "--serve",
        "--chunk-delay-ms",
        "120",
    ]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"slow" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("少女祈愿中", READY),
        "turn did not enter the running state: {:?}",
        harness.output
    );
    for byte in b"steer" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("▌ steer", READY),
        "steer was not recorded as a user message: {:?}",
        harness.screen.text()
    );
    for byte in b"queue" {
        harness.send(&[*byte]);
    }
    harness.send(b"\t");
    assert!(
        harness.collect_until("输入消息…", READY),
        "Tab did not take the follow-up from the draft: {:?}",
        harness.output
    );
    assert!(
        !harness.screen.text().contains("▌ queue"),
        "queued follow-up must wait for the next turn: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("▌ queue", READY),
        "queued follow-up never opened its own turn: {:?}",
        harness.output
    );
    let (output, _, status) = harness.finish();
    assert!(status.success(), "steer UI failed: {status:?}\n{output:?}");
}

/// 宿主调用要真的跑完一圈：执行 echo、把结果送回模型、模型再回一句
///
/// echo 默认不注册，本用例要 `--features echo` 才编得出来
#[cfg(feature = "echo")]
#[test]
fn host_calls_round_trip_through_the_mock() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"rcip" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("● echo", READY),
        "host call did not land in the transcript: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("└ RCIP 回路已连通", READY),
        "host call was never executed: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("回路是通的", READY),
        "the model did not speak again after the feedback: {:?}",
        harness.screen.text()
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "RCIP round trip failed: {status:?}\n{output:?}"
    );
}

/// 多智能体：派遣子代理 → 子会话 echo 完成 → 事件回注父会话 → 再调 `agent_list`
///
/// 走真实适配器进程：`session.create`、子会话首句、回合完成与事件注入都是真回合
#[test]
fn orchestration_spawns_a_child_and_wakes_the_parent() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"orch" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("● agent_spawn", READY),
        "spawn host call did not land: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("收到子代理的状态变化", READY),
        "the parent was not woken by the child: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("宿主把结果送回来了", READY),
        "agent_list result was not fed back: {:?}",
        harness.screen.text()
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "orchestration PTY flow failed: {status:?}\n{output:?}"
    );
}

/// 宿主 SVG 要真的出图：调用落卡、执行完、半块图铺进正文
#[cfg(feature = "media")]
#[test]
fn an_svg_host_call_renders_a_halfblock_image() {
    let mock = mock_adapter();
    let mock = mock.to_string_lossy().into_owned();
    let mut harness = Harness::spawn(&["--adapter", &mock, "--", "--serve"]);
    assert!(
        harness.collect_until("Mock Adapter", READY),
        "product UI did not start: {:?}",
        harness.output
    );
    for byte in b"svg" {
        harness.send(&[*byte]);
    }
    harness.send(b"\r");
    assert!(
        harness.collect_until("● svg_viewer", READY),
        "svg host call did not settle: {:?}",
        harness.screen.text()
    );
    assert!(
        harness.collect_until("▀", READY),
        "the svg never turned into half blocks: {:?}",
        harness.screen.text()
    );
    assert!(
        !harness.collect_until("回路是通的", Duration::from_millis(250)),
        "a successful svg must not trigger a feedback turn: {:?}",
        harness.screen.text()
    );
    let (output, _, status) = harness.finish();
    assert!(
        status.success(),
        "SVG render failed: {status:?}\n{output:?}"
    );
}

/// 引导屏确认启动组后在进程内重开，下一轮套用该组参数并正常退出
#[test]
fn guide_restart_applies_kernel_args_in_process() {
    let startup = tempfile::tempdir().expect("create startup dir");
    let startup_file = startup.path().join("startup.toml");
    fs::write(
        &startup_file,
        "[[kernel]]\nid = \"smoke\"\ndescription = \"Smoke\"\nargs = [\"--smoke\"]\n",
    )
    .expect("write startup.toml");
    let startup_env = startup_file.to_string_lossy().into_owned();
    let mut harness = Harness::spawn_with_env(&[], &[("RIKKA_TUI_STARTUP_CONFIG", &startup_env)]);
    assert!(
        harness.collect_until("smoke · Smoke", READY),
        "guide did not show the startup group: {:?}",
        harness.screen.text()
    );
    // 第一次 Enter 选中并压入确认框，第二次 Enter 确认启动
    harness.send(b"\r");
    assert!(
        harness.wait_until(READY, |text| text.contains("将使用启动组")),
        "confirm dialog did not open: {:?}",
        harness.screen.text()
    );
    harness.send(b"\r");
    let status = harness.wait_exit(READY);
    assert!(
        status.success(),
        "kernel restart failed: {status:?}\n{:?}",
        harness.output
    );
    assert!(
        harness.output.contains("smoke ok"),
        "kernel args were not applied: {:?}",
        harness.output
    );
}
