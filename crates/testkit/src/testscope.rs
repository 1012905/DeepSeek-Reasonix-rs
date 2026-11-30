//! The user-state home a test harness installed explicitly
//! (reference: internal/base/testscope).
//!
//! The scope is a stack: a nested installation is the effective one until it
//! is released, and the installation before it becomes effective again.

use std::sync::Mutex;

static HOMES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static HOME_SERIAL: Mutex<()> = Mutex::new(());

/// The turn-taking lock for the process-wide home and the environment that
/// points at it. It is one global, so it has one serialiser: a lock declared
/// beside each module's cases lets two modules mutate it at once.
pub fn serialise_home() -> std::sync::MutexGuard<'static, ()> {
    HOME_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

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

    #[test]
    fn no_scope_has_no_home() {
        let _guard = serialise_home();
        assert_eq!(home(), "");
    }

    #[test]
    fn an_installed_home_is_the_effective_one() {
        let _guard = serialise_home();
        let scope = install_home("/tmp/one");
        assert_eq!(home(), "/tmp/one");
        drop(scope);
        assert_eq!(home(), "");
    }

    #[test]
    fn nested_scopes_restore_in_reverse_order() {
        let _guard = serialise_home();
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
