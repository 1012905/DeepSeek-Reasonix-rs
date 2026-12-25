//! The launch-resolved web ports (Go `config.ResolveWebSearch` /
//! `ResolveFetchChain` + `builtin.NewLocalFetcher`): the outbound fetch host,
//! the `web_search` backend chain, and the `web_fetch` chain card, built once
//! from the facts the composition root read off the config. An unbound launch
//! (offline, or nothing configured) yields `None` on every port, which keeps
//! the tool layer answering today's seam refusals unchanged.

mod fetch;
mod image;
mod page;
mod search;

use std::sync::Arc;

use reasonix_provider::web::WebClient;
use reasonix_tools::abi::Tool;
use reasonix_tools::builtin::conditional::WebSearchProvider;
use reasonix_tools::builtin::web::WebHost;

pub use fetch::NetHost;

/// The live DeepSeek API the launch may bill web calls against (Go
/// `config.ResolveDeepSeekAPI`): an https origin at the official host with a
/// configured key, never a re-labelled mirror.
#[derive(Clone, Debug)]
pub struct DeepSeekApi {
    /// Scheme + authority only, e.g. `https://api.deepseek.com`.
    pub base_url: String,
    pub api_key: String,
}

/// The facts one launch resolves for the web surface.
#[derive(Clone, Debug, Default)]
pub struct WebInputs {
    /// `environment.offline = true` builds no port at all.
    pub offline: bool,
    /// Ordered `web_search_backends`; free names first, unknown ones skip.
    pub search_backends: Vec<String>,
    pub searxng_url: Option<String>,
    pub deepseek: Option<DeepSeekApi>,
    /// Paid search backends the user already agreed to be charged for.
    pub paid_search_allowed: Vec<String>,
    /// Ordered `web_fetch_backends` ("local", "deepseek_api").
    pub fetch_backends: Vec<String>,
    pub paid_fetch_allowed: Vec<String>,
    /// The workspace `import_web_image` saves receipts under.
    pub workspace_root: String,
}

/// The three ports the assembly binds. `Debug` reports presence only: a
/// backend arc must not leak into a frontend that logs the spec.
pub struct WebPorts {
    pub host: Option<Arc<dyn WebHost>>,
    pub search: Option<Arc<dyn WebSearchProvider>>,
    pub fetch: Option<Arc<dyn Tool>>,
}

impl Default for WebPorts {
    fn default() -> Self {
        Self {
            host: None,
            search: None,
            fetch: None,
        }
    }
}

impl Clone for WebPorts {
    fn clone(&self) -> Self {
        Self {
            host: self.host.clone(),
            search: self.search.clone(),
            fetch: self.fetch.clone(),
        }
    }
}

impl std::fmt::Debug for WebPorts {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WebPorts")
            .field("host", &self.host.is_some())
            .field("search", &self.search.is_some())
            .field("fetch", &self.fetch.is_some())
            .finish()
    }
}

/// Builds the ports from one launch's facts. Backends that cannot be built
/// from what the config named are skipped, as in Go's resolve step: an
/// unusable instance is not a broken runtime.
pub fn build(inputs: WebInputs) -> WebPorts {
    if inputs.offline {
        return WebPorts::default();
    }
    let client = Arc::new(WebClient::new(None));
    let host: Arc<dyn WebHost> = Arc::new(NetHost::new(
        Arc::clone(&client),
        inputs.workspace_root.clone(),
    ));
    let search = search::resolve(&inputs, Arc::clone(&client));
    let fetch = fetch::resolve_chain(&inputs, &host, Arc::clone(&client));
    WebPorts {
        host: Some(host),
        search,
        fetch,
    }
}
