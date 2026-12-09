//! Composition guards: pinned catalog contracts and private process state
//! (§31; Go `composition_contract.go`, `composition_process.go`).
//!
//! A composition session pins the first MCP tool catalog and refuses drift for
//! the rest of the session. One guard object is read at the three points §31
//! names — the binding, every catalog refresh, and every tool execution — so
//! what a refresh refuses is what the next call refuses. The guard is shared by
//! arc rather than copied, which is why its invalid state survives refreshes,
//! reconnects and backend replacements.
//!
//! §31 documents two outcomes, allow and block. There is no ask: a drifted
//! contract is not repairable inside the session ("this session cannot
//! continue"), and a pin whose expected contract disagrees is refused outright.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use reasonix_core::filepath;
use thiserror::Error;

/// Failure classes a composition guard or process-state root reports.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CompositionError {
    /// The state directory is missing, or the process path escapes its owner.
    #[error("invalid MCP process state directory")]
    InvalidStateDir,
    /// A walked directory is a symlink or not a real directory.
    #[error("MCP process state crosses a symbolic link")]
    Symlink,
    /// A filesystem operation failed; the raw os error is carried through.
    #[error("prepare process state directory: {0}")]
    Io(String),
    /// The named server is not connected, so it cannot be pinned.
    #[error("MCP {0} is not connected")]
    NotConnected(String),
    /// The live catalog fingerprint differs from the session binding.
    #[error("MCP {0} tool contract differs from the session binding")]
    ContractDiffers(String),
    /// The fingerprint changed between read and binding.
    #[error("MCP {0} tool contract changed while binding")]
    ChangedWhileBinding(String),
    /// A tool call is refused after the pinned contract went invalid.
    #[error("MCP {0} tool contract changed; this session cannot continue")]
    ContractChangedSession(String),
    /// Host sweep: any invalid guard reports its server this way.
    #[error("MCP {0} tool contract changed")]
    ContractChanged(String),
}

/// The point in a session's life where a composition guard runs (§31's three
/// call sites, in the order a session meets them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositionHook {
    /// The session binds the catalog it saw first (`PinCompositionTools`).
    Bind,
    /// A catalog refresh re-reads the server's tools
    /// (`checkCompositionContract`).
    Refresh,
    /// A `tools/call` would reach the server (`compositionContractError`).
    Execute,
}

impl CompositionHook {
    /// The stable name a host surface renders.
    pub fn as_str(self) -> &'static str {
        match self {
            CompositionHook::Bind => "bind",
            CompositionHook::Refresh => "refresh",
            CompositionHook::Execute => "execute",
        }
    }
}

/// Why a guard reached the decision it recorded. The codes are stable facts a
/// host may report; the error identity stays the frozen §31 sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompositionReason {
    /// The live fingerprint is the one the session pinned.
    MatchesBinding,
    /// The live fingerprint moved away from the session binding.
    DiffersFromBinding,
    /// The fingerprint moved between the read and the store.
    ChangedWhileBinding,
    /// The guard went invalid at an earlier hook; the session cannot continue.
    ChangedInSession,
}

impl CompositionReason {
    /// The stable code a host surface renders.
    pub fn code(self) -> &'static str {
        match self {
            CompositionReason::MatchesBinding => "matches_binding",
            CompositionReason::DiffersFromBinding => "differs_from_binding",
            CompositionReason::ChangedWhileBinding => "changed_while_binding",
            CompositionReason::ChangedInSession => "changed_in_session",
        }
    }

    /// Whether this reason is the block half of the decision.
    pub fn blocks(self) -> bool {
        !matches!(self, CompositionReason::MatchesBinding)
    }
}

/// What one guard run decided, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompositionRuling {
    hook: CompositionHook,
    reason: CompositionReason,
    error: Option<CompositionError>,
}

impl CompositionRuling {
    fn new(
        hook: CompositionHook,
        reason: CompositionReason,
        error: Option<CompositionError>,
    ) -> Self {
        Self {
            hook,
            reason,
            error,
        }
    }

    /// Which hook reached this ruling.
    pub fn hook(&self) -> CompositionHook {
        self.hook
    }

    /// Why it reached this ruling.
    pub fn reason(&self) -> CompositionReason {
        self.reason
    }

