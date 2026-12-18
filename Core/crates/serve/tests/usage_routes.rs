//! The usage family against the production router (HOST-054): what this machine
//! spent, answered in the field names the Studio shell parses
//! (`GUI/desktop-tauri/src/port/usage.ts`), with the reference kernel's window
//! rules and refusal identities. Nothing here writes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_serve::usage::UsageSource;
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";
const DAY: &str = "2026-11-02";

const CALL: &str = concat!(
    r#"{"ts":"2026-11-02T09:15:00+00:00","model":"openai/gpt-x","source":"tui","#,
    r#""total":1000,"requests":1,"cache_hit":200,"cache_miss":80,"#,
    r#""cost_amount":"1.5","cost_currency":"CNY"}"#
);
const TURN: &str =
    r#"{"ts":"2026-11-02T09:45:00+00:00","model":"openai/gpt-x","source":"tui","turn":true}"#;
const UNPRICED: &str = concat!(
    r#"{"ts":"2026-11-02T21:05:00+08:00","model":"other/model","source":"cli","#,
    r#""total":500,"requests":2}"#
);

/// The field set `port/usage.ts` declares for a report; the shell reads none
/// other, and an answer missing one of these is a panel that renders nothing.
const REPORT_FIELDS: &[&str] = &[
    "from",
    "to",
    "tokens",
    "requests",
    "turns",
    "cache_hit",
    "cache_miss",
    "cost",
    "estimateCost",
    "costEstimated",
    "costIncomplete",
    "unpricedCalls",
    "incompleteReasons",
    "active_days",
    "top_model",
    "top_provider",
    "daily",
    "hourly",
    "models",
    "providers",
];
const DAY_FIELDS: &[&str] = &[
    "day",
    "total",
    "byModel",
    "byProvider",
    "requests",
    "turns",
    "cacheHit",
    "cacheMiss",
    "cost",
    "estimateCost",
];
const UPLOAD_FIELDS: &[&str] = &["from", "to", "bytes", "requests", "daily", "providers"];

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create usage test temp dir")
}

fn binding(home: &Path) -> RootEnv {
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

struct Surface {
    router: axum::Router,
    _scratch: TempDir,
}

/// A router whose usage handle reads a seeded stats root; an empty cache
/// directory keeps the rollup projection in memory.
fn surface(lines: &[&str], uploads: &[(&str, &str)]) -> Surface {
    let scratch = scratch(".usage");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let bind = binding(&home);
    let stats = bind.stats_dir();
    std::fs::create_dir_all(&stats).expect("create the stats root");
    if !lines.is_empty() {
        std::fs::write(
            stats.join(format!("{DAY}.jsonl")),
            format!("{}\n", lines.join("\n")),
        )
        .expect("seed the day file");
    }
    if !uploads.is_empty() {
        let root = stats.join("upload");
        std::fs::create_dir_all(&root).expect("create the upload root");
        for (name, body) in uploads {
            std::fs::write(root.join(name), body).expect("seed a tally");
        }
    }
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: scratch.path().join("state"),
    }));
    let router = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(bind),
            usage: Some(Arc::new(UsageSource::new(stats, PathBuf::new()))),
            ..RouterConfig::default()
        },
    );
    Surface {
        router,
        _scratch: scratch,
    }
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

async fn answer(router: &axum::Router, request: Request<Body>) -> (StatusCode, serde_json::Value) {
    let response = router.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read body");
    (
        status,
        serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
    )
}

/// Every key the answer carries must be one the shell declared.
fn only_declared(
    object: &serde_json::Map<String, serde_json::Value>,
    allowed: &[&str],
    what: &str,
) {
    for key in object.keys() {
        assert!(
            allowed.contains(&key.as_str()),
            "{what} answers {key}, which {what} in the shell cannot read"
        );
    }
}

