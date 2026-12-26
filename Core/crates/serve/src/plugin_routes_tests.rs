//! The plugin routes over the real router: auth, the refusal envelope, the
//! `PluginPlan` shape, and the reload seam's report are all exercised through
//! `oneshot`, so the wire is what the window would see.

use crate::plugin_store::{ExtensionsReload, ExtensionsReloadError};
use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode, header};
use reasonix_config::RootEnv;
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";
const API_V2: &str = "reasonix.io/plugin/v2";

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn native_package(root: &Path, name: &str) -> std::path::PathBuf {
    let package = root.join(name);
    write(
        &package.join("reasonix-plugin.json"),
        &format!(
            "{{\"apiVersion\":\"{API_V2}\",\"name\":\"{name}\",\"version\":\"1.2.0\",\"description\":\"{name} tools\",\"contributes\":{{\"skills\":[\"skills\"]}}}}"
        ),
    );
    write(&package.join("skills/one/SKILL.md"), "# one\n");
    package
}

fn router(home: &Path, reload: Option<Arc<dyn ExtensionsReload>>) -> axum::Router {
    let state_root = home.join("hub");
    fs::create_dir_all(&state_root).unwrap();
    build_router(
        Arc::new(Hub::new(HubPaths { state_root })),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(RootEnv::for_home(&home.to_string_lossy())),
            extensions_reload: reload,
            ..RouterConfig::default()
        },
    )
}

fn get(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

fn mutation(method: Method, path: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(body.to_owned()))
        .unwrap()
}

async fn call(router: axum::Router, request: Request<Body>) -> (StatusCode, Value, String) {
    let response = router.oneshot(request).await.expect("router call");
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body).into_owned();
    let value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, value, content_type)
}

#[tokio::test]
async fn plugins_lists_an_empty_home_as_an_array() {
    let dir = tempdir();
    let (status, body, _) = call(router(dir.path(), None), get("/plugins")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!([]));
}

