//! The session's browser host over a scripted engine: the navigation guard runs ahead of
//! every `Target` command, the tab labels come from what the browser reports, and the arms
//! whose page driver is unported name that instead of inventing an answer.
//!
//! No test here starts a browser or reaches the network: the engine is attached over a fake
//! endpoint that keeps a page list, the same seam `platform/tests/browser_engine.rs` drives.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use reasonix_platform::browser::{BrowserError, Endpoint, LaunchSpec, Pool, attach_endpoint};
use reasonix_session::browser::EngineBrowserHost;
use reasonix_tools::builtin::browser::{
    BrowserHost, CODE_BROWSER_ENGINE_FAILED, CODE_BROWSER_ENGINE_MISSING, CODE_BROWSER_NO_TAB,
    CODE_BROWSER_URL_REFUSED,
};
use serde_json::{Value, json};

const WS: &str = "C:/work/space";
const SPEC: LaunchSpec = LaunchSpec {
    executable: String::new(),
    profile_dir: String::new(),
    headless: true,
};

/// One page the scripted browser holds.
struct Page {
    id: String,
    url: String,
    title: String,
}

/// One scripted browser: its page list, the calls it took, and the two arms a test
/// bends — a close the browser refuses, and a hang-up.
struct Fake {
    inbound: Mutex<Receiver<Vec<u8>>>,
    outbound: Mutex<Sender<Vec<u8>>>,
    calls: Mutex<Vec<(String, Value)>>,
    pages: Mutex<Vec<Page>>,
    refuses_close: AtomicBool,
    hung: AtomicBool,
}

impl Fake {
    fn new(pages: Vec<(&str, &str, &str)>) -> Arc<Self> {
        let (outbound, inbound) = mpsc::channel();
        Arc::new(Self {
            inbound: Mutex::new(inbound),
            outbound: Mutex::new(outbound),
            calls: Mutex::new(Vec::new()),
            pages: Mutex::new(
                pages
                    .into_iter()
                    .map(|(id, url, title)| Page {
                        id: id.to_owned(),
                        url: url.to_owned(),
                        title: title.to_owned(),
                    })
                    .collect(),
            ),
            refuses_close: AtomicBool::new(false),
            hung: AtomicBool::new(false),
        })
    }

    /// The params of every call for one method, in order.
    fn asked(&self, method: &str) -> Vec<Value> {
        lock(&self.calls)
            .iter()
            .filter(|(name, _)| name == method)
            .map(|(_, params)| params.clone())
            .collect()
    }

    fn took(&self, method: &str) -> bool {
        lock(&self.calls).iter().any(|(name, _)| name == method)
    }

    /// Answer the next `Target.closeTarget` with `success: false`, page still there.
    fn refuse_close(&self) {
        self.refuses_close.store(true, Ordering::Release);
    }

    /// The scripted browser's own answer, keeping its page list the truth a later
    /// `Target.getTargets` reads back.
    fn answer(&self, method: &str, params: &Value) -> Value {
        match method {
            "Target.getTargets" => {
                let mut infos: Vec<Value> = lock(&self.pages)
                    .iter()
                    .map(|page| {
                        json!({"targetId": page.id, "type": "page",
                               "url": page.url, "title": page.title})
                    })
                    .collect();
                // A non-page target rides along: it is what makes the test prove the
                // listing filters rather than echoing the reply.
                infos.push(json!({"targetId": "S", "type": "service_worker",
                                  "url": "https://one.test", "title": ""}));
                json!({"targetInfos": infos})
            }
            "Target.createTarget" => {
                let url = text(params, "url");
                let id = format!("P{}", lock(&self.pages).len() + 1);
                lock(&self.pages).push(Page {
                    id: id.clone(),
                    url,
                    title: format!("{} page", id),
                });
                json!({"targetId": id})
            }
            "Target.closeTarget" => {
                if self.refuses_close.load(Ordering::Acquire) {
                    return json!({"success": false});
                }
                let gone = text(params, "targetId");
                lock(&self.pages).retain(|page| page.id != gone);
                json!({"success": true})
            }
            "Target.attachToTarget" => {
                json!({"sessionId": format!("s-{}", text(params, "targetId"))})
            }
            _ => json!({}),
        }
    }
}

fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// A poisoned lock means a test already failed on the thread holding it; it is no reason
/// to end the run with a panic instead of that failure.
fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

struct FakeEndpoint {
    fake: Arc<Fake>,
}

impl FakeEndpoint {
    fn over(fake: &Arc<Fake>) -> Box<dyn Endpoint> {
        Box::new(Self {
            fake: Arc::clone(fake),
        })
    }
}

