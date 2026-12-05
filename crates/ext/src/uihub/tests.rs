use super::*;
use crate::enums::{UIFieldKind, UIRequestKind, UISurfaceKind};
use crate::rawjson::RawJson;
use crate::session::{
    PromptSubmitParams, PromptSubmitResult, SessionReadParams, SessionReadResult,
};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct FakeAction {
    actions: AtomicUsize,
    submits: AtomicUsize,
    message: String,
}

impl ActionClient for FakeAction {
    fn ui_action(&self, _params: UIActionParams) -> Result<UIActionResult, ClientError> {
        self.actions.fetch_add(1, Ordering::SeqCst);
        Ok(UIActionResult {
            accepted: true,
            message: self.message.clone(),
        })
    }

    fn ui_submit(&self, _params: UISubmitParams) -> Result<UISubmitResult, ClientError> {
        self.submits.fetch_add(1, Ordering::SeqCst);
        Ok(UISubmitResult { accepted: true })
    }
}

#[derive(Default)]
struct FakeSession {
    reads: AtomicUsize,
    plugin_seen: Mutex<String>,
}

impl SessionAccess for FakeSession {
    fn read_session(
        &self,
        plugin: &str,
        _params: SessionReadParams,
    ) -> Result<SessionReadResult, ClientError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        *self.plugin_seen.lock().unwrap() = plugin.to_owned();
        Ok(SessionReadResult::default())
    }

    fn submit_prompt(
        &self,
        _plugin: &str,
        params: PromptSubmitParams,
    ) -> Result<PromptSubmitResult, ClientError> {
        Ok(PromptSubmitResult {
            queued: params.text.len() < 10,
            refused: if params.text.len() < 10 {
                String::new()
            } else {
                crate::session::PROMPT_REFUSED_TOO_LONG.into()
            },
        })
    }
}

fn raw(text: &str) -> RawJson {
    RawJson::parse(text).unwrap()
}

fn publish_params(kind: UISurfaceKind, surface: &str, payload: &str) -> UIPublishParams {
    UIPublishParams {
        surface_id: surface.into(),
        session_id: "s-1".into(),
        generation: 3,
        kind,
        payload: raw(payload),
    }
}

fn request_params(kind: UIRequestKind, payload: &str) -> UIRequestParams {
    UIRequestParams {
        surface_id: "req-1".into(),
        session_id: "s-1".into(),
        generation: 3,
        kind,
        payload: raw(payload),
    }
}

fn hub_with_emit(events: Arc<Mutex<Vec<Event>>>) -> Arc<Hub> {
    Arc::new(Hub::new(Options {
        session_id: "s-1".into(),
        generation: 3,
        emit: Some(Arc::new(move |event| {
            events.lock().unwrap().push(event);
        })),
        ..Options::default()
    }))
}

#[test]
fn publish_requires_a_bound_client() {
    let hub = hub_with_emit(Arc::new(Mutex::new(vec![])));
    let err = hub
        .publish(publish_params(
            UISurfaceKind::Status,
            "st",
            "{\"label\":\"x\"}",
        ))
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::Internal);
    assert!(err.message.contains("unknown extension client"));
}

#[test]
fn publish_emits_status_and_surface_events() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let hub = hub_with_emit(Arc::clone(&events));
    let handler = hub.handler_for("acme");
    let accepted = handler
        .publish(publish_params(
            UISurfaceKind::Status,
            "st",
            "{\"label\":\"syncing\"}",
        ))
        .unwrap();
    assert!(accepted.accepted);
    let accepted = handler
        .publish(publish_params(
            UISurfaceKind::Card,
            "card-1",
            "{\"title\":\"Plan\"}",
        ))
        .unwrap();
    assert!(accepted.accepted);
    let events = events.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, EVENT_EXTENSION_STATUS);
    assert_eq!(events[1].kind, EVENT_EXTENSION_SURFACE);
    assert_eq!(
        events[0].extension.as_ref().unwrap().plugin_id.as_str(),
        "acme"
    );
    drop(events);
    let surfaces = hub.surfaces();
    assert_eq!(surfaces.len(), 2);
    assert_eq!(surfaces[0].surface_id, "card-1");
}

