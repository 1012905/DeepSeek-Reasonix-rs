//! The session's browser host (Go `internal/platform/browser.Session`), the holder for
//! [`crate::seams::BrowserHostPort`] and the production implementor of
//! [`reasonix_tools::builtin::browser::BrowserHost`]. Every arm that has an engine behind
//! it reaches that engine through the navigation guard, so the tool path and the HTTP
//! path cannot disagree about what may be loaded.
//!
//! The ported half is the `Target` domain: which pages a browser holds, opening one,
//! activating one, releasing one. The page driver Go's remaining arms ride (`Page`,
//! `Runtime`, `Log`, `Network` and the element-ref table) is TOOL-031's recorded gap, so
//! those answer the seam's missing-driver identity instead of inventing a snapshot.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use reasonix_platform::browser::{
    BrowserError, Engine, LaunchCause, LaunchSpec, Pool,
    policy::{self, System},
};
use reasonix_tools::builtin::browser::{
    ActResult, BrowserFailure, BrowserHost, BrowserStep, CODE_BROWSER_ENGINE_FAILED,
    CODE_BROWSER_ENGINE_MISSING, CODE_BROWSER_NETWORK_PATH, CODE_BROWSER_NO_TAB,
    CODE_BROWSER_PROFILE_BUSY, CODE_BROWSER_URL_REFUSED, Changes, LogEntry, Request, Snapshot,
    TabInfo,
};

/// How long one `Target` command waits for its answer (Go's per-call context).
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Where this host's browser comes from.
enum Source {
    /// Start one pooled browser for this session's profile, on first write.
    Pooled(Arc<Pool>, LaunchSpec),
    /// Drive the engine the caller already reached, held in
    /// [`EngineBrowserHost::engine`].
    Attached,
}

/// One session's browser: the pages the engine holds, bounded by the navigation guard.
pub struct EngineBrowserHost {
    source: Source,
    /// Go `Session.cfg.Roots` — the only places a `file:` page may come from.
    roots: Vec<String>,
    /// The engine once one is reached (Go `Session.engine`). No read starts one.
    engine: Mutex<Option<Arc<Engine>>>,
    tabs: Mutex<TabTable>,
}

/// One page: the label the model calls it by and the engine's own target id.
struct Spot {
    id: String,
    target: String,
}

/// The tabs this session has seen, in the order it saw them (Go `Session.tabs`).
#[derive(Default)]
struct TabTable {
    spots: Vec<Spot>,
    /// The next `t{n}` label to mint.
    next: usize,
    /// Which tab an unqualified call lands on (Go `Session.active`).
    active: Option<String>,
}

impl TabTable {
    /// The label for a target, minted in first-seen order so a label is stable for
    /// as long as the page is, and dies with it.
    fn seen(&mut self, target: &str) -> String {
        if let Some(spot) = self.spots.iter().find(|spot| spot.target == target) {
            return spot.id.clone();
        }
        self.next += 1;
        let id = format!("t{}", self.next);
        self.spots.push(Spot {
            id: id.clone(),
            target: target.to_owned(),
        });
        id
    }

    /// The target behind a tab label. The empty label is the active tab, and a
    /// session with no active tab has no target.
    fn target_of(&self, tab: &str) -> Option<&str> {
        let wanted = if tab.is_empty() {
            self.active.as_deref()?
        } else {
            tab
        };
        self.spots
            .iter()
            .find(|spot| spot.id == wanted)
            .map(|spot| spot.target.as_str())
    }

    /// Retire a page, and move the active label to the last one left (Go
    /// `CloseTab`, which makes the most recently opened survivor active).
    fn forget(&mut self, target: &str) {
        let gone = self
            .spots
            .iter()
            .find(|spot| spot.target == target)
            .map(|spot| spot.id.clone());
        self.spots.retain(|spot| spot.target != target);
        if self.active.as_deref() == gone.as_deref() {
            self.active = self.spots.last().map(|spot| spot.id.clone());
        }
    }

