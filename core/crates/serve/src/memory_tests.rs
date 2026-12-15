use super::*;
use axum::http::{Method, header::CONTENT_TYPE};
use reasonix_session::memory::FilesystemMemoryStore;
use reasonix_state::memory::Store;
use reasonix_tools::builtin::memory::MemorySaveRequest;
use tower::ServiceExt;

fn fixture() -> (tempfile::TempDir, FilesystemMemoryStore, std::path::PathBuf) {
    let tmp = crate::test_support::tempdir();
    let memory = FilesystemMemoryStore::new(Store::new(tmp.path().join("memory")));
    let config = tmp.path().join("config.toml");
    (tmp, memory, config)
}

fn app(memory: Option<Arc<FilesystemMemoryStore>>, config: std::path::PathBuf) -> Router {
    memory_routes(memory, config, None)
}

async fn send(app: Router, method: Method, path: &str, body: &str) -> (StatusCode, Vec<u8>) {
    let response = app
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

fn suggest(memory: &FilesystemMemoryStore) -> String {
    memory
        .suggest_memory(MemorySaveRequest {
            name: "quartz".into(),
            title: "  Quartz cache  ".into(),
            description: "  Cache behavior  ".into(),
            fact_type: "project".into(),
            scope: "project".into(),
            body: "The quartz cache body.\n".into(),
            ..MemorySaveRequest::default()
        })
        .unwrap()
}

#[tokio::test]
async fn suggestions_list_is_empty_array_then_oldest_first() {
    let (_tmp, memory, config) = fixture();
    let app = app(Some(Arc::new(memory.clone())), config);
    let (status, body) = send(app.clone(), Method::GET, "/memory/suggestions", "").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(String::from_utf8_lossy(&body), "{\"suggestions\":[]}\n");
    let first = suggest(&memory);
    let second = suggest(&memory);
    let (status, body) = send(app, Method::GET, "/memory/suggestions", "").await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let rows = json["suggestions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], first);
    assert_eq!(rows[1]["id"], second);
    assert_eq!(rows[0]["name"], "quartz");
    assert_eq!(rows[0]["type"], "project");
    assert_eq!(rows[0]["scope"], "project");
    assert!(rows[0]["at"].as_str().unwrap().ends_with('Z'));
}

#[tokio::test]
async fn accept_trims_edits_preserves_body_content_and_inherits_the_original_name() {
    let (_tmp, memory, config) = fixture();
    let id = suggest(&memory);
    let app = app(Some(Arc::new(memory.clone())), config);
    let body = serde_json::json!({
        "id": format!("  {id}  "),
        "title": "  Edited title  ",
        "description": "  Edited description  ",
        "body": "  edited body\nwith  inner  spacing  \n",
        "unknown": true
    });
    let (status, body) = send(
        app,
        Method::POST,
        "/memory/suggestions/accept",
        &body.to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let saved = std::fs::read_to_string(json["path"].as_str().unwrap()).unwrap();
    assert!(saved.contains("name: quartz"));
    assert!(saved.contains("Edited title"));
    assert!(saved.contains("Edited description"));
    assert!(saved.ends_with("---\n\nedited body\nwith  inner  spacing\n"));
    assert!(memory.memory_suggestions().is_empty());
}

#[tokio::test]
async fn accept_validation_failures_keep_the_suggestion() {
    let (_tmp, memory, config) = fixture();
    let id = suggest(&memory);
    let app = app(Some(Arc::new(memory.clone())), config);
    for (body, code) in [
        (serde_json::json!({"id": " "}), crate::refuse::MISSING_FIELD),
        (
            serde_json::json!({"id": id, "description": " "}),
            crate::refuse::BAD_VALUE,
        ),
        (
            serde_json::json!({"id": id, "body": " \n\t"}),
            crate::refuse::BAD_VALUE,
        ),
        (serde_json::json!({"id": "s999"}), crate::refuse::NOT_FOUND),
    ] {
        let (status, bytes) = send(
            app.clone(),
            Method::POST,
            "/memory/suggestions/accept",
            &body.to_string(),
        )
        .await;
        assert_eq!(
            status,
            if code == crate::refuse::NOT_FOUND {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            }
        );
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["code"], code);
    }
    assert_eq!(memory.memory_suggestions().len(), 1);
    let (status, _) = send(app, Method::POST, "/memory/suggestions/accept", "{").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn dismiss_returns_204_then_unknown_id_is_404() {
    let (_tmp, memory, config) = fixture();
    let id = suggest(&memory);
    let app = app(Some(Arc::new(memory.clone())), config);
    let body = serde_json::json!({"id": id}).to_string();
    let (status, bytes) = send(
        app.clone(),
        Method::POST,
        "/memory/suggestions/dismiss",
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(bytes.is_empty());
    let (status, _) = send(app, Method::POST, "/memory/suggestions/dismiss", &body).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn proactive_get_and_post_persist_mode_and_update_runtime() {
    let (tmp, memory, config) = fixture();
    std::fs::write(&config, "[memory]\nrecall_limit = 9\n").unwrap();
    let app = app(Some(Arc::new(memory.clone())), config.clone());
    let (status, body) = send(app.clone(), Method::GET, "/memory/proactive", "").await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["mode"], "ask");
    assert_eq!(json["path"], config.to_string_lossy().as_ref());
    let (status, body) = send(
        app.clone(),
        Method::POST,
        "/memory/proactive",
        r#"{"mode":"auto","unknown":1}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["mode"], "auto");
    assert_eq!(memory.suggest_memory(MemorySaveRequest::default()), None);
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(saved.contains("recall_limit = 9"));
    assert!(saved.contains("proactive = \"auto\""));
    drop(tmp);
}

#[tokio::test]
async fn proactive_validates_requests_and_recovers_malformed_config_only_on_get() {
    let (_tmp, memory, config) = fixture();
    let app = app(Some(Arc::new(memory.clone())), config.clone());
    for (body, status, code) in [
        ("{", StatusCode::BAD_REQUEST, crate::refuse::BAD_BODY),
        (
            r#"{"mode":"AUTO"}"#,
            StatusCode::BAD_REQUEST,
            crate::refuse::BAD_VALUE,
        ),
        (
            &format!("{{\"mode\":\"{}\"}}", "x".repeat(1100)),
            StatusCode::BAD_REQUEST,
            crate::refuse::BAD_BODY,
        ),
    ] {
        let (got, bytes) = send(app.clone(), Method::POST, "/memory/proactive", body).await;
        assert_eq!(got, status);
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["code"], code);
    }
    let original = "[memory\nproactive = \"ask\"\n";
    std::fs::write(&config, original).unwrap();
    let (status, bytes) = send(app.clone(), Method::GET, "/memory/proactive", "").await;
    assert_eq!(status, StatusCode::OK);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["mode"], "ask");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
    let (status, bytes) = send(app, Method::POST, "/memory/proactive", r#"{"mode":"off"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        json["code"], "config.unparsed",
        "a config the kernel could not read keeps one code across every panel"
    );
    assert_eq!(
        json["params"]["path"].as_str().unwrap(),
        std::fs::canonicalize(&config).unwrap().to_string_lossy()
    );
    assert_eq!(json["params"]["line"], 1);
    assert_eq!(std::fs::read_to_string(&config).unwrap(), original);
}

/// The memory read failure that had no producer outside a mock now reaches the
/// boundary from a real store: a memories directory that cannot be listed is
/// its own code, not `not_found` and not the panel's generic rejection.
#[tokio::test]
async fn an_unlistable_memories_directory_keeps_its_own_code() {
    let (tmp, memory, config) = fixture();
    let id = suggest(&memory);
    // The store still points at `memory/`; replace the directory with a file
    // so the next listing fails the way a permission error does.
    let memories = tmp.path().join("memory");
    std::fs::create_dir_all(&memories).unwrap();
    std::fs::rename(&memories, tmp.path().join("memory-moved")).unwrap();
    std::fs::write(&memories, "not a directory").unwrap();
    let app = app(Some(Arc::new(memory)), config);
    let (status, bytes) = send(
        app,
        Method::POST,
        "/memory/suggestions/accept",
        &serde_json::json!({"id": id}).to_string(),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["code"], "memory.directory_unreadable");
    assert!(
        json.get("params").is_none(),
        "Go's memory read reason carries the code and the kernel's message only"
    );
    assert!(!json["error"].as_str().unwrap().is_empty());
}
