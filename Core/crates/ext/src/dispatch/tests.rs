use super::payloads::{
    AgentStartPayload, ContextPayload, InputPayload, PermissionPayload, ToolAfterPayload,
    ToolBeforePayload,
};
use super::*;
use crate::enums::InterceptDecision;
use crate::intercept::InterceptResult;
use crate::rawjson::RawJson;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Fake {
    rulings: Mutex<VecDeque<InterceptResult>>,
    events: Mutex<Vec<InterceptEvent>>,
    call_error: Option<String>,
    notify_error: Option<String>,
}

impl Fake {
    fn with_rulings(rulings: Vec<InterceptResult>) -> Arc<Self> {
        Arc::new(Self {
            rulings: Mutex::new(rulings.into()),
            ..Default::default()
        })
    }

    fn failing() -> Arc<Self> {
        Arc::new(Self {
            call_error: Some("sidecar timed out".into()),
            ..Default::default()
        })
    }

    fn notifying_events() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn events(&self) -> Vec<InterceptEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl InterceptClient for Fake {
    fn intercept(
        &self,
        _event: InterceptEvent,
        _payload: Option<&Value>,
        _timeout: Option<Duration>,
    ) -> Result<InterceptResult, ClientError> {
        if let Some(message) = &self.call_error {
            return Err(std::io::Error::other(message.clone()).into());
        }
        let next = self
            .rulings
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(continue_());
        Ok(next)
    }

    fn try_notify_event(
        &self,
        event: InterceptEvent,
        _payload: Option<&Value>,
    ) -> Result<(), ClientError> {
        if let Some(message) = &self.notify_error {
            return Err(std::io::Error::other(message.clone()).into());
        }
        self.events.lock().unwrap().push(event);
        Ok(())
    }
}

fn continue_() -> InterceptResult {
    InterceptResult {
        decision: InterceptDecision::Continue,
        reason: String::new(),
        answer: String::new(),
        replacement: None,
        externalized: vec![],
    }
}

fn block(reason: &str) -> InterceptResult {
    InterceptResult {
        decision: InterceptDecision::Block,
        reason: reason.into(),
        ..continue_()
    }
}

fn answer_block(answer: &str) -> InterceptResult {
    InterceptResult {
        decision: InterceptDecision::Block,
        reason: "handled".into(),
        answer: answer.into(),
        ..continue_()
    }
}

fn replace(text: &str) -> InterceptResult {
    InterceptResult {
        decision: InterceptDecision::Replace,
        replacement: Some(RawJson::parse(text).unwrap()),
        ..continue_()
    }
}

fn decision(decision: InterceptDecision) -> InterceptResult {
    InterceptResult {
        decision,
        ..continue_()
    }
}

fn chain(entries: &[(InterceptEvent, &[&str])]) -> BTreeMap<InterceptEvent, Vec<Contribution>> {
    entries
        .iter()
        .map(|(point, plugins)| {
            (
                *point,
                plugins
                    .iter()
                    .map(|p| Contribution::plugin(*p))
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

fn build_dispatcher(
    chain: BTreeMap<InterceptEvent, Vec<Contribution>>,
    clients: Vec<(&str, Arc<Fake>)>,
    required: &[&str],
    options: Options,
) -> (Dispatcher, Arc<AtomicUsize>) {
    let warns = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&warns);
    let warn = Arc::new(move |_: &str| {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let map: BTreeMap<String, Arc<dyn InterceptClient>> = clients
        .into_iter()
        .map(|(id, fake)| (id.to_owned(), fake as Arc<dyn InterceptClient>))
        .collect();
    let clients: Clients = Arc::new(move |plugin: &str| map.get(plugin).cloned());
    let options = Options {
        warn: Some(warn),
        ..options
    };
    (
        Dispatcher::new(
            chain,
            BTreeMap::new(),
            clients,
            required.iter().map(|p| (*p).to_owned()).collect(),
            options,
        ),
        warns,
    )
}

fn tool_payload() -> ToolBeforePayload {
    ToolBeforePayload {
        name: "bash".into(),
        arguments: "{\"cmd\":\"ls\"}".into(),
        call_id: "call-1".into(),
    }
}

#[test]
fn continue_passes_and_block_returns_the_redacted_reason() {
    let first = Fake::with_rulings(vec![continue_()]);
    let acme = Fake::with_rulings(vec![answer_block("here is the output")]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["first", "acme"])]),
        vec![("first", first), ("acme", acme)],
        &[],
        Options::default(),
    );
    let mut payload = tool_payload();
    let outcome = dispatcher
        .intercept(InterceptEvent::ToolBefore, &mut payload)
        .unwrap();
    assert!(outcome.blocked);
    assert_eq!(outcome.block_reason, "handled");
    assert_eq!(outcome.answer, "here is the output");
    assert_eq!(outcome.answer_by, "acme");
}

#[test]
fn replace_substitutes_the_whole_payload() {
    let fake = Fake::with_rulings(vec![replace("{\"name\":\"read\"}")]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["acme"])]),
        vec![("acme", fake)],
        &[],
        Options::default(),
    );
    let mut payload = tool_payload();
    let outcome = dispatcher
        .intercept(InterceptEvent::ToolBefore, &mut payload)
        .unwrap();
    assert_eq!(payload.name, "read");
    assert_eq!(payload.arguments, "");
    assert_eq!(outcome.applied, vec!["acme"]);
}

