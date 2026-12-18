//! Input source.
//!
//! One pump per process owns the reader threads; each session attaches a tap
//! to it. The pump is process-lifetime by design: the OS read cannot be
//! cancelled (`stdin.read` on Windows has no timeout, and the Win32 calls that
//! would abort it need `unsafe`, which the workspace denies), so a
//! session-scoped reader could only be abandoned — and an abandoned reader
//! keeps competing for the same stdin, swallowing the next keystroke. Reusing
//! one pump means exactly one reader exists and re-entering a session costs a
//! channel swap instead of a leaked thread.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use tui_input::{InputEvent, Signal};

#[cfg(feature = "media")]
use crate::caps::ImageProbe;

#[cfg(unix)]
mod unix;
// The parser targets the Windows console's VT input stream. Its unit tests run
// on every platform, so the module is always compiled.
#[cfg_attr(not(windows), allow(dead_code))]
mod vt;
#[cfg(windows)]
mod windows;

/// Capacity of a session tap. A session that falls this far behind is a bug,
/// not a slow consumer, so the pump drops and counts instead of blocking.
const TAP_CAPACITY: usize = 1024;

/// Events held while no session is attached, so a key pressed during a mode
/// switch still reaches the session that is about to start.
const PENDING_CAPACITY: usize = 64;

#[derive(Debug)]
pub enum InputMessage {
    Event(InputEvent),
    Error(io::Error),
}

/// Process-wide input source: the platform readers push here, the current
/// session taps it.
pub(crate) struct InputPump {
    state: Mutex<State>,
    generation: AtomicU64,
    dropped: AtomicUsize,
    /// 外部编辑器占用终端时暂停投递；Unix 的读线程连读取也停下，
    /// Windows 的阻塞读无法中断，但编辑器在新控制台里运行，不与本进程争 stdin
    paused: AtomicBool,
    #[cfg(feature = "media")]
    image_probe: ImageProbe,
}

#[derive(Default)]
struct State {
    generation: u64,
    sink: Option<SyncSender<InputMessage>>,
    pending: VecDeque<InputMessage>,
}

impl InputPump {
    fn new() -> Self {
        Self {
            state: Mutex::new(State::default()),
            generation: AtomicU64::new(0),
            dropped: AtomicUsize::new(0),
            paused: AtomicBool::new(false),
            #[cfg(feature = "media")]
            image_probe: ImageProbe::default(),
        }
    }

    fn start() -> Arc<Self> {
        let pump = Arc::new(Self::new());
        #[cfg(unix)]
        unix::spawn(Arc::clone(&pump));
        #[cfg(windows)]
        windows::spawn(Arc::clone(&pump));
        pump
    }

    fn global() -> Arc<Self> {
        static PUMP: OnceLock<Arc<InputPump>> = OnceLock::new();
        Arc::clone(PUMP.get_or_init(Self::start))
    }

