//! Composition guards: pinned catalog contracts and private process state
//! (§31; Go `composition_contract.go`, `composition_process.go`).
//!
//! A composition session pins the first MCP tool catalog: later refresh or
//! reconnect must not publish a changed set. This slice owns the guard state,
//! the fingerprint comparison and the private-state confinement. The Host map
//! wiring, the per-client refresh hook and the tool-execution refusal ride the
//! live client assembly and stay a later slice.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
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
/// sha256 hex; `invalid` is set once a refresh or reconnect publishes drift.
#[derive(Debug)]
pub struct CompositionToolGuard {
    fingerprint: String,
    invalid: AtomicBool,
}

impl CompositionToolGuard {
    /// Stores the pinned fingerprint; the guard starts valid.
    pub fn new(fingerprint: String) -> Self {
        Self {
            fingerprint,
            invalid: AtomicBool::new(false),
        }
    }

    /// The pinned catalog fingerprint hex.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Whether the pinned contract has gone invalid.
    pub fn is_invalid(&self) -> bool {
        self.invalid.load(Ordering::SeqCst)
    }

    /// Runs `checkCompositionContract` against a refreshed fingerprint: a match
    /// clears the flag; a mismatch sets it and reports the drift refusal.
    pub fn check(&self, name: &str, fingerprint: &str) -> Result<(), CompositionError> {
        if fingerprint != self.fingerprint {
            self.invalid.store(true, Ordering::SeqCst);
            return Err(CompositionError::ContractDiffers(name.to_owned()));
        }
        self.invalid.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// The per-client execution refusal when the guard is invalid
    /// (`compositionContractError`).
    pub fn session_error(&self, name: &str) -> Option<CompositionError> {
        self.is_invalid()
            .then(|| CompositionError::ContractChangedSession(name.to_owned()))
    }
}

/// The host-side guard map: one guard per pinned server name
/// (`Host.compositionGuards`).
#[derive(Debug, Default)]
pub struct CompositionGuardSet {
    guards: Mutex<HashMap<String, Arc<CompositionToolGuard>>>,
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
        let mut guards = self.guards.lock().unwrap();
        guards.insert(name.to_owned(), guard.clone());
        Ok(guard)
    }

    /// Re-binds the stored guard on reconnect (`attachCompositionGuard`).
    pub fn attach(&self, name: &str) -> Option<Arc<CompositionToolGuard>> {
        self.guards.lock().unwrap().get(name).cloned()
    }

    /// Host sweep: reports the first invalid guard (`CompositionContractError`).
    pub fn contract_error(&self) -> Option<CompositionError> {
        let guards = self.guards.lock().unwrap();
        guards
            .iter()
            .find(|(_, g)| g.is_invalid())
            .map(|(name, _)| CompositionError::ContractChanged(name.to_owned()))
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
    fn a_refreshed_matching_fingerprint_clears_the_guard() {
        let guard = CompositionToolGuard::new("abc".to_owned());
        guard.check("live", "abc").expect("matches");
        assert!(!guard.is_invalid());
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
        assert_eq!(
            guard
                .session_error("live")
                .expect("session refusal")
                .to_string(),
            "MCP live tool contract changed; this session cannot continue"
        );
    }

    #[test]
    fn the_set_pins_reports_drift_and_attaches_on_reconnect() {
        let set = CompositionGuardSet::new();
        let guard = set.pin("live", "", "abc".to_owned()).expect("pinned");
        assert!(Arc::ptr_eq(&guard, &set.attach("live").expect("attached")));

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
    }
}
