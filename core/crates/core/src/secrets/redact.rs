//! Environment and diagnostic redaction (reference:
//! internal/base/secrets/redact.go, the pattern half).
//!
//! `Redact` is the explicit diagnostic, export and cleanup boundary; model
//! content, transcripts and job artifacts deliberately bypass it to keep the
//! byte-preserving behaviour that replay depends on. `RedactCredentials` is
//! the stronger scrub for anything leaving the host.

use regex::Regex;
use std::sync::LazyLock;

use super::redact_endpoint;

/// Go `redactedValue`.
pub const REDACTED: &str = "[redacted]";

static ENDPOINT_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[a-z][a-z0-9+.-]*://[^\s<>]+").unwrap());
static COOKIE_HEADER_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b((?:set-)?cookie)(\s*[:=]\s*)([^=;\s]+=[^;\s]*(?:;\s*[^=;\s]+(?:=[^;\s]*)?)*)",
    )
    .unwrap()
});
static COOKIE_PAIR_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([^=;\s]+)=([^;\s]*)").unwrap());
static BEARER_TOKEN_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bBearer\s+([A-Za-z0-9._~+/=-]{16,})").unwrap());
static OPENAI_KEY_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b((?:sk|rk)-(?:proj-)?[A-Za-z0-9_-]{12,})\b").unwrap());
static GITHUB_TOKEN_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,})\b").unwrap()
});
static SLACK_TOKEN_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(xox[baprs]-[A-Za-z0-9-]{16,})\b").unwrap());
static AWS_ACCESS_KEY_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(AKIA[0-9A-Z]{16}|ASIA[0-9A-Z]{16})\b").unwrap());
static JWT_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+)\b").unwrap()
});
// Through the final @ before a path or space, so a raw @ inside userinfo
// cannot leave a password suffix visible.
static URL_USER_INFO_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b([a-z][a-z0-9+.-]*://)([^/\s]+)@").unwrap());
// Collapses partially masked credentials and any visible prefix or suffix
// around the stars.
static MASKED_CREDENTIAL_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9._-]*\*{2,}[A-Za-z0-9._-]*").unwrap());
static CREDENTIAL_CONTEXT_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(api[ _-]?key|access[ _-]?key|secret|token|authorization|bearer|credential)s?\b(['"]?\s*[:=]?\s*['"]?)([A-Za-z0-9._~+/-]{12,})"#)
        .unwrap()
});
// The conservative fallback for opaque key-shaped runs: single-case,
// digit-free identifiers stay readable.
static CREDENTIAL_TOKEN_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z0-9_-]{16,}").unwrap());
static DIGIT_PATTERN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]").unwrap());

/// Mask a value so it is recognisable and unusable: nothing short of a whole
/// secret is kept, and a known key shape keeps its generation prefix.
pub fn mask(value: &str) -> String {
    let value = value.trim();
    let b = value.as_bytes();
    if b.is_empty() || b.len() <= 12 {
        return REDACTED.to_owned();
    }
    let head = if value.starts_with("sk-") || value.starts_with("rk-") {
        6
    } else {
        4
    };
    let tail = 4usize;
    if b.len() <= head + tail {
        return REDACTED.to_owned();
    }
    let mut out = String::with_capacity(b.len());
    out.push_str(&String::from_utf8_lossy(&b[..head]));
    out.push_str(&"*".repeat(b.len() - head - tail));
    out.push_str(&String::from_utf8_lossy(&b[b.len() - tail..]));
    out
}

