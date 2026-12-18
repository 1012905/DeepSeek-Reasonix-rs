//! The configuration-import routes the settings window drives
//! (`reasonix_config::import`, the service `reasonix-rs import` also runs).
//!
//! Nothing here reads a value out of a source install: a plan and a result
//! carry a category, an entry name and a count, so a key cannot reach a
//! response, a log line or an error text. A source directory is read and never
//! written, and a symlinked one is refused rather than followed.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use reasonix_config::{
    Category, ImportError, ImportOptions, ImportReport, PlanItem, detected_sources_in, plan_import,
    run_import,
};

use crate::refuse::{
    self, CONFIG_IMPORT_CREDENTIAL_STORE, CONFIG_IMPORT_DESTINATION_UNAVAILABLE,
    CONFIG_IMPORT_FAILED, CONFIG_IMPORT_SOURCE_UNREADABLE, Reason, refuse_response,
};
use crate::router::{RouterState, write_json};

pub(crate) fn config_import_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/config-import/sources",
            get(sources).fallback(wrong_method),
        )
        .route("/config-import/plan", post(plan).fallback(wrong_method))
        .route("/config-import/run", post(run).fallback(wrong_method))
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ImportBody {
    source: String,
    only: Vec<String>,
}

#[derive(Serialize)]
struct SourceView {
    path: String,
}

#[derive(Serialize)]
struct SourcesView {
    sources: Vec<SourceView>,
}

#[derive(Serialize)]
struct PlanCategoryView {
    category: &'static str,
    entries: usize,
    items: Vec<String>,
}

#[derive(Serialize)]
struct PlanView {
    source: String,
    entries: usize,
    categories: Vec<PlanCategoryView>,
}

#[derive(Serialize)]
struct OutcomeView {
    category: &'static str,
    rel: String,
    outcome: &'static str,
}

#[derive(Serialize)]
struct ResultCategoryView {
    category: &'static str,
    imported: usize,
    skipped: usize,
    failed: usize,
}

#[derive(Serialize)]
struct ResultView {
    source: String,
    backup: bool,
    imported: usize,
    skipped: usize,
    failed: usize,
    categories: Vec<ResultCategoryView>,
    items: Vec<OutcomeView>,
}

/// The installs this machine holds that an import could read from, under the
/// binding the rest of the machine face resolves through.
async fn sources(State(state): State<RouterState>) -> Response {
    let (_, binding) = state.appearance.config_target();
    let found = detected_sources_in(binding);
    write_json(&SourcesView {
        sources: found
            .iter()
            .map(|path| SourceView {
                path: path.to_string_lossy().into_owned(),
            })
            .collect(),
    })
}

/// What the named install holds, per category. The plan reads the source and
/// resolves nothing on this side, so it cannot write.
async fn plan(request: Request<Body>) -> Response {
    let body = match refuse::decode_body::<ImportBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    let source = match named_source(&body.source) {
        Ok(source) => source,
        Err(response) => return response,
    };
    let only = match categories(&body.only) {
        Ok(only) => only,
        Err(response) => return response,
    };
    write_json(&plan_view(&source, &plan_import(&source, &only)))
}

/// Copies the named install into this build's data root, key by key for
/// credentials: a key the store already holds stays as it is, and neither
/// value is reported.
async fn run(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match refuse::decode_body::<ImportBody>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    let source = match named_source(&body.source) {
        Ok(source) => source,
        Err(response) => return response,
    };
    let only = match categories(&body.only) {
        Ok(only) => only,
        Err(response) => return response,
    };
    let appearance = state.appearance.clone();
    // The copy walks directories and rewrites the config and the credential
    // store, so it runs off the async workers and under the config write lock.
    let report = tokio::task::spawn_blocking(move || {
        let _guard = appearance.write_lock();
        let (_, binding) = appearance.config_target();
        run_import(
            &source,
            binding,
            &ImportOptions {
                only,
                dry_run: false,
            },
        )
    })
    .await;
    match report {
        Ok(Ok(report)) => write_json(&result_view(&report)),
        Ok(Err(error)) => import_refusal(&error),
        Err(_) => failed_refusal(),
    }
}

/// The directory the request named, once it is known to be a real directory
/// this process can list. A symlink is refused rather than followed: the read
/// stays inside the folder the person picked.
#[allow(clippy::result_large_err)]
fn named_source(raw: &str) -> Result<PathBuf, Response> {
    let picked = raw.trim();
    if picked.is_empty() {
        return Err(refuse::missing_field("source"));
    }
    let path = PathBuf::from(picked);
    let absolute = std::path::absolute(&path).unwrap_or(path);
    let unreadable = || {
        refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                CONFIG_IMPORT_SOURCE_UNREADABLE,
                "the source install could not be read",
            )
            .with_param("path", absolute.to_string_lossy().into_owned()),
        )
    };
    let metadata = std::fs::symlink_metadata(&absolute).map_err(|_| unreadable())?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(unreadable());
    }
    let canonical = absolute.canonicalize().map_err(|_| unreadable())?;
    if std::fs::read_dir(&canonical).is_err() {
        return Err(unreadable());
    }
    Ok(canonical)
}