#[tokio::test]
async fn the_usage_route_answers_the_shells_field_names() {
    let surface = surface(&[CALL, TURN, UNPRICED], &[]);
    let (status, body) = answer(
        &surface.router,
        get(&format!("/usage?from=2026-11-01&to={DAY}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let report = body.as_object().expect("an object answer");
    only_declared(report, REPORT_FIELDS, "the usage report");
    assert_eq!(body["from"], "2026-11-01");
    assert_eq!(body["to"], DAY);
    assert_eq!(body["tokens"], 1500);
    assert_eq!(body["requests"], 3);
    assert_eq!(body["turns"], 1);
    assert_eq!(body["cache_hit"], 200);
    assert_eq!(body["cache_miss"], 80);
    assert_eq!(body["cost"][0]["amount"], "1.5");
    assert_eq!(body["cost"][0]["currency"], "CNY");
    assert_eq!(body["unpricedCalls"], 1);
    assert_eq!(body["incompleteReasons"][0], "no_price");
    assert_eq!(body["active_days"], 1);
    assert_eq!(body["top_model"], "openai/gpt-x");
    assert_eq!(body["top_provider"], "openai");
    assert!(body["hourly"].is_null(), "a range has no hour axis");
    let daily = body["daily"].as_array().expect("a daily series");
    assert_eq!(daily.len(), 2);
    let row = daily[1].as_object().expect("one day");
    only_declared(row, DAY_FIELDS, "a usage day");
    assert_eq!(row["day"], DAY);
    assert_eq!(row["total"], 1500);
    assert_eq!(row["byModel"]["openai/gpt-x"], 1000);
    assert_eq!(row["byProvider"]["other"], 500);
    assert_eq!(row["cacheHit"], 200);
    let models = body["models"].as_array().expect("a model series");
    assert_eq!(models[0]["model"], "openai/gpt-x");
    assert_eq!(models[0]["provider"], "openai");
    assert_eq!(models[0]["tokens"], 1000);
    assert_eq!(
        models[0]["percent"],
        serde_json::json!(1000.0 / 1500.0 * 100.0)
    );
    assert_eq!(body["providers"][0]["provider"], "openai");
}

#[tokio::test]
async fn the_usage_route_serves_twenty_four_hours_for_one_day() {
    let surface = surface(&[CALL, TURN, UNPRICED], &[]);
    let (status, body) = answer(&surface.router, get(&format!("/usage?from={DAY}&to={DAY}"))).await;
    assert_eq!(status, StatusCode::OK);
    let hourly = body["hourly"].as_array().expect("a single-day axis");
    assert_eq!(hourly.len(), 24);
    assert_eq!(hourly[0]["hour"], "00:00");
    assert_eq!(hourly[23]["hour"], "23:00");
    assert_eq!(hourly[0]["total"], 0);
    assert!(
        hourly[0]["byModel"].is_object(),
        "an empty bucket still names its models"
    );
    assert_eq!(hourly[9]["total"], 1000);
    assert_eq!(hourly[9]["turns"], 1);
    assert_eq!(hourly[9]["cost"][0]["amount"], "1.5");
    // The record's own instant sets the bucket, not this host's zone.
    assert_eq!(hourly[21]["total"], 500);
    assert_eq!(hourly[21]["byProvider"]["other"], 500);
}

#[tokio::test]
async fn the_usage_route_defaults_to_the_thirty_days_the_shell_omits() {
    let surface = surface(&[CALL, TURN, UNPRICED], &[]);
    let (status, body) = answer(&surface.router, get("/usage")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body["daily"].as_array().expect("a daily series").len(),
        30,
        "port/usage.ts DEFAULT_USAGE_DAYS is the window the route owes"
    );
    assert_eq!(body["tokens"], 0, "today has no seeded records");
    assert_eq!(body["active_days"], 0);
    assert_eq!(body["top_model"], "");
    assert!(body["daily"][0]["byModel"].is_object());
}

#[tokio::test]
async fn the_usage_route_reads_the_projection_once_it_is_reconciled() {
    let surface = surface(&[CALL, TURN, UNPRICED], &[]);
    let query = format!("/usage?from=2026-11-01&to={DAY}");
    let (_, first) = answer(&surface.router, get(&query)).await;
    let (_, second) = answer(&surface.router, get(&query)).await;
    assert_eq!(first, second, "the projection must not move the answer");
    assert_eq!(second["tokens"], 1500);
    assert_eq!(second["daily"][1]["total"], 1500);
}

#[tokio::test]
async fn the_usage_route_filters_by_source() {
    let surface = surface(&[CALL, TURN, UNPRICED], &[]);
    let (status, body) = answer(
        &surface.router,
        get(&format!("/usage?from={DAY}&to={DAY}&source=tui")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["tokens"], 1000);
    assert_eq!(body["providers"].as_array().expect("one provider").len(), 1);
    let (_, skipped) = answer(
        &surface.router,
        get(&format!("/usage?from={DAY}&to={DAY}&source=serve")),
    )
    .await;
    assert_eq!(skipped["tokens"], 0);
    assert_eq!(skipped["turns"], 0);
}

#[tokio::test]
async fn the_usage_route_refuses_a_bad_window_by_name() {
    let surface = surface(&[], &[]);
    let (status, body) = answer(&surface.router, get("/usage?days=0")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_value");
    assert_eq!(body["error"], "days must be between 1 and 365");
    assert_eq!(body["params"]["field"], "days");
    assert_eq!(body["params"]["allowed"], "1-365");

    let (status, body) = answer(
        &surface.router,
        get(&format!("/usage?days=7&from=2026-11-01&to={DAY}")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_value");
    assert_eq!(body["error"], "from/to and days cannot be combined");
    assert_eq!(body["params"]["field"], "range");
    assert_eq!(body["params"]["allowed"], "days or from/to");

    let (status, body) = answer(&surface.router, get("/usage?from=2026-11-1")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_value");
    assert_eq!(body["error"], "from and to must be provided together");

    let (status, body) = answer(&surface.router, get("/usage?from=2025-11-01&to=2026-11-02")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "range must be between 1 and 365 days");
}

#[tokio::test]
async fn the_usage_route_answers_a_wrong_method_with_the_typed_four_hundred_five() {
    let surface = surface(&[], &[]);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/usage")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], "request.method_not_allowed");
}

#[tokio::test]
async fn the_upload_route_answers_the_shells_field_names() {
    let uploads = [
        (
            "2026-11-01.111.json",
            r#"{"day":"2026-11-01","providers":{"openai":{"bytes":100,"requests":2}}}"#,
        ),
        (
            "2026-11-02.222-9.json",
            r#"{"day":"2026-11-02","providers":{"openai":{"bytes":300,"requests":3},"deepseek":{"bytes":200,"requests":1}}}"#,
        ),
        ("2026-11-02.json", "{}"),
        ("notes.txt", "{}"),
    ];
    let names: Vec<(&str, &str)> = uploads.iter().map(|(name, body)| (*name, *body)).collect();
    let surface = surface(&[], &names);
    let (status, body) = answer(
        &surface.router,
        get(&format!("/usage/upload?from=2026-11-01&to={DAY}")),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let report = body.as_object().expect("an object answer");
    only_declared(report, UPLOAD_FIELDS, "the upload report");
    assert_eq!(body["from"], "2026-11-01");
    assert_eq!(body["to"], DAY);
    assert_eq!(body["bytes"], 600);
    assert_eq!(body["requests"], 6);
    let daily = body["daily"].as_array().expect("a daily series");
    assert_eq!(daily.len(), 2);
    assert_eq!(daily[0]["day"], "2026-11-01");
    assert_eq!(daily[0]["bytes"], 100);
    assert_eq!(daily[1]["bytes"], 500);
    assert_eq!(body["providers"][0]["provider"], "openai");
    assert_eq!(body["providers"][0]["bytes"], 400);
    assert_eq!(body["providers"][0]["requests"], 5);
    assert_eq!(
        body["providers"][1]["percent"],
        serde_json::json!(200.0 * 100.0 / 600.0)
    );
}

#[tokio::test]
async fn the_upload_route_refuses_a_bad_window_and_broadens_to_thirty_days() {
    let surface = surface(&[], &[]);
    let (status, body) = answer(&surface.router, get("/usage/upload?days=900")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_value");
    assert_eq!(body["params"]["field"], "days");
    let (status, body) = answer(&surface.router, get("/usage/upload")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["bytes"], 0);
    assert_eq!(body["daily"].as_array().expect("a daily series").len(), 30);
    assert!(
        body["providers"]
            .as_array()
            .expect("a provider list")
            .is_empty()
    );
}
