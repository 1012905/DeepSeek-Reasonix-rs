// The launch credential as a cookie (docs/contracts/host.md §7.2).
//
// The kernel's gate answers every request without the credential with 403, and
// the cookie belongs to the host rather than to the port, so anything that
// removes it leaves the window refused until a relaunch. The shell holds the
// token, so it puts the cookie back.
use crate::client::TOKEN_COOKIE;
use crate::logs::Logs;
use std::sync::Arc;

/// How often the credential is put back. The webview offers no change event
/// for a cookie, so a beat is what the shell has instead.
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

/// Puts the credential back into the webview's jar.
///
/// The jar can lose it without saying so: a network service restart drops
/// session cookies without announcing a removal, and a page that clears
/// cookies for 127.0.0.1 takes it out from under the gate.
///
/// The jar is never read to decide whether the credential has to go back.
/// Asking WebView2 for its cookies is a synchronous call that waits on a
/// message pump of its own, and the shell's main thread runs that pump and
/// never comes back out of it: every IPC answer the page is waiting for then
/// queues behind it, so the window's own controls — close among them — stop
/// answering while everything served over HTTP keeps working. Writing a cookie
/// is a plain message that never waits, so the beat re-asserts the credential
/// instead of asking whether it has to.
pub fn restore<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    token: &str,
    log: &dyn Fn(&str),
) -> bool {
    match window.set_cookie(cookie(token)) {
        Ok(()) => true,
        Err(err) => {
            log(&format!("credential cookie restore failed: {err}"));
            false
        }
    }
}

/// Puts the credential back on a beat.
pub fn watch<R: tauri::Runtime>(app: tauri::AppHandle<R>, token: String, log: Arc<Logs>) {
    use tauri::Manager;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(WATCH_INTERVAL);
            let Some(window) = app.get_webview_window(crate::boot::MAIN) else {
                return;
            };
            restore(&window, &token, &|line| log.line(line));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