/// The known-shape scrub for diagnostics, exports and cleanup (Go `Redact`).
pub fn redact(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let s = URL_USER_INFO_PATTERN
        .replace_all(s, |c: &regex::Captures| format!("{}{}@", &c[1], REDACTED));
    let s = redact_key_values(&s);
    let s = COOKIE_HEADER_PATTERN.replace_all(&s, |c: &regex::Captures| {
        if c.len() != 4 {
            return REDACTED.to_owned();
        }
        let masked = COOKIE_PAIR_PATTERN.replace_all(&c[3], |p: &regex::Captures| {
            format!("{}={}", &p[1], REDACTED)
        });
        format!("{}{}{}", &c[1], &c[2], masked)
    });
    let s = BEARER_TOKEN_PATTERN.replace_all(&s, |c: &regex::Captures| {
        let whole = c.get(0).map(|m| m.as_str()).unwrap_or_default();
        // The pattern is case-folded but the prefix strip is not, so a scheme
        // spelled otherwise loses the whole value rather than its head.
        let token = whole.strip_prefix("Bearer").unwrap_or(whole).trim();
        if token.len() == whole.len() {
            return format!("Bearer {REDACTED}");
        }
        format!("Bearer {}", mask(token))
    });
    let mut out = s.into_owned();
    for pattern in [
        &*OPENAI_KEY_PATTERN,
        &*GITHUB_TOKEN_PATTERN,
        &*SLACK_TOKEN_PATTERN,
        &*AWS_ACCESS_KEY_PATTERN,
        &*JWT_PATTERN,
    ] {
        out = pattern
            .replace_all(&out, |c: &regex::Captures| {
                mask(c.get(0).map(|m| m.as_str()).unwrap_or_default())
            })
            .into_owned();
    }
    out
}

/// The stronger scrub for anything leaving the host (Go `RedactCredentials`):
/// endpoints, known shapes, prose-form credentials, already-masked runs, and
/// opaque tokens that carry a digit or mixed case.
pub fn redact_credentials(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let s = ENDPOINT_PATTERN.replace_all(s, |c: &regex::Captures| {
        let found = c.get(0).map(|m| m.as_str()).unwrap_or_default();
        let trimmed = found.trim_end_matches([':', ',', '.', ')']);
        format!("{}{}", redact_endpoint(trimmed), &found[trimmed.len()..])
    });
    let s = redact(&s);
    let s = CREDENTIAL_CONTEXT_PATTERN
        .replace_all(&s, |c: &regex::Captures| format!("{}{}****", &c[1], &c[2]));
    let s = MASKED_CREDENTIAL_PATTERN.replace_all(&s, "****");
    CREDENTIAL_TOKEN_PATTERN
        .replace_all(&s, |c: &regex::Captures| {
            let token = c.get(0).map(|m| m.as_str()).unwrap_or_default();
            let mixed_case = token.to_lowercase() != token && token.to_uppercase() != token;
            if DIGIT_PATTERN.is_match(token) || mixed_case {
                String::from("****")
            } else {
                token.to_owned()
            }
        })
        .into_owned()
}

/// An error string safe for an external log or diagnostic boundary (Go
/// `RedactError`). A nil error is the empty string, not a sentence about nil.
pub fn redact_error(err: Option<&dyn std::error::Error>) -> String {
    match err {
        None => String::new(),
        Some(err) => redact_credentials(&err.to_string()),
    }
}