    /// The stable reason code (`matches_binding`, `differs_from_binding`,
    /// `changed_while_binding`, `changed_in_session`).
    pub fn reason_code(&self) -> &'static str {
        self.reason.code()
    }

    /// Whether the guard blocked at this hook.
    pub fn is_blocked(&self) -> bool {
        self.reason.blocks()
    }

    /// The typed refusal a blocked ruling carried.
    pub fn error(&self) -> Option<&CompositionError> {
        self.error.as_ref()
    }
}

/// Validates `process_state_dir` as exactly one local path element beneath
/// `<state_dir>/sessions`, creates the owner chain, and refuses symlinks and
/// non-directories (Go `CompositionProcessRoot`).
pub fn composition_process_root(
    state_dir: &str,
    process_state_dir: &str,
) -> Result<String, CompositionError> {
    if state_dir.trim().is_empty() {
        return Err(CompositionError::InvalidStateDir);
    }
    let sessions = filepath::join(&[state_dir, "sessions"]);
    let rel = filepath::rel(&sessions, process_state_dir)
        .map_err(|_| CompositionError::InvalidStateDir)?;
    if !is_local(&rel) || rel == "." || filepath::base(&rel) != rel {
        return Err(CompositionError::InvalidStateDir);
    }
    for dir in [state_dir, sessions.as_str(), process_state_dir] {
        std::fs::create_dir_all(dir).map_err(|e| CompositionError::Io(e.to_string()))?;
        let meta =
            std::fs::symlink_metadata(dir).map_err(|e| CompositionError::Io(e.to_string()))?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(CompositionError::Symlink);
        }
    }
    Ok(process_state_dir.to_owned())
}

/// `compositionTransportState`: a packaged server keeps its runtime state under a
/// `runtime` subdirectory; an unpackaged one keeps the root itself.
pub fn composition_transport_state(process_state_dir: &str, package: &str) -> String {
    if !process_state_dir.is_empty() && !package.is_empty() {
        filepath::join(&[process_state_dir, "runtime"])
    } else {
        process_state_dir.to_owned()
    }
}

/// Go `filepath.IsLocal`: no volume prefix, not absolute, first element not `..`.
fn is_local(path: &str) -> bool {
    if !filepath::volume_name(path).is_empty() {
        return false;
    }
    if filepath::is_abs(path) {
        return false;
    }
    let first = path.split(filepath::separator()).next().unwrap_or("");
    first != ".."
}

/// A pinned catalog contract for one server. The fingerprint is the catalog's
/// sha256 hex; `invalid` is set once a hook sees drift and is never cleared, so
/// a session that saw its contract move cannot continue.
#[derive(Debug)]
pub struct CompositionToolGuard {
    fingerprint: String,
    invalid: AtomicBool,
    checks: AtomicU64,
    last: Mutex<CompositionRuling>,
}

impl CompositionToolGuard {
    /// Stores the pinned fingerprint; the guard starts valid and its first
    /// ruling is the binding itself.
    pub fn new(fingerprint: String) -> Self {
        Self {
            fingerprint,
            invalid: AtomicBool::new(false),
            checks: AtomicU64::new(0),
            last: Mutex::new(CompositionRuling::new(
                CompositionHook::Bind,
                CompositionReason::MatchesBinding,
                None,
            )),
        }
    }

    /// The pinned catalog fingerprint hex.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Whether the pinned contract has gone invalid. Terminal: no later
    /// matching catalog repairs it.
    pub fn is_invalid(&self) -> bool {
        self.invalid.load(Ordering::SeqCst)
    }

    /// How many hooks have run against this guard.
    pub fn checks(&self) -> u64 {
        self.checks.load(Ordering::SeqCst)
    }

    /// The last decision any hook reached, for the ext-facing status surface.
    pub fn last_ruling(&self) -> CompositionRuling {
        self.last.lock().expect("ruling mutex").clone()
    }

    fn record(
        &self,
        hook: CompositionHook,
        reason: CompositionReason,
        error: Option<CompositionError>,
    ) -> CompositionRuling {
        self.checks.fetch_add(1, Ordering::SeqCst);
        let ruling = CompositionRuling::new(hook, reason, error);
        *self.last.lock().expect("ruling mutex") = ruling.clone();
        ruling
    }