impl Endpoint for FakeEndpoint {
    fn read_message(&self) -> Result<Vec<u8>, BrowserError> {
        loop {
            if self.fake.hung.load(Ordering::Acquire) {
                return Err(BrowserError::Closed);
            }
            match lock(&self.fake.inbound).recv_timeout(Duration::from_millis(10)) {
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
        let params = request.get("params").cloned().unwrap_or(Value::Null);
        let result = self.fake.answer(&method, &params);
        lock(&self.fake.calls).push((method, params));
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let reply = json!({"id": id, "result": result});
        let raw = serde_json::to_vec(&reply).expect("a fake reply encodes");
        lock(&self.fake.outbound)
            .send(raw)
            .map_err(|_| BrowserError::Closed)
    }

    fn close(&self) -> Result<(), BrowserError> {
        self.fake.hung.store(true, Ordering::Release);
        Ok(())
    }
}

/// A host whose engine starts with `pages`, bounded by one workspace root.
fn host(pages: Vec<(&str, &str, &str)>) -> (Arc<Fake>, EngineBrowserHost) {
    let fake = Fake::new(pages);
    let engine = attach_endpoint(&SPEC, FakeEndpoint::over(&fake))
        .expect("the fake answers the start commands");
    (
        fake,
        EngineBrowserHost::attached(engine, vec![WS.to_owned()]),
    )
}

/// Two pages, the second still blank: the listing a window draws.
fn two_pages() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![("A", "https://one.test", "One"), ("B", "about:blank", "")]
}

/// Wait for a reply the test cannot observe on the calling thread: the connection's
/// reader runs ahead of it.
fn until(what: &str, mut settled: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if settled() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("{what} never settled");
}

#[test]
fn the_tabs_are_the_ones_the_engine_reports() {
    let (_fake, host) = host(two_pages());
    let tabs = host.tabs();
    assert_eq!(tabs.len(), 2, "only page targets are tabs: {tabs:?}");
    assert_eq!(tabs[0].id, "t1");
    assert_eq!(tabs[0].target, "A");
    assert_eq!(tabs[0].url, "https://one.test");
    assert_eq!(tabs[0].title, "One");
    assert!(tabs[0].active, "the first page is the active one");
    assert_eq!(tabs[1].id, "t2");
    assert_eq!(tabs[1].target, "B");
    assert!(!tabs[1].active);
}

#[test]
fn a_listing_mints_no_new_label_for_a_page_it_already_named() {
    let (_fake, host) = host(two_pages());
    let first = host.tabs();
    let second = host.tabs();
    assert_eq!(first, second, "the same page keeps the same label");
}

#[test]
fn the_guard_runs_before_the_engine_is_asked_for_anything() {
    // The point of wiring `policy::check_url` into the host: an address the guard
    // refuses never reaches the engine, so no page loads and no browser starts.
    let (fake, host) = host(two_pages());
    for refused in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "about:config",
        "chrome://settings",
        "data:text/html,hi",
        "not-a-url",
        "",
    ] {
        let answer = host.open(refused, "", true).expect_err("refused");
        assert_eq!(
            answer.code, CODE_BROWSER_URL_REFUSED,
            "open({refused:?}) answered {}",
            answer.code
        );
    }
    assert!(
        !fake.took("Target.createTarget"),
        "the engine was asked to open a refused page"
    );
}

#[test]
fn an_admitted_address_creates_the_page_the_engine_names() {
    let (fake, host) = host(Vec::new());
    let raw = "https://example.com/a/../b";
    let admitted = host.guard(raw).expect("admitted");
    let opened = host.open(raw, "", true).expect("opened");
    assert_eq!(opened.id, "t1");
    assert_eq!(opened.target, "P1");
    assert!(opened.active);
    assert_eq!(
        text(&fake.asked("Target.createTarget")[0], "url"),
        admitted,
        "the guard's normalised address is what the browser is handed"
    );
    assert_eq!(host.tabs().len(), 1);
}

#[test]
fn about_blank_is_the_one_opaque_page_the_guard_admits() {
    let (fake, host) = host(Vec::new());
    let opened = host.open("about:blank", "", true).expect("opened");
    assert_eq!(opened.url, "about:blank");
    assert!(fake.took("Target.createTarget"));
}

#[test]
fn opening_an_existing_tab_navigates_it_instead_of_creating_a_page() {
    let (fake, host) = host(two_pages());
    // A label exists once a listing handed it out, which is what the window draws.
    assert_eq!(host.tabs().len(), 2);
    let opened = host
        .open("https://two.test/", "t2", false)
        .expect("navigated");
    assert_eq!(opened.id, "t2");
    assert!(!fake.took("Target.createTarget"), "a tab was reused");
    assert!(fake.took("Target.attachToTarget"));
    assert_eq!(
        text(&fake.asked("Page.navigate")[0], "url"),
        "https://two.test/"
    );
    assert!(opened.active);
}

#[test]
fn an_unqualified_open_loads_the_active_tab_rather_than_a_new_page() {
    let (fake, host) = host(two_pages());
    host.tabs();
    let opened = host
        .open("https://three.test/", "", false)
        .expect("the active tab");
    assert_eq!(opened.id, "t1", "the active page takes the address");
    assert!(
        !fake.took("Target.createTarget"),
        "an unqualified open made a second page"
    );
}