#[test]
fn two_installed_extensions_expose_surfaces_in_stable_order() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let hub = hub_with_emit(Arc::clone(&events));

    let alpha = hub.handler_for("alpha");
    alpha
        .publish(publish_params(
            UISurfaceKind::Card,
            "card-a",
            "{\"title\":\"Alpha\"}",
        ))
        .unwrap();
    let beta = hub.handler_for("beta");
    beta.publish(publish_params(
        UISurfaceKind::Card,
        "card-b",
        "{\"title\":\"Beta\"}",
    ))
    .unwrap();

    let surfaces = hub.surfaces();
    assert_eq!(surfaces.len(), 2);
    assert_eq!(surfaces[0].plugin_id, "alpha");
    assert_eq!(surfaces[0].surface_id, "card-a");
    assert_eq!(surfaces[1].plugin_id, "beta");
    assert_eq!(surfaces[1].surface_id, "card-b");

    // Repeated reads keep the same order: the enumeration is keyed, not arrival
    // ordered.
    let again = hub.surfaces();
    assert_eq!(
        again
            .iter()
            .map(|s| s.plugin_id.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha", "beta"]
    );
}

#[test]
fn stale_generation_and_unbound_session_are_silent_drops() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let hub = hub_with_emit(Arc::clone(&events));
    let handler = hub.handler_for("acme");
    let mut params = publish_params(UISurfaceKind::Status, "st", "{\"label\":\"x\"}");
    params.generation = 2;
    assert!(!handler.publish(params.clone()).unwrap().accepted);
    params.generation = 3;
    params.session_id = "other".into();
    assert!(!handler.publish(params).unwrap().accepted);
    assert!(events.lock().unwrap().is_empty());
}

#[test]
fn publications_redact_credentials_at_the_boundary() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let hub = hub_with_emit(Arc::clone(&events));
    let handler = hub.handler_for("acme");
    handler
        .publish(publish_params(
            UISurfaceKind::Status,
            "st",
            "{\"label\":\"api key: relaykey_abcdefghijklmn\"}",
        ))
        .unwrap();
    let events = events.lock().unwrap();
    let status = events[0]
        .extension
        .as_ref()
        .unwrap()
        .status
        .clone()
        .unwrap();
    assert!(!status.label.contains("relaykey_abcdefghijklmn"));
}

#[test]
fn surface_memory_is_bounded_and_a_crash_expires_them() {
    let hub = hub_with_emit(Arc::new(Mutex::new(vec![])));
    let handler = hub.handler_for("acme");
    for index in 0..MAX_REMEMBERED_SURFACES {
        let surface = format!("card-{index}");
        assert!(
            handler
                .publish(publish_params(
                    UISurfaceKind::Card,
                    &surface,
                    "{\"title\":\"t\"}"
                ))
                .unwrap()
                .accepted
        );
    }
    let err = handler
        .publish(publish_params(
            UISurfaceKind::Card,
            "card-overflow",
            "{\"title\":\"t\"}",
        ))
        .unwrap_err();
    assert_eq!(err.message, crate::uihub::replay::ERR_SURFACE_LIMIT);
    hub.client_crashed("acme");
    let surfaces = hub.surfaces();
    assert_eq!(surfaces.len(), MAX_REMEMBERED_SURFACES);
    assert!(surfaces.iter().all(|s| s.code == "surface.expired"));
    let err = handler
        .publish(publish_params(
            UISurfaceKind::Status,
            "st",
            "{\"label\":\"x\"}",
        ))
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::ProviderInterrupted);
}

#[test]
fn a_generation_rebind_expires_remembered_surfaces() {
    let hub = hub_with_emit(Arc::new(Mutex::new(vec![])));
    let handler = hub.handler_for("acme");
    handler
        .publish(publish_params(
            UISurfaceKind::Card,
            "c1",
            "{\"title\":\"t\"}",
        ))
        .unwrap();
    hub.bind_generation("s-1", 4);
    let surfaces = hub.surfaces();
    assert_eq!(surfaces.len(), 1);
    assert_eq!(surfaces[0].code, "surface.expired");
    hub.bind_generation("s-2", 4);
    assert!(hub.surfaces().is_empty());
}

