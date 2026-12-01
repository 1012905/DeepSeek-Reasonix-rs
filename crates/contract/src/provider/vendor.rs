//! Vendor endpoint detection read from the base URL host (Go:
//! `internal/contract/provider/vendor.go`, `endpoint_anthropic.go`).
//!
//! The config layer needs the same host predicates the request layer uses, but
//! `reasonix-config` must not depend on `reasonix-provider`; the contract crate
//! is the shared home for host matching both layers read.

/// Lowercased host of a URL, without userinfo or port (Go: `url.Parse` +
/// `Hostname`). None when there is no scheme or no host.
pub fn url_host(url: &str) -> Option<String> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = authority.rsplit_once(':').map_or(authority, |(h, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() {
            h
        } else {
            authority
        }
    });
    if host.is_empty() {
        return None;
    }
    Some(host.to_ascii_lowercase())
}

/// Whether `base_url` is one of the canonical hosts or any subdomain of
/// `apex`, case-insensitively (Go: `matchVendorHost`). The bare apex is not an
/// API endpoint and does not match.
pub fn match_vendor_host(base_url: &str, apex: &str, canonical: &[&str]) -> bool {
    let Some(host) = url_host(base_url) else {
        return false;
    };
    canonical.iter().any(|c| host == *c) || host.ends_with(&format!(".{apex}"))
}

/// DeepSeek API: `api.deepseek.com` or any `*.deepseek.com` subdomain
/// (Go: `IsDeepSeekEndpoint`).
pub fn is_deepseek_endpoint(base_url: &str) -> bool {
    match_vendor_host(base_url, "deepseek.com", &["api.deepseek.com"])
}

/// MiniMax China or international endpoints, including subdomains (Go:
/// `IsMiniMaxEndpoint`).
pub fn is_minimax_endpoint(base_url: &str) -> bool {
    match_vendor_host(base_url, "minimaxi.com", &["api.minimaxi.com"])
        || match_vendor_host(base_url, "minimax.io", &["api.minimax.io"])
}

/// Zhipu GLM endpoints: `*.bigmodel.cn` or `*.z.ai` (Go: `IsZhipuEndpoint`).
pub fn is_zhipu_endpoint(base_url: &str) -> bool {
    match_vendor_host(base_url, "bigmodel.cn", &["open.bigmodel.cn"])
        || match_vendor_host(base_url, "z.ai", &["api.z.ai"])
}

/// Token Rhythm's official OpenAI-compatible gateway, exact host only (Go:
/// `IsTokenRhythmEndpoint`).
pub fn is_token_rhythm_endpoint(base_url: &str) -> bool {
    url_host(base_url).is_some_and(|host| host == "tokenrhythm.studio")
}

/// LongCat's OpenAI-compatible API (Go: `IsLongCatEndpoint`).
pub fn is_longcat_endpoint(base_url: &str) -> bool {
    match_vendor_host(base_url, "longcat.chat", &["api.longcat.chat"])
}

/// Hosted Ollama Cloud endpoint; local servers intentionally do not match
/// (Go: `IsOllamaCloudEndpoint`).
pub fn is_ollama_cloud_endpoint(base_url: &str) -> bool {
    match_vendor_host(base_url, "ollama.com", &["ollama.com"])
}

/// Anthropic's first-party API host (Go: `IsNativeAnthropic`). An unset base
/// URL is treated as first-party by the caller.
pub fn is_native_anthropic(base_url: &str) -> bool {
    url_host(base_url).is_some_and(|host| host == "api.anthropic.com")
}

/// Direct MiniMax-M3.1-Flash API model with always-on, tunable thinking
/// (Go: `IsMiniMaxFlash`).
pub fn is_minimax_flash(model: &str) -> bool {
    model.trim().eq_ignore_ascii_case("MiniMax-M3.1-Flash")
}

/// Supported MiniMax-Flash depth levels, ascending (Go: `MiniMaxFlashEfforts`).
pub const MINIMAX_FLASH_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimax_subdomains_match_but_the_bare_apex_does_not() {
        assert!(is_minimax_endpoint("https://api.minimaxi.com/v1"));
        assert!(is_minimax_endpoint("https://eu.minimaxi.com/v1"));
        assert!(!is_minimax_endpoint("https://minimaxi.com/v1"));
        assert!(!is_minimax_endpoint("https://api.minimax.example.com"));
        assert!(!is_minimax_endpoint(""));
    }

    #[test]
    fn zhipu_subdomains_match_but_the_bare_apex_does_not() {
        assert!(is_zhipu_endpoint("https://open.bigmodel.cn/api/paas/v4"));
        assert!(is_zhipu_endpoint("https://api.z.ai/api/paas/v4"));
        assert!(!is_zhipu_endpoint("https://bigmodel.cn/v1"));
        assert!(!is_zhipu_endpoint("https://z.ai"));
    }

    #[test]
    fn token_rhythm_matches_the_exact_host_only() {
        assert!(is_token_rhythm_endpoint("https://tokenrhythm.studio/v1"));
        assert!(!is_token_rhythm_endpoint("https://relay.example.com/v1"));
    }

    #[test]
    fn longcat_and_ollama_cloud_and_deepseek_match_by_host() {
        assert!(is_longcat_endpoint("https://api.longcat.chat/openai/v1"));
        assert!(!is_longcat_endpoint("https://longcat.chat/openai/v1"));
        assert!(is_ollama_cloud_endpoint("https://ollama.com/v1"));
        assert!(is_ollama_cloud_endpoint("https://api.ollama.com/v1"));
        assert!(!is_ollama_cloud_endpoint("http://127.0.0.1:11434/v1"));
        assert!(is_deepseek_endpoint("https://api.deepseek.com"));
        assert!(!is_deepseek_endpoint(
            "https://api.deepseek.com.evil.example"
        ));
    }

    #[test]
    fn native_anthropic_hosts_match() {
        assert!(is_native_anthropic("https://api.anthropic.com/v1"));
        assert!(!is_native_anthropic("https://gw.example.com"));
    }
}