/// The `--only` filter; empty means every category, as it does on the CLI.
#[allow(clippy::result_large_err)]
fn categories(tokens: &[String]) -> Result<Vec<Category>, Response> {
    let mut out: Vec<Category> = Vec::new();
    for token in tokens {
        let Some(category) = Category::from_token(token) else {
            let allowed: Vec<&str> = Category::all().iter().map(|one| one.token()).collect();
            return Err(refuse::bad_value("only", &allowed));
        };
        if !out.contains(&category) {
            out.push(category);
        }
    }
    Ok(out)
}

fn plan_view(source: &Path, items: &[PlanItem]) -> PlanView {
    let categories = Category::all()
        .iter()
        .filter_map(|category| {
            let names: Vec<String> = items
                .iter()
                .filter(|item| item.category == *category)
                .map(|item| item.rel.clone())
                .collect();
            (!names.is_empty()).then(|| PlanCategoryView {
                category: category.token(),
                entries: names.len(),
                items: names,
            })
        })
        .collect();
    PlanView {
        source: source.to_string_lossy().into_owned(),
        entries: items.len(),
        categories,
    }
}

fn result_view(report: &ImportReport) -> ResultView {
    let categories = Category::all()
        .iter()
        .filter_map(|category| {
            let imported = report
                .imported
                .iter()
                .filter(|item| item.category == *category)
                .count();
            let skipped = report
                .skipped
                .iter()
                .filter(|item| item.category == *category)
                .count();
            let failed = report
                .failed
                .iter()
                .filter(|item| item.category == *category)
                .count();
            (imported + skipped + failed > 0).then(|| ResultCategoryView {
                category: category.token(),
                imported,
                skipped,
                failed,
            })
        })
        .collect();
    let items = report
        .imported
        .iter()
        .map(|item| outcome(item.category, &item.rel, "imported"))
        .chain(
            report
                .skipped
                .iter()
                .map(|item| outcome(item.category, &item.rel, "skipped")),
        )
        .chain(
            report
                .failed
                .iter()
                .map(|item| outcome(item.category, &item.rel, "failed")),
        )
        .collect();
    ResultView {
        source: report.source.to_string_lossy().into_owned(),
        backup: report.backup.is_some(),
        imported: report.imported_count(),
        skipped: report.skipped_count(),
        failed: report.failed_count(),
        categories,
        items,
    }
}

fn outcome(category: Category, rel: &str, kind: &'static str) -> OutcomeView {
    OutcomeView {
        category: category.token(),
        rel: rel.to_owned(),
        outcome: kind,
    }
}

/// The run's own account of why it stopped. The kernel's prose is dropped on
/// purpose: it is an I/O sentence from a file that may hold keys, and the
/// identity a caller branches on is the code.
fn import_refusal(error: &ImportError) -> Response {
    match error {
        ImportError::SourceUnavailable { path, .. } | ImportError::UnsafeSource { path } => {
            refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(
                    CONFIG_IMPORT_SOURCE_UNREADABLE,
                    "the source install could not be read",
                )
                .with_param("path", path.clone()),
            )
        }
        ImportError::DestinationUnavailable { .. } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                CONFIG_IMPORT_DESTINATION_UNAVAILABLE,
                "this build's data root could not be prepared",
            ),
        ),
        ImportError::CredentialStore { .. } => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(
                CONFIG_IMPORT_CREDENTIAL_STORE,
                "the credential store could not be written",
            ),
        ),
        _ => failed_refusal(),
    }
}