#[test]
fn request_answers_cancelled_when_stale_and_unknown_method_without_a_seam() {
    let hub = hub_with_emit(Arc::new(Mutex::new(vec![])));
    let handler = hub.handler_for("acme");
    let mut params = request_params(UIRequestKind::Confirm, "{\"message\":\"Proceed?\"}");
    params.generation = 1;
    assert!(handler.request(params).unwrap().cancelled);

    let fresh = request_params(UIRequestKind::Confirm, "{\"message\":\"Proceed?\"}");
    let err = handler.request(fresh).unwrap_err();
    assert_eq!(err.reason, ErrorReason::UnknownMethod);
}

#[test]
fn request_blocks_through_the_seam_with_redacted_text() {
    let seen = Arc::new(Mutex::new(None::<HubRequest>));
    let captured = Arc::clone(&seen);
    let hub = Arc::new(Hub::new(Options {
        session_id: "s-1".into(),
        generation: 3,
        request: Some(Arc::new(move |request: HubRequest| {
            *captured.lock().unwrap() = Some(request);
            let mut values = BTreeMap::new();
            values.insert("value".to_owned(), serde_json::Value::Bool(true));
            Ok((values, false))
        })),
        ..Options::default()
    }));
    let handler = hub.handler_for("acme");
    let result = handler
        .request(request_params(
            UIRequestKind::Confirm,
            "{\"message\":\"api key: relaykey_abcdefghijklmn\"}",
        ))
        .unwrap();
    assert!(!result.cancelled);
    assert_eq!(
        result.values.get("value"),
        Some(&serde_json::Value::Bool(true))
    );
    let request = seen.lock().unwrap().clone().unwrap();
    assert_eq!(request.plugin_id, "acme");
    assert!(!request.message.contains("relaykey_abcdefghijklmn"));
}

#[test]
fn actions_register_namespace_validate_and_dedup() {
    let warnings = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&warnings);
    let hub = Arc::new(Hub::new(Options {
        session_id: "s-1".into(),
        generation: 3,
        warn: Some(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
        ..Options::default()
    }));
    assert!(
        hub.register_actions(
            "acme",
            &[UIActionDecl {
                action_id: "Not Valid!".into(),
                label: String::new(),
            }]
        )
        .is_err()
    );
    hub.register_actions(
        "acme",
        &[
            UIActionDecl {
                action_id: "refresh".into(),
                label: "Refresh".into(),
            },
            UIActionDecl {
                action_id: "refresh".into(),
                label: "Again".into(),
            },
        ],
    )
    .unwrap();
    assert_eq!(warnings.load(Ordering::SeqCst), 1);
    let actions = hub.actions();
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0].slash, "/acme:refresh");
    assert_eq!(
        parse_slash_name("/acme:refresh"),
        Some(("acme".into(), "refresh".into()))
    );
    assert!(parse_slash_name("acme:refresh").is_none());
    assert!(parse_slash_name("/acme:Refresh").is_none());
}

#[test]
fn invoke_action_and_submit_reach_the_live_client() {
    let action = Arc::new(FakeAction {
        message: "api key: relaykey_abcdefghijklmn".into(),
        ..Default::default()
    });
    let resolver: ClientResolver = {
        let action = Arc::clone(&action) as Arc<dyn ActionClient>;
        Arc::new(move |_plugin: &str| Some(Arc::clone(&action)))
    };
    let hub = Arc::new(Hub::new(Options {
        session_id: "s-1".into(),
        generation: 3,
        resolve: Some(resolver),
        ..Options::default()
    }));
    hub.register_actions(
        "acme",
        &[UIActionDecl {
            action_id: "refresh".into(),
            label: "Refresh".into(),
        }],
    )
    .unwrap();
    let result = hub
        .invoke_action("acme", "refresh", "s-1", BTreeMap::new())
        .unwrap();
    assert!(result.accepted);
    assert!(!result.message.contains("relaykey_abcdefghijklmn"));
    assert_eq!(action.actions.load(Ordering::SeqCst), 1);

    let err = hub
        .invoke_action("acme", "other", "s-1", BTreeMap::new())
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::InvalidParams);
    let err = hub
        .submit("acme", "form-1", "old-session", BTreeMap::new())
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::InvalidParams);
    assert!(
        hub.submit("acme", "form-1", "s-1", BTreeMap::new())
            .unwrap()
            .accepted
    );
    assert_eq!(action.submits.load(Ordering::SeqCst), 1);
    assert!(hub.submit("acme", "  ", "s-1", BTreeMap::new()).is_err());
}

