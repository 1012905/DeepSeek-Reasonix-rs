//! The queue family's two contracts: the refusal table `writeInboxError`
//! freezes, and the field names the Studio panel reads off the snapshot.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request};
use tower::ServiceExt as _;

use crate::reach::DeviceReach;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_session::turns::TurnControllerParts;
use reasonix_state::sessioninbox::{InboxItemMeta, InboxSnapshot, Limits, Store};

use super::*;

struct Discard;

impl Sink for Discard {
    fn emit(&self, _event: reasonix_contract::eventwire::event::Event) {}

    fn record_memory_recall(&self, _audit: reasonix_contract::memory_recall::MemoryRecallAudit) {}
}

fn controller() -> Arc<TurnController> {
    let mut client =
        reasonix_provider::config::ClientConfig::new("t", "http://127.0.0.1:1", "reasonix-test");
    client.api_key = "k".to_owned();
    TurnController::new(TurnControllerParts {
        config: AgentConfig::default(),
        provider: Arc::new(reasonix_provider::config::build_client(&client).expect("test client")),
        registry: Arc::new(reasonix_tools::Registry::new()),
        sink: Arc::new(Discard),
        workspace_root: String::new(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: reasonix_agent::approval::Policy::default(),
        memory: None,
    })
}

/// A controller whose queue is a real on-disk store, empty at the start.
fn seeded() -> (tempfile::TempDir, Arc<TurnController>) {
    let tmp = crate::test_support::tempdir();
    let store = Arc::new(
        Store::open(&tmp.path().join("session.jsonl"), Limits::default()).expect("open test inbox"),
    );
    let ctrl = controller();
    ctrl.set_inbox(store);
    (tmp, ctrl)
}

async fn call(app: Router, method: Method, path: &str, body: &str) -> (u16, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&raw).unwrap_or_default())
}

/// The whole table, exactly as Go's `writeInboxError` switches it: three
/// conditions a status alone cannot separate (`inbox.empty` is the caller's
/// fault, `inbox.not_found` is a race, the queue's own limits are conflicts).
#[tokio::test]
async fn each_queue_refusal_answers_its_code_and_status() {
    let table = [
        (InboxRefusal::Empty, 400, refuse::INBOX_EMPTY),
        (
            InboxRefusal::ItemTooLarge,
            413,
            refuse::INBOX_ITEM_TOO_LARGE,
        ),
        (
            InboxRefusal::CapacityItems,
            409,
            refuse::INBOX_CAPACITY_ITEMS,
        ),
        (
            InboxRefusal::CapacityBytes,
            409,
            refuse::INBOX_CAPACITY_BYTES,
        ),
        (InboxRefusal::NotFound, 409, refuse::INBOX_NOT_FOUND),
        (InboxRefusal::InvalidState, 409, refuse::INBOX_INVALID_STATE),
        (InboxRefusal::Paused, 409, refuse::INBOX_PAUSED),
        (InboxRefusal::Closed, 409, refuse::INBOX_CLOSED),
        (
            InboxRefusal::SteerApplied,
            409,
            refuse::STEER_ALREADY_APPLIED,
        ),
        (
            InboxRefusal::RetryMayRepeat,
            409,
            refuse::INBOX_RETRY_MAY_REPEAT,
        ),
        (InboxRefusal::ForeignRun, 409, refuse::INBOX_FOREIGN_RUN),
        (InboxRefusal::Unrecovered, 409, refuse::INBOX_UNRECOVERED),
        (
            InboxRefusal::IdempotencyConflict,
            409,
            refuse::INBOX_IDEMPOTENCY_CONFLICT,
        ),
        (
            InboxRefusal::SchemaReadonly,
            409,
            refuse::INBOX_SCHEMA_READONLY,
        ),
        (
            InboxRefusal::InvalidIdempotencyKey,
            400,
            refuse::INBOX_BAD_IDEMPOTENCY_KEY,
        ),
        (
            InboxRefusal::RefreezeUnavailable,
            409,
            refuse::INBOX_REFREEZE_UNAVAILABLE,
        ),
        (InboxRefusal::Unavailable, 500, refuse::INTERNAL_FAILED),
        (InboxRefusal::Other, 500, refuse::INTERNAL_FAILED),
    ];
    for (refusal, status, code) in table {
        let response = refuse_inbox(refusal);
        assert_eq!(response.status().as_u16(), status, "{code} status");
        let raw = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .expect("a refusal body reads");
        let json: serde_json::Value = serde_json::from_slice(&raw).expect("a refusal is JSON");
        assert_eq!(json["code"], code, "{code} envelope");
        assert!(
            json["error"].as_str().is_some_and(|s| !s.is_empty()),
            "{code} carries its English account"
        );
        // No sentence in the shell interpolates a value for these, so a params
        // object would be a field this build invented. Two codes have no shell
        // row and no Go table row either; they answer with this kernel's English.
        assert!(json.get("params").is_none(), "{code} carries no params");
    }
}

#[test]
fn the_projection_names_the_fields_the_panel_reads() {
    let snapshot = InboxSnapshot {
        revision: 7,
        paused: true,
        // Both are Go `omitempty` fields, which is why the panel declares them
        // optional; set here so the names are compared, not merely assumed.
        readonly: true,
        recovered_n: 2,
        items: Some(vec![InboxItemMeta {
            id: "i1".to_owned(),
            preview: "hold the refactor".to_owned(),
            ..InboxItemMeta::default()
        }]),
        ..InboxSnapshot::default()
    };
    let json = serde_json::to_value(&snapshot).expect("serializable");
    for key in [
        "revision",
        "paused",
        "readonly",
        "recoveredCount",
        "items",
        "capacity",
    ] {
        assert!(json.get(key).is_some(), "Queue lost {key}");
    }
    assert_eq!(json["items"][0]["id"], "i1");
    assert_eq!(json["items"][0]["preview"], "hold the refactor");
    for key in ["items", "maxItems", "bytes", "maxBytes"] {
        assert!(
            json["capacity"].get(key).is_some(),
            "QueueCapacity lost {key}"
        );
    }
}

