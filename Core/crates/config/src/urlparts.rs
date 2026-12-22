//! The URL-part checks `net/url` answers for the two outbound addresses config
//! judges: the OTLP collector and the user's SearXNG instance. Splitting is the
//! only job; each validator decides what it refuses.

/// The parts of `scheme://[user@]host[:port]/path?query#fragment` the two
/// address validators ask about, answered the way `url.Parse` answers them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UrlParts {
    pub scheme: String,
    /// Anything before the last `@` of the authority (url.Parse's User).
    pub has_user: bool,
    /// The lowercased host without its port; empty when the URL does not parse.
    pub host: String,
    /// An explicit `:port` on the authority.
    pub has_port: bool,
    /// A `?query` after the path — present even when empty (`ForceQuery`).
    pub has_query: bool,
    pub has_fragment: bool,
}

/// Parses the four checked parts. A URL with no scheme separator, or an empty
/// authority, parses with an empty host — the validators read that as invalid.
pub(crate) fn parse(raw: &str) -> UrlParts {
    let mut parts = UrlParts {
        scheme: String::new(),
        has_user: false,
        host: String::new(),
        has_port: false,
        has_query: false,
        has_fragment: false,
    };
    let raw = raw.trim();
    let Some((scheme, rest)) = raw.split_once("://") else {
        return parts;
    };
    parts.scheme = scheme.to_ascii_lowercase();
    let (before_fragment, _) = rest.split_once('#').map_or((rest, ""), |(a, b)| (a, b));
    parts.has_fragment = rest.contains('#');
    let (before_query, query) = match before_fragment.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (before_fragment, None),
    };
    // `?` at the very end is url.Parse's ForceQuery: an empty query that is
    // still one.
    parts.has_query = query.is_some() || before_fragment.ends_with('?');
    let authority = before_query.split('/').next().unwrap_or_default();
    match authority.rsplit_once('@') {
        Some((_, host)) => {
            parts.has_user = true;
            parts.host = host.to_owned();
        }
        None => parts.host = authority.to_owned(),
    }
    if parts.host.starts_with('[') {
        // An IPv6 authority carries its port after the closing bracket.
        if let Some((_, port)) = parts.host.split_once("]:") {
            parts.has_port = !port.is_empty();
        }
        parts.host = parts
            .host
            .trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or_default()
            .to_owned();
    } else if let Some((host, _port)) = parts.host.clone().split_once(':') {
        parts.has_port = true;
        parts.host = host.to_owned();
    }
    parts.host = parts.host.to_ascii_lowercase();
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_answer_what_the_validators_ask() {
        let parts = parse("http://localhost:4318");
        assert_eq!(parts.scheme, "http");
        assert!(!parts.has_user);
        assert_eq!(parts.host, "localhost");
        assert!(parts.has_port);

        let parts = parse("HTTPS://API.DeepSeek.COM/v1");
        assert_eq!(parts.scheme, "https");
        assert_eq!(parts.host, "api.deepseek.com");
        assert!(!parts.has_port);

        let parts = parse("https://user:secret@example.com?a=1#frag");
        assert!(parts.has_user);
        assert_eq!(parts.host, "example.com");
        assert!(parts.has_query);
        assert!(parts.has_fragment);

        let parts = parse("https://example.com?");
        assert!(parts.has_query, "a trailing ? is ForceQuery");

        let parts = parse("nonsense");
        assert_eq!(parts.scheme, "");
        assert_eq!(parts.host, "");

        let parts = parse("http://[::1]:4318/v1");
        assert_eq!(parts.host, "::1");
        assert!(parts.has_port);
    }
}