/// Mask every `key: value` / `key=value` pair whose key is credential-shaped,
/// skipping an authorization scheme word so the value after it is the masked
/// part (Go `redactKeyValues`).
fn redact_key_values(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut last = 0usize;
    let mut sep = 0usize;
    while sep < b.len() {
        if b[sep] != b':' && b[sep] != b'=' {
            sep += 1;
            continue;
        }
        let mut key_end = sep;
        while key_end > 0 && is_ascii_space(b[key_end - 1]) {
            key_end -= 1;
        }
        if key_end > 0 && (b[key_end - 1] == b'\'' || b[key_end - 1] == b'"') {
            key_end -= 1;
        }
        let mut key_start = key_end;
        while key_start > 0 && is_credential_key_byte(b[key_start - 1]) {
            key_start -= 1;
        }
        let key = &s[key_start..key_end];
        if !credential_text_key_sensitive(key) {
            sep += 1;
            continue;
        }

        let mut value_start = sep + 1;
        while value_start < b.len() && is_ascii_space(b[value_start]) {
            value_start += 1;
        }
        if value_start < b.len() && (b[value_start] == b'\'' || b[value_start] == b'"') {
            value_start += 1;
        }
        let scheme_start = value_start;
        while value_start < b.len() && is_credential_key_byte(b[value_start]) {
            value_start += 1;
        }
        if value_start < b.len()
            && is_ascii_space(b[value_start])
            && authorization_scheme(&s[scheme_start..value_start])
        {
            while value_start < b.len() && is_ascii_space(b[value_start]) {
                value_start += 1;
            }
            if value_start < b.len() && (b[value_start] == b'\'' || b[value_start] == b'"') {
                value_start += 1;
            }
        } else {
            value_start = scheme_start;
        }

        let mut value_end = value_start;
        while value_end < b.len()
            && !is_ascii_space(b[value_end])
            && b[value_end] != b'\''
            && b[value_end] != b'"'
            && b[value_end] != b','
            && b[value_end] != b';'
        {
            value_end += 1;
        }
        if value_end == value_start {
            sep += 1;
            continue;
        }
        out.push_str(&s[last..value_start]);
        let value = &s[value_start..value_end];
        if authorization_key(key) {
            out.push_str(REDACTED);
        } else if value == REDACTED || value.contains("**") {
            out.push_str(value);
        } else {
            out.push_str(&mask(value));
        }
        last = value_end;
        sep = value_end;
    }
    if last == 0 {
        return s.to_owned();
    }
    out.push_str(&s[last..]);
    out
}

fn is_credential_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.'
}

fn is_ascii_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

/// A key that names the whole credential value, so nothing of it is kept.
fn authorization_key(key: &str) -> bool {
    let upper = key.to_uppercase();
    upper == "AUTHORIZATION"
        || upper.ends_with("-AUTHORIZATION")
        || upper.ends_with("_AUTHORIZATION")
        || upper.ends_with(".AUTHORIZATION")
}

/// Cookie names belong to the header pass, which masks every pair value.
fn credential_text_key_sensitive(key: &str) -> bool {
    match key.to_lowercase().as_str() {
        "cookie" | "set-cookie" => false,
        _ => super::credential_key(key),
    }
}

