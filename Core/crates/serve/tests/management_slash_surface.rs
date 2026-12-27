use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    http::{Method, StatusCode},
};
use reasonix_agent::sink::Sink;
use reasonix_contract::{eventwire::event::Event, memory_recall::MemoryRecallAudit};
use reasonix_serve::{
    broadcaster::Broadcaster,
    gate::TOKEN_COOKIE,
    router::{RouterConfig, build_router},
};
use reasonix_session::{
    fanout::BroadcasterHandle,
    hub::{Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec},
    model::{OpenRuntimeRequest, RuntimeId},
    seams::LegacyMigrationRunner,
};
use reasonix_state::rescue::RescueSummary;
use tower::ServiceExt as _;

#[derive(Default)]
struct Notices(Mutex<Vec<String>>);
impl Sink for Notices {
    fn emit(&self, event: Event) {
        if event.kind == "notice" {
            self.0.lock().unwrap().push(event.text);
        }
    }
    fn record_memory_recall(&self, _: MemoryRecallAudit) {}
}
struct Kit(Arc<Notices>);
impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(Broadcaster::new()) as Arc<dyn BroadcasterHandle>,
            sink: self.0.clone(),
            approval: None,
        }
    }
}
struct Surface {
    app: Router,
    hub: Arc<Hub>,
    notices: Arc<Notices>,
    temp: tempfile::TempDir,
}
/// The launch's rescue producer: fixed counts, and how many times it ran.
struct BoundRescue {
    // Counts the summary renders from.
    moved: RescueSummary,
    calls: Mutex<usize>,
}
impl LegacyMigrationRunner for BoundRescue {
    fn migrate_legacy_sessions(&self) -> Result<usize, String> {
        Ok(self.moved.sessions_imported)
    }
    fn run_legacy_rescue(&self, _notice: &mut dyn FnMut(&str)) -> RescueSummary {
        *self.calls.lock().unwrap() += 1;
        self.moved
    }
}
fn surface() -> Surface {
    surface_bound(None)
}
fn surface_bound(runner: Option<Arc<dyn LegacyMigrationRunner>>) -> Surface {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("work");
    std::fs::create_dir_all(&workspace).unwrap();
    let notices = Arc::new(Notices::default());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: temp.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                provider_posture: ProviderPosture::Unconfigured,
                ..Default::default()
            },
            kit: Arc::new(Kit(notices.clone())),
            extension_surfaces: None,
            legacy_migration: runner,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root: workspace.to_string_lossy().into_owned(),
        ..Default::default()
    })
    .unwrap();
    let app = build_router(
        hub.clone(),
        RouterConfig {
            token: "tkn".to_owned(),
            ..Default::default()
        },
    );
    Surface {
        app,
        hub,
        notices,
        temp,
    }
}
async fn send(
    fix: &Surface,
    method: Method,
    path: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header("cookie", format!("{TOKEN_COOKIE}=tkn"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = fix.app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}
#[tokio::test]
async fn both_submit_faces_preserve_transport_refusals() {
    let fix = surface();
    let missing = fix
        .temp
        .path()
        .join("no-such-legacy-root")
        .to_string_lossy()
        .into_owned();
    for path in ["/submit", "/rt/r1/submit"] {
        for (method, body, expected, code) in [
            (
                Method::GET,
                serde_json::json!({}),
                StatusCode::METHOD_NOT_ALLOWED,
                "request.method_not_allowed",
            ),
            (
                Method::POST,
                serde_json::json!({"input":"/migrate", "format":"yaml"}),
                StatusCode::BAD_REQUEST,
                "request.bad_value",
            ),
            (
                Method::POST,
                serde_json::json!({"input":"!echo no", "localShell":true}),
                StatusCode::FORBIDDEN,
                "shell.unavailable_over_http",
            ),
            (
                Method::POST,
                serde_json::json!({"input":"/migrate --from"}),
                StatusCode::BAD_REQUEST,
                "request.missing_field",
            ),
            // With no producer bound the bare rescue refuses; it never answers a
            // silent zero for the halves it could not run.
            (
                Method::POST,
                serde_json::json!({"input":"/migrate"}),
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal.failed",
            ),
            (
                Method::POST,
                serde_json::json!({"input":"/migration --wrong"}),
                StatusCode::BAD_REQUEST,
                "request.bad_value",
            ),
            (
                Method::POST,
                serde_json::json!({"input":"/migrate-more"}),
                StatusCode::NOT_FOUND,
                "request.not_found",
            ),
            (
                Method::POST,
                serde_json::json!({"input":format!("/migrate --from '{}'", missing)}),
                StatusCode::BAD_REQUEST,
                "session.import_source_unreadable",
            ),
        ] {
            let (status, json) = send(&fix, method, path, body).await;
            assert_eq!(status, expected, "{path}: {json}");
            assert_eq!(json["code"], code, "{path}");
        }
        let ctrl = fix.hub.turn_controller(RuntimeId("r1".to_owned())).unwrap();
        assert!(ctrl.try_admit());
        let (status, json) = send(
            &fix,
            Method::POST,
            path,
            serde_json::json!({"input":"/migrate --from nowhere"}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(json["code"], "busy.session_running");
        ctrl.run_admitted("release").await;
    }
}
#[tokio::test]
async fn explicit_rescue_emits_one_shared_summary_and_never_calls_the_provider() {
    let fix = surface();
    let source = fix.temp.path().join("old home");
    std::fs::create_dir_all(&source).unwrap();
    let input = format!("/migration --from '{}'", source.display());
    let submit = || {
        send(
            &fix,
            Method::POST,
            "/rt/r1/submit",
            serde_json::json!({"input":input}),
        )
    };
    assert_eq!(submit().await.0, StatusCode::ACCEPTED);
    std::fs::write(
        source.join("chat.jsonl"),
        "{\"role\":\"user\",\"content\":\"old\"}\n",
    )
    .unwrap();
    assert_eq!(submit().await.0, StatusCode::ACCEPTED);
    std::fs::write(source.join("bad.jsonl"), "bad").unwrap();
    assert_eq!(submit().await.0, StatusCode::ACCEPTED);
    let notices = fix.notices.0.lock().unwrap();
    assert_eq!(notices.len(), 3);
    assert_eq!(
        notices[0],
        "migration rescue complete: no legacy data needed migration"
    );
    assert_eq!(
        notices[1],
        "migration rescue complete: imported 1 past session(s)"
    );
    assert_eq!(
        notices[2],
        "migration rescue completed with 1 warning(s): imported 0 memory file(s) and 0 past session(s)"
    );
    assert!(
        !fix.hub
            .turn_controller(RuntimeId("r1".to_owned()))
            .unwrap()
            .running()
    );
}
#[tokio::test]
async fn bare_migrate_runs_the_bound_rescue_and_emits_the_shared_summary() {
    for (moved, expected) in [
        (
            RescueSummary {
                config_migrated: true,
                memory_imported: 2,
                sessions_imported: 3,
                warnings: 0,
                declined: None,
            },
            "migration rescue complete: imported config/credentials and 2 memory file(s) and 3 past session(s)",
        ),
        (
            RescueSummary {
                config_migrated: false,
                memory_imported: 0,
                sessions_imported: 0,
                warnings: 1,
                declined: None,
            },
            "migration rescue completed with 1 warning(s): imported 0 memory file(s) and 0 past session(s)",
        ),
    ] {
        let rescue = Arc::new(BoundRescue {
            moved,
            calls: Mutex::new(0),
        });
        let fix = surface_bound(Some(rescue.clone()));
        for input in ["/migrate", "/migration"] {
            let (status, json) = send(
                &fix,
                Method::POST,
                "/rt/r1/submit",
                serde_json::json!({"input": input}),
            )
            .await;
            assert_eq!(status, StatusCode::ACCEPTED, "{input}: {json}");
        }
        assert_eq!(
            *rescue.calls.lock().unwrap(),
            2,
            "one producer run per submit"
        );
        let notices = fix.notices.0.lock().unwrap();
        assert_eq!(notices.len(), 2, "and one notice per submit");
        assert_eq!(notices[0], expected);
        assert_eq!(notices[1], expected);
        drop(notices);
        assert!(
            !fix.hub
                .turn_controller(RuntimeId("r1".to_owned()))
                .unwrap()
                .running(),
            "the rescue never starts a turn"
        );
    }
}
