//! The title model's own provider (Go serve `title_provider.go`).
//!
//! A title is decoration on a navigation list, so it is dialed on its own
//! plain-chat client rather than the session's: one request, a handful of
//! output tokens, and none of the chat role's posture bytes. The client is
//! built from the config the frontend loads, which is why this machine lives
//! in the frontend crate — `reasonix-session` may reach the provider but not
//! the config that resolves a model reference to one.

use std::sync::Arc;

use reasonix_config::{Config, ProxyTarget, ProxyUrl};
use reasonix_contract::pricing::RateCard;
use reasonix_provider::port::Provider;

/// One resolved title backend and the card its calls are priced on (Go
/// `titleProviderState`). `label` is the `provider/model` identity the usage
/// event carries, exactly as Go names it.
pub(crate) struct TitleProvider {
    pub client: Arc<dyn Provider>,
    pub card: Option<RateCard>,
    pub label: String,
}

/// Go `initTitleProvider`, minus the process-global config load: the caller
/// hands it the config its own binding reads, so a stated home never resolves
/// a model against the live one.
///
/// `agent.title_model` names the model; with none declared the frontend falls
/// back to the config's default model, which is the reference every other
/// provider build in this kernel falls back to. Go's fallback is
/// `ResolveStartupChatModel`, which additionally passes over a default that
/// answers no chat — that chain has no Rust port yet, so a default that names
/// nothing configured leaves the machine without a provider and the route
/// answers `session.title_unavailable` rather than dialing something else.
///
/// Titles are deliberately plain chat: the effort fields are stripped and
/// thinking is disabled, because the short output budget is for the visible
/// title and not for hidden reasoning. Inheriting the role effort would spend
/// that budget on thought and return nothing.
pub(crate) fn title_provider(config: &Config) -> Option<TitleProvider> {
    let named = config.agent.title_model.trim();
    let reference = if named.is_empty() {
        config.default_model.trim()
    } else {
        named
    };
    if reference.is_empty() {
        tracing::debug!("serve: no title model and no default model is configured");
        return None;
    }
    let mut entry = config.resolve_model(reference)?;
    if !entry.configured(&entry.resolved_api_key) {
        tracing::warn!("serve: title model {reference:?} is not configured; skipping the call");
        return None;
    }
    entry.effort.clear();
    entry.default_effort.clear();
    entry.supported_efforts.clear();
    entry.thinking = "disabled".to_owned();
    let card = rate_card(&entry.price);
    let mut client_config =
        reasonix_provider::config::ClientConfig::new(&entry.name, &entry.base_url, &entry.model);
    client_config.api_key = entry.resolved_api_key.clone();
    client_config.key_env = entry.api_key_env.clone();
    client_config.thinking = entry.thinking.clone();
    client_config.reasoning_protocol = entry.reasoning_protocol.clone();
    client_config.headers = entry.headers.clone();
    client_config.vision = entry.vision;
    client_config.vision_detail = entry.vision_detail.clone();
    client_config.max_output_tokens = entry.max_output_tokens;
    client_config.idle_timeout_seconds = entry.idle_timeout_seconds.max(0) as u64;
    client_config.chat_url = entry.chat_url.clone();
    client_config.request_url = entry.request_url.clone();
    // The same routing decision the chat client takes: a proxy the graph
    // cannot build fails the build rather than going direct, so a machine on a
    // proxied network reports "no title model" instead of silently dialing out.
    let proxy = proxy_endpoint(config, &entry.base_url).map_err(|problem| {
        tracing::warn!("serve: title provider proxy is unusable: {problem}");
    });
    client_config.proxy = proxy.ok()?;
    let client = reasonix_provider::config::build_client(&client_config)
        .map_err(|err| tracing::warn!("serve: title provider cannot be built: {err}"))
        .ok()?;
    Some(TitleProvider {
        client: Arc::new(client),
        card,
        label: format!("{}/{}", entry.name, entry.model),
    })
}

/// The price book's card for an entry (Go `entry.Price`). A price with no rate
/// at all is not a price: the quote stays unpriced instead of claiming zero.
fn rate_card(price: &Option<reasonix_config::provider::Pricing>) -> Option<RateCard> {
    let price = price.as_ref()?;
    if price.cache_hit <= 0.0 && price.input <= 0.0 && price.output <= 0.0 {
        return None;
    }
    Some(RateCard {
        cache_hit: price.cache_hit,
        input: price.input,
        output: price.output,
        currency: crate::provider_meta::static_currency(&price.currency),
    })
}

/// The address a call is dialed through (Go
/// `boot.NewProviderWithProxy`). The config-side decision and the
/// provider-side endpoint type meet here because no crate below the frontends
/// is allowed to reach both `reasonix-config` and `reasonix-provider`.
pub(crate) fn proxy_endpoint(
    config: &Config,
    base_url: &str,
) -> Result<Option<reasonix_provider::ProxyEndpoint>, String> {
    let getenv = |name: &str| std::env::var(name).unwrap_or_default();
    let spec = config.network_proxy_spec();
    let url = spec
        .endpoint(ProxyTarget::from_url(base_url), &getenv)
        .map_err(|err| err.to_string())?;
    Ok(url.map(proxy_endpoint_of))
}

/// The one config-side-to-dialer-side spelling of a proxy address in this crate.
/// A second mapping of the four schemes would let the pane diagnose a route the
/// transport does not take.
pub(crate) fn proxy_endpoint_of(url: ProxyUrl) -> reasonix_provider::ProxyEndpoint {
    reasonix_provider::ProxyEndpoint {
        scheme: match url.scheme {
            reasonix_config::ProxyScheme::Http => reasonix_provider::ProxyScheme::Http,
            reasonix_config::ProxyScheme::Https => reasonix_provider::ProxyScheme::Https,
            reasonix_config::ProxyScheme::Socks5 => reasonix_provider::ProxyScheme::Socks5,
            reasonix_config::ProxyScheme::Socks5h => reasonix_provider::ProxyScheme::Socks5h,
        },
        host: url.host,
        port: url.port,
        username: url.username,
        password: url.password,
    }
}
