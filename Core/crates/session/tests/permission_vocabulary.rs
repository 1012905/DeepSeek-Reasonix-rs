//! The permission vocabulary at the controller boundary (Go
//! `internal/session/control/permission_vocabulary.go`, plus the boot report in
//! `internal/assembly/boot/permission_rule_notice.go`): the names come from the
//! live registry the turn executes against, a connection namespace stays open
//! rather than unknown, and the dormant walk emits the frozen envelope.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_agent::approval::Policy;
use reasonix_agent::config::AgentConfig;
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::notice_payload::decode_permission_rules_dormant;
use reasonix_session::permission_vocabulary::{SavedRules, vocabulary};
use reasonix_session::turns::{TurnController, TurnControllerParts};
use reasonix_tools::Registry;
use reasonix_tools::wiring::assemble_registry;

/// A controller over the reference-boot registry, so the vocabulary is judged
/// against the same name set a turn executes against.
fn controller(sink: Arc<dyn Sink>, registry: Arc<Registry>) -> Arc<TurnController> {
    let mut cfg = reasonix_provider::config::ClientConfig::new("relay", "http://127.0.0.1:0", "m");
    cfg.api_key = "k".to_owned();
    let provider: Arc<dyn reasonix_provider::Provider> =
        Arc::new(reasonix_provider::config::build_client(&cfg).expect("build client"));
    TurnController::new(TurnControllerParts {
        config: AgentConfig {
            model_ref: "relay/m".to_owned(),
            system_prompt: "test kernel".to_owned(),
            retry_backoff: Some(Duration::ZERO),
            ..AgentConfig::default()
        },
        provider,
        registry,
        sink,
        workspace_root: String::new(),
        session_dir: String::new(),
        label: "m".to_owned(),
        approval: None,
        policy: Policy::default(),
        memory: None,
    })
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Sink for Recorder {
    fn emit(&self, e: Event) {
        self.events.lock().expect("recorder lock").push(e);
    }

    fn record_memory_recall(&self, _a: reasonix_contract::memory_recall::MemoryRecallAudit) {}
}

fn saved(rules: &[(&str, &str)]) -> SavedRules {
    let mut out = SavedRules::default();
    for (list, rule) in rules {
        let target = match *list {
            "allow" => &mut out.allow,
            "ask" => &mut out.ask,
            _ => &mut out.deny,
        };
        target.push((*rule).to_owned());
    }
    out
}

#[test]
fn the_vocabulary_is_the_live_registry_plus_the_proxy() {
    let registry = Arc::new(assemble_registry(""));
    let names = registry.names();
    assert!(!names.is_empty(), "the reference boot registers cards");
    let v = vocabulary(&registry);
    for name in &names {
        assert!(v.names.contains(name), "{name} is not in the vocabulary");
    }
    assert!(
        v.names.iter().any(|n| n == "use_capability"),
        "the proxy a rule can name is in the vocabulary"
    );
    assert!(
        v.open.as_ref().unwrap()("mcp__acme__do") && v.open.as_ref().unwrap()("ext__acme__do"),
        "a namespace a connection supplies after startup stays open"
    );
    assert!(!v.open.as_ref().unwrap()("bash"), "a built-in is not open");
}

#[test]
fn a_rule_naming_a_registered_tool_is_never_dormant() {
    let rec = Arc::new(Recorder::default());
    let ctrl = controller(rec.clone(), Arc::new(assemble_registry("")));
    let bash = saved(&[("deny", "Bash(rm -rf:*)")]);
    // The accessor the mount's handler reads: its vocabulary answers the gate.
    let spoken = ctrl.permission_vocabulary();
    assert!(
        spoken.check("deny", "Bash(rm -rf:*)").is_ok(),
        "the controller's vocabulary knows the card this runtime registered"
    );
    assert!(
        ctrl.dormant_permission_rules(&bash).is_empty(),
        "a rule over a live card matches something"
    );
    assert_eq!(ctrl.report_dormant_permission_rules(&bash), 0);
    assert!(rec.events.lock().unwrap().is_empty(), "nothing is emitted");
}

#[test]
fn an_open_namespace_rule_is_not_judged() {
    let ctrl = controller(Arc::new(Recorder::default()), Arc::new(Registry::new()));
    let mcp = saved(&[
        ("ask", "mcp__github__create_issue"),
        ("deny", "ext__acme__do_thing"),
    ]);
    assert!(
        ctrl.dormant_permission_rules(&mcp).is_empty(),
        "the server that supplies the tool may simply not be connected yet"
    );
}

#[test]
fn the_open_runtime_emits_the_dormant_envelope_in_gate_order() {
    let rec = Arc::new(Recorder::default());
    let ctrl = controller(rec.clone(), Arc::new(assemble_registry("")));
    let named = saved(&[
        ("allow", "ReadTheGhost"),
        ("ask", "GhostAsk"),
        ("deny", "GhostDeny"),
        ("deny", "Bash(rm -rf:*)"),
    ]);
    assert_eq!(ctrl.report_dormant_permission_rules(&named), 3);
    let notices: Vec<Event> = rec
        .events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == "notice")
        .cloned()
        .collect();
    assert_eq!(notices.len(), 1, "the walk is one notice");
    let e = &notices[0];
    assert_eq!(e.code, "permission_rules_dormant");
    assert_eq!(e.level, "warn");
    let payload = decode_permission_rules_dormant(&e.detail).expect("detail decodes");
    let got: Vec<(&str, &str)> = payload
        .rules
        .iter()
        .map(|r| (r.list.as_str(), r.tool.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("deny", "GhostDeny"),
            ("ask", "GhostAsk"),
            ("allow", "ReadTheGhost"),
        ],
        "gate order: deny, ask, allow"
    );
    assert!(
        e.text.contains("\"GhostDeny\"") && e.text.contains("A shell command is written"),
        "the text names the rule it judged: {}",
        e.text
    );
}
