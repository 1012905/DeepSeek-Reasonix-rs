//! The market browse pair (Go `internal/frontend/serve/market.go`): the pinned
//! community registry as the settings pane reads it, joined with what this machine
//! already holds of each package.
//!
//! Only the two reads are mounted. `/market/plan` and `/market/install` answer from
//! `market::Service` — plan computation, install application, version policy — and
//! this kernel has no producer for it, so mounting them would mean inventing the
//! state they report.
//!
//! Both reads ride the browse client, which is the one allowed to serve a marked
//! last good copy; the install read never does, and it has no route here.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use axum::Router;
use axum::extract::{Path as RoutePath, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};

use reasonix_ext::market::{
    CacheNote, Detail, MarketError, Package, Page, PluginProbe, Query as MarketQuery, Record,
    Version, installed_records,
};
use reasonix_ext::skill::install::is_content_digest;

use crate::refuse::{
    INTERNAL_FAILED, MARKET_BAD_RESPONSE, MARKET_BAD_SLUG, MARKET_FILTER_UNSUPPORTED,
    MARKET_NOT_FOUND, MARKET_UNREACHABLE, Reason, refuse_response,
};
use crate::router::{RouterState, method_not_allowed_response, write_json};

/// The browse read the pair answers from (Go `s.marketBrowse()`). The composition
/// root binds it: joining the config's proxy decision to the transport is that
/// layer's job, and a frontend that built its own way out would skip it.
pub trait MarketBrowse: Send + Sync + 'static {
    fn list(&self, query: &MarketQuery, refresh: bool) -> Result<Page, MarketError>;
    fn detail(&self, slug: &str, refresh: bool) -> Result<Detail, MarketError>;
}

pub(crate) fn market_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/market/packages",
            get(listed).fallback(method_not_allowed_response),
        )
        .route(
            "/market/packages/{handle}/{name}",
            get(described).fallback(method_not_allowed_response),
        )
}

/// What this machine holds of one package: the version it applied and the digest it
/// pinned (Go `serve.marketInstalled`). The ledger's row carries more than the pane
/// asks for, and more than the pane may key on.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct InstalledView {
    version: String,
    content_hash: String,
}

/// The listing page with each entry joined, in the shape the shell reads (Go
/// `marketList`'s inline map).
#[derive(Serialize)]
struct ListView {
    packages: Vec<EntryView>,
    limit: i64,
    offset: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache: Option<CacheNote>,
}

/// A listed package with that join inlined beside it (Go `serve.marketEntry`).
#[derive(Serialize)]
struct EntryView {
    #[serde(flatten)]
    package: Package,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<InstalledView>,
}

/// One entry, and whether its approved version names a digest an install can be held
/// to (Go `serve.marketDetailView`).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DetailView {
    package: Package,
    #[serde(skip_serializing_if = "Option::is_none")]
    approved: Option<Version>,
    pinned: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<InstalledView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache: Option<CacheNote>,
}

/// The registry's path pair, as a slug: the shell splits it before encoding each
/// half, and the read re-joins them.
#[derive(Debug, Deserialize)]
struct Slug {
    handle: String,
    name: String,
}

async fn listed(
    State(state): State<RouterState>,
    Query(args): Query<HashMap<String, String>>,
) -> Response {
    let Some(browse) = state.market.clone() else {
        return no_transport();
    };
    let query = MarketQuery {
        kind: text(&args, "kind"),
        q: text(&args, "q"),
        sort: text(&args, "sort"),
        offset: text(&args, "offset").trim().parse().unwrap_or_default(),
        pinned: flag(&args, "pinned"),
    };
    let refresh = flag(&args, "refresh");
    let home = state.home_dir.clone();
    let read = tokio::task::spawn_blocking(move || {
        let page = browse.list(&query, refresh)?;
        Ok::<(Page, BTreeMap<String, Record>), MarketError>((page, held(&home)))
    })
    .await;
    match read {
        Err(_) => internal(),
        Ok(Err(error)) => market_refusal(&error),
        Ok(Ok((page, records))) => {
            let packages = page
                .packages
                .into_iter()
                .map(|package| EntryView {
                    installed: records.get(&package.slug).cloned().map(InstalledView::from),
                    package,
                })
                .collect();
            write_json(&ListView {
                packages,
                limit: page.limit,
                offset: page.offset,
                cache: page.cache,
            })
        }
    }
}