    /// Runs `checkCompositionContract` against a refreshed fingerprint
    /// (the refresh hook): a mismatch marks the guard invalid and refuses with
    /// the differs sentence; a match leaves the guard as it stands, so one that
    /// already went invalid stays invalid.
    pub fn check(&self, name: &str, fingerprint: &str) -> Result<(), CompositionError> {
        if fingerprint != self.fingerprint {
            self.invalid.store(true, Ordering::SeqCst);
            let error = CompositionError::ContractDiffers(name.to_owned());
            self.record(
                CompositionHook::Refresh,
                CompositionReason::DiffersFromBinding,
                Some(error.clone()),
            );
            return Err(error);
        }
        self.record(
            CompositionHook::Refresh,
            CompositionReason::MatchesBinding,
            None,
        );
        Ok(())
    }

    /// Records a binding whose stored fingerprint was already stale
    /// (`changed while binding`). The guard is published and invalid: the
    /// session has no contract left to hold to.
    pub fn refuse_binding(&self, name: &str) -> CompositionError {
        self.invalid.store(true, Ordering::SeqCst);
        let error = CompositionError::ChangedWhileBinding(name.to_owned());
        self.record(
            CompositionHook::Bind,
            CompositionReason::ChangedWhileBinding,
            Some(error.clone()),
        );
        error
    }

    /// The per-client execution refusal (`compositionContractError`): an
    /// invalid guard refuses the call with the session sentence, a valid one
    /// passes and records that the binding still holds.
    pub fn execute(&self, name: &str) -> Result<(), CompositionError> {
        if self.is_invalid() {
            let error = CompositionError::ContractChangedSession(name.to_owned());
            self.record(
                CompositionHook::Execute,
                CompositionReason::ChangedInSession,
                Some(error.clone()),
            );
            return Err(error);
        }
        self.record(
            CompositionHook::Execute,
            CompositionReason::MatchesBinding,
            None,
        );
        Ok(())
    }

    /// The per-client execution refusal, as an option.
    pub fn session_error(&self, name: &str) -> Option<CompositionError> {
        self.execute(name).err()
    }
}

/// The host-side guard map: one guard per pinned server name
/// (`Host.compositionGuards`). Ordered by name so a sweep reports the same
/// server twice in a row.
#[derive(Debug, Default)]
pub struct CompositionGuardSet {
    guards: Mutex<BTreeMap<String, Arc<CompositionToolGuard>>>,
}

impl CompositionGuardSet {
    /// An empty set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Pins `name`'s current fingerprint. A non-empty `expected` that differs
    /// refuses the binding; the stored guard is returned for the client hook.
    pub fn pin(
        &self,
        name: &str,
        expected: &str,
        fingerprint: String,
    ) -> Result<Arc<CompositionToolGuard>, CompositionError> {
        if !expected.is_empty() && expected != fingerprint {
            return Err(CompositionError::ContractDiffers(name.to_owned()));
        }
        let guard = Arc::new(CompositionToolGuard::new(fingerprint));
        let mut guards = self.guards.lock().expect("guards mutex");
        guards.insert(name.to_owned(), guard.clone());
        Ok(guard)
    }

    /// Pins the catalog a live client holds (`Host.PinCompositionTools`).
    ///
    /// `read` answers the client's current catalog fingerprint. It runs once
    /// to bind and once after the guard is stored: a fingerprint that moved in
    /// between means the binding was already stale, so the guard is stored
    /// invalid and the pin refuses with `changed while binding`.
    pub fn pin_live<F>(
        &self,
        name: &str,
        expected: &str,
        read: F,
    ) -> Result<Arc<CompositionToolGuard>, CompositionError>
    where
        F: Fn() -> Option<String>,
    {
        let fingerprint = read().ok_or_else(|| CompositionError::NotConnected(name.to_owned()))?;
        let guard = self.pin(name, expected, fingerprint)?;
        if read().as_deref() != Some(guard.fingerprint()) {
            return Err(guard.refuse_binding(name));
        }
        Ok(guard)
    }

    /// Re-binds the stored guard on reconnect (`attachCompositionGuard`).
    pub fn attach(&self, name: &str) -> Option<Arc<CompositionToolGuard>> {
        self.guards.lock().expect("guards mutex").get(name).cloned()
    }

    /// The stored guard for one server.
    pub fn guard(&self, name: &str) -> Option<Arc<CompositionToolGuard>> {
        self.attach(name)
    }

    /// The last ruling any hook reached for `name`.
    pub fn ruling(&self, name: &str) -> Option<CompositionRuling> {
        self.attach(name).map(|guard| guard.last_ruling())
    }

