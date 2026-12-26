//! The launch's one background-job table, published onto every runtime the host
//! builds (Go `boot.Options.Jobs`: `startSessionRuntime` constructs a manager
//! only when the host handed none over, `serve/workspace.go`'s build hands the
//! live controller's `JobManager()` to the replacement, and
//! `CloseHandingOffJobs` leaves that table running after the controller that
//! started the jobs is gone — so the table is host-wide, never per-runtime).
//!
//! Session owns the construction (`seams::JobTablePort::host_table`) because
//! ADR-0001 gives this crate no `reasonix-tools` edge; the lifetime stays the
//! composition root's, which is why the handle is taken once in `prepare` and
//! cloned forward instead of rebuilt per spec.

use reasonix_session::hub::RuntimeSpec;
use reasonix_session::seams::JobTablePort;

/// Publishes the launch's table onto one construction spec. `table` is the
/// handle this launch took, so every runtime opened from it reads and starts
/// jobs on the same rows; a spec this never touches keeps the runtime with no
/// table at all, which is what an unbound host answers with today.
pub fn publish_jobs(spec: &mut RuntimeSpec, table: &JobTablePort) {
    spec.jobs = table.clone();
}
