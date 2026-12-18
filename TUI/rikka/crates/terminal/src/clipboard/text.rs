//! 写剪贴板：OSC 52 每次都发，本机 arboard 与 tmux buffer 各走一条异步线程。

use std::env;
use std::io::{self, Write};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::osc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardPath {
    Native,
    TmuxBuffer,
    Osc52,
}

static NATIVE: OnceLock<Option<Sender<String>>> = OnceLock::new();

pub fn copy(text: String, out: &mut impl Write) -> io::Result<ClipboardPath> {
    let path = choose_path(env::var_os("TMUX").is_some(), super::is_remote_session());

    let sequence = osc::wrap_multiplexer(&osc::osc52(&text));
    out.write_all(sequence.as_bytes())?;
    out.flush()?;

    match path {
        ClipboardPath::Native => native_copy(text),
        ClipboardPath::TmuxBuffer => spawn_tmux(text),
        ClipboardPath::Osc52 => {}
    }
    Ok(path)
}

fn native_copy(text: String) {
    let Some(sender) = NATIVE.get_or_init(start_native).as_ref() else {
        return;
    };
    let _ = sender.send(text);
}

fn start_native() -> Option<Sender<String>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || {
            let Ok(mut clipboard) = arboard::Clipboard::new() else {
                return;
            };
            while let Ok(text) = receiver.recv() {
                let _ = clipboard.set_text(text);
            }
        })
        .ok()
        .map(|_| sender)
}

fn choose_path(tmux: bool, ssh: bool) -> ClipboardPath {
    if tmux {
        ClipboardPath::TmuxBuffer
    } else if ssh {
        ClipboardPath::Osc52
    } else {
        ClipboardPath::Native
    }
}

fn tmux_args(iterm: bool) -> Vec<&'static str> {
    if iterm {
        vec!["load-buffer", "-"]
    } else {
        vec!["load-buffer", "-w", "-"]
    }
}

fn spawn_tmux(text: String) {
    let _ = thread::spawn(move || {
        let iterm = env::var("LC_TERMINAL")
            .map(|value| value == "iTerm2")
            .unwrap_or(false);
        let args = tmux_args(iterm);
        let _ = run_with_stdin("tmux", &args, &text);
    });
}

fn run_with_stdin(program: &str, args: &[&str], text: &str) -> io::Result<bool> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = match child.stdin.take() {
        Some(mut stdin) => stdin
            .write_all(text.as_bytes())
            .and_then(|()| stdin.flush()),
        None => Ok(()),
    };
    let waited = wait_timeout(&mut child, Duration::from_secs(2))?;
    written?;
    Ok(waited)
}

fn wait_timeout(child: &mut Child, timeout: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.success());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_prioritizes_tmux_then_ssh() {
        assert_eq!(choose_path(true, true), ClipboardPath::TmuxBuffer);
        assert_eq!(choose_path(false, true), ClipboardPath::Osc52);
        assert_eq!(choose_path(false, false), ClipboardPath::Native);
    }

    #[test]
    fn tmux_omits_write_flag_for_iterm() {
        assert_eq!(tmux_args(false), vec!["load-buffer", "-w", "-"]);
        assert_eq!(tmux_args(true), vec!["load-buffer", "-"]);
    }
}
