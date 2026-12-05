//! Target app launch and first health check.
//!
//! The bootstrap starts the installed target and confirms the process stays up
//! past a short grace period. A real in-app HTTP probe plugs in here once the
//! studio host exposes a stable health route; today the check is process
//! liveness, which is the boundary this lane can verify without that contract.

use std::path::Path;

use crate::cleanup::HealthState;

#[derive(Debug, thiserror::Error)]
#[error("target launch failed: {detail}")]
pub struct HealthError {
    pub detail: String,
}

/// Process boundary for the health probe, so the flow can be exercised
/// without spawning a real target app.
pub trait HealthProbe {
    fn check(&self, exe: &Path) -> Result<HealthState, HealthError>;
}

/// Real probe: spawns the target and confirms liveness past the grace period.
pub struct RealProbe;

impl HealthProbe for RealProbe {
    fn check(&self, exe: &Path) -> Result<HealthState, HealthError> {
        spawn_and_check(exe, 2000)
    }
}

/// Spawns the target executable and reports whether it stayed up.
#[cfg(windows)]
pub fn spawn_and_check(exe: &Path, grace_ms: u64) -> Result<HealthState, HealthError> {
    use std::time::Duration;
    let mut child = std::process::Command::new(exe)
        .spawn()
        .map_err(|err| HealthError {
            detail: err.to_string(),
        })?;
    std::thread::sleep(Duration::from_millis(grace_ms));
    match child.try_wait().map_err(|err| HealthError {
        detail: err.to_string(),
    })? {
        None => Ok(HealthState::Launched),
        Some(status) if status.success() => Ok(HealthState::Launched),
        Some(_) => Ok(HealthState::Failed),
    }
}

#[cfg(not(windows))]
pub fn spawn_and_check(_exe: &Path, _grace_ms: u64) -> Result<HealthState, HealthError> {
    Err(HealthError {
        detail: "target launch is supported on Windows only".to_string(),
    })
}
