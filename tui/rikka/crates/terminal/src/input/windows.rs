use std::io::{self, Read};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::Duration;

use tui_input::InputEvent;

use crate::input::vt::VtParser;

use super::InputPump;

/// How long the parser waits for the rest of a sequence before flushing.
///
/// A single `read` can end in the middle of a win32 record (the console
/// returns whole records, but a 1024-byte read can still split one). Flushing
/// immediately after every read turns a split `ESC[13;..._` into a phantom
/// Escape key. Waiting for idle lets the rest of the record arrive, while a
/// genuinely lone Escape is delayed only by this much.
const FLUSH_IDLE: Duration = Duration::from_millis(40);

/// Resize polling interval; the console has no change notification worth using.
const RESIZE_INTERVAL: Duration = Duration::from_millis(100);

enum StdinMessage {
    Bytes(Vec<u8>),
    Error(io::Error),
}

pub fn spawn(pump: Arc<InputPump>) {
    // 基线必须在 attach 的线程上同步采样：新建线程被调度前终端可能已经改变了
    // 尺寸，等它第一次执行时才采样，就会把新尺寸当成基线，这次变化永远丢失
    let baseline = crossterm::terminal::size().ok();
    let resize_pump = Arc::clone(&pump);
    thread::spawn(move || resize_loop(resize_pump, baseline));

    let (bytes_sender, bytes_receiver) = mpsc::sync_channel(64);
    thread::spawn(move || read_stdin(bytes_sender));
    #[cfg(feature = "media")]
    let probe = pump.image_probe.clone();
    thread::spawn(move || {
        #[cfg(feature = "media")]
        parse_loop(bytes_receiver, pump, probe);
        #[cfg(not(feature = "media"))]
        parse_loop(bytes_receiver, pump);
    });
}

/// Blocking reader: the console handle has no portable read timeout, so a
/// separate thread owns the blocking read and the parser consumes chunks with
/// `recv_timeout` (which is what makes the idle flush possible). This thread
/// lives as long as the process, see [`super`] for why.
fn read_stdin(sender: SyncSender<StdinMessage>) {
    let mut stdin = io::stdin();
    let mut buffer = [0u8; 1024];
    loop {
        match stdin.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => {
                if sender
                    .send(StdinMessage::Bytes(buffer[..read].to_vec()))
                    .is_err()
                {
                    return;
                }
            }
            Err(error) => {
                let _ = sender.send(StdinMessage::Error(error));
                return;
            }
        }
    }
}

#[cfg(feature = "media")]
fn parse_loop(
    receiver: Receiver<StdinMessage>,
    pump: Arc<InputPump>,
    probe: crate::caps::ImageProbe,
) {
    parse_loop_with(receiver, pump, VtParser::with_probe(probe));
}

#[cfg(not(feature = "media"))]
fn parse_loop(receiver: Receiver<StdinMessage>, pump: Arc<InputPump>) {
    parse_loop_with(receiver, pump, VtParser::new());
}

fn parse_loop_with(receiver: Receiver<StdinMessage>, pump: Arc<InputPump>, mut parser: VtParser) {
    loop {
        match receiver.recv_timeout(FLUSH_IDLE) {
            Ok(StdinMessage::Bytes(bytes)) => {
                let mut events = Vec::new();
                parser.feed(&bytes, &mut events);
                deliver(&pump, events);
            }
            Ok(StdinMessage::Error(error)) => {
                pump.error(error);
                return;
            }
            Err(RecvTimeoutError::Timeout) => {
                let mut events = Vec::new();
                parser.flush(&mut events);
                deliver(&pump, events);
            }
            Err(RecvTimeoutError::Disconnected) => {
                let mut events = Vec::new();
                parser.finish(&mut events);
                deliver(&pump, events);
                return;
            }
        }
    }
}

fn deliver(pump: &InputPump, events: Vec<InputEvent>) {
    for event in events {
        pump.event(event);
    }
}

fn resize_loop(pump: Arc<InputPump>, mut last: Option<(u16, u16)>) {
    loop {
        thread::sleep(RESIZE_INTERVAL);
        let Ok(size) = crossterm::terminal::size() else {
            continue;
        };
        if last == Some(size) {
            continue;
        }
        // 没有基线时看不出变化，只记录不报告，避免伪造一个从未观察到的 resize
        let changed = last.is_some();
        last = Some(size);
        if changed {
            pump.event(InputEvent::Resize {
                width: size.0,
                height: size.1,
            });
        }
    }
}
