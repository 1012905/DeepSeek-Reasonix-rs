//! Network binding safety (Go `auth.go:696-718`): what a serve may bind to
//! with authentication off, and what it must say out loud when a plain-HTTP
//! listener still carries a credential.

use reasonix_config::serve::AuthMode;

/// Go `OpenBindRefusal`: why serve will not start with authentication off on an
/// address other machines can reach. `allow` is the operator saying they accept
/// that; an invalid mode is not this function's to judge — the gate built from
/// it refuses every request.
pub fn open_bind_refusal(mode: AuthMode, addr: &str, allow: bool) -> Option<String> {
    if mode != AuthMode::None || allow || crate::auth::is_loopback_host(addr) {
        return None;
    }
    Some(format!(
        "auth none on {addr} would let anyone on the network read sessions and history; \
         use --auth token or password, bind to 127.0.0.1, or pass --allow-open-network"
    ))
}

/// Go `PlainHTTPAuthWarning`: the empty string when there is nothing to say.
/// The listener may still be right for a trusted LAN or a reverse proxy, which
/// is why this is a warning the caller prints rather than a refusal.
pub fn plain_http_auth_warning(mode: AuthMode, addr: &str) -> String {
    if mode == AuthMode::Invalid || crate::auth::is_loopback_host(addr) {
        return String::new();
    }
    if mode == AuthMode::None {
        return "warning: serve is listening on non-loopback HTTP with authentication \
                disabled; anyone on this network can read sessions and history, and the \
                launch token that changes need crosses it in clear — bind to 127.0.0.1 \
                or set serve.auth_mode"
            .to_owned();
    }
    "warning: authenticated serve is listening on non-loopback HTTP; use HTTPS via a \
     trusted reverse proxy or bind to 127.0.0.1 for local-only access"
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_config::serve::AuthMode;

    #[test]
    fn auth_none_off_loopback_is_refused_with_the_sentence_naming_the_fix() {
        let refusal = open_bind_refusal(AuthMode::None, "0.0.0.0:41234", false)
            .expect("an open bind is refused");
        assert_eq!(
            refusal,
            "auth none on 0.0.0.0:41234 would let anyone on the network read sessions and \
             history; use --auth token or password, bind to 127.0.0.1, or pass \
             --allow-open-network"
        );
        // The operator's yes, any authenticated mode, and a loopback bind are
        // the four ways this stays silent.
        assert_eq!(open_bind_refusal(AuthMode::None, "0.0.0.0:1", true), None);
        assert_eq!(open_bind_refusal(AuthMode::Token, "0.0.0.0:1", false), None);
        assert_eq!(
            open_bind_refusal(AuthMode::Password, "0.0.0.0:1", false),
            None
        );
        assert_eq!(
            open_bind_refusal(AuthMode::Invalid, "0.0.0.0:1", false),
            None
        );
        assert_eq!(
            open_bind_refusal(AuthMode::None, "127.0.0.1:41234", false),
            None
        );
        assert_eq!(
            open_bind_refusal(AuthMode::None, "localhost:41234", false),
            None
        );
        assert_eq!(
            open_bind_refusal(AuthMode::None, "[::1]:41234", false),
            None
        );
        // A hostless bind is the wildcard, so it is not the loopback one Go
        // stays silent about: OpenBindRefusal answers it, and only --allow
        // silences that.
        assert!(open_bind_refusal(AuthMode::None, ":8787", false).is_some());
        assert!(
            plain_http_auth_warning(AuthMode::Token, ":8787").contains("non-loopback HTTP"),
            "a wildcard bind is not loopback"
        );
    }

    #[test]
    fn the_two_plain_http_warnings_name_the_risk_they_each_describe() {
        // Auth off: readable by anyone on the network, and the launch token
        // that changes things crosses in clear.
        assert_eq!(
            plain_http_auth_warning(AuthMode::None, "192.168.1.20:41234"),
            "warning: serve is listening on non-loopback HTTP with authentication disabled; \
             anyone on this network can read sessions and history, and the launch token that \
             changes need crosses it in clear — bind to 127.0.0.1 or set serve.auth_mode"
        );
        // Authenticated: the credential still rides plain HTTP.
        for mode in [AuthMode::Token, AuthMode::Password] {
            assert_eq!(
                plain_http_auth_warning(mode, "192.168.1.20:41234"),
                "warning: authenticated serve is listening on non-loopback HTTP; use HTTPS \
                 via a trusted reverse proxy or bind to 127.0.0.1 for local-only access"
            );
        }
        // Loopback needs neither, and an invalid mode says nothing about a
        // listener that will refuse every request.
        assert_eq!(plain_http_auth_warning(AuthMode::Token, "127.0.0.1:1"), "");
        assert_eq!(plain_http_auth_warning(AuthMode::None, "localhost:1"), "");
        assert_eq!(
            plain_http_auth_warning(AuthMode::Invalid, "192.168.1.20:1"),
            ""
        );
    }
}