#[test]
fn session_access_is_bound_to_the_connection_not_the_params() {
    let session = Arc::new(FakeSession::default());
    let hub = Arc::new(Hub::new(Options {
        session_id: "s-1".into(),
        generation: 3,
        session: Some(Arc::clone(&session) as Arc<dyn SessionAccess>),
        ..Options::default()
    }));
    let handler = hub.handler_for("acme");
    let read = handler
        .read_session(SessionReadParams {
            what: crate::session::SessionReadKind::Usage,
            limit: 0,
        })
        .unwrap();
    assert_eq!(read, SessionReadResult::default());
    assert_eq!(session.reads.load(Ordering::SeqCst), 1);
    assert_eq!(*session.plugin_seen.lock().unwrap(), "acme");

    let refused = handler
        .submit_prompt(PromptSubmitParams {
            text: "x".repeat(32),
        })
        .unwrap();
    assert_eq!(refused.refused, crate::session::PROMPT_REFUSED_TOO_LONG);

    let unbound = hub.handler_for("other");
    hub.client_crashed("other");
    let err = unbound
        .read_session(SessionReadParams {
            what: crate::session::SessionReadKind::Messages,
            limit: 1,
        })
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::ProviderInterrupted);

    let bare = Hub::new(Options {
        session_id: "s-1".into(),
        generation: 3,
        ..Options::default()
    });
    let bare = Arc::new(bare);
    let handler = bare.handler_for("acme");
    let err = handler
        .read_session(SessionReadParams {
            what: crate::session::SessionReadKind::Messages,
            limit: 1,
        })
        .unwrap_err();
    assert_eq!(err.reason, ErrorReason::UnknownMethod);
}

#[test]
fn ask_request_fn_maps_confirm_and_multiselect_answers() {
    let ask = Arc::new(
        |questions: Vec<reasonix_contract::eventwire::ask::AskQuestion>| {
            assert_eq!(questions.len(), 2);
            assert_eq!(questions[0].options.len(), 2);
            assert_eq!(questions[0].options[0].label, CONFIRM_YES);
            assert!(questions[1].multi);
            Ok(vec![
                ("proceed".to_owned(), vec!["Yes".to_owned()]),
                ("pick".to_owned(), vec!["a".to_owned(), "b".to_owned()]),
            ])
        },
    );
    let request = HubRequest {
        plugin_id: "acme".into(),
        surface_id: "req".into(),
        session_id: "s-1".into(),
        kind: UIRequestKind::Confirm,
        title: "Title".into(),
        message: "Message".into(),
        fields: vec![
            UIFormField {
                key: "proceed".into(),
                label: "Proceed?".into(),
                kind: UIFieldKind::Confirm,
                ..Default::default()
            },
            UIFormField {
                key: "pick".into(),
                label: "Pick".into(),
                kind: UIFieldKind::Multiselect,
                options: vec!["a".into(), "b".into()],
                ..Default::default()
            },
        ],
    };
    let (values, cancelled) = ask_request_fn(ask)(request).unwrap();
    assert!(!cancelled);
    assert_eq!(values.get("proceed"), Some(&serde_json::json!(true)));
    assert_eq!(values.get("pick"), Some(&serde_json::json!(["a", "b"])));
}

#[test]
fn ask_request_fn_reports_a_dismissal_when_nothing_is_selected() {
    let ask = Arc::new(
        |_questions: Vec<reasonix_contract::eventwire::ask::AskQuestion>| {
            Ok(vec![("value".to_owned(), vec![])])
        },
    );
    let request = HubRequest {
        plugin_id: "acme".into(),
        surface_id: "req".into(),
        session_id: "s-1".into(),
        kind: UIRequestKind::Input,
        title: String::new(),
        message: "Type".into(),
        fields: vec![],
    };
    let (values, cancelled) = ask_request_fn(ask)(request).unwrap();
    assert!(cancelled);
    assert!(values.is_empty());
}