fn failed_refusal() -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(CONFIG_IMPORT_FAILED, "the import did not finish"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AuthGate;
    use crate::router::{RouterConfig, build_router_with_auth};
    use axum::http::Method;
    use reasonix_session::hub::{Hub, HubPaths};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    struct Fix {
        _tmp: tempfile::TempDir,
        router: axum::Router,
        source: PathBuf,
        home: PathBuf,
    }

    fn fix() -> Fix {
        let tmp = crate::test_support::tempdir();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).expect("temp home");
        let binding = reasonix_config::RootEnv::for_home(&home.to_string_lossy());
        let source = tmp.path().join("go-home");
        std::fs::create_dir_all(&source).expect("source install");
        std::fs::write(source.join("config.toml"), "default_model = \"x\"\n").expect("config");
        std::fs::write(
            source.join(".env"),
            "DEEPSEEK_API_KEY=sk-source-secret\nOTHER_KEY=sk-other-secret\n",
        )
        .expect("credentials");
        let router = build_router_with_auth(
            Arc::new(Hub::new(HubPaths {
                state_root: tmp.path().join("state"),
            })),
            RouterConfig {
                config_binding: Some(binding),
                ..RouterConfig::default()
            },
            Arc::new(AuthGate::none("tkn").expect("an open gate is constructible")),
        );
        Fix {
            _tmp: tmp,
            router,
            source,
            home,
        }
    }

    async fn call(
        fix: &Fix,
        method: Method,
        path: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .header(axum::http::header::COOKIE, "reasonix_token=tkn")
            .body(Body::from(body.to_string()))
            .expect("static request");
        let response = fix
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router call");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn body_for(fix: &Fix, only: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "source": fix.source.to_string_lossy().into_owned(),
            "only": only,
        })
    }

    #[tokio::test]
    async fn a_plan_names_the_categories_and_the_entries_without_writing() {
        let fix = fix();

        let (status, json) = call(
            &fix,
            Method::POST,
            "/host/settings/config-import/plan",
            body_for(&fix, &[]),
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["entries"], 2);
        let categories: Vec<&str> = json["categories"]
            .as_array()
            .expect("categories")
            .iter()
            .map(|one| one["category"].as_str().expect("a token"))
            .collect();
        assert_eq!(categories, ["config", "credentials"]);
        assert!(!fix.home.join("config.toml").exists());
        assert!(!fix.home.join(".env").exists());
    }

    #[tokio::test]
    async fn an_unknown_category_is_a_typed_refusal_naming_what_is_allowed() {
        let fix = fix();

        let (status, json) = call(
            &fix,
            Method::POST,
            "/host/settings/config-import/plan",
            body_for(&fix, &["nope"]),
        )
        .await;

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], refuse::BAD_VALUE);
        assert_eq!(json["params"]["field"], "only");
    }

    #[tokio::test]
    async fn a_missing_source_and_an_unreadable_one_keep_their_own_codes() {
        let fix = fix();

        let (status, json) = call(
            &fix,
            Method::POST,
            "/host/settings/config-import/run",
            serde_json::json!({ "source": "  ", "only": [] }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], refuse::MISSING_FIELD);
        assert_eq!(json["params"]["field"], "source");

        let (status, json) = call(
            &fix,
            Method::POST,
            "/host/settings/config-import/run",
            serde_json::json!({
                "source": fix.source.join("gone").to_string_lossy().into_owned(),
                "only": [],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(json["code"], CONFIG_IMPORT_SOURCE_UNREADABLE);
    }

    #[tokio::test]
    async fn a_run_copies_the_install_and_reports_no_key_value() {
        let fix = fix();

        let (status, json) = call(
            &fix,
            Method::POST,
            "/host/settings/config-import/run",
            body_for(&fix, &[]),
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["imported"], 2);
        assert_eq!(json["failed"], 0);
        assert!(fix.home.join("config.toml").exists());
        let rendered = json.to_string();
        assert!(
            !rendered.contains("sk-source-secret") && !rendered.contains("sk-other-secret"),
            "a key value must never reach a response: {rendered}"
        );
        assert_eq!(
            std::fs::read_to_string(fix.source.join(".env")).expect("source untouched"),
            "DEEPSEEK_API_KEY=sk-source-secret\nOTHER_KEY=sk-other-secret\n"
        );
    }

    #[tokio::test]
    async fn a_second_run_imports_nothing_and_answers_the_same_shape() {
        let fix = fix();
        let body = body_for(&fix, &["config"]);
        call(
            &fix,
            Method::POST,
            "/host/settings/config-import/run",
            body.clone(),
        )
        .await;

        let (status, json) =
            call(&fix, Method::POST, "/host/settings/config-import/run", body).await;

        assert_eq!(status, StatusCode::OK, "{json}");
        assert_eq!(json["imported"], 0);
        assert_eq!(json["skipped"], 1);
    }

    #[tokio::test]
    async fn the_sources_route_answers_a_list_even_when_none_is_found() {
        let fix = fix();

        let (status, json) = call(
            &fix,
            Method::GET,
            "/host/settings/config-import/sources",
            serde_json::Value::Null,
        )
        .await;

        assert_eq!(status, StatusCode::OK, "{json}");
        assert!(json["sources"].is_array());
    }

    #[tokio::test]
    async fn a_paired_device_cannot_reach_the_import() {
        let fix = fix();
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/host/settings/config-import/run")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body_for(&fix, &[]).to_string()))
            .expect("static request");
        crate::reach::mark_device_reach(&mut request, "d1", 1);

        let response = fix
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("router call");

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
        assert_eq!(json["code"], crate::refuse::DEVICE_HOST_ONLY);
    }

    #[tokio::test]
    async fn a_wrong_method_answers_the_typed_envelope() {
        let fix = fix();

        let (status, json) = call(
            &fix,
            Method::POST,
            "/host/settings/config-import/sources",
            serde_json::json!({}),
        )
        .await;

        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(json["code"], refuse::METHOD_NOT_ALLOWED);
    }

    #[test]
    fn the_plan_view_counts_only_the_categories_the_source_holds() {
        let items = vec![
            PlanItem {
                category: Category::Config,
                rel: "config.toml".to_owned(),
                source: PathBuf::new(),
                dest: PathBuf::new(),
                is_dir: false,
            },
            PlanItem {
                category: Category::Mcp,
                rel: "mcp.json".to_owned(),
                source: PathBuf::new(),
                dest: PathBuf::new(),
                is_dir: false,
            },
        ];

        let view = plan_view(Path::new("/src"), &items);

        assert_eq!(view.entries, 2);
        assert_eq!(view.categories.len(), 2);
        assert_eq!(view.categories[0].category, "config");
        assert_eq!(view.categories[1].category, "mcp");
    }
}