    fn info(&self, target: &str, url: &str, title: &str) -> TabInfo {
        let spot = self.spots.iter().find(|spot| spot.target == target);
        let id = spot.map(|spot| spot.id.clone()).unwrap_or_default();
        TabInfo {
            id: id.clone(),
            target: target.to_owned(),
            url: url.to_owned(),
            title: title.to_owned(),
            active: self.active.as_deref() == Some(id.as_str()),
        }
    }
}

impl EngineBrowserHost {
    /// The production host: one pooled browser on `spec`'s profile, whose `file:`
    /// pages are bounded by `roots` (Go `browser.NewSession`).
    pub fn pooled(pool: Arc<Pool>, spec: LaunchSpec, roots: Vec<String>) -> Self {
        Self {
            source: Source::Pooled(pool, spec),
            roots,
            engine: Mutex::new(None),
            tabs: Mutex::new(TabTable::default()),
        }
    }

    /// A host driving an engine the caller reached — a browser a host attached, or a
    /// test's scripted one. Nothing here starts or ends a process.
    pub fn attached(engine: Arc<Engine>, roots: Vec<String>) -> Self {
        Self {
            source: Source::Attached,
            roots,
            engine: Mutex::new(Some(engine)),
            tabs: Mutex::new(TabTable::default()),
        }
    }

    /// The navigation bound, run before any engine is asked for anything (Go
    /// `Session.open` calls `checkURL` ahead of `ensureEngine`).
    pub fn guard(&self, raw: &str) -> Result<String, BrowserFailure> {
        policy::check_url(raw, &self.roots, &System).map_err(failure)
    }

    /// The engine, started on first need. A read never calls this: an unbound
    /// session answers from what it has seen, as Go's nil-controller arms do.
    fn engine(&self) -> Result<Arc<Engine>, BrowserFailure> {
        let mut held = lock(&self.engine);
        if let Some(engine) = held.as_ref().filter(|engine| engine.alive()) {
            return Ok(Arc::clone(engine));
        }
        match &self.source {
            Source::Attached => Err(closed_engine()),
            Source::Pooled(pool, spec) => match pool.acquire(spec) {
                Ok(engine) => {
                    *held = Some(Arc::clone(&engine));
                    Ok(engine)
                }
                Err(reason) => Err(failure(reason)),
            },
        }
    }

    /// One browser-level `Target` command.
    fn call(&self, method: &str, params: Value) -> Result<Value, BrowserFailure> {
        self.engine()?
            .conn()
            .call("", method, Some(&params), Some(COMMAND_TIMEOUT))
            .map_err(failure)
    }

    /// The browser's own page targets, each recorded so the label the model was
    /// given is the one it reads back.
    fn page_targets(&self) -> Result<Vec<TabInfo>, BrowserFailure> {
        let answered = self.call("Target.getTargets", json!({}))?;
        let empty = Vec::new();
        let targets: Vec<&Value> = answered
            .get("targetInfos")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .iter()
            .filter(|target| target.get("type").and_then(Value::as_str) == Some("page"))
            .collect();
        let mut tabs = lock(&self.tabs);
        for target in &targets {
            let label = tabs.seen(str_of(target, "targetId"));
            if tabs.active.is_none() {
                tabs.active = Some(label);
            }
        }
        Ok(targets
            .iter()
            .map(|target| {
                tabs.info(
                    str_of(target, "targetId"),
                    str_of(target, "url"),
                    str_of(target, "title"),
                )
            })
            .collect())
    }

    /// The engine's target behind a label, or the no-tab identity (Go `Session.tab`,
    /// which reads the session's table and nothing else: a label is only ever one a
    /// listing handed out).
    fn target(&self, tab: &str) -> Result<String, BrowserFailure> {
        lock(&self.tabs)
            .target_of(tab)
            .map(str::to_owned)
            .ok_or_else(|| no_tab(&format!("no tab {tab} in this session")))
    }

