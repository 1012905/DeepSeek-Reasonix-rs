//! Background session cleanup (Go `session_sweep.go`
//! `BackgroundCleanupReconciler`).
//!
//! A first build must answer before it has examined every transcript, so the
//! pending-cleanup reconciliation runs off the boot path. The sweep is
//! best-effort: a failure is logged and retried by the next build. It runs
//! once per launch — no ticker, no periodic cadence, no stop signal; a task
//! left running at process exit is simply dropped.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use reasonix_state::sessionstore::cleanup_pending::reconcile_cleanup_pending;

fn in_flight() -> &'static Mutex<HashSet<PathBuf>> {
    static SET: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Reserve the sweep for `dir`. Returns false when one is already in flight.
fn reserve(dir: &Path) -> bool {
    in_flight()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(dir.to_path_buf())
}

/// Release the sweep reservation for `dir`.
fn release(dir: &Path) {
    let mut set = in_flight().lock().unwrap_or_else(|e| e.into_inner());
    set.remove(dir);
}

/// Runs the pending-cleanup reconciliation for `dir` off the boot path.
///
/// Returns immediately. A second call for the same directory while a sweep is
/// already in flight is dropped, matching the reference's in-flight map.
pub fn spawn_background_cleanup(dir: PathBuf) {
    if dir.as_os_str().is_empty() {
        return;
    }
    if !reserve(&dir) {
        return;
    }
    let sweep_dir = dir.clone();
    tokio::spawn(async move {
        let blocking = tokio::task::spawn_blocking(move || {
            reconcile_cleanup_pending(&sweep_dir.to_string_lossy(), None)
        });
        match blocking.await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(%err, "serve: session cleanup sweep incomplete"),
            Err(err) => tracing::warn!(%err, "serve: session cleanup sweep panicked"),
        }
        release(&dir);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_second_start_is_dropped_while_one_is_in_flight() {
        let dir = PathBuf::from("tmp/sweep-dedup");
        assert!(reserve(&dir));
        assert!(!reserve(&dir));
        release(&dir);
        assert!(reserve(&dir));
        release(&dir);
    }

    #[test]
    fn an_empty_session_dir_reconciles_without_an_error() {
        let dir = crate::test_support::tempdir();
        assert!(reconcile_cleanup_pending(&dir.path().to_string_lossy(), None).is_ok());
    }
}
