//! Ad-hoc target parsing (host.go's ParseTarget).
//!
//! A target is `[user@]host[:port]`; IPv6 literals use the bracketed form
//! `[::1]:22`, and a bare multi-colon literal is a host without a port.

use crate::error::TargetError;

/// One parsed target: login name, host literal, and the port when written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTarget {
    pub user: String,
    pub host: String,
    /// 0 when the target names no port.
    pub port: u16,
}

/// Splits `[user@]host[:port]`, matching the reference's `ParseTarget`.
pub fn parse_target(text: &str) -> Result<ParsedTarget, TargetError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(TargetError::Empty);
    }
    let (user, rest) = match text.rfind('@') {
        Some(at) => {
            let (user, rest) = (&text[..at], &text[at + 1..]);
            if user.is_empty() || rest.is_empty() {
                return Err(TargetError::Invalid(text.to_owned()));
            }
            (user.to_owned(), rest)
        }
        None => (String::new(), text),
    };
    let (host, port) = if rest.starts_with('[') {
        bracketed(rest, text)?
    } else {
        unbracketed(rest)?
    };
    if host.is_empty() {
        return Err(TargetError::EmptyHost(text.to_owned()));
    }
    Ok(ParsedTarget { user, host, port })
}

fn bracketed(rest: &str, original: &str) -> Result<(String, u16), TargetError> {
    let Some(end) = rest.find(']') else {
        return Err(TargetError::UnclosedBracket(original.to_owned()));
    };
    let host = rest[1..end].to_owned();
    let tail = &rest[end + 1..];
    if tail.is_empty() {
        return Ok((host, 0));
    }
    let Some(port) = tail.strip_prefix(':') else {
        return Err(TargetError::Invalid(original.to_owned()));
    };
    Ok((host, parse_port(port)?))
}

fn unbracketed(rest: &str) -> Result<(String, u16), TargetError> {
    match rest.rfind(':') {
        Some(at) if rest.matches(':').count() == 1 => {
            let port = parse_port(&rest[at + 1..])?;
            Ok((rest[..at].to_owned(), port))
        }
        // A bare IPv6 literal carries several colons and no port.
        _ => Ok((rest.to_owned(), 0)),
    }
}

fn parse_port(text: &str) -> Result<u16, TargetError> {
    match text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err(TargetError::Port(text.to_owned())),
    }
}

/// The `host:port` dial string, bracketing an IPv6 literal the way
/// `net.JoinHostPort` does.
pub fn join_host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

#[cfg(test)]
mod tests {
    use super::{ParsedTarget, TargetError, join_host_port, parse_target};

    fn target(user: &str, host: &str, port: u16) -> Result<ParsedTarget, TargetError> {
        Ok(ParsedTarget {
            user: user.to_owned(),
            host: host.to_owned(),
            port,
        })
    }

    #[test]
    fn a_target_is_user_host_and_an_optional_port() {
        assert_eq!(parse_target("host"), target("", "host", 0));
        assert_eq!(parse_target(" user@host "), target("user", "host", 0));
        assert_eq!(parse_target("user@host:2222"), target("user", "host", 2222));
        assert_eq!(parse_target("host:2222"), target("", "host", 2222));
    }

    #[test]
    fn ipv6_literals_take_the_bracketed_or_the_bare_form() {
        assert_eq!(parse_target("[::1]:22"), target("", "::1", 22));
        assert_eq!(parse_target("[::1]"), target("", "::1", 0));
        assert_eq!(parse_target("::1"), target("", "::1", 0));
        assert_eq!(
            parse_target("u@[2001:db8::1]:2202"),
            target("u", "2001:db8::1", 2202)
        );
    }

    #[test]
    fn malformed_targets_carry_their_own_identity() {
        assert_eq!(parse_target(""), Err(TargetError::Empty));
        assert_eq!(parse_target("   "), Err(TargetError::Empty));
        assert_eq!(
            parse_target("@host"),
            Err(TargetError::Invalid("@host".into()))
        );
        assert_eq!(
            parse_target("user@"),
            Err(TargetError::Invalid("user@".into()))
        );
        assert_eq!(
            parse_target("[::1:22"),
            Err(TargetError::UnclosedBracket("[::1:22".into()))
        );
        assert_eq!(
            parse_target("[::1]22"),
            Err(TargetError::Invalid("[::1]22".into()))
        );
        assert_eq!(parse_target("host:0"), Err(TargetError::Port("0".into())));
        assert_eq!(
            parse_target("host:99999"),
            Err(TargetError::Port("99999".into()))
        );
        assert_eq!(parse_target("host:x"), Err(TargetError::Port("x".into())));
    }

    #[test]
    fn the_last_at_sign_splits_the_login_not_the_first() {
        // A login may itself look like a host fragment; OpenSSH takes the last
        // `@` and so does this parser.
        assert_eq!(parse_target("a@b@host"), target("a@b", "host", 0));
    }

    #[test]
    fn a_dial_string_brackets_only_an_ipv6_literal() {
        assert_eq!(join_host_port("example.test", 22), "example.test:22");
        assert_eq!(join_host_port("::1", 22), "[::1]:22");
    }
}