    /// A fresh page at an address the guard admitted (Go `Session.createTab`).
    fn create_page(&self, target: &str) -> Result<TabInfo, BrowserFailure> {
        let created = self.call("Target.createTarget", json!({ "url": target }))?;
        let created = created.get("targetId").and_then(Value::as_str);
        let Some(created) = created else {
            return Err(no_tab("the browser created no page"));
        };
        let mut tabs = lock(&self.tabs);
        let label = tabs.seen(created);
        tabs.active = Some(label);
        Ok(tabs.info(created, target, ""))
    }

    /// Loads an address in a page this session already named (Go `tab.navigate`,
    /// which reaches the `Page` domain through that page's own session).
    fn navigate(&self, known: &str, target: &str, tab: &str) -> Result<TabInfo, BrowserFailure> {
        let engine = self.engine()?;
        let session = engine
            .conn()
            .call(
                "",
                "Target.attachToTarget",
                Some(&json!({ "targetId": known, "flatten": true })),
                Some(COMMAND_TIMEOUT),
            )
            .map_err(failure)?;
        let session = str_of(&session, "sessionId").to_owned();
        engine
            .conn()
            .call(
                &session,
                "Page.navigate",
                Some(&json!({ "url": target })),
                Some(COMMAND_TIMEOUT),
            )
            .map_err(failure)?;
        {
            let mut tabs = lock(&self.tabs);
            let label = tabs.seen(known);
            tabs.active = Some(label);
        }
        Ok(self
            .page_targets()?
            .into_iter()
            .find(|info| info.target == known)
            .unwrap_or(TabInfo {
                id: tab.to_owned(),
                target: known.to_owned(),
                url: target.to_owned(),
                title: String::new(),
                active: true,
            }))
    }
}

impl BrowserHost for EngineBrowserHost {
    fn tabs(&self) -> Vec<TabInfo> {
        // A listing is no reason to start a browser, so an unreached engine answers
        // the empty table Go's nil controller answers.
        if lock(&self.engine).is_none() {
            return Vec::new();
        }
        self.page_targets().unwrap_or_default()
    }

    fn open(&self, url: &str, tab: &str, new_tab: bool) -> Result<TabInfo, BrowserFailure> {
        let target = self.guard(url)?;
        // Go `Session.open`: a fresh page when one is asked for, or when no tab
        // could take the address; a named tab that is not there is the no-tab identity.
        let known = if new_tab {
            None
        } else if tab.is_empty() {
            lock(&self.tabs).target_of("").map(str::to_owned)
        } else {
            Some(self.target(tab)?)
        };
        match known {
            Some(known) => self.navigate(&known, &target, tab),
            None => self.create_page(&target),
        }
    }

    fn switch(&self, tab: &str) -> Result<TabInfo, BrowserFailure> {
        let known = self.target(tab)?;
        self.call("Target.activateTarget", json!({ "targetId": known }))?;
        let found = self
            .page_targets()?
            .into_iter()
            .find(|info| info.target == known);
        let Some(info) = found else {
            return Err(no_tab("the page is gone"));
        };
        lock(&self.tabs).active = Some(info.id.clone());
        Ok(info)
    }

    fn close_tab(&self, tab: &str) -> Result<Vec<TabInfo>, BrowserFailure> {
        let known = self.target(tab)?;
        let asked = self.call("Target.closeTarget", json!({ "targetId": known }));
        let refused = match &asked {
            Ok(answered) => answered.get("success").and_then(Value::as_bool) == Some(false),
            Err(_) => true,
        };
        if !refused {
            lock(&self.tabs).forget(&known);
            return self.page_targets();
        }
        // Neither a `success: false` nor a protocol error proves the page survived;
        // the browser's own target list settles it (Go `confirmTargetGone`).
        let survivors = self.page_targets()?;
        if survivors.iter().any(|info| info.target == known) {
            return Err(match asked {
                Ok(_) => engine_failed(&format!("the browser refused to close tab {tab}")),
                Err(reason) => reason,
            });
        }
        lock(&self.tabs).forget(&known);
        Ok(survivors)
    }

