//! A `Pty` and `PtyLauncher` the manager tests drive without a console.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::error::TerminalError;
use super::pty::{Pty, PtyLauncher};
use super::session::Options;

/// One scripted shell: the test feeds output and the exit, and reads back
/// writes, resizes, kill, and busy.
pub(crate) struct FakePty {
    out_tx: Mutex<Option<Sender<Vec<u8>>>>,
    out_rx: Mutex<Receiver<Vec<u8>>>,
    exit_tx: Mutex<Option<Sender<i32>>>,
    exit_rx: Mutex<Option<Receiver<i32>>>,
    written: Mutex<Vec<u8>>,
    sizes: Mutex<Vec<(u16, u16)>>,
    pending: Mutex<VecDeque<u8>>,
    closing: AtomicBool,
    killed: AtomicBool,
    busy: AtomicBool,
}

impl FakePty {
    fn new() -> Arc<Self> {
        let (out_tx, out_rx) = mpsc::channel();
        let (exit_tx, exit_rx) = mpsc::channel();
        Arc::new(Self {
            out_tx: Mutex::new(Some(out_tx)),
            out_rx: Mutex::new(out_rx),
            exit_tx: Mutex::new(Some(exit_tx)),
            exit_rx: Mutex::new(Some(exit_rx)),
            written: Mutex::new(Vec::new()),
            sizes: Mutex::new(Vec::new()),
            pending: Mutex::new(VecDeque::new()),
            closing: AtomicBool::new(false),
            killed: AtomicBool::new(false),
            busy: AtomicBool::new(false),
        })
    }

    /// What the shell printed.
    pub(crate) fn feed(&self, chunk: &[u8]) {
        if let Some(tx) = self.out_tx.lock().expect("fake mutex").as_ref() {
            let _ = tx.send(chunk.to_vec());
        }
    }

    /// The shell ends with this code.
    pub(crate) fn exit(&self, code: i32) {
        if let Some(tx) = self.exit_tx.lock().expect("fake mutex").take() {
            let _ = tx.send(code);
        }
    }

    pub(crate) fn set_busy(&self, busy: bool) {
        self.busy.store(busy, Ordering::SeqCst);
    }

    pub(crate) fn is_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    pub(crate) fn written(&self) -> Vec<u8> {
        self.written.lock().expect("fake mutex").clone()
    }

    pub(crate) fn sizes(&self) -> Vec<(u16, u16)> {
        self.sizes.lock().expect("fake mutex").clone()
    }
}

impl Pty for FakePty {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            {
                let mut pending = self.pending.lock().expect("fake mutex");
                if !pending.is_empty() {
                    let mut n = 0usize;
                    for slot in buf.iter_mut() {
                        match pending.pop_front() {
                            Some(byte) => {
                                *slot = byte;
                                n += 1;
                            }
                            None => break,
                        }
                    }
                    return Ok(n);
                }
            }
            if self.closing.load(Ordering::SeqCst) {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            let rx = self.out_rx.lock().expect("fake mutex");
            match rx.recv_timeout(std::time::Duration::from_millis(20)) {
                Ok(chunk) => {
                    let take = chunk.len().min(buf.len());
                    buf[..take].copy_from_slice(&chunk[..take]);
                    if take < chunk.len() {
                        self.pending
                            .lock()
                            .expect("fake mutex")
                            .extend(chunk[take..].iter().copied());
                    }
                    return Ok(take);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::from(io::ErrorKind::BrokenPipe));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
    }

    fn write(&self, data: &[u8]) -> io::Result<()> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        self.written
            .lock()
            .expect("fake mutex")
            .extend_from_slice(data);
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        self.sizes.lock().expect("fake mutex").push((cols, rows));
        Ok(())
    }

    fn wait(&self) -> io::Result<i32> {
        let rx = self
            .exit_rx
            .lock()
            .expect("fake mutex")
            .take()
            .ok_or_else(|| io::Error::other("already waited"))?;
        rx.recv().map_err(|_| io::Error::other("no exit"))
    }

    fn kill(&self) -> io::Result<()> {
        self.killed.store(true, Ordering::SeqCst);
        if let Some(tx) = self.exit_tx.lock().expect("fake mutex").take() {
            let _ = tx.send(130);
        }
        Ok(())
    }

    fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    fn close(&self) -> io::Result<()> {
        self.closing.store(true, Ordering::SeqCst);
        drop(self.out_tx.lock().expect("fake mutex").take());
        Ok(())
    }
}

/// Hands out `FakePty` shells to the manager, optionally failing on demand.
pub(crate) struct FakeLauncher {
    spawned: Mutex<Vec<Arc<FakePty>>>,
    specs: Mutex<Vec<Options>>,
    failures: Mutex<VecDeque<TerminalError>>,
}

impl FakeLauncher {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            spawned: Mutex::new(Vec::new()),
            specs: Mutex::new(Vec::new()),
            failures: Mutex::new(VecDeque::new()),
        })
    }

    /// The most recently spawned shell.
    pub(crate) fn last(&self) -> Arc<FakePty> {
        self.spawned
            .lock()
            .expect("fake mutex")
            .last()
            .expect("a shell was spawned")
            .clone()
    }

    pub(crate) fn count(&self) -> usize {
        self.spawned.lock().expect("fake mutex").len()
    }

    pub(crate) fn last_spec(&self) -> Options {
        self.specs
            .lock()
            .expect("fake mutex")
            .last()
            .expect("spawned")
            .clone()
    }

    pub(crate) fn fail_next(&self, err: TerminalError) {
        self.failures.lock().expect("fake mutex").push_back(err);
    }
}

impl PtyLauncher for FakeLauncher {
    fn spawn(&self, opts: &Options) -> Result<Box<dyn Pty>, TerminalError> {
        if let Some(err) = self.failures.lock().expect("fake mutex").pop_front() {
            return Err(err);
        }
        let pty = FakePty::new();
        self.spawned
            .lock()
            .expect("fake mutex")
            .push(Arc::clone(&pty));
        self.specs.lock().expect("fake mutex").push(opts.clone());
        Ok(Box::new(FakeHandle(pty)))
    }
}

/// Boxes the shared fake: the trait object holds one `Arc` per session part.
struct FakeHandle(Arc<FakePty>);

impl std::ops::Deref for FakeHandle {
    type Target = FakePty;
    fn deref(&self) -> &FakePty {
        &self.0
    }
}

impl Pty for FakeHandle {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
    fn write(&self, data: &[u8]) -> io::Result<()> {
        self.0.write(data)
    }
    fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        self.0.resize(cols, rows)
    }
    fn wait(&self) -> io::Result<i32> {
        self.0.wait()
    }
    fn kill(&self) -> io::Result<()> {
        self.0.kill()
    }
    fn busy(&self) -> bool {
        self.0.busy()
    }
    fn close(&self) -> io::Result<()> {
        self.0.close()
    }
}