#[tokio::test]
async fn the_plugin_routes_answer_wrong_methods_with_the_envelope() {
    let dir = tempdir();
    let cases = [
        (Method::POST, "/plugins"),
        (Method::GET, "/plugins/plan"),
        (Method::GET, "/plugins/install"),
        (Method::GET, "/plugins/enabled"),
        (Method::GET, "/plugins/alpha"),
        (Method::POST, "/plugins/alpha/export"),
    ];
    for (method, path) in cases {
        let (status, body, _) = call(
            router(dir.path(), None),
            mutation(method.clone(), path, "{}"),
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
        assert_eq!(body["code"], crate::refuse::METHOD_NOT_ALLOWED, "{path}");
    }
}

#[tokio::test]
async fn plan_install_and_list_read_the_wire_shapes() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha");
    let body = json!({"source": source.display().to_string()}).to_string();
    let (status, plan, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/plan", &body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["status"], "planned");
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["actions"][0]["name"], "alpha");
    assert_eq!(plan["actions"][0]["manifestKind"], "native");
    assert_eq!(plan["actions"][0]["skillCount"], 1);
    assert_eq!(plan["kinds"]["skill"], 1);
    let plan_id = plan["planId"].as_str().expect("a plan id").to_owned();
    assert_eq!(plan_id.len(), 64);
    assert!(!home.join("plugins").exists());

    let install = json!({
        "source": source.display().to_string(),
        "planId": plan_id,
    })
    .to_string();
    let (status, done, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/install", &install),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(done["ok"], true);
    assert_eq!(done["applied"], true);
    assert_eq!(done["status"], "done");
    assert_eq!(done["actions"][0]["status"], "done");
    assert!(home.join("plugins/alpha/skills/one/SKILL.md").is_file());

    let (status, packages, _) = call(router(home, None), get("/plugins")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(packages.as_array().unwrap().len(), 1);
    assert_eq!(packages[0]["name"], "alpha");
    assert_eq!(packages[0]["version"], "1.2.0");
    assert_eq!(packages[0]["description"], "alpha tools");
    assert_eq!(packages[0]["manifestKind"], "native");
    assert_eq!(packages[0]["enabled"], true);
    assert_eq!(packages[0]["status"], "active");
}

#[tokio::test]
async fn a_blocked_plan_is_a_200_plan_not_an_error() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha");
    let body = json!({"source": source.display().to_string()}).to_string();
    let (_, done, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/install", &body),
    )
    .await;
    assert_eq!(done["applied"], true);
    let (status, plan, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/plan", &body),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(plan["ok"], false);
    assert_eq!(plan["status"], "blocked");
    assert_eq!(plan["applied"], false);
    assert_eq!(
        plan["actions"][0]["errorCode"],
        crate::refuse::PLUGIN_NAME_EXISTS
    );
    assert_eq!(plan["next"], "set replace to update it, or remove it first");
}

#[tokio::test]
async fn an_enable_flip_reports_the_reload_error_from_the_seam() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha");
    let body = json!({"source": source.display().to_string()}).to_string();
    let (_, done, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/install", &body),
    )
    .await;
    assert_eq!(done["applied"], true);

    let failing: Option<Arc<dyn ExtensionsReload>> =
        Some(Arc::new(|| Err(ExtensionsReloadError::Unreadable)));
    let (status, view, _) = call(
        router(home, failing),
        mutation(
            Method::POST,
            "/plugins/enabled",
            &json!({"name": "alpha", "enabled": false}).to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        view["reloadError"],
        ExtensionsReloadError::Unreadable.note()
    );

    let (_, packages, _) = call(router(home, None), get("/plugins")).await;
    assert_eq!(packages[0]["enabled"], false);
    assert_eq!(packages[0]["status"], "disabled");

    let (status, view, _) = call(
        router(home, Some(Arc::new(|| Ok(())))),
        mutation(
            Method::POST,
            "/plugins/enabled",
            &json!({"name": "alpha", "enabled": true}).to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(view.get("reloadError").is_none(), "{view}");
}

#[tokio::test]
async fn export_answers_the_typed_unavailable_with_the_required_env() {
    let dir = tempdir();
    let home = dir.path();
    let source = home.join("sources/envpkg");
    write(
        &source.join("reasonix-plugin.json"),
        &format!(
            "{{\"apiVersion\":\"{API_V2}\",\"name\":\"envpkg\",\"version\":\"1.0.0\",\"contributes\":{{\"mcpServers\":{{\"lines\":{{\"command\":\"bin/lines\",\"env\":{{\"LINE_TOKEN\":\"x\"}},\"headers\":{{\"X-Tenant\":\"y\"}}}}}}}}}}"
        ),
    );
    let body = json!({"source": source.display().to_string()}).to_string();
    let (_, done, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/install", &body),
    )
    .await;
    assert_eq!(done["applied"], true);

    let (status, refusal, content_type) =
        call(router(home, None), get("/plugins/envpkg/export")).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert!(
        content_type.starts_with("application/json"),
        "{content_type}"
    );
    assert_eq!(refusal["code"], crate::refuse::PLUGIN_EXPORT_UNAVAILABLE);
    assert_eq!(refusal["params"]["plugin"], "envpkg");
    assert_eq!(
        refusal["params"]["requiredEnv"],
        json!(["LINE_TOKEN", "X-Tenant"])
    );
    assert!(home.join("plugins/envpkg").is_dir());
}

#[tokio::test]
async fn delete_removes_the_package_and_returns_a_plan() {
    let dir = tempdir();
    let home = dir.path();
    let source = native_package(&home.join("sources"), "alpha");
    let body = json!({"source": source.display().to_string()}).to_string();
    let (_, done, _) = call(
        router(home, None),
        mutation(Method::POST, "/plugins/install", &body),
    )
    .await;
    assert_eq!(done["applied"], true);
    let (status, plan, _) = call(
        router(home, None),
        mutation(Method::DELETE, "/plugins/alpha", ""),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["applied"], true);
    assert_eq!(plan["actions"][0]["action"], "remove");
    assert!(!home.join("plugins/alpha").exists());
    let (_, packages, _) = call(router(home, None), get("/plugins")).await;
    assert_eq!(packages, json!([]));
}

#[tokio::test]
async fn unknown_plugins_answer_a_not_found_envelope() {
    let dir = tempdir();
    let home = dir.path();
    let (status, refusal, _) = call(
        router(home, None),
        mutation(Method::DELETE, "/plugins/nope", ""),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(refusal["code"], crate::refuse::NOT_FOUND);
    assert_eq!(refusal["params"]["kind"], "plugin");
    assert_eq!(refusal["params"]["name"], "nope");

    let (status, refusal, _) = call(router(home, None), get("/plugins/nope/export")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(refusal["code"], crate::refuse::NOT_FOUND);
}
