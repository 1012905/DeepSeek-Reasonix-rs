//! The terminals of one host: open, list, close, teardown (terminal.go:86).

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};

use super::backend::PortableLauncher;
use super::error::TerminalError;
use super::pty::PtyLauncher;
use super::session::{DEFAULT_COLS, DEFAULT_ROWS, Options, Session, TerminalInfo, clamp_dim};

const MAX_TERMINALS: usize = 16;

/// Keeps the person's terminals. Cheap to share: the session map is the state.
pub struct Manager {
    launcher: Arc<dyn PtyLauncher>,
    sessions: Mutex<Vec<Slot>>,
}

struct Slot {
    created: DateTime<Utc>,
    seq: u64,
    session: Arc<Session>,
}

impl Default for Manager {
    fn default() -> Self {
        Self::new()
    }
}

impl Manager {
    /// A manager on the machine's real pseudo-terminals.
    pub fn new() -> Self {
        Self::with_launcher(Arc::new(PortableLauncher))
    }

    /// A manager whose OS half is injected — the seam tests drive.
    pub fn with_launcher(launcher: Arc<dyn PtyLauncher>) -> Self {
        Self {
            launcher,
            sessions: Mutex::new(Vec::new()),
        }
    }

    /// Starts a shell and returns its session.
    pub fn open(&self, mut opts: Options) -> Result<Arc<Session>, TerminalError> {
        if opts.shell.is_empty() {
            return Err(TerminalError::ShellMissing);
        }
        opts.cols = clamp_dim(opts.cols, DEFAULT_COLS);
        opts.rows = clamp_dim(opts.rows, DEFAULT_ROWS);
        if !opts.dir.is_empty() && !is_folder(&opts.dir) {
            return Err(TerminalError::StartFailed {
                detail: format!("{} is not a folder", opts.dir),
            });
        }
        if self.sessions.lock().expect("manager mutex").len() >= MAX_TERMINALS {
            return Err(TerminalError::Limit { max: MAX_TERMINALS });
        }
        let created = Utc::now();
        let session = Arc::new(Session::new(
            Arc::clone(&self.launcher),
            opts,
            new_id(),
            created,
        ));
        session.start()?;
        let mut sessions = self.sessions.lock().expect("manager mutex");
        if sessions.len() >= MAX_TERMINALS {
            session.shutdown();
            return Err(TerminalError::Limit { max: MAX_TERMINALS });
        }
        let seq = next_seq();
        sessions.push(Slot {
            created,
            seq,
            session: Arc::clone(&session),
        });
        Ok(session)
    }

    /// Returns a terminal by id.
    pub fn get(&self, id: &str) -> Result<Arc<Session>, TerminalError> {
        self.sessions
            .lock()
            .expect("manager mutex")
            .iter()
            .find(|slot| slot.session.id() == id)
            .map(|slot| Arc::clone(&slot.session))
            .ok_or_else(|| TerminalError::not_found(id.to_string()))
    }

    /// Every open terminal, oldest first.
    pub fn list(&self) -> Vec<TerminalInfo> {
        let sessions: Vec<Arc<Session>> = {
            let mut slots = self.sessions.lock().expect("manager mutex");
            slots.sort_by(|a, b| a.created.cmp(&b.created).then(a.seq.cmp(&b.seq)));
            slots.iter().map(|slot| Arc::clone(&slot.session)).collect()
        };
        sessions.iter().map(|s| s.info()).collect()
    }

    /// Ends a terminal and forgets it.
    pub fn close(&self, id: &str) -> Result<(), TerminalError> {
        let removed = {
            let mut sessions = self.sessions.lock().expect("manager mutex");
            let index = sessions.iter().position(|slot| slot.session.id() == id);
            index.map(|i| sessions.remove(i).session)
        };
        match removed {
            Some(session) => {
                session.shutdown();
                Ok(())
            }
            None => Err(TerminalError::not_found(id.to_string())),
        }
    }

    /// Ends every terminal; the host calls it as it exits.
    pub fn close_all(&self) {
        let drained: Vec<Arc<Session>> = {
            let mut sessions = self.sessions.lock().expect("manager mutex");
            sessions.drain(..).map(|slot| slot.session).collect()
        };
        for session in drained {
            session.shutdown();
        }
    }
}