    fn snapshot(&self, _tab: &str, _reference: &str) -> Result<Snapshot, BrowserFailure> {
        Err(missing_driver("the page snapshot"))
    }

    fn screenshot(&self, _tab: &str) -> Result<(String, TabInfo), BrowserFailure> {
        Err(missing_driver("the screenshot"))
    }

    fn logs(&self, _tab: &str) -> Result<(Vec<LogEntry>, TabInfo), BrowserFailure> {
        Err(missing_driver("the console log"))
    }

    fn requests(&self, _tab: &str) -> Result<(Vec<Request>, TabInfo), BrowserFailure> {
        Err(missing_driver("the network log"))
    }

    fn act(&self, _tab: &str, _steps: Vec<BrowserStep>) -> Result<ActResult, BrowserFailure> {
        Err(missing_driver("the input step driver"))
    }

    fn refresh(&self, _tab_id: &str) -> Result<(Snapshot, Changes), BrowserFailure> {
        Err(missing_driver("the page snapshot"))
    }
}

impl Drop for EngineBrowserHost {
    /// Hand a pooled browser back, which ends it when no other session holds it (Go
    /// `Session.Release`). An attached engine belongs to whoever opened it.
    fn drop(&mut self) {
        let mut held = lock(&self.engine);
        if let (Source::Pooled(pool, _), Some(engine)) = (&self.source, held.take()) {
            pool.release(&engine);
        }
    }
}

/// A CDP string field, empty when the browser did not send it (Go's zero values).
fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The identity a tab this session never saw carries (Go `CodeNoTab`), kept apart
/// from the missing-session answer a mount gives on its own.
fn no_tab(detail: &str) -> BrowserFailure {
    BrowserFailure {
        code: CODE_BROWSER_NO_TAB.to_owned(),
        detail: detail.to_owned(),
    }
}

/// The arm's own cause, named: the page driver is the part of the subsystem this
/// build has not ported, so the answer says so instead of stubbing a snapshot.
fn missing_driver(arm: &str) -> BrowserFailure {
    BrowserFailure {
        code: CODE_BROWSER_ENGINE_MISSING.to_owned(),
        detail: format!("{arm} needs the page driver, which this build has not ported"),
    }
}

/// Go `engineFailure`'s default arm: a browser that stopped answering, or refused an
/// input the way only an engine can, is an engine failure.
fn engine_failed(detail: &str) -> BrowserFailure {
    BrowserFailure {
        code: CODE_BROWSER_ENGINE_FAILED.to_owned(),
        detail: detail.to_owned(),
    }
}

/// Go `engineFailure`'s default arm: a browser that stopped answering is an engine
/// failure, and the caller restarts it by opening a page again.
fn closed_engine() -> BrowserFailure {
    engine_failed("the browser closed; open a page again to restart it")
}

/// Go `engineFailure`: a failure that already carries a browser code keeps it, and
/// one that does not is an engine that stopped answering.
fn failure(reason: BrowserError) -> BrowserFailure {
    let code = match &reason {
        BrowserError::UrlRefused { .. } => CODE_BROWSER_URL_REFUSED,
        BrowserError::NetworkPath { .. } => CODE_BROWSER_NETWORK_PATH,
        BrowserError::EngineFailed {
            cause: LaunchCause::ProfileBusy,
            ..
        } => CODE_BROWSER_PROFILE_BUSY,
        BrowserError::EngineMissing { .. } => CODE_BROWSER_ENGINE_MISSING,
        _ => CODE_BROWSER_ENGINE_FAILED,
    };
    BrowserFailure {
        code: code.to_owned(),
        detail: reason.to_string(),
    }
}

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}
