//! The market browse pair through the production router: `GET /market/packages`
//! and `GET /market/packages/{handle}/{name}` (Go `internal/frontend/serve/market.go`
//! `registerMarketRoutes`, whose two reads are `marketBrowse()` joined with
//! `market.InstalledRecords`).
//!
//! The port is stood in for because the read it answers through dials the pinned
//! registry origin; what is proved here is the mount, the join, the shape of each
//! body, and that each failure keeps the identity its producer chose.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_ext::market::{CacheNote, Detail, MarketError, Package, Page, Query, Record, Version};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::market::MarketBrowse;
use reasonix_serve::refuse::{
    MARKET_BAD_RESPONSE, MARKET_BAD_SLUG, MARKET_FILTER_UNSUPPORTED, MARKET_NOT_FOUND,
    MARKET_UNREACHABLE, METHOD_NOT_ALLOWED,
};
use reasonix_serve::route_census::census_mounts;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

/// A reviewed digest, in the one spelling `is_content_digest` accepts.
const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create market test temp dir")
}

struct Surface {
    app: Router,
    home: PathBuf,
    asked: Arc<Fake>,
    _scratch: TempDir,
}

/// The read stood in for the registry: what it answers is fixed per case, and the
/// last call is recorded so a query's trip from the URL to the read is visible.
struct Fake {
    page: Result<Page, MarketError>,
    detail: Result<Detail, MarketError>,
    asked: Mutex<Asked>,
}

#[derive(Default)]
struct Asked {
    list: Option<(Query, bool)>,
    detail: Option<(String, bool)>,
}

impl Fake {
    fn new(page: Result<Page, MarketError>, detail: Result<Detail, MarketError>) -> Arc<Self> {
        Arc::new(Self {
            page,
            detail,
            asked: Mutex::new(Asked::default()),
        })
    }
}

impl MarketBrowse for Fake {
    fn list(&self, query: &Query, refresh: bool) -> Result<Page, MarketError> {
        self.asked.lock().expect("ask log").list = Some((query.clone(), refresh));
        self.page.clone()
    }

    fn detail(&self, slug: &str, refresh: bool) -> Result<Detail, MarketError> {
        self.asked.lock().expect("ask log").detail = Some((slug.to_owned(), refresh));
        self.detail.clone()
    }
}

/// One booted surface: the mount, the port, and the home the ledger join reads.
fn surface(fake: Arc<Fake>) -> Surface {
    let scratch = scratch("market");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("home root");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: home.clone(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(home.join("config.toml")),
            config_binding: Some(reasonix_config::RootEnv::for_home(&home.to_string_lossy())),
            market: Some(fake.clone() as Arc<dyn MarketBrowse>),
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        home,
        asked: fake,
        _scratch: scratch,
    }
}

async fn ask(app: &Router, method: Method, path: &str) -> (u16, Value) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("json answer ({e}): {}", String::from_utf8_lossy(&bytes)));
    (status, body)
}

fn package(slug: &str) -> Package {
    let (handle, name) = slug.split_once('/').expect("test slug splits");
    Package {
        kind: "tool".to_owned(),
        handle: handle.to_owned(),
        name: name.to_owned(),
        slug: slug.to_owned(),
        summary: "one line".to_owned(),
        latest_version: "1.2.0".to_owned(),
        status: "active".to_owned(),
        score: 3.0,
        ..Package::default()
    }
}

fn listing() -> Page {
    Page {
        packages: vec![package("acme/tool"), package("acme/gone")],
        limit: 24,
        offset: 48,
        cache: Some(CacheNote {
            cached_at: "2026-12-27T00:00:00Z".to_owned(),
            cause: "unreachable".to_owned(),
        }),
    }
}

/// A held record whose one item is still on disk, plus one whose item is not.
fn seed_ledger(home: &Path, kept: &Path) {
    let dir = home.join("market");
    std::fs::create_dir_all(&dir).expect("market dir");
    std::fs::write(kept, b"the installed file").expect("installed item");
    let held = Record {
        slug: "acme/tool".to_owned(),
        kind: "tool".to_owned(),
        version: "1.1.0".to_owned(),
        content_hash: DIGEST.to_owned(),
        items: vec![reasonix_ext::market::Installed {
            kind: "tool".to_owned(),
            name: "cli".to_owned(),
            target: kept.to_string_lossy().into_owned(),
        }],
        at: "2026-12-26T00:00:00Z".to_owned(),
        ..Record::default()
    };
    let stale = Record {
        slug: "acme/gone".to_owned(),
        items: vec![reasonix_ext::market::Installed {
            kind: "tool".to_owned(),
            name: "cli".to_owned(),
            target: home.join("missing").to_string_lossy().into_owned(),
        }],
        ..held.clone()
    };
    let body = serde_json::json!({ "records": [held, stale] });
    std::fs::write(
        dir.join("installed.json"),
        serde_json::to_vec(&body).expect("ledger bytes"),
    )
    .expect("ledger");
}

