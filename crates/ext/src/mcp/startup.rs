//! Startup budget and failure shape (MCP-017).
//!
//! Oracle: `internal/ext/plugin/startup.go`, `internal/ext/plugin/deferred_spawn.go`.
//! The background handshake cap and the interactive wait budget are two
//! different clocks: the handshake may take the server override, the global
//! default, or the built-in 30s cap, while one tool call waits at most the
//! 5s start budget and then asks the model to retry.

use std::time::Duration;

use super::lifecycle::{Spec, StartupFailure};
use super::session::format_timeout;

/// Background cap on the real initialize + tools/list handshake.
pub const DEFAULT_BACKGROUND_STARTUP_TIMEOUT_MS: u64 = 30_000;

/// How long one interactive tool call waits for a shared background handshake.
pub const DEFAULT_STARTUP_WAIT_BUDGET_MS: u64 = 5_000;

/// Resolved handshake cap: the server override, the global default, then the
/// built-in background cap.
pub fn startup_timeout_ms(spec: &Spec) -> u64 {
    if spec.startup_timeout_ms > 0 {
        spec.startup_timeout_ms
    } else if spec.default_startup_timeout_ms > 0 {
        spec.default_startup_timeout_ms
    } else {
        DEFAULT_BACKGROUND_STARTUP_TIMEOUT_MS
    }
}

/// The interactive wait budget for a shared startup.
pub fn startup_wait_budget_ms() -> u64 {
    DEFAULT_STARTUP_WAIT_BUDGET_MS
}

/// Builds the recorded failure of a handshake that did not finish.
///
/// The stderr summary is a byte count, never subprocess output: the bytes are
/// somebody else's text and may carry credentials.
pub fn startup_failure(
    stage: &'static str,
    elapsed: Duration,
    stderr_bytes: usize,
    cause: impl Into<String>,
) -> StartupFailure {
    let stderr_summary = if stderr_bytes > 0 {
        format!("subprocess output omitted ({stderr_bytes} bytes)")
    } else {
        String::new()
    };
    StartupFailure {
        phase: stage,
        elapsed_ms: elapsed.as_millis() as u64,
        stderr_summary,
        detail: cause.into(),
    }
}

/// Formats an elapsed time the way the kernel reports a timeout: under a
/// millisecond the raw duration, otherwise the duration rounded to
/// milliseconds.
pub fn format_elapsed(elapsed: Duration) -> String {
    if elapsed < Duration::from_millis(1) {
        return format_timeout(elapsed);
    }
    let rounded = Duration::from_millis((elapsed.as_millis() as u64).max(1));
    format_timeout(rounded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_timeout_resolves_server_global_then_builtin() {
        let mut spec = Spec::new("m");
        assert_eq!(
            startup_timeout_ms(&spec),
            DEFAULT_BACKGROUND_STARTUP_TIMEOUT_MS
        );
        spec.default_startup_timeout_ms = 45_000;
        assert_eq!(startup_timeout_ms(&spec), 45_000);
        spec.startup_timeout_ms = 60_000;
        assert_eq!(startup_timeout_ms(&spec), 60_000);
    }

    #[test]
    fn wait_budget_is_shorter_than_the_background_cap() {
        assert_eq!(startup_wait_budget_ms(), DEFAULT_STARTUP_WAIT_BUDGET_MS);
        assert!(startup_wait_budget_ms() < DEFAULT_BACKGROUND_STARTUP_TIMEOUT_MS);
    }

    #[test]
    fn startup_failure_reports_a_byte_count_not_subprocess_output() {
        let failure = startup_failure("connect", Duration::from_millis(250), 42, "boom");
        assert_eq!(failure.phase, "connect");
        assert_eq!(failure.elapsed_ms, 250);
        assert_eq!(
            failure.stderr_summary,
            "subprocess output omitted (42 bytes)"
        );
        assert_eq!(failure.detail, "boom");
        let empty = startup_failure("connect", Duration::from_millis(1), 0, "boom");
        assert!(empty.stderr_summary.is_empty());
    }

    #[test]
    fn elapsed_formatting_rounds_to_milliseconds() {
        assert_eq!(format_elapsed(Duration::from_micros(500)), "500µs");
        assert_eq!(format_elapsed(Duration::from_millis(250)), "250ms");
        assert_eq!(format_elapsed(Duration::from_millis(1_500)), "1.5s");
    }
}
