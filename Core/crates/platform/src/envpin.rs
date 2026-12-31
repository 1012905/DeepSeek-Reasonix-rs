//! The parent-process credential pin (CONFIG-020).
//!
//! The reference writes a just-saved credential into the process env so a
//! session built after the save resolves that name without a restart
//! (`credentials.go:456`), and unsets the name when the credential is removed
//! (`:352`). Its store path is the seam's only caller: loading never writes.

use std::sync::{Mutex, OnceLock};

/// Orders this seam's own writes. No credential edit lock exists in this
/// workspace, so the serialization lives with the mutation rather than with a
/// caller that may or may not hold one.
fn pin_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Records one credential assignment in the process env (Go: `os.Setenv`).
#[allow(unsafe_code)]
pub fn pin(name: &str, value: &str) {
    let _held = pin_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // SAFETY: the env is process-global, so a reader on another thread can be
    // mid-iteration; `pin_lock` orders this seam's writes against each other,
    // which is the whole guarantee — an unrelated `env::var` reader is not.
    unsafe { std::env::set_var(name, value) };
}

/// Drops one credential name from the process env (Go: `os.Unsetenv`).
#[allow(unsafe_code)]
pub fn unpin(name: &str) {
    let _held = pin_lock()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // SAFETY: same ordering as `pin`. Clearing a name this seam never wrote is
    // the reference's own behavior, so no prior read guards the call.
    unsafe { std::env::remove_var(name) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pinned_name_reads_back_and_an_unpinned_one_does_not() {
        // A name no production path declares, so the pin cannot shadow a real
        // credential slot while the suite runs.
        let name = "CONFIG020_SEAM_ROUNDTRIP";
        unpin(name);
        pin(name, "pinned-value");
        assert_eq!(std::env::var(name).ok().as_deref(), Some("pinned-value"));
        unpin(name);
        assert!(std::env::var(name).is_err());
    }

    #[test]
    fn an_unpin_of_an_absent_name_is_not_a_failure() {
        unpin("CONFIG020_SEAM_NEVER_PINNED");
        assert!(std::env::var("CONFIG020_SEAM_NEVER_PINNED").is_err());
    }
}