#[tokio::test]
async fn the_browse_pair_is_mounted_and_agrees_with_the_census() {
    assert!(
        census_mounts("GET", "/market/packages"),
        "the listing is not in the census"
    );
    assert!(
        census_mounts("GET", "/market/packages/{handle}/{name}"),
        "the detail read is not in the census"
    );
    let fixture = surface(Fake::new(Ok(listing()), Ok(detail(DIGEST.to_owned()))));

    let (status, body) = ask(&fixture.app, Method::GET, "/market/packages").await;
    assert_eq!(status, 200, "the mounted listing refused: {body}");
    assert!(body["packages"].is_array(), "{body}");

    let (status, body) = ask(&fixture.app, Method::GET, "/market/packages/acme/tool").await;
    assert_eq!(status, 200, "the mounted detail refused: {body}");
    assert_eq!(body["package"]["slug"], "acme/tool");
}

fn detail(hash: String) -> Detail {
    Detail {
        package: package("acme/tool"),
        approved: Some(Version {
            version: "1.2.0".to_owned(),
            source: "https://github.com/acme/tool".to_owned(),
            content_hash: hash,
            risk_level: "low".to_owned(),
            created_at: "2026-12-20T00:00:00Z".to_owned(),
        }),
        cache: None,
    }
}

#[tokio::test]
async fn the_listing_joins_what_this_machine_holds() {
    let fixture = surface(Fake::new(Ok(listing()), Ok(detail(DIGEST.to_owned()))));
    let kept = fixture.home.join("kept-cli");
    seed_ledger(&fixture.home, &kept);

    let (status, body) = ask(&fixture.app, Method::GET, "/market/packages").await;
    assert_eq!(status, 200, "{body}");
    let rows = body["packages"].as_array().expect("a packages array");
    assert_eq!(rows.len(), 2, "{body}");
    assert_eq!(
        rows[0]["installed"],
        serde_json::json!({"version": "1.1.0", "contentHash": DIGEST}),
        "the held record did not reach the row it names: {body}"
    );
    assert_eq!(
        rows[1].get("installed"),
        None,
        "an item that is no longer on disk is not installed: {body}"
    );
    // The page's own fields are the registry's, not this machine's.
    assert_eq!(body["limit"], 24);
    assert_eq!(body["offset"], 48);
    assert_eq!(body["cache"]["cause"], "unreachable");
    assert_eq!(rows[0]["slug"], "acme/tool");
    assert_eq!(rows[0]["latestVersion"], "1.2.0");
}

#[tokio::test]
async fn the_query_and_refresh_reach_the_read_the_shell_typed() {
    let fixture = surface(Fake::new(Ok(listing()), Ok(detail(DIGEST.to_owned()))));
    let (status, _) = ask(
        &fixture.app,
        Method::GET,
        "/market/packages?kind=tool&q=spar&sort=new&offset=24&pinned=1&refresh=1",
    )
    .await;
    assert_eq!(status, 200);
    let asked = fixture.asked.asked.lock().expect("ask log").list.clone();
    let (query, refresh) = asked.expect("the read was asked");
    assert_eq!(
        query,
        Query {
            kind: "tool".to_owned(),
            q: "spar".to_owned(),
            sort: "new".to_owned(),
            offset: 24,
            pinned: true,
        },
        "a filter was lost between the URL and the registry read"
    );
    assert!(refresh, "?refresh=1 skipped the fresh window");

    let (status, _) = ask(&fixture.app, Method::GET, "/market/packages?offset=x").await;
    assert_eq!(
        status, 200,
        "an unparseable offset is the read's, not a 500"
    );
    let (query, refresh) = fixture
        .asked
        .asked
        .lock()
        .expect("ask log")
        .list
        .clone()
        .expect("the read was asked");
    assert_eq!(query.offset, 0, "a junk offset became a number: {query:?}");
    assert!(!query.pinned);
    assert!(!refresh, "a flag must be stated to be honored");
}

