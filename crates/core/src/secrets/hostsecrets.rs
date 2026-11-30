//! Host secret path registration (reference:
//! internal/base/secrets/hostsecrets.go).
//!
//! A file this process reads a secret from — `serve --token-file`, say — is
//! outside every path list derived from the home directory, so the host has to
//! say which files those are. Registration is process-lifetime and additive:
//! a secret handed to one workspace must not become readable through another.

use std::sync::{Mutex, OnceLock};

use crate::filepath::abs_path;

fn registry() -> &'static Mutex<Vec<String>> {
    static PATHS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    PATHS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Record a file this process reads a secret from, so runtime sandboxes and
/// read tools deny it (Go `RegisterHostSecretPath`). Blank names are not a
/// path, and a name already registered is not added twice.
pub fn register_host_secret_path(path: &str) {
    let mut path = path.trim().to_owned();
    if path.is_empty() {
        return;
    }
    // Go keeps the trimmed spelling when Abs fails (no readable cwd); the
    // name is still a secret either way.
    if let Ok(abs) = abs_path(&path) {
        path = abs;
    }
    let mut guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    if !guard.contains(&path) {
        guard.push(path);
    }
}

/// Every path passed to `register_host_secret_path`, in registration order
/// (Go `HostSecretPaths`). A copy, so a caller cannot append to the registry.
pub fn host_secret_paths() -> Vec<String> {
    let guard = registry().lock().unwrap_or_else(|e| e.into_inner());
    guard.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registered_secret_is_listed_once() {
        let unique = format!("wave60-secret-{}.txt", std::process::id());
        register_host_secret_path(&unique);
        register_host_secret_path(&format!("  {unique}  "));
        register_host_secret_path(&unique);
        let after = host_secret_paths();
        let abs = abs_path(&unique).unwrap();
        assert_eq!(
            after.iter().filter(|p| **p == abs).count(),
            1,
            "the trimmed, absolutised spelling is the identity"
        );
    }

    #[test]
    fn a_relative_name_is_registered_absolute() {
        let unique = format!("wave60-relative-{}.txt", std::process::id());
        register_host_secret_path(&unique);
        let abs = abs_path(&unique).unwrap();
        assert!(
            crate::filepath::is_abs(&abs),
            "the registered spelling is absolute"
        );
        assert!(
            host_secret_paths().contains(&abs),
            "a relative name enters the registry resolved"
        );
        assert!(!host_secret_paths().contains(&unique));
    }

    #[test]
    fn a_blank_name_registers_nothing() {
        register_host_secret_path("   ");
        register_host_secret_path("");
        // The registry is process-wide and other cases append to it, so the
        // claim is about what a blank name may never become, not the length.
        assert!(
            host_secret_paths()
                .iter()
                .all(|path| !path.trim().is_empty()),
            "whitespace is not a path"
        );
    }

    #[test]
    fn the_listing_is_a_copy() {
        let unique = format!("wave60-copy-{}.txt", std::process::id());
        register_host_secret_path(&unique);
        let mut listing = host_secret_paths();
        listing.push(String::from("appended-by-the-caller"));
        assert!(!host_secret_paths().contains(&String::from("appended-by-the-caller")));
    }
}