fn authorization_scheme(s: &str) -> bool {
    matches!(
        s.to_lowercase().as_str(),
        "bearer" | "basic" | "digest" | "negotiate" | "ntlm" | "token" | "bot" | "apikey"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every expectation below is what the Go kernel produces for the same
    /// input, read from `internal/base/secrets` at the parity commit.
    #[test]
    fn mask_keeps_only_an_unusable_frame() {
        assert_eq!(mask("abcdefghijklmno"), "abcd*******lmno");
        assert_eq!(mask("RELAYkey1234567890"), "RELA**********7890");
        assert_eq!(
            mask("123456789012"),
            REDACTED,
            "at the limit nothing is kept"
        );
        assert_eq!(mask("1234567890123"), "1234*****0123");
        assert_eq!(mask("short12"), REDACTED);
        assert_eq!(mask(""), REDACTED);
        assert_eq!(mask("   "), REDACTED);
        assert_eq!(
            mask("sk-proj-abcdefghijklmnopqrstuvwx"),
            "sk-pro**********************uvwx",
            "a known key shape keeps its generation prefix"
        );
    }

    #[test]
    fn cookie_pairs_lose_every_value_and_flags_survive() {
        assert_eq!(
            redact("Cookie: sid=abc123; theme=dark; HttpOnly"),
            "Cookie: sid=[redacted]; theme=[redacted]; HttpOnly"
        );
        assert_eq!(
            redact("Set-Cookie: a=1; b=2; HttpOnly; Secure"),
            "Set-Cookie: a=[redacted]; b=[redacted]; HttpOnly; Secure"
        );
    }

    #[test]
    fn an_authorization_value_loses_the_whole_thing_past_the_scheme() {
        assert_eq!(
            redact("Authorization: Bearer abcdefghijklmnopqrstuvwxyz"),
            "Authorization: Bearer [redacted]"
        );
        assert_eq!(
            redact("authorization: Basic dXNlcjpzZWNyZXR2YWx1ZTEyMzQ1"),
            "authorization: Basic [redacted]"
        );
        assert_eq!(
            redact("authorization: Token abcdefghijklmnopqrst"),
            "authorization: Token [redacted]"
        );
    }

    #[test]
    fn userinfo_never_survives_a_diagnostic() {
        assert_eq!(
            redact("url=https://user:pass@api.example.com/v1"),
            "url=https://[redacted]@api.example.com/v1"
        );
        assert_eq!(
            redact("https://a@b@host/path"),
            "https://[redacted]@host/path",
            "the last @ wins so an inner one cannot leave a tail visible"
        );
    }

    #[test]
    fn known_key_shapes_are_masked() {
        let cases: [(&str, &str); 5] = [
            (
                "key sk-proj-abcdefghijklmnopqrstuvwx end",
                "key sk-pro**********************uvwx end",
            ),
            (
                "tok ghp_abcdefghijklmnopqrstuvwxy end",
                "tok ghp_*********************vwxy end",
            ),
            (
                "tok xoxb-123456789012-abcdefghijkl end",
                "tok xoxb**********************ijkl end",
            ),
            (
                "akid AKIAABCDEFGHIJKLMNOP end",
                "akid AKIA************MNOP end",
            ),
            (
                "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnopqrstuvwxyz end",
                "jwt eyJh*******************************************************************wxyz end",
            ),
        ];
        for (input, expected) in cases {
            assert_eq!(redact(input), expected);
        }
    }

    #[test]
    fn operational_text_passes_through() {
        assert_eq!(
            redact("PATH=/usr/bin HOME=/root"),
            "PATH=/usr/bin HOME=/root"
        );
        assert_eq!(
            redact("mysql -u root -pSuperSecretPassword123"),
            "mysql -u root -pSuperSecretPassword123"
        );
        assert_eq!(redact(""), "");
        assert_eq!(redact_credentials(""), "");
    }

    #[test]
    fn the_strong_scrub_stars_prose_and_partially_masked_runs() {
        assert_eq!(
            redact_credentials("token = abcdefghijklmnop1"),
            "token = ****",
            "a prose credential is starred, not framed"
        );
        assert_eq!(
            redact_credentials("prefix ****ae54 suffix"),
            "prefix **** suffix"
        );
        assert_eq!(redact_credentials("secret: AbcdEfghIjklmn"), "secret: ****");
        assert_eq!(redact_credentials("sk-proj-abcdefghijklmnopqrst"), "****");
        assert_eq!(
            redact_credentials("passphrase-abcdefghijklmnop"),
            "passphrase-abcdefghijklmnop",
            "a single-case digit-free identifier stays readable"
        );
    }

    #[test]
    fn the_strong_scrub_projects_endpoints_first() {
        assert_eq!(
            redact_credentials(
                "connect https://api.deepseek.com/v1?key=sk-abcdefghijklmnop failed"
            ),
            "connect https://api.deepseek.com/v1?key=%****%3E failed"
        );
        assert_eq!(
            redact_credentials("POST https://host/v1?access_token=abcdefghijklmnop&x=1"),
            "POST https://host/v1?access_token=%****&x=1"
        );
    }

    #[test]
    fn a_missing_error_redacts_to_nothing() {
        assert_eq!(redact_error(None), "");
        #[derive(Debug)]
        struct Bad(String);
        impl std::fmt::Display for Bad {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}", self.0)
            }
        }
        impl std::error::Error for Bad {}
        let err = Bad("dial failed for token=abcdefghijklmnop".to_owned());
        assert_eq!(
            redact_error(Some(&err)),
            "dial failed for token=****",
            "the message is scrubbed, and a nil error is not a sentence"
        );
    }
}