#[tokio::test]
async fn the_detail_read_answers_pinned_from_the_approved_digest() {
    let fixture = surface(Fake::new(Ok(listing()), Ok(detail(DIGEST.to_owned()))));
    let kept = fixture.home.join("kept-cli");
    seed_ledger(&fixture.home, &kept);

    let (status, body) = ask(&fixture.app, Method::GET, "/market/packages/acme/tool").await;
    assert_eq!(status, 200, "{body}");
    let asked = fixture.asked.asked.lock().expect("ask log").detail.clone();
    let (slug, refresh) = asked.expect("the read was asked");
    assert_eq!(slug, "acme/tool", "the slug halves did not re-join");
    assert!(!refresh);
    assert_eq!(body["pinned"], true, "a digest-backed pin read as false");
    assert_eq!(body["package"]["slug"], "acme/tool");
    assert_eq!(body["approved"]["contentHash"], DIGEST);
    assert_eq!(body["installed"]["version"], "1.1.0");
    assert_eq!(
        body.get("cache"),
        None,
        "a detail that cached nothing said it did: {body}"
    );

    // The other arm of the same predicate: a version row that names no digest.
    let loose = surface(Fake::new(Ok(listing()), Ok(detail("".to_owned()))));
    let (status, body) = ask(&loose.app, Method::GET, "/market/packages/acme/tool").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["pinned"], false,
        "an approved version with no digest is not pinned to reviewed content"
    );
}

#[tokio::test]
async fn every_market_failure_keeps_the_identity_its_producer_chose() {
    let cases: Vec<(MarketError, u16, &str, &str)> = vec![
        (
            MarketError::BadSlug("//".to_owned()),
            400,
            MARKET_BAD_SLUG,
            "not a package slug",
        ),
        (
            MarketError::NotFound("acme/tool".to_owned()),
            404,
            MARKET_NOT_FOUND,
            "no approved package has that name",
        ),
        (
            MarketError::FilterUnsupported,
            502,
            MARKET_FILTER_UNSUPPORTED,
            "the community registry cannot list installable packages only",
        ),
        (
            MarketError::Unreachable("no route to host".to_owned()),
            502,
            MARKET_UNREACHABLE,
            "the community registry could not be reached",
        ),
        (
            MarketError::BadResponse("status 500".to_owned()),
            502,
            MARKET_BAD_RESPONSE,
            "the community registry answered unexpectedly",
        ),
    ];

    for (error, status, code, message) in cases {
        let fixture = surface(Fake::new(Err(error.clone()), Err(error.clone())));
        for path in ["/market/packages", "/market/packages/acme/tool"] {
            let (got, body) = ask(&fixture.app, Method::GET, path).await;
            assert_eq!(got, status, "{path} over {error:?}: {body}");
            assert_eq!(
                body["code"], code,
                "{path} lost the code for {error:?}: {body}"
            );
            assert_eq!(
                body["error"], message,
                "{path} reworded the refusal: {body}"
            );
            assert!(
                body["params"]["detail"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(&error.to_string()),
                "the cause the producer knows did not reach the shell: {body}"
            );
        }
    }
}

#[tokio::test]
async fn a_launch_that_bound_no_market_read_says_which_arm_it_is_in() {
    let scratch = scratch("market-unbound");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("home root");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: home.clone(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
            config_path: Some(home.join("config.toml")),
            ..RouterConfig::default()
        },
    );

    for path in ["/market/packages", "/market/packages/acme/tool"] {
        let (status, body) = ask(&app, Method::GET, path).await;
        assert_eq!(status, 502, "{path} answered without a bound read: {body}");
        assert_eq!(body["code"], MARKET_UNREACHABLE, "{body}");
        assert_eq!(
            body["params"]["detail"], "this launch bound no market transport",
            "the unbound arm is indistinguishable from a dead registry"
        );
    }
}

#[tokio::test]
async fn the_pair_refuses_a_wrong_method_with_the_typed_envelope() {
    let fixture = surface(Fake::new(Ok(listing()), Ok(detail(DIGEST.to_owned()))));
    for path in ["/market/packages", "/market/packages/acme/tool"] {
        let (status, body) = ask(&fixture.app, Method::POST, path).await;
        assert_eq!(status, 405, "{path} answered a POST: {body}");
        assert_eq!(body["code"], METHOD_NOT_ALLOWED, "{body}");
        let (status, body) = ask(&fixture.app, Method::DELETE, path).await;
        assert_eq!(status, 405, "{path} answered a DELETE: {body}");
        assert_eq!(body["code"], METHOD_NOT_ALLOWED, "{body}");
    }
}
