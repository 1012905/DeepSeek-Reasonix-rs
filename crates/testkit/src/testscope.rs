//! The user-state home a test harness installed explicitly
//! (reference: internal/base/testscope).
//!
//! The scope is a stack: a nested installation is the effective one until it
//! is released, and the installation before it becomes effective again.

use std::sync::Mutex;

static HOMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The installed user-state home, or an empty string outside a test scope.
pub fn home() -> String {
    let homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
    homes.last().cloned().unwrap_or_default()
}

/// Installs a user-state home and returns the scope that releases it.
pub fn install_home(home: impl Into<String>) -> HomeScope {
    let home = home.into();
    HOMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(home.clone());
    HomeScope { home }
}

/// The installed home a scope owns; releasing it restores the previous one.
#[derive(Debug)]
pub struct HomeScope {
    home: String,
}

impl Drop for HomeScope {
    fn drop(&mut self) {
        let mut homes = HOMES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = homes.iter().rposition(|home| home == &self.home) {
            homes.remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The installed home is process-wide, so the cases take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn no_scope_has_no_home() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(home(), "");
    }

    #[test]
    fn an_installed_home_is_the_effective_one() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let scope = install_home("/tmp/one");
        assert_eq!(home(), "/tmp/one");
        drop(scope);
        assert_eq!(home(), "");
    }

    #[test]
    fn nested_scopes_restore_in_reverse_order() {
        let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let outer = install_home("/tmp/outer");
        assert_eq!(home(), "/tmp/outer");
        let inner = install_home("/tmp/inner");
        assert_eq!(home(), "/tmp/inner");
        drop(inner);
        assert_eq!(home(), "/tmp/outer");
        drop(outer);
        assert_eq!(home(), "");
    }
}