#[tokio::test]
async fn an_empty_queue_answers_an_empty_list_through_the_route() {
    let (_tmp, ctrl) = seeded();
    let (status, json) = call(inbox_routes(Some(ctrl)), Method::GET, "/inbox", "").await;
    assert_eq!(status, 200);
    assert_eq!(
        json["items"],
        serde_json::json!([]),
        "the route folds the store's absent slice, as the reference does: {json}"
    );
    assert_eq!(json["paused"], false);
    assert!(json["capacity"].get("maxItems").is_some());
}

#[tokio::test]
async fn a_queued_line_round_trips_through_the_manifest_and_the_read() {
    let (_tmp, ctrl) = seeded();
    let app = inbox_routes(Some(ctrl.clone()));
    let (status, receipt) = call(
        app.clone(),
        Method::POST,
        "/inbox/items",
        r#"{"input":"hold the refactor","intent":"followup"}"#,
    )
    .await;
    assert_eq!(status, 202, "a queued line answers the receipt: {receipt}");
    let id = receipt["itemId"]
        .as_str()
        .expect("queued item id")
        .to_owned();
    assert_eq!(receipt["disposition"], "queued_followup");

    let (status, manifest) = call(app.clone(), Method::GET, "/inbox", "").await;
    assert_eq!(status, 200);
    assert_eq!(manifest["items"][0]["id"], id.as_str());
    assert!(
        manifest["items"][0]["createdAt"]
            .as_str()
            .is_some_and(|stamp| !stamp.is_empty()),
        "the panel renders each row's time: {manifest}"
    );

    let (status, item) = call(app.clone(), Method::GET, &format!("/inbox/items/{id}"), "").await;
    assert_eq!(status, 200);
    assert_eq!(item["envelope"]["displayText"], "hold the refactor");

    let (status, patched) = call(
        app.clone(),
        Method::PATCH,
        &format!("/inbox/items/{id}"),
        r#"{"input":"hold the refactor until tests pass"}"#,
    )
    .await;
    assert_eq!(status, 200, "an edit answers the new meta: {patched}");
    assert_eq!(patched["preview"], "hold the refactor until tests pass");
}

#[tokio::test]
async fn an_enqueue_with_no_line_refuses_the_missing_field() {
    let (_tmp, ctrl) = seeded();
    let (status, json) = call(inbox_routes(Some(ctrl)), Method::POST, "/inbox/items", "{}").await;
    assert_eq!(status, 400);
    assert_eq!(json["code"], refuse::MISSING_FIELD);
}

#[tokio::test]
async fn reading_a_line_that_is_not_there_refuses_by_code() {
    let (_tmp, ctrl) = seeded();
    let (status, json) = call(
        inbox_routes(Some(ctrl)),
        Method::GET,
        "/inbox/items/gone",
        "",
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(json["code"], refuse::INBOX_NOT_FOUND);
    assert!(
        json.get("params").is_none(),
        "the panel's sentence for this code interpolates nothing"
    );
}

#[tokio::test]
async fn a_queue_route_with_no_controller_answers_the_build_refusal() {
    let app = inbox_routes(None);
    let (status, _) = call(app, Method::GET, "/inbox", "").await;
    assert_eq!(status, 500, "no controller is not an empty queue");
}

/// POST /inbox/items with the pairing the device gate would have marked.
async fn queue_from(app: Router, reach: Option<DeviceReach>) -> String {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri("/inbox/items")
        .header(axum::http::header::CONTENT_TYPE, "application/json");
    if let Some(reach) = reach {
        builder = builder.extension(reach);
    }
    let request = builder
        .body(Body::from(r#"{"input":"hold the refactor"}"#.to_owned()))
        .expect("static request");
    let response = app.oneshot(request).await.expect("router call");
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let raw = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .expect("receipt reads");
    serde_json::from_slice::<serde_json::Value>(&raw).expect("receipt is JSON")["itemId"]
        .as_str()
        .expect("queued id")
        .to_owned()
}

/// Go `viaOf` reads the request's pairing and `chipLine.request` files it on the
/// line, so the durable queue says which device sent it. The host's own window
/// and an unpaired device have no id to stamp.
#[tokio::test]
async fn a_line_queued_through_a_pairing_says_which_device_queued_it() {
    let (_tmp, ctrl) = seeded();
    let app = inbox_routes(Some(ctrl));

    let paired = queue_from(
        app.clone(),
        Some(DeviceReach {
            id: "d1".to_owned(),
            ordinal: 3,
        }),
    )
    .await;
    let (_, item) = call(
        app.clone(),
        Method::GET,
        &format!("/inbox/items/{paired}"),
        "",
    )
    .await;
    assert_eq!(
        item["envelope"]["via"],
        serde_json::json!({"device": "d1", "ordinal": 3}),
        "the pairing the line arrived through is stored with it: {item}"
    );

    for (label, reach) in [
        ("the host's window", None),
        (
            "an unpaired device",
            Some(DeviceReach {
                id: String::new(),
                ordinal: 0,
            }),
        ),
    ] {
        let line = queue_from(app.clone(), reach).await;
        let (_, item) = call(
            app.clone(),
            Method::GET,
            &format!("/inbox/items/{line}"),
            "",
        )
        .await;
        assert!(
            item["envelope"].get("via").is_none(),
            "{label} has no pairing id to invent: {item}"
        );
    }
}