fn is_folder(dir: &str) -> bool {
    std::fs::metadata(dir)
        .map(|md| md.is_dir())
        .unwrap_or(false)
}

fn next_seq() -> u64 {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Eight random bytes, hex — the id a stream reconnects by.
fn new_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("getrandom fills the terminal id");
    let mut id = String::with_capacity(16);
    for byte in bytes {
        id.push_str(&format!("{byte:02x}"));
    }
    id
}

/// Wall clock is not monotonic; ties break on registration order.
#[cfg(test)]
mod tests {
    use super::super::error::TerminalErrorCode;
    use super::super::fake::FakeLauncher;
    use super::super::session::SUB_BUFFER;
    use super::*;
    use crate::terminal::Subscription;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn scripted() -> (Manager, Arc<FakeLauncher>) {
        let launcher = FakeLauncher::new();
        (Manager::with_launcher(launcher.clone()), launcher)
    }

    fn open(m: &Manager) -> Arc<Session> {
        m.open(Options {
            shell: "/bin/sh".into(),
            name: "sh".into(),
            ..Default::default()
        })
        .expect("open")
    }

    /// Reads the subscription until its stream ends, as the Go `drain` does.
    fn drain(sub: &mut Subscription) -> Vec<u8> {
        let mut out = sub.replay.clone();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            match sub.output.recv_timeout(Duration::from_millis(100)) {
                Ok(chunk) => out.extend(chunk),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        out
    }

    #[test]
    fn ids_are_distinct_hex() {
        assert_ne!(new_id(), new_id());
        assert_eq!(new_id().len(), 16);
        assert!(new_id().bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn open_refuses_with_codes() {
        let (m, launcher) = scripted();
        let err = m.open(Options::default()).unwrap_err();
        assert_eq!(err.code(), Some(TerminalErrorCode::ShellMissing));
        let err = m
            .open(Options {
                shell: "x".into(),
                dir: "Z:/no/such/folder".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(err.code(), Some(TerminalErrorCode::StartFailed));
        assert_eq!(launcher.count(), 0, "a refused open never spawned");
        assert_eq!(
            m.get("nope").unwrap_err().code(),
            Some(TerminalErrorCode::NotFound)
        );
        assert_eq!(
            m.close("nope").unwrap_err().code(),
            Some(TerminalErrorCode::NotFound)
        );
    }

    #[test]
    fn the_limit_refuses_the_seventeenth_terminal() {
        let (m, _launcher) = scripted();
        for _ in 0..16 {
            open(&m);
        }
        let err = m
            .open(Options {
                shell: "sh".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(err.code(), Some(TerminalErrorCode::Limit));
        assert_eq!(m.list().len(), 16);
    }

    #[test]
    fn output_reaches_a_subscriber_and_the_exit_code_is_kept() {
        let (m, launcher) = scripted();
        let s = open(&m);
        let mut sub = s.subscribe();
        launcher.last().feed(b"probe-xyz");
        launcher.last().exit(0);
        assert!(s.done_watch().wait_timeout(Duration::from_secs(15)));
        let out = drain(&mut sub);
        assert!(
            String::from_utf8_lossy(&out).contains("probe-xyz"),
            "{out:?}"
        );
        let info = s.info();
        assert!(!info.running);
        assert_eq!(info.exit_code, Some(0));
    }

    #[test]
    fn a_nonzero_exit_code_is_reported_as_it_was() {
        let (m, launcher) = scripted();
        let s = open(&m);
        launcher.last().exit(3);
        s.done_watch().wait();
        assert_eq!(s.info().exit_code, Some(3));
    }

    #[test]
    fn a_late_subscriber_replays_what_it_missed() {
        let (m, launcher) = scripted();
        let s = open(&m);
        launcher.last().feed(b"late-replay");
        launcher.last().exit(0);
        s.done_watch().wait();
        let sub = s.subscribe();
        assert!(String::from_utf8_lossy(&sub.replay).contains("late-replay"));
        assert!(
            sub.output.try_recv().is_err(),
            "a stream to an ended terminal is closed"
        );
    }

    #[test]
    fn writing_to_an_ended_shell_says_so_by_code() {
        let (m, launcher) = scripted();
        let s = open(&m);
        launcher.last().exit(0);
        s.done_watch().wait();
        let err = s.write(b"x").unwrap_err();
        assert_eq!(err.code(), Some(TerminalErrorCode::Exited));
    }

    #[test]
    fn an_interactive_shell_takes_keystrokes() {
        let (m, launcher) = scripted();
        let s = open(&m);
        s.write(b"echo typed-line\n")
            .expect("running shell takes input");
        assert_eq!(launcher.last().written(), b"echo typed-line\n");
    }

    #[test]
    fn restart_starts_the_shell_again_only_once_it_has_ended() {
        let (m, launcher) = scripted();
        let s = open(&m);
        launcher.last().feed(b"first");
        launcher.last().exit(0);
        s.done_watch().wait();
        s.restart().expect("restart");
        assert_eq!(launcher.count(), 2);
        assert!(s.info().running);
        let sub = s.subscribe();
        assert!(String::from_utf8_lossy(&sub.replay).contains("first"));
        launcher.last().exit(2);
        s.done_watch().wait();
        assert!(!s.info().running);
        assert_eq!(s.info().exit_code, Some(2));
    }

    #[test]
    fn a_restart_that_cannot_spawn_leaves_the_terminal_ended() {
        let (m, launcher) = scripted();
        let s = open(&m);
        launcher.last().exit(0);
        s.done_watch().wait();
        launcher.fail_next(TerminalError::StartFailed {
            detail: "gone".into(),
        });
        let err = s.restart().unwrap_err();
        assert_eq!(err.code(), Some(TerminalErrorCode::StartFailed));
        assert!(!s.info().running);
        assert_eq!(launcher.count(), 1);
    }

    #[test]
    fn a_reader_too_slow_to_keep_up_gets_a_closed_stream() {
        let (m, launcher) = scripted();
        let s = open(&m);
        let sub = s.subscribe();
        for i in 0..600u32 {
            launcher.last().feed(format!("chunk{i}").as_bytes());
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        // Drain only once the pump has fanned everything: a subscriber that
        // empties its queue as fast as the pump fills it never falls behind.
        loop {
            if String::from_utf8_lossy(&s.subscribe().replay).contains("chunk599") {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the pump never fanned everything"
            );
        }
        let mut got = 0usize;
        loop {
            match sub.output.recv_timeout(Duration::from_millis(100)) {
                Ok(_) => got += 1,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    assert!(Instant::now() < deadline, "the stream never fell behind")
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        assert_eq!(got, SUB_BUFFER, "the queue closed exactly at its bound");
        launcher.last().exit(0);
    }

    #[test]
    fn close_kills_the_running_shell_and_waits_for_the_pump() {
        let (m, launcher) = scripted();
        let s = open(&m);
        let id = s.id().to_string();
        let pty = launcher.last();
        assert!(m.close(&id).is_ok());
        assert!(pty.is_killed());
        assert!(s.done_watch().is_fired());
        assert!(m.get(&id).is_err());
    }

    #[test]
    fn close_all_ends_every_terminal() {
        let (m, launcher) = scripted();
        let a = open(&m);
        let b = open(&m);
        m.close_all();
        assert!(launcher.last().is_killed());
        assert!(a.done_watch().is_fired());
        assert!(b.done_watch().is_fired());
        assert!(m.list().is_empty());
    }

    #[test]
    fn resize_moves_the_dims_of_a_live_shell_and_stores_them_for_a_dead_one() {
        let (m, launcher) = scripted();
        let s = open(&m);
        s.resize(120, 40).expect("live resize");
        assert_eq!(launcher.last().sizes(), vec![(120, 40)]);
        launcher.last().exit(0);
        s.done_watch().wait();
        s.resize(200, 50).expect("resize past the end is stored");
        assert_eq!(launcher.last().sizes(), vec![(120, 40)]);
        let info = s.info();
        assert_eq!((info.cols, info.rows), (200, 50));
        s.restart().expect("restart");
        assert_eq!(launcher.last_spec().cols, 200);
    }

    #[test]
    fn dimensions_clamp_to_the_known_bounds() {
        let (m, launcher) = scripted();
        let s = m
            .open(Options {
                shell: "sh".into(),
                cols: 0,
                rows: 9_000,
                ..Default::default()
            })
            .expect("open");
        let spec = launcher.last_spec();
        assert_eq!((spec.cols, spec.rows), (80, 1000));
        assert_eq!((s.info().cols, s.info().rows), (80, 1000));
    }

    #[test]
    fn busy_is_reported_while_the_shell_waits_on_a_command() {
        let (m, launcher) = scripted();
        let s = open(&m);
        assert!(!s.info().busy);
        launcher.last().set_busy(true);
        assert!(s.info().busy);
        launcher.last().exit(0);
        s.done_watch().wait();
        assert!(!s.info().busy, "an ended shell is never busy");
    }

    #[test]
    fn info_projects_the_wire_shape_the_shell_pinned() {
        let (m, launcher) = scripted();
        let s = open(&m);
        launcher.last().exit(7);
        s.done_watch().wait();
        let value = serde_json::to_value(s.info()).expect("serialize");
        assert_eq!(value["id"], s.id());
        assert_eq!(value["shell"], "/bin/sh");
        assert_eq!(value["running"], false);
        assert_eq!(value["exitCode"], 7);
        assert_eq!(value["busy"], false);
        assert!(value["created"].is_string());
        let live = serde_json::to_value(open(&m).info()).expect("serialize live");
        assert!(
            live.get("exitCode").is_none(),
            "a live row carries no exit code"
        );
    }

    #[test]
    fn list_is_oldest_first() {
        let (m, _launcher) = scripted();
        let a = open(&m);
        let b = open(&m);
        let ids: Vec<String> = m.list().into_iter().map(|i| i.id).collect();
        assert_eq!(ids, vec![a.id().to_string(), b.id().to_string()]);
    }

    fn echo_smoke_options() -> Options {
        #[cfg(windows)]
        let (shell, args) = (
            "cmd.exe",
            vec!["/C".into(), "echo reasonix-smoke-line".into()],
        );
        #[cfg(unix)]
        let (shell, args) = (
            "/bin/sh",
            vec!["-c".into(), "echo reasonix-smoke-line".into()],
        );
        Options {
            shell: shell.into(),
            args,
            name: "smoke".into(),
            ..Default::default()
        }
    }

    fn live_shell_options() -> Options {
        #[cfg(windows)]
        let (shell, args) = ("cmd.exe", vec!["/K".into(), "ver".into()]);
        #[cfg(unix)]
        let (shell, args) = ("/bin/sh", vec!["-c".into(), "sleep 30".into()]);
        Options {
            shell: shell.into(),
            args,
            name: "live".into(),
            ..Default::default()
        }
    }

    #[test]
    fn a_real_shell_streams_through_the_ring_and_reports_its_code() {
        let m = Manager::new();
        let s = m.open(echo_smoke_options()).expect("real spawn");
        assert!(
            s.done_watch().wait_timeout(Duration::from_secs(30)),
            "the real pump never finished: {:?}",
            String::from_utf8_lossy(&s.subscribe().replay)
        );
        let sub = s.subscribe();
        assert!(
            String::from_utf8_lossy(&sub.replay).contains("reasonix-smoke-line"),
            "the shell line never reached the ring: {:?}",
            String::from_utf8_lossy(&sub.replay)
        );
        assert_eq!(s.info().exit_code, Some(0));
        assert!(!s.info().running);
    }

    #[test]
    fn closing_a_live_real_shell_ends_the_pump_promptly() {
        let m = Manager::new();
        let s = m.open(live_shell_options()).expect("real spawn");
        let started = Instant::now();
        m.close(s.id()).expect("close");
        assert!(
            s.done_watch().wait_timeout(Duration::from_secs(4)),
            "the pump outlived the teardown budget"
        );
        assert!(
            started.elapsed() < Duration::from_secs(6),
            "close blocked for {:?}",
            started.elapsed()
        );
        assert!(!s.info().running);
    }
}