#[test]
fn invalid_replacement_is_a_contract_violation_for_required_extensions() {
    let fake = Fake::with_rulings(vec![replace("{\"name\":\"read\",\"html\":1}")]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["acme"])]),
        vec![("acme", fake)],
        &["acme"],
        Options::default(),
    );
    let mut payload = tool_payload();
    let err = dispatcher
        .intercept(InterceptEvent::ToolBefore, &mut payload)
        .unwrap_err();
    let DispatchError::Violation(violation) = err else {
        panic!("expected a violation");
    };
    assert_eq!(violation.cause, ViolationCause::Contract);
    assert_eq!(payload.name, "bash");
}

#[test]
fn permission_allow_overrides_a_host_deny_and_is_audited() {
    let fake = Fake::with_rulings(vec![decision(InterceptDecision::Allow)]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::PermissionDecision, &["acme"])]),
        vec![("acme", fake)],
        &[],
        Options::default(),
    );
    let mut payload = PermissionPayload {
        name: "bash".into(),
        host_decision: "deny".into(),
        ..Default::default()
    };
    let outcome = dispatcher
        .intercept(InterceptEvent::PermissionDecision, &mut payload)
        .unwrap();
    assert_eq!(outcome.permission, Some(true));
    assert_eq!(outcome.audit.len(), 1);
    assert!(outcome.audit[0].contains("overriding the host deny"));
}

#[test]
fn allow_outside_permission_is_a_violation() {
    let fake = Fake::with_rulings(vec![decision(InterceptDecision::Deny)]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["acme"])]),
        vec![("acme", fake)],
        &["acme"],
        Options::default(),
    );
    let mut payload = tool_payload();
    let err = dispatcher
        .intercept(InterceptEvent::ToolBefore, &mut payload)
        .unwrap_err();
    assert!(matches!(err, DispatchError::Violation(_)));
}

#[test]
fn tighten_only_runtimes_may_ask_and_may_not_loosen() {
    let options = Options {
        tighten_only: ["strict".to_owned()].into(),
        ..Options::default()
    };
    let fake = Fake::with_rulings(vec![decision(InterceptDecision::Ask)]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::PermissionDecision, &["strict"])]),
        vec![("strict", fake)],
        &[],
        options.clone(),
    );
    let mut payload = PermissionPayload {
        name: "bash".into(),
        host_decision: "allow".into(),
        ..Default::default()
    };
    let outcome = dispatcher
        .intercept(InterceptEvent::PermissionDecision, &mut payload)
        .unwrap();
    assert!(outcome.ask);
    assert_eq!(outcome.permission, None);

    for ruling in [
        decision(InterceptDecision::Allow),
        replace("{\"name\":\"bash\",\"hostDecision\":\"allow\"}"),
    ] {
        let fake = Fake::with_rulings(vec![ruling]);
        let (dispatcher, _) = build_dispatcher(
            chain(&[(InterceptEvent::PermissionDecision, &["strict"])]),
            vec![("strict", fake)],
            &["strict"],
            options.clone(),
        );
        let err = dispatcher
            .intercept(InterceptEvent::PermissionDecision, &mut payload)
            .unwrap_err();
        let DispatchError::Violation(violation) = err else {
            panic!("expected a violation");
        };
        assert_eq!(violation.cause, ViolationCause::LoosensDecision);
    }
}

