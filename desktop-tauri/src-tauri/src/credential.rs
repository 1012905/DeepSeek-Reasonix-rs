// The launch credential as a cookie (docs/contracts/host.md §7.2).
//
// The kernel's gate answers every request without the credential with 403, and
// the cookie belongs to the host rather than to the port, so anything that
// removes it leaves the window refused until a relaunch. The shell holds the
// token, so it puts the cookie back.
use crate::client::TOKEN_COOKIE;
use crate::logs::Logs;
use std::sync::Arc;

/// How often the jar is read for the credential's removal. The webview offers
/// no change event for a cookie, so a beat is what the shell has instead.
const WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// The cookie the kernel's gate reads.
pub fn cookie(token: &str) -> cookie::Cookie<'static> {
    // HttpOnly because nothing in the page reads it, Strict because no
    // cross-site navigation needs it, no expiry so it dies with this launch.
    cookie::Cookie::build((TOKEN_COOKIE, token.to_string()))
        .domain("127.0.0.1")
        .path("/")
        .http_only(true)
        .secure(false)
        .same_site(cookie::SameSite::Strict)
        .build()
}

/// Whether the jar still holds this launch's credential.
///
/// The jar can lose it without saying so: a network service restart drops
/// session cookies without announcing a removal, and a page that clears
/// cookies for 127.0.0.1 takes it out from under the gate.
pub fn held_by(jar: &[cookie::Cookie<'_>], token: &str) -> bool {
    jar.iter()
        .any(|held| held.name() == TOKEN_COOKIE && held.value() == token)
}

/// Whether the jar holds a credential at all, this launch's or another.
pub fn present(jar: &[cookie::Cookie<'_>]) -> bool {
    jar.iter().any(|held| held.name() == TOKEN_COOKIE)
}

/// Why the cookie was put back, for the shell's log.
pub fn restore_reason(jar: &[cookie::Cookie<'_>], token: &str) -> &'static str {
    if !present(jar) {
        "missing"
    } else if !held_by(jar, token) {
        "differs from this launch's"
    } else {
        "held"
    }
}

/// Puts the credential back into the webview's jar.
///
/// The jar can lose it without saying so: a network service restart drops
/// session cookies without announcing a removal, and a page that clears
/// cookies for 127.0.0.1 takes it out from under the gate. The shell holds
/// the token, so it puts the cookie back.
pub fn restore<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    origin: &str,
    token: &str,
    log: &dyn Fn(&str),
) -> bool {
    let Ok(url) = origin.parse::<tauri::Url>() else {
        return false;
    };
    // A jar that cannot be read is not a jar the credential was removed from.
    let Ok(jar) = window.cookies_for_url(url) else {
        return false;
    };
    let reason = restore_reason(&jar, token);
    if reason == "held" {
        return false;
    }
    log(&format!("credential cookie {reason}; restoring"));
    match window.set_cookie(cookie(token)) {
        Ok(()) => true,
        Err(err) => {
            log(&format!("credential cookie restore failed: {err}"));
            false
        }
    }
}

/// Watches the jar for the credential's removal and puts it back.
pub fn watch<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    origin: String,
    token: String,
    log: Arc<Logs>,
) {
    use tauri::Manager;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(WATCH_INTERVAL);
            let Some(window) = app.get_webview_window(crate::boot::MAIN) else {
                return;
            };
            restore(&window, &origin, &token, &|line| log.line(line));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(entries: &[(&str, &str)]) -> Vec<cookie::Cookie<'static>> {
        entries
            .iter()
            .map(|(name, value)| {
                cookie::Cookie::build(((*name).to_string(), (*value).to_string()))
                    .path("/")
                    .build()
            })
            .collect()
    }

    #[test]
    fn the_cookie_is_the_one_the_gate_reads() {
        let made = cookie("tkn");
        assert_eq!(made.name(), TOKEN_COOKIE);
        assert_eq!(made.value(), "tkn");
        assert_eq!(made.domain(), Some("127.0.0.1"));
        assert_eq!(made.path(), Some("/"));
        assert_eq!(made.http_only(), Some(true));
        assert_eq!(made.same_site(), Some(cookie::SameSite::Strict));
        assert_eq!(made.secure(), Some(false));
        assert!(made.expires().is_none() && made.max_age().is_none());
    }

    #[test]
    fn a_held_credential_is_recognised() {
        let held = jar(&[(TOKEN_COOKIE, "tkn")]);
        assert!(held_by(&held, "tkn"));
        assert!(present(&held));
        assert_eq!(restore_reason(&held, "tkn"), "held");
    }

    #[test]
    fn a_missing_credential_is_named_as_missing() {
        let empty: Vec<cookie::Cookie<'static>> = Vec::new();
        assert!(!held_by(&empty, "tkn"));
        assert!(!present(&empty));
        assert_eq!(restore_reason(&empty, "tkn"), "missing");
    }

    #[test]
    fn a_credential_of_another_launch_is_not_this_one() {
        let other = jar(&[(TOKEN_COOKIE, "old")]);
        assert!(present(&other));
        assert!(!held_by(&other, "tkn"));
        assert_eq!(restore_reason(&other, "tkn"), "differs from this launch's");
    }

    #[test]
    fn another_cookie_does_not_count_as_the_credential() {
        let other = jar(&[("theme", "dark")]);
        assert!(!present(&other));
        assert_eq!(restore_reason(&other, "tkn"), "missing");
    }
}