    /// The servers whose guard went invalid, in name order.
    pub fn invalid_servers(&self) -> Vec<String> {
        self.guards
            .lock()
            .expect("guards mutex")
            .iter()
            .filter(|(_, guard)| guard.is_invalid())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Host sweep: reports the first invalid guard (`CompositionContractError`).
    pub fn contract_error(&self) -> Option<CompositionError> {
        self.invalid_servers()
            .into_iter()
            .next()
            .map(CompositionError::ContractChanged)
    }

    /// Drops every guard; a closed host holds no contract.
    pub fn clear(&self) {
        self.guards.lock().expect("guards mutex").clear();
    }

    /// How many servers are pinned.
    pub fn len(&self) -> usize {
        self.guards.lock().expect("guards mutex").len()
    }

    /// Whether nothing is pinned.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_symlink(target: &std::path::Path, link: &std::path::Path) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link)
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link)
        }
    }

    #[test]
    fn the_process_root_is_one_local_element_beneath_sessions() {
        let base = tempfile::tempdir().expect("temp dir");
        let base = base.path().to_str().expect("utf-8");

        for name in ["one", "two"] {
            let root = format!("{base}/sessions/{name}");
            let got = composition_process_root(base, &root).expect("accepted");
            assert_eq!(got, root);
        }

        for escaped in [
            base,
            &format!("{base}/sessions"),
            &format!("{base}/sessions/../outside"),
            &format!("{base}/sessions/nested/child"),
        ] {
            let err = composition_process_root(base, escaped).expect_err("refused");
            assert!(
                matches!(err, CompositionError::InvalidStateDir),
                "{escaped} = {err:?}"
            );
        }
    }

    #[test]
    fn a_symlink_owner_is_refused_without_touching_the_target() {
        let base = tempfile::tempdir().expect("base");
        let outside = tempfile::tempdir().expect("outside");
        let sessions = base.path().join("sessions");
        std::fs::create_dir_all(&sessions).expect("mkdir");
        let link = sessions.clone();
        let linked = make_symlink(outside.path(), &link);
        // On Windows without Developer Mode or admin, directory symlinks
        // cannot be created; skip rather than fail the environmental check.
        if linked.is_err() {
            return;
        }

        let err = composition_process_root(
            base.path().to_str().expect("utf-8"),
            &link.join("session").to_string_lossy(),
        )
        .expect_err("symlink refused");
        assert!(matches!(err, CompositionError::Symlink));
        assert!(
            std::fs::read_dir(outside.path())
                .expect("outside readable")
                .next()
                .is_none()
        );
    }

    #[test]
    fn packaged_state_appends_the_runtime_subdirectory() {
        assert_eq!(
            composition_transport_state("/state/sessions/one", "fixture"),
            filepath::join(&["/state/sessions/one", "runtime"])
        );
        assert_eq!(
            composition_transport_state("/state/sessions/one", ""),
            "/state/sessions/one"
        );
        assert_eq!(composition_transport_state("", "fixture"), "");
    }

    #[test]
    fn a_matching_refresh_leaves_a_valid_guard_valid() {
        let guard = CompositionToolGuard::new("abc".to_owned());
        guard.check("live", "abc").expect("matches");
        assert!(!guard.is_invalid());
        let ruling = guard.last_ruling();
        assert_eq!(ruling.hook(), CompositionHook::Refresh);
        assert_eq!(ruling.reason(), CompositionReason::MatchesBinding);
        assert_eq!(ruling.reason_code(), "matches_binding");
        assert!(!ruling.is_blocked());
        assert_eq!(guard.checks(), 1);
    }

    #[test]
    fn a_refreshed_changed_fingerprint_marks_the_guard_invalid() {
        let guard = CompositionToolGuard::new("abc".to_owned());
        let err = guard.check("live", "def").expect_err("drift refused");
        assert!(guard.is_invalid());
        assert_eq!(
            err.to_string(),
            "MCP live tool contract differs from the session binding"
        );
        assert_eq!(guard.last_ruling().reason_code(), "differs_from_binding");
        assert_eq!(
            guard
                .session_error("live")
                .expect("session refusal")
                .to_string(),
            "MCP live tool contract changed; this session cannot continue"
        );
    }

    #[test]
    fn a_guard_that_went_invalid_stays_invalid_across_a_matching_refresh() {
        let guard = CompositionToolGuard::new("abc".to_owned());
        guard.check("live", "def").expect_err("drift");
        guard
            .check("live", "abc")
            .expect("the pinned catalog is listed again");
        assert!(
            guard.is_invalid(),
            "the session saw its contract move; a later match does not repair it"
        );
        assert_eq!(
            guard
                .execute("live")
                .expect_err("still refused")
                .to_string(),
            "MCP live tool contract changed; this session cannot continue"
        );
        assert_eq!(guard.checks(), 3);
    }

    #[test]
    fn the_execution_hook_allows_a_valid_guard_and_blocks_an_invalid_one() {
        let guard = CompositionToolGuard::new("abc".to_owned());
        guard.execute("live").expect("nothing drifted");
        assert_eq!(guard.last_ruling().hook(), CompositionHook::Execute);
        assert_eq!(guard.last_ruling().reason_code(), "matches_binding");
        assert_eq!(guard.session_error("live"), None);

        guard.check("live", "def").expect_err("drift");
        let err = guard.execute("live").expect_err("refused");
        assert_eq!(
            err,
            CompositionError::ContractChangedSession("live".to_owned())
        );
        assert_eq!(guard.last_ruling().reason_code(), "changed_in_session");
    }

    #[test]
    fn the_hook_names_and_reason_codes_are_stable_vocabulary() {
        for (hook, code) in [
            (CompositionHook::Bind, "bind"),
            (CompositionHook::Refresh, "refresh"),
            (CompositionHook::Execute, "execute"),
        ] {
            assert_eq!(hook.as_str(), code);
        }
        for (reason, code) in [
            (CompositionReason::MatchesBinding, "matches_binding"),
            (
                CompositionReason::DiffersFromBinding,
                "differs_from_binding",
            ),
            (
                CompositionReason::ChangedWhileBinding,
                "changed_while_binding",
            ),
            (CompositionReason::ChangedInSession, "changed_in_session"),
        ] {
            assert_eq!(reason.code(), code);
            assert_eq!(reason.blocks(), reason != CompositionReason::MatchesBinding);
        }
    }

    #[test]
    fn a_pin_of_a_server_with_no_catalog_is_not_connected() {
        let set = CompositionGuardSet::new();
        let err = set
            .pin_live("live", "", || None)
            .expect_err("no catalog to pin");
        assert_eq!(err, CompositionError::NotConnected("live".to_owned()));
        assert!(set.attach("live").is_none(), "a refused pin stores nothing");
    }

    #[test]
    fn a_bind_that_sees_the_fingerprint_move_refuses_and_stores_it_invalid() {
        let set = CompositionGuardSet::new();
        let reads = std::sync::Mutex::new(std::collections::VecDeque::from([
            "abc".to_owned(),
            "def".to_owned(),
        ]));
        let err = set
            .pin_live("live", "", || {
                reads.lock().expect("reads mutex").pop_front()
            })
            .expect_err("moved while binding");
        assert_eq!(
            err.to_string(),
            "MCP live tool contract changed while binding"
        );
        let guard = set.attach("live").expect("the guard is kept, invalid");
        assert!(guard.is_invalid());
        assert_eq!(guard.fingerprint(), "abc");
        assert_eq!(guard.last_ruling().hook(), CompositionHook::Bind);
        assert_eq!(guard.last_ruling().reason_code(), "changed_while_binding");
    }

    #[test]
    fn a_pin_with_a_differing_expectation_is_refused_before_it_stores() {
        let set = CompositionGuardSet::new();
        let err = set
            .pin_live("live", "different", || Some("abc".to_owned()))
            .expect_err("expected drift");
        assert_eq!(
            err.to_string(),
            "MCP live tool contract differs from the session binding"
        );
        assert!(set.attach("live").is_none());
    }

    #[test]
    fn the_set_pins_reports_drift_and_attaches_on_reconnect() {
        let set = CompositionGuardSet::new();
        let guard = set.pin("live", "", "abc".to_owned()).expect("pinned");
        assert!(Arc::ptr_eq(&guard, &set.attach("live").expect("attached")));
        assert_eq!(set.len(), 1);

        let err = set
            .pin("live", "different", "abc".to_owned())
            .expect_err("expected drift");
        assert_eq!(
            err.to_string(),
            "MCP live tool contract differs from the session binding"
        );

        guard.check("live", "def").expect_err("drift");
        let sweep = set.contract_error().expect("sweep reports");
        assert_eq!(sweep.to_string(), "MCP live tool contract changed");
        assert_eq!(set.invalid_servers(), vec!["live".to_owned()]);
        assert_eq!(
            set.ruling("live").expect("ruling").reason_code(),
            "differs_from_binding"
        );

        set.clear();
        assert!(set.is_empty(), "a closed host holds no contract");
    }
}