    /// Replace the live tap and return its generation. Events that arrived
    /// while nothing was attached are handed to the new tap first.
    fn attach(&self, sink: SyncSender<InputMessage>) -> u64 {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let mut state = self.lock();
        for message in std::mem::take(&mut state.pending) {
            if sink.try_send(message).is_err() {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        state.generation = generation;
        state.sink = Some(sink);
        generation
    }

    /// Detach only when `generation` is still the live tap: a tap dropped late
    /// must not tear down the session that replaced it.
    fn detach(&self, generation: u64) {
        let mut state = self.lock();
        if state.generation == generation {
            state.sink = None;
        }
    }

    fn event(&self, event: InputEvent) {
        self.dispatch(InputMessage::Event(event));
    }

    fn error(&self, error: io::Error) {
        self.dispatch(InputMessage::Error(error));
    }

    fn dispatch(&self, message: InputMessage) {
        if self.paused.load(Ordering::Relaxed) {
            return;
        }
        let mut state = self.lock();
        let Some(sink) = state.sink.as_ref() else {
            if state.pending.len() == PENDING_CAPACITY {
                state.pending.pop_front();
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            state.pending.push_back(message);
            return;
        };
        if let Err(TrySendError::Full(_)) = sink.try_send(message) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn dropped(&self) -> usize {
        self.dropped.load(Ordering::Relaxed)
    }

    fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
        if paused {
            self.lock().pending.clear();
        }
    }

    #[cfg(unix)]
    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A session's view of the pump. Dropping it stops delivery for that session.
pub struct InputReader {
    receiver: Receiver<InputMessage>,
    pump: Arc<InputPump>,
    generation: u64,
    baseline: usize,
}

/// Pause event delivery while an external process owns the terminal.
pub(crate) fn set_paused(paused: bool) {
    InputPump::global().set_paused(paused);
}

/// 把 OS 信号投进输入泵：与按键共用一条会话队列，宿主在 router 前截走
pub(crate) fn signal(signal: Signal) {
    InputPump::global().event(InputEvent::Signal(signal));
}

impl InputReader {
    pub fn attach() -> Self {
        let pump = InputPump::global();
        let baseline = pump.dropped();
        let (sink, receiver) = sync_channel(TAP_CAPACITY);
        let generation = pump.attach(sink);
        Self {
            receiver,
            pump,
            generation,
            baseline,
        }
    }

    pub fn recv(&self) -> Result<InputMessage, RecvTimeoutError> {
        self.receiver
            .recv()
            .map_err(|_| RecvTimeoutError::Disconnected)
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<InputMessage, RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }

    /// Events dropped for this session because it stopped draining the tap.
    pub fn dropped(&self) -> usize {
        self.pump.dropped().saturating_sub(self.baseline)
    }

    #[cfg(feature = "media")]
    pub(crate) fn image_probe(&self) -> ImageProbe {
        self.pump.image_probe.clone()
    }

    /// 丢弃暂停期间积压的事件，避免编辑器退出后把它们当成界面输入
    pub fn drain(&self) {
        while self.receiver.try_recv().is_ok() {}
    }
}

impl Drop for InputReader {
    fn drop(&mut self) {
        self.pump.detach(self.generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tap(capacity: usize) -> (Arc<InputPump>, u64, Receiver<InputMessage>) {
        let pump = Arc::new(InputPump::new());
        let (sink, receiver) = sync_channel(capacity);
        let generation = pump.attach(sink);
        (pump, generation, receiver)
    }

    #[test]
    fn saturated_tap_drops_and_counts() {
        let (pump, _, receiver) = tap(1);
        pump.event(InputEvent::Focus(true));
        pump.event(InputEvent::Focus(false));
        assert_eq!(pump.dropped(), 1);
        assert!(matches!(receiver.try_recv(), Ok(InputMessage::Event(_))));
    }

    #[test]
    fn events_typed_while_detached_reach_the_next_session() {
        let (pump, generation, first) = tap(4);
        pump.detach(generation);
        pump.event(InputEvent::Focus(true));
        assert!(first.try_recv().is_err());
        assert_eq!(pump.dropped(), 0);

        let (sink, second) = sync_channel(4);
        pump.attach(sink);
        assert!(matches!(second.try_recv(), Ok(InputMessage::Event(_))));
    }

    #[test]
    fn pending_events_are_bounded() {
        let pump = Arc::new(InputPump::new());
        for _ in 0..=PENDING_CAPACITY {
            pump.event(InputEvent::Focus(true));
        }
        assert_eq!(pump.dropped(), 1);
        assert_eq!(pump.lock().pending.len(), PENDING_CAPACITY);
    }

    #[test]
    fn stale_detach_keeps_the_current_session() {
        let pump = Arc::new(InputPump::new());
        let (first, first_rx) = sync_channel(4);
        let stale = pump.attach(first);

        let (second, second_rx) = sync_channel(4);
        pump.attach(second);
        pump.detach(stale);

        pump.event(InputEvent::Focus(true));
        assert!(matches!(second_rx.try_recv(), Ok(InputMessage::Event(_))));
        assert!(first_rx.try_recv().is_err());
    }
}