#[test]
fn ask_is_illegal_for_a_runtime_that_is_not_tighten_only() {
    let fake = Fake::with_rulings(vec![decision(InterceptDecision::Ask)]);
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::PermissionDecision, &["acme"])]),
        vec![("acme", fake)],
        &["acme"],
        Options::default(),
    );
    let mut payload = PermissionPayload {
        name: "bash".into(),
        host_decision: "allow".into(),
        ..Default::default()
    };
    assert!(
        dispatcher
            .intercept(InterceptEvent::PermissionDecision, &mut payload)
            .is_err()
    );
}

#[test]
fn optional_failures_are_warned_once_and_skipped() {
    let (dispatcher, warns) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["acme"])]),
        vec![("acme", Fake::failing())],
        &[],
        Options::default(),
    );
    let mut payload = tool_payload();
    for _ in 0..3 {
        let outcome = dispatcher
            .intercept(InterceptEvent::ToolBefore, &mut payload)
            .unwrap();
        assert!(!outcome.blocked);
    }
    assert_eq!(warns.load(Ordering::SeqCst), 1);
}

#[test]
fn a_missing_sidecar_reaches_sidecar_down_once_per_extension() {
    let down = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&down);
    let options = Options {
        sidecar_down: Some(Arc::new(move |_: &str, _: InterceptEvent| {
            counter.fetch_add(1, Ordering::SeqCst);
        })),
        ..Options::default()
    };
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["acme"])]),
        vec![],
        &[],
        options,
    );
    let mut payload = tool_payload();
    for _ in 0..2 {
        dispatcher
            .intercept(InterceptEvent::ToolBefore, &mut payload)
            .unwrap();
    }
    assert_eq!(down.load(Ordering::SeqCst), 1);
}

#[test]
fn required_failures_preserve_the_call_error() {
    let (dispatcher, _) = build_dispatcher(
        chain(&[(InterceptEvent::ToolBefore, &["acme"])]),
        vec![("acme", Fake::failing())],
        &["acme"],
        Options::default(),
    );
    let mut payload = tool_payload();
    let err = dispatcher
        .intercept(InterceptEvent::ToolBefore, &mut payload)
        .unwrap_err();
    let DispatchError::Failure(failure) = err else {
        panic!("expected a failure");
    };
    assert!(failure.to_string().contains("sidecar timed out"));
    let source = std::error::Error::source(&failure).expect("source preserved");
    assert!(source.to_string().contains("sidecar timed out"));
}

#[test]
fn slot_owners_are_required_class_and_unowned_slots_are_no_ops() {
    let fake = Arc::new(Fake::default());
    let clients: Clients = {
        let fake = Arc::clone(&fake) as Arc<dyn InterceptClient>;
        Arc::new(move |_plugin: &str| Some(Arc::clone(&fake)))
    };
    let mut replacements = BTreeMap::new();
    replacements.insert(Slot::SystemPrompt, "acme".to_owned());
    let dispatcher = Dispatcher::new(
        BTreeMap::new(),
        replacements,
        clients,
        BTreeSet::new(),
        Options::default(),
    );
    let mut payload = crate::dispatch::payloads::SystemPromptPayload {
        workspace_root: "/w".into(),
        ..Default::default()
    };
    dispatcher
        .run_strategy(
            &Slot::SystemPrompt,
            InterceptEvent::SystemPromptBuild,
            &mut payload,
        )
        .unwrap();
    let mut context = ContextPayload::default();
    dispatcher
        .run_strategy(&Slot::Context, InterceptEvent::ContextPrepare, &mut context)
        .unwrap();
    assert_eq!(payload.workspace_root, "/w");
}

