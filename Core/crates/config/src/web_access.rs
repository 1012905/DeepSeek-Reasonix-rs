//! The `[tools]` web-access destinations and the two checks a saved list or
//! address must pass (web_access_settings.go). Every field is user file only:
//! a project file cannot choose a destination or agree to a charge.

use crate::mutator::MutatorError;
use crate::urlparts;

/// The destinations a web backend list may name. A name outside these cannot be
/// built, so a saved list never carries one the next session would refuse.
pub const WEB_BACKEND_LOCAL: &str = "local";
pub const WEB_BACKEND_SEARXNG: &str = "searxng";
pub const WEB_BACKEND_DEEPSEEK_API: &str = "deepseek_api";

/// `KnownSearchBackends` (web_access_settings.go:46).
pub const KNOWN_SEARCH_BACKENDS: [&str; 2] = [WEB_BACKEND_SEARXNG, WEB_BACKEND_DEEPSEEK_API];

/// `KnownFetchBackends` (web_access_settings.go:49).
pub const KNOWN_FETCH_BACKENDS: [&str; 2] = [WEB_BACKEND_LOCAL, WEB_BACKEND_DEEPSEEK_API];

/// `PaidWebBackends` (web_access_settings.go:53): the only names a paid-allowed
/// list can hold.
pub const PAID_WEB_BACKENDS: [&str; 1] = [WEB_BACKEND_DEEPSEEK_API];

/// `ValidateSearxngURL` (web_access_settings.go:60): an http(s) origin with an
/// optional path prefix and nothing that could redirect a query elsewhere.
pub fn validate_searxng_url(raw: &str) -> Result<(), MutatorError> {
    let url = urlparts::parse(raw);
    let http = url.scheme == "http" || url.scheme == "https";
    if http && !url.host.is_empty() && !url.has_user && !url.has_query && !url.has_fragment {
        return Ok(());
    }
    Err(MutatorError::BadSearxngUrl)
}

/// `NormalizeWebBackends` (web_access_settings.go:77): drops repeats, keeps
/// order, and refuses any name outside `allowed`. An empty list is valid.
pub fn normalize_web_backends(
    list: &[String],
    allowed: &[&str],
) -> Result<Vec<String>, MutatorError> {
    let mut out = Vec::with_capacity(list.len());
    for name in list {
        let name = name.trim();
        if !allowed.contains(&name) {
            return Err(MutatorError::WebBackendUnknown {
                name: name.to_owned(),
            });
        }
        if !out.iter().any(|existing| existing == name) {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_searxng_address_is_an_http_origin_and_nothing_else() {
        assert!(validate_searxng_url(" https://searx.example/search ").is_ok());
        assert!(validate_searxng_url("http://localhost:8888").is_ok());
        assert!(validate_searxng_url("https://user@example.com").is_err());
        assert!(validate_searxng_url("https://example.com?q=json").is_err());
        assert!(validate_searxng_url("https://example.com#x").is_err());
        assert!(validate_searxng_url("ftp://example.com").is_err());
        assert!(validate_searxng_url("not a url").is_err());
        let err = validate_searxng_url("gopher://x").unwrap_err();
        assert_eq!(err.ident(), "ErrBadSearxngURL");
        assert_eq!(
            err.to_string(),
            "searxng_url must be an http(s) address with a host, without credentials, query or fragment"
        );
    }

    #[test]
    fn backends_dedupe_keep_order_and_refuse_unknown() {
        let list = vec![
            " searxng ".to_owned(),
            "deepseek_api".to_owned(),
            "searxng".to_owned(),
        ];
        let out = normalize_web_backends(&list, &KNOWN_SEARCH_BACKENDS).unwrap();
        assert_eq!(out, vec!["searxng".to_owned(), "deepseek_api".to_owned()]);
        let err =
            normalize_web_backends(&["google".to_owned()], &KNOWN_SEARCH_BACKENDS).unwrap_err();
        assert_eq!(err.ident(), "UnknownWebBackendError");
        assert_eq!(err.to_string(), r#"unknown web backend "google""#);
        assert!(
            normalize_web_backends(&[], &PAID_WEB_BACKENDS)
                .unwrap()
                .is_empty()
        );
    }
}