#[test]
fn an_unknown_tab_is_the_no_tab_identity_not_a_missing_engine() {
    let (_fake, host) = host(two_pages());
    host.tabs();
    for answer in [
        host.close_tab("t9").expect_err("no such tab"),
        host.switch("t9").expect_err("no such tab"),
        host.open("https://example.com", "t9", false)
            .expect_err("no such tab"),
    ] {
        assert_eq!(answer.code, CODE_BROWSER_NO_TAB, "{}", answer.detail);
    }
}

#[test]
fn closing_a_page_retires_its_label_and_reports_the_survivors() {
    let (fake, host) = host(two_pages());
    assert_eq!(host.tabs().len(), 2);
    let rest = host.close_tab("t1").expect("closed");
    assert_eq!(rest.len(), 1, "the answer is what remains: {rest:?}");
    assert_eq!(rest[0].id, "t2", "a retired label is not reused");
    assert!(rest[0].active, "the survivor becomes the active tab");
    assert!(fake.took("Target.closeTarget"));
    assert_eq!(host.tabs().len(), 1);
}

#[test]
fn a_refused_close_is_an_engine_failure_and_keeps_the_tab() {
    // Go `confirmTargetGone`: `success: false` alone is not proof the page survived,
    // so the target list decides — and a page the browser kept stays listed.
    let (fake, host) = host(two_pages());
    fake.refuse_close();
    host.tabs();
    let answer = host.close_tab("t1").expect_err("refused");
    assert_eq!(answer.code, CODE_BROWSER_ENGINE_FAILED);
    assert_eq!(host.tabs().len(), 2, "the refused page is still there");
}

#[test]
fn the_arms_without_a_page_driver_name_that_cause() {
    let (_fake, host) = host(two_pages());
    let answer = host.snapshot("t1", "e3").expect_err("unported");
    assert_eq!(answer.code, CODE_BROWSER_ENGINE_MISSING);
    assert!(
        answer.detail.contains("page driver"),
        "the detail must say what is missing: {}",
        answer.detail
    );
    for unported in [
        host.act("t1", Vec::new()).expect_err("unported").code,
        host.refresh("t1").expect_err("unported").code,
        host.screenshot("t1").expect_err("unported").code,
        host.logs("t1").expect_err("unported").code,
        host.requests("t1").expect_err("unported").code,
    ] {
        assert_eq!(unported, CODE_BROWSER_ENGINE_MISSING);
    }
}

#[test]
fn a_host_that_never_reached_an_engine_lists_nothing_and_launches_nothing() {
    // The pooled arm is the production one: a listing is no reason to start a
    // browser, and a refused address is neither.
    let host = EngineBrowserHost::pooled(
        Arc::new(Pool::new()),
        LaunchSpec {
            executable: "__no_such_browser__".to_owned(),
            ..SPEC
        },
        vec![WS.to_owned()],
    );
    assert_eq!(host.tabs(), Vec::new(), "an unreached engine is no tabs");
    let answer = host
        .open("javascript:alert(1)", "", true)
        .expect_err("refused");
    assert_eq!(answer.code, CODE_BROWSER_URL_REFUSED);
}

#[test]
fn an_engine_that_stopped_answering_is_an_engine_failure() {
    let fake = Fake::new(two_pages());
    let engine = attach_endpoint(&SPEC, FakeEndpoint::over(&fake)).expect("attached");
    let host = EngineBrowserHost::attached(Arc::clone(&engine), vec![WS.to_owned()]);
    let _ = engine.close();
    until("the connection reports itself closed", || !engine.alive());
    let answer = host
        .open("https://example.com", "", true)
        .expect_err("gone");
    assert_eq!(answer.code, CODE_BROWSER_ENGINE_FAILED);
    assert_eq!(host.tabs(), Vec::new(), "a dead engine lists nothing");
}

#[test]
fn the_seam_the_mount_answers_through_reports_the_hosts_pages() {
    // `tabs_snapshot` / `open_page` are what the routes call; a bound host answers
    // with the engine's pages and an unbound one keeps Go's own refusals.
    let (_fake, host) = host(two_pages());
    let bound: Arc<dyn BrowserHost> = Arc::new(host);
    let tabs = reasonix_tools::builtin::browser::tabs_snapshot(Some(&bound));
    assert_eq!(tabs.len(), 2);
    assert_eq!(
        reasonix_tools::builtin::browser::tabs_snapshot(None),
        Vec::new()
    );
    let unbound = reasonix_tools::builtin::browser::open_page(None, "https://x.test", "", true)
        .expect_err("unbound");
    assert_eq!(unbound.code, "browser.open_failed");
    assert_eq!(unbound.detail, "this session has no browser");
    let closed = reasonix_tools::builtin::browser::close_page(None, "t1").expect_err("unbound");
    assert_eq!(closed.code, "browser.no_session");
}