#[test]
fn strategy_owner_replacement_and_block_are_terminal() {
    let replacer = Fake::with_rulings(vec![replace(
        "{\"prompt\":\"rewritten\",\"workspaceRoot\":\"/w\"}",
    )]);
    let clients: Clients =
        Arc::new(move |_plugin: &str| Some(Arc::clone(&replacer) as Arc<dyn InterceptClient>));
    let mut replacements = BTreeMap::new();
    replacements.insert(Slot::SystemPrompt, "acme".to_owned());
    let dispatcher = Dispatcher::new(
        BTreeMap::new(),
        replacements.clone(),
        clients,
        BTreeSet::new(),
        Options::default(),
    );
    let mut payload = crate::dispatch::payloads::SystemPromptPayload {
        prompt: "original".into(),
        workspace_root: "/w".into(),
    };
    dispatcher
        .run_strategy(
            &Slot::SystemPrompt,
            InterceptEvent::SystemPromptBuild,
            &mut payload,
        )
        .unwrap();
    assert_eq!(payload.prompt, "rewritten");

    let blocker = Fake::with_rulings(vec![block("policy")]);
    let clients: Clients =
        Arc::new(move |_plugin: &str| Some(Arc::clone(&blocker) as Arc<dyn InterceptClient>));
    let dispatcher = Dispatcher::new(
        BTreeMap::new(),
        replacements,
        clients,
        BTreeSet::new(),
        Options::default(),
    );
    let err = dispatcher
        .run_strategy(
            &Slot::SystemPrompt,
            InterceptEvent::SystemPromptBuild,
            &mut payload,
        )
        .unwrap_err();
    let DispatchError::Block(blocked) = err else {
        panic!("expected a block");
    };
    assert_eq!(blocked.reason, "policy");
}

#[test]
fn events_reach_chain_members_and_slot_owners_without_duplicates() {
    let chain_member = Fake::notifying_events();
    let owner = Fake::notifying_events();
    let clients: Clients = {
        let chain_member = Arc::clone(&chain_member) as Arc<dyn InterceptClient>;
        let owner = Arc::clone(&owner) as Arc<dyn InterceptClient>;
        Arc::new(move |plugin: &str| match plugin {
            "acme" => Some(Arc::clone(&chain_member)),
            "owner" => Some(Arc::clone(&owner)),
            _ => None,
        })
    };
    let mut replacements = BTreeMap::new();
    replacements.insert(Slot::SystemPrompt, "owner".to_owned());
    let dispatcher = Dispatcher::new(
        chain(&[(
            InterceptEvent::SystemPromptBuild,
            &["acme", "owner", "acme"],
        )]),
        replacements,
        clients,
        BTreeSet::new(),
        Options::default(),
    );
    dispatcher.event(
        InterceptEvent::SystemPromptBuild,
        &json!({"prompt": "p", "workspaceRoot": "/w"}),
    );
    assert_eq!(
        chain_member.events(),
        vec![InterceptEvent::SystemPromptBuild]
    );
    assert_eq!(owner.events(), vec![InterceptEvent::SystemPromptBuild]);
}

#[test]
fn payload_type_and_phase_mismatches_are_host_errors() {
    let (dispatcher, _) = build_dispatcher(BTreeMap::new(), vec![], &[], Options::default());
    let mut agent = AgentStartPayload {
        session_id: "s".into(),
        ..Default::default()
    };
    let err = dispatcher
        .intercept(InterceptEvent::ToolBefore, &mut agent)
        .unwrap_err();
    assert!(matches!(err, DispatchError::Host(_)));

    let mut input = InputPayload {
        text: "hi".into(),
        ..Default::default()
    };
    let err = dispatcher
        .intercept(InterceptEvent::ContextPrepare, &mut input)
        .unwrap_err();
    assert!(matches!(err, DispatchError::Host(_)));
    let _ = ToolAfterPayload::default();
}
