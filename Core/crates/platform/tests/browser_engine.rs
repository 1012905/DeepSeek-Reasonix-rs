//! The engine, the endpoint a host attaches, and the pool sharing one browser per profile
//! (`internal/platform/browser/{engine,endpoint,discover}.go`). No test starts a browser or
//! reaches the network: the only child spawned is this binary, refusing the browser flags.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use reasonix_platform::browser::{
    BrowserError, Endpoint, EndpointDialer, Engine, Event, LaunchCause, LaunchSpec, Pool, USE_PIPE,
    attach_endpoint, discover, installed_candidates, is_executable_file, launch, launch_args,
    read_active_port,
};
use serde_json::{Value, json};

/// Go's `installedCandidates` is asked for the candidates themselves, never for a path
/// this machine happens to have, so every arm is pinnable wherever the test runs.
fn candidates(goos: &str, env: &[(&str, &str)]) -> Vec<String> {
    let table: HashMap<&str, &str> = env.iter().map(|(k, v)| (*k, *v)).collect();
    installed_candidates(goos, &|key| {
        table.get(key).copied().unwrap_or_default().to_string()
    })
}

/// The same argument list as borrowed strings, so a pin reads as the flags and nothing else.
fn names(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

/// A bounded wait on a thread the test does not own: the connection's reader and the
/// event pump both run ahead of the caller, and a death is noticed there first.
fn until(what: &str, mut settled: impl FnMut() -> bool) {
    let deadline = Instant::now() + SETTLE_TIMEOUT;
    while Instant::now() < deadline {
        if settled() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("{what} never settled");
}

const SETTLE_TIMEOUT: Duration = Duration::from_secs(5);
/// The fake's half-way wait between a message and a hang-up, which is Go's `select`.
const READ_POLL: Duration = Duration::from_millis(10);

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One fake host browser: every method it was asked for, the answers it gave, and the
/// hang-up that releases a parked reader.
struct Host {
    /// Messages waiting for the engine to read them.
    inbound: Mutex<Receiver<Vec<u8>>>,
    /// The far end of that queue, held so a reply reaches the reader thread.
    outbound: Mutex<Sender<Vec<u8>>>,
    methods: Mutex<Vec<String>>,
    /// Methods answered with a CDP error instead of a result.
    refuses: Mutex<Vec<String>>,
    hung: AtomicBool,
}

impl Host {
    fn new() -> Arc<Self> {
        let (outbound, inbound) = mpsc::channel();
        Arc::new(Self {
            inbound: Mutex::new(inbound),
            outbound: Mutex::new(outbound),
            methods: Mutex::new(Vec::new()),
            refuses: Mutex::new(Vec::new()),
            hung: AtomicBool::new(false),
        })
    }

    /// Put one message in front of the engine's reader.
    fn send(&self, msg: Value) {
        let raw = serde_json::to_vec(&msg).expect("a fake message encodes");
        lock(&self.outbound)
            .send(raw)
            .expect("the engine has not been dropped");
    }

    fn asked(&self, method: &str) -> bool {
        lock(&self.methods).iter().any(|seen| seen == method)
    }

    fn calls(&self) -> Vec<String> {
        lock(&self.methods).clone()
    }

    fn refuses(&self, method: &str) -> bool {
        lock(&self.refuses).iter().any(|seen| seen == method)
    }

    /// Answer with a CDP refusal rather than a result.
    fn refuse(&self, method: &str) {
        lock(&self.refuses).push(method.to_string());
    }

    /// End the pipe, which is how a host browser goes away under a live engine.
    fn hang_up(&self) {
        self.hung.store(true, Ordering::Release);
    }
}

/// The host's half of a whole message each way (Go's `hostedBrowser`).
struct FakeEndpoint {
    host: Arc<Host>,
}

impl FakeEndpoint {
    fn over(host: &Arc<Host>) -> Box<dyn Endpoint> {
        Box::new(Self {
            host: Arc::clone(host),
        })
    }
}

impl Endpoint for FakeEndpoint {
    fn read_message(&self) -> Result<Vec<u8>, BrowserError> {
        loop {
            if self.host.hung.load(Ordering::Acquire) {
                return Err(BrowserError::Closed);
            }
            match lock(&self.host.inbound).recv_timeout(READ_POLL) {
                Ok(msg) => return Ok(msg),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(BrowserError::Closed),
            }
        }
    }

    fn write_message(&self, raw: &[u8]) -> Result<(), BrowserError> {
        let request: Value = serde_json::from_slice(raw).map_err(|err| BrowserError::Framing {
            detail: err.to_string(),
        })?;
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        lock(&self.host.methods).push(method.clone());
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        if self.host.refuses(&method) {
            self.host.send(json!({
                "id": id,
                "error": { "code": -32_000, "message": format!("{method} is not available") },
            }));
            return Ok(());
        }
        self.host.send(json!({ "id": id, "result": {} }));
        Ok(())
    }

    fn close(&self) -> Result<(), BrowserError> {
        self.host.hang_up();
        Ok(())
    }
}

fn spec(executable: &str, profile_dir: &str) -> LaunchSpec {
    LaunchSpec {
        executable: executable.to_string(),
        profile_dir: profile_dir.to_string(),
        headless: false,
    }
}

/// This binary, which stops at once with a usage line on its error stream.
fn self_exe() -> String {
    std::env::current_exe()
        .expect("a test binary knows its own path")
        .to_string_lossy()
        .into_owned()
}

/// Attach a hosted browser the way a later slice does, and keep the host beside it.
fn hosted(host: &Arc<Host>, profile: &str) -> Arc<Engine> {
    attach_endpoint(&spec("/not/used/chrome", profile), FakeEndpoint::over(host))
        .expect("the fake answers the start commands")
}

#[test]
fn every_candidate_arm_reads_from_the_os_and_environment_alone() {
    let home = [("HOME", "/Users/me")];
    let mac = candidates("macos", &home);
    assert_eq!(
        mac,
        [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Users/me/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Users/me/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "/Users/me/Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
    );
    assert_eq!(candidates("macos", &[]).len(), 3);

    let windows = candidates(
        "windows",
        &[
            ("ProgramFiles", r"C:\Program Files"),
            ("ProgramFiles(x86)", r"C:\Program Files (x86)"),
            ("LocalAppData", r"C:\Users\me\AppData\Local"),
        ],
    );
    assert_eq!(
        windows,
        [
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Users\me\AppData\Local\Google\Chrome\Application\chrome.exe",
            r"C:\Users\me\AppData\Local\Microsoft\Edge\Application\msedge.exe",
        ]
    );
    assert_eq!(
        candidates("windows", &[("ProgramFiles", r"C:\Program Files")]).len(),
        2
    );
    assert!(candidates("windows", &[("LocalAppData", "")]).is_empty());

    assert_eq!(
        candidates("linux", &[]),
        [
            "google-chrome",
            "google-chrome-stable",
            "microsoft-edge",
            "microsoft-edge-stable",
            "chromium",
            "chromium-browser",
        ]
    );
}

#[test]
fn a_configured_browser_is_used_as_given_and_a_missing_one_is_a_typed_answer() {
    // The test binary is an executable file on every supported platform, so the
    // positive arm needs no OS path and no installed browser.
    let mine = self_exe();
    assert!(is_executable_file(Path::new(&mine)));
    assert_eq!(discover(&mine).expect("given as is"), mine);

    let room = tempfile::TempDir::new().expect("a scratch directory");
    assert!(!is_executable_file(room.path()));
    let absent = room.path().join("no-such-browser");
    assert!(!is_executable_file(&absent));
    let refused = discover(&absent.to_string_lossy()).expect_err("a path that is not there");
    let BrowserError::EngineMissing { detail } = refused else {
        panic!("an unusable configured path reads as {refused:?}");
    };
    assert!(detail.contains("no-such-browser"), "{detail}");
}

#[test]
fn the_launch_argument_list_is_pinned_element_by_element() {
    let plain = spec("chrome", "C:/profiles/w1");
    assert_eq!(
        names(&launch_args(&plain, "windows", USE_PIPE)),
        [
            "--user-data-dir=C:/profiles/w1",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-features=Translate,MediaRouter",
            "--window-size=1280,900",
            "--remote-debugging-port=0",
            "about:blank",
        ]
    );

    let headed = LaunchSpec {
        headless: true,
        ..plain.clone()
    };
    assert_eq!(
        names(&launch_args(&headed, "linux", true)),
        [
            "--user-data-dir=C:/profiles/w1",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-sync",
            "--disable-features=Translate,MediaRouter",
            "--window-size=1280,900",
            "--password-store=basic",
            "--headless=new",
            "--remote-debugging-pipe",
            "about:blank",
        ]
    );

    let mac = launch_args(&plain, "macos", false);
    assert_eq!(
        names(&mac[6..]),
        [
            "--use-mock-keychain",
            "--remote-debugging-port=0",
            "about:blank"
        ]
    );
    // An OS with no arm of its own keeps the six fixed flags, the endpoint and the page.
    assert_eq!(launch_args(&plain, "freebsd", false).len(), 8);
}

/// Go's `usePipe` is true off Windows; the pipe needs a child's descriptors 3 and 4, which no
/// safe std leg places, so the shipped launch dials a port instead.
const _: () = assert!(!USE_PIPE);

#[test]
fn a_shipped_launch_dials_a_port_because_no_safe_leg_places_child_descriptors() {
    let port = launch_args(&spec("chrome", "/profiles/w1"), "linux", USE_PIPE);
    assert!(
        port.iter().any(|arg| arg == "--remote-debugging-port=0"),
        "the shipped arm dials a port: {port:?}"
    );
    assert!(
        !port
            .iter()
            .any(|arg| arg.starts_with("--remote-debugging-pipe")),
        "the shipped arm never asks for the pipe: {port:?}"
    );
    assert_eq!(port.last().map(String::as_str), Some("about:blank"));
}

#[test]
fn the_active_port_file_needs_both_lines_before_it_names_an_endpoint() {
    let room = tempfile::TempDir::new().expect("a scratch profile directory");
    let file = room.path().join("DevToolsActivePort");
    assert_eq!(read_active_port(&file), None);
    fs::write(&file, "9222\n").expect("a half-written port file");
    assert_eq!(read_active_port(&file), None);
    fs::write(&file, "9222\n/devtools/page/abc\n").expect("a port file");
    assert_eq!(read_active_port(&file), None);
    fs::write(&file, "\n/devtools/browser/abc\n").expect("an empty first line");
    assert_eq!(read_active_port(&file), None);
    fs::write(&file, "9222\n/devtools/browser/abc\n").expect("a whole port file");
    assert_eq!(
        read_active_port(&file),
        Some(("9222".to_string(), "/devtools/browser/abc".to_string()))
    );
}

#[test]
fn a_browser_that_cannot_be_started_names_the_spawn_as_the_failed_leg() {
    let room = tempfile::TempDir::new().expect("a scratch profile directory");
    let absent = room.path().join("no-such-browser");
    let wanted = spec(&absent.to_string_lossy(), &absent.to_string_lossy());
    let Err(failed) = launch(&wanted) else {
        panic!("nothing runs from a path that is not there");
    };
    let BrowserError::EngineFailed { cause, detail } = failed else {
        panic!("a spawn failure reads as {failed:?}");
    };
    assert_eq!(cause, LaunchCause::Spawn);
    assert!(detail.contains("no-such-browser"), "{detail}");
    // The profile is made before anything is asked of it, so a launch that cannot start
    // still leaves the directory it was told to use.
    assert!(room.path().exists());
}

#[test]
fn a_child_that_stops_at_once_is_attributed_to_the_exit_and_not_to_the_endpoint() {
    let room = tempfile::TempDir::new().expect("a scratch profile directory");
    let wanted = spec(&self_exe(), &room.path().to_string_lossy());
    let Err(failed) = launch(&wanted) else {
        panic!("this binary refuses the browser argument list");
    };
    let BrowserError::EngineFailed { cause, detail } = failed else {
        panic!("an exited child reads as {failed:?}");
    };
    assert_eq!(cause, LaunchCause::Exited);
    assert!(detail.contains(&self_exe()), "{detail}");
}

#[test]
fn a_profile_lock_left_behind_by_another_browser_is_its_own_answer() {
    let room = tempfile::TempDir::new().expect("a scratch profile directory");
    fs::write(room.path().join("SingletonLock"), "pipe:").expect("the lock another browser holds");
    let wanted = spec(&self_exe(), &room.path().to_string_lossy());
    let Err(failed) = launch(&wanted) else {
        panic!("this binary refuses the browser argument list");
    };
    let BrowserError::EngineFailed { cause, detail } = failed else {
        panic!("a busy profile reads as {failed:?}");
    };
    assert_eq!(cause, LaunchCause::ProfileBusy);
    assert!(
        detail.contains(&room.path().to_string_lossy().into_owned()),
        "{detail}"
    );
}

#[test]
fn a_hosted_browser_starts_without_any_process_and_answers_the_start_commands() {
    let host = Host::new();
    let engine = hosted(&host, "/profiles/hosted");
    assert_eq!(engine.pid(), 0);
    assert!(engine.alive());
    assert_eq!(
        host.calls(),
        [
            "Browser.getVersion",
            "Target.setDiscoverTargets",
            "Browser.setDownloadBehavior",
        ]
    );
    assert!(engine.kill().is_none());
    until("the hosted engine went down", || !engine.alive());
}

#[test]
fn a_host_that_refuses_a_start_command_is_attributed_to_the_host() {
    let host = Host::new();
    host.refuse("Target.setDiscoverTargets");
    let wanted = spec("/not/used/chrome", "/profiles/refusing");
    let Err(failed) = attach_endpoint(&wanted, FakeEndpoint::over(&host)) else {
        panic!("a host that will not discover targets is not started");
    };
    let BrowserError::EngineFailed { cause, detail } = failed else {
        panic!("a refused start command reads as {failed:?}");
    };
    assert_eq!(cause, LaunchCause::HostRefused);
    assert!(detail.contains("Target.setDiscoverTargets"), "{detail}");
    assert!(
        !host.asked("Browser.setDownloadBehavior"),
        "the handshake stops at the first refusal"
    );
    assert!(
        host.asked("Browser.getVersion"),
        "the handshake started in order"
    );
}

#[test]
fn listeners_are_fed_apart_and_stopping_one_is_idempotent() {
    let host = Host::new();
    let engine = hosted(&host, "/profiles/fanout");
    let (first_queue, first) = mpsc::channel::<String>();
    let (second_queue, second) = mpsc::channel::<String>();
    let mut one = engine.listen(move |event: &Event| {
        let _ = first_queue.send(event.method.clone());
    });
    let _two = engine.listen(move |event: &Event| {
        let _ = second_queue.send(event.method.clone());
    });
    engine
        .conn()
        .deliver(
            "",
            Event {
                method: "Page.loadEventFired".to_string(),
                params: json!({ "frameId": "F1" }),
            },
        )
        .expect("both handlers take it");
    assert_eq!(
        first.recv_timeout(SETTLE_TIMEOUT).expect("fed"),
        "Page.loadEventFired"
    );
    assert_eq!(
        second.recv_timeout(SETTLE_TIMEOUT).expect("fed"),
        "Page.loadEventFired"
    );

    one.cancel();
    one.cancel();
    drop(one);
    engine
        .conn()
        .deliver(
            "",
            Event {
                method: "Page.javascriptDialogOpening".to_string(),
                params: Value::Null,
            },
        )
        .expect("the surviving handler still takes it");
    assert_eq!(
        second.recv_timeout(SETTLE_TIMEOUT).expect("fed"),
        "Page.javascriptDialogOpening"
    );
    // The retired handler's queue is gone once the pump lets go of its snapshot.
    until("the retired handler let go", || {
        matches!(first.try_recv(), Err(TryRecvError::Disconnected))
    });
}

#[test]
fn kill_ends_every_handler_a_close_or_a_death_cannot_reach() {
    let host = Host::new();
    let engine = hosted(&host, "/profiles/stopped");
    let (queue, heard) = mpsc::channel::<String>();
    let _listener = engine.listen(move |event: &Event| {
        let _ = queue.send(event.method.clone());
    });
    engine.kill();
    until("the killed connection refused traffic", || {
        engine.conn().is_closed()
    });
    let fed = engine
        .conn()
        .deliver(
            "",
            Event {
                method: "Page.loadEventFired".to_string(),
                params: Value::Null,
            },
        )
        .expect_err("the connection is closed");
    assert_eq!(fed, BrowserError::Closed);
    assert!(heard.try_recv().is_err(), "a stopped engine feeds nobody");
}

#[test]
fn closing_asks_once_and_reports_the_same_answer_afterwards() {
    let host = Host::new();
    let engine = hosted(&host, "/profiles/closed");
    let first = engine.close();
    let again = engine.close();
    assert_eq!(first, again);
    let asked = host.calls();
    let quits = asked
        .iter()
        .filter(|method| *method == "Browser.close")
        .count();
    assert_eq!(quits, 1, "a second close asks nobody twice: {asked:?}");
    assert!(engine.kill().is_none());
    until("the closed engine went down", || !engine.alive());
}

#[test]
fn a_host_hanging_up_ends_the_engine_that_was_started_on_it() {
    let host = Host::new();
    let engine = hosted(&host, "/profiles/hung");
    assert!(engine.alive());
    host.hang_up();
    until("the death reached the engine", || !engine.alive());
    assert_eq!(engine.close(), None);
}

#[test]
fn one_profile_shares_its_engine_until_the_last_reference_goes() {
    let hosts = Arc::new(Hosts::default());
    let pool = Pool::new();
    pool.set_endpoint(Some(fresh(&hosts)));
    let held = spec("/not/used/chrome", "/profiles/shared");

    let first = pool.acquire(&held).expect("the host's browser");
    let again = pool.acquire(&held).expect("the same browser");
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(hosts.count(), 1);
    let opened = hosts.at(0);
    assert_eq!(opened.calls().len(), 3, "one handshake for two sessions");

    pool.release(&first);
    assert!(again.alive(), "one reference is still held");
    assert!(!opened.asked("Browser.close"));
    pool.release(&again);
    until("the last release ended the browser", || !again.alive());
    assert!(opened.asked("Browser.close"));

    let third = pool
        .acquire(&held)
        .expect("a fresh start after the pool emptied");
    assert!(!Arc::ptr_eq(&again, &third));
    assert_eq!(hosts.count(), 2);
    assert_eq!(
        hosts.at(1).calls().len(),
        3,
        "the replacement handshake ran"
    );
    pool.release(&third);
}

#[test]
fn an_entry_that_died_is_replaced_rather_than_handed_back() {
    let hosts = Arc::new(Hosts::default());
    let pool = Pool::new();
    pool.set_endpoint(Some(fresh(&hosts)));
    let held = spec("/not/used/chrome", "/profiles/dead");

    let first = pool.acquire(&held).expect("the host's browser");
    first.kill();
    until("the death reached the engine", || !first.alive());
    let second = pool.acquire(&held).expect("a replacement");
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(hosts.count(), 2);
    assert!(hosts.at(1).asked("Browser.getVersion"));
    pool.release(&second);
}

#[test]
fn a_replaced_endpoint_routes_the_next_start_and_not_the_running_engine() {
    let kept = Host::new();
    let next = Host::new();
    let pool = Pool::new();
    let calls = Arc::new(AtomicUsize::new(0));
    pool.set_endpoint(Some(fixed(&kept, &calls)));
    let held = spec("/not/used/chrome", "/profiles/replaced");

    let first = pool.acquire(&held).expect("the first host's browser");
    pool.set_endpoint(Some(fixed(&next, &calls)));
    let again = pool
        .acquire(&held)
        .expect("a running engine keeps its browser");
    assert!(Arc::ptr_eq(&first, &again));
    assert!(!next.asked("Browser.getVersion"));

    pool.release(&again);
    pool.release(&first);
    let second = pool.acquire(&held).expect("the later host's browser");
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(next.asked("Browser.getVersion"));
    pool.release(&second);
}

/// A dialer over one fixed host, counting how often it was reached.
fn fixed(host: &Arc<Host>, counted: &Arc<AtomicUsize>) -> Box<dyn EndpointDialer> {
    let host = Arc::clone(host);
    let counted = Arc::clone(counted);
    Box::new(move |_profile: &str| {
        counted.fetch_add(1, Ordering::Release);
        Ok(FakeEndpoint::over(&host))
    })
}

/// The hosts a dialer handed out, in order: one fake host is one connection, so a
/// second browser needs a second host.
#[derive(Default)]
struct Hosts {
    dialed: AtomicUsize,
    given: Mutex<Vec<Arc<Host>>>,
}

impl Hosts {
    fn count(&self) -> usize {
        self.dialed.load(Ordering::Acquire)
    }

    fn at(&self, index: usize) -> Arc<Host> {
        lock(&self.given)
            .get(index)
            .cloned()
            .expect("that many hosts were dialed")
    }
}

/// A dialer that answers every reach with a fresh host, which is what a new browser is.
fn fresh(hosts: &Arc<Hosts>) -> Box<dyn EndpointDialer> {
    let hosts = Arc::clone(hosts);
    Box::new(move |_profile: &str| {
        let host = Host::new();
        hosts.dialed.fetch_add(1, Ordering::Release);
        lock(&hosts.given).push(Arc::clone(&host));
        Ok(FakeEndpoint::over(&host))
    })
}

#[test]
fn no_host_attached_falls_back_to_launching_and_names_the_missing_browser() {
    let pool = Pool::new();
    pool.set_endpoint(Some(Box::new(|_profile: &str| {
        Err::<Box<dyn Endpoint>, BrowserError>(BrowserError::NoHost)
    })));
    let room = tempfile::TempDir::new().expect("a scratch profile directory");
    let absent = room.path().join("no-such-browser");
    let wanted = spec(&absent.to_string_lossy(), &room.path().to_string_lossy());
    let Err(failed) = pool.acquire(&wanted) else {
        panic!("with no host the launch path decides");
    };
    assert!(
        matches!(failed, BrowserError::EngineMissing { .. }),
        "a fallback launch reads as {failed:?}"
    );
}

#[test]
fn a_host_that_refuses_the_dial_is_never_a_silent_launch() {
    let pool = Pool::new();
    pool.set_endpoint(Some(Box::new(|_profile: &str| {
        Err::<Box<dyn Endpoint>, BrowserError>(BrowserError::WriteFailed {
            detail: "the pipe would not open".to_string(),
        })
    })));
    let room = tempfile::TempDir::new().expect("a scratch profile directory");
    let wanted = spec(
        &room.path().join("no-such-browser").to_string_lossy(),
        &room.path().to_string_lossy(),
    );
    let Err(failed) = pool.acquire(&wanted) else {
        panic!("a refusal is an answer, not a reason to launch");
    };
    let BrowserError::EngineFailed { cause, detail } = failed else {
        panic!("a refused host reads as {failed:?}");
    };
    assert_eq!(cause, LaunchCause::HostRefused);
    assert!(detail.contains("the pipe would not open"), "{detail}");
}

#[test]
fn a_release_the_pool_never_held_still_ends_its_engine() {
    let host = Host::new();
    let pool = Pool::new();
    let engine = hosted(&host, "/profiles/unpooled");
    pool.release(&engine);
    until("an unpooled release ended the browser", || !engine.alive());
    assert!(host.asked("Browser.close"));
}