async fn described(
    State(state): State<RouterState>,
    RoutePath(slug): RoutePath<Slug>,
    Query(args): Query<HashMap<String, String>>,
) -> Response {
    let Some(browse) = state.market.clone() else {
        return no_transport();
    };
    let slug = format!("{}/{}", slug.handle, slug.name);
    let refresh = flag(&args, "refresh");
    let home = state.home_dir.clone();
    let read = tokio::task::spawn_blocking(move || {
        let detail = browse.detail(&slug, refresh)?;
        let installed = held(&home).get(&detail.package.slug).cloned();
        Ok::<(Detail, Option<Record>), MarketError>((detail, installed))
    })
    .await;
    match read {
        Err(_) => internal(),
        Ok(Err(error)) => market_refusal(&error),
        Ok(Ok((detail, installed))) => write_json(&DetailView {
            pinned: detail
                .approved
                .as_ref()
                .is_some_and(|version| is_content_digest(&version.content_hash)),
            package: detail.package,
            approved: detail.approved,
            installed: installed.map(InstalledView::from),
            cache: detail.cache,
        }),
    }
}

/// Which slugs this machine holds, read at the home the launch resolved. An
/// unreadable ledger answers "nothing" rather than failing the page (Go
/// `market.InstalledRecords`).
fn held(home: &Path) -> BTreeMap<String, Record> {
    installed_records(home, Some(&ListedPlugins))
}

/// Go `present`'s config half: an MCP item is installed while the config file that
/// lists it still names it, and only `reasonix-config` can read that file.
struct ListedPlugins;

impl PluginProbe for ListedPlugins {
    fn lists(&self, target: &str, name: &str) -> bool {
        reasonix_config::Config::load_for_edit(target)
            .plugins
            .iter()
            .any(|entry| entry.name == name)
    }
}

impl From<Record> for InstalledView {
    fn from(record: Record) -> Self {
        Self {
            version: record.version,
            content_hash: record.content_hash,
        }
    }
}

fn text(args: &HashMap<String, String>, key: &str) -> String {
    args.get(key).cloned().unwrap_or_default()
}

fn flag(args: &HashMap<String, String>, key: &str) -> bool {
    args.get(key).map(String::as_str) == Some("1")
}

/// Each way a browse read fails is its own next step, so each keeps its identity:
/// the registry being down, answering unusably, refusing the filter, naming no such
/// package, and being handed a slug that is not one (Go `refuseMarket`).
fn market_refusal(error: &MarketError) -> Response {
    let (status, code, message) = match error {
        MarketError::BadSlug(_) => (
            StatusCode::BAD_REQUEST,
            MARKET_BAD_SLUG,
            "not a package slug",
        ),
        MarketError::NotFound(_) => (
            StatusCode::NOT_FOUND,
            MARKET_NOT_FOUND,
            "no approved package has that name",
        ),
        MarketError::FilterUnsupported => (
            StatusCode::BAD_GATEWAY,
            MARKET_FILTER_UNSUPPORTED,
            "the community registry cannot list installable packages only",
        ),
        MarketError::Unreachable(_) => (
            StatusCode::BAD_GATEWAY,
            MARKET_UNREACHABLE,
            "the community registry could not be reached",
        ),
        MarketError::BadResponse(_) => (
            StatusCode::BAD_GATEWAY,
            MARKET_BAD_RESPONSE,
            "the community registry answered unexpectedly",
        ),
    };
    refuse_response(
        status,
        &Reason::new(code, message).with_param("detail", error.to_string()),
    )
}

/// A launch that bound no transport has no registry it can reach, which is the
/// answer the pane acts on; the identity is the read's own, not a new one.
fn no_transport() -> Response {
    refuse_response(
        StatusCode::BAD_GATEWAY,
        &Reason::new(
            MARKET_UNREACHABLE,
            "the community registry could not be reached",
        )
        .with_param("detail", "this launch bound no market transport"),
    )
}

fn internal() -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(INTERNAL_FAILED, "the market read could not run"),
    )
}
