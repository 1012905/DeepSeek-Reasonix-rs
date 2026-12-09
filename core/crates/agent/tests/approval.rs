//! Approval oracles ported from Go `internal/session/control/approval*_test.go`
//! and `internal/assembly/boot/effect_ask_timeout_test.go` at the Gate/Asker
//! seam: the verdict matrix, timeout-as-blocked, ask timeout, and decision
//! receipt identity. The controller-level gated → asked → answered turn is
//! in `core/crates/session/tests/approval.rs`.

mod support;

use std::sync::Arc;
use std::time::Duration;

use reasonix_agent::Gate;
use reasonix_agent::approval::{
    ApprovalBroker, ApprovalConfig, AskAnswer, BrokerAsker, DecisionInput, HeadlessGate,
    InteractiveGate, mode, policy_for_mode,
};
use reasonix_agent::seams::Asker;
use reasonix_contract::eventwire::ask::AskQuestion;
use reasonix_safety::permission::{
    Policy, REFUSAL_DENY_RULE, REFUSAL_READ_ONLY, REFUSAL_UNATTENDED,
};

fn raw(s: &str) -> serde_json::Value {
    serde_json::from_str(s).expect("args parse")
}

#[test]
fn verdict_matrix_modes_and_read_only_posture() {
    let base = Policy::new("ask", &["read_file"], &["bash(rm:*)"], &["bash(git push*)"]);
    let ask = InteractiveGate::new(
        &ApprovalBroker::new(
            ApprovalConfig {
                mode: mode::ASK,
                timeout: Duration::ZERO,
            },
            Arc::new(reasonix_state::sessionstore::Session::new("")),
            Arc::new(reasonix_agent::sink::Discard),
        ),
        &base,
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::ZERO,
        },
    );
    // A denied command keeps its own code in every mode.
    let v = ask.verdict("bash", &raw(r#"{"command":"git push origin"}"#), false);
    assert!(!v.allow && v.code == REFUSAL_DENY_RULE, "{v:?}");
    let v = ask.verdict("read_file", &raw(r#"{"path":"a"}"#), true);
    assert!(v.allow, "a declared reader runs: {v:?}");

    // dontAsk and readOnly block without opening a prompt: no approver, so a
    // would-ask call fails closed instead of inventing an allow.
    let dont = InteractiveGate::new(
        &ApprovalBroker::new(
            ApprovalConfig {
                mode: mode::DONT_ASK,
                timeout: Duration::ZERO,
            },
            Arc::new(reasonix_state::sessionstore::Session::new("")),
            Arc::new(reasonix_agent::sink::Discard),
        ),
        &base,
        &ApprovalConfig {
            mode: mode::DONT_ASK,
            timeout: Duration::ZERO,
        },
    );
    let v = dont.verdict("bash", &raw(r#"{"command":"go build"}"#), false);
    assert!(!v.allow, "dontAsk refuses a would-ask writer: {v:?}");

    let ro = InteractiveGate::new(
        &ApprovalBroker::new(
            ApprovalConfig {
                mode: mode::READ_ONLY,
                timeout: Duration::ZERO,
            },
            Arc::new(reasonix_state::sessionstore::Session::new("")),
            Arc::new(reasonix_agent::sink::Discard),
        ),
        &base,
        &ApprovalConfig {
            mode: mode::READ_ONLY,
            timeout: Duration::ZERO,
        },
    );
    let v = ro.verdict("bash", &raw(r#"{"command":"go build"}"#), false);
    assert!(!v.allow && v.code == REFUSAL_READ_ONLY, "readOnly: {v:?}");

    // Mode shapes only the fallback; explicit rules survive.
    let auto = policy_for_mode(&base, mode::AUTO);
    assert_eq!(auto.mode, reasonix_safety::permission::Decision::Allow);
    assert_eq!(auto.ask.len(), 3);
    assert_eq!(auto.deny.len(), 1);
}

#[test]
fn headless_gate_preserves_the_configured_fallback_deny() {
    let gate = HeadlessGate::new(&Policy::new("deny", &[], &[], &[]));
    let verdict = gate.check_verdict("write_file", &raw(r#"{"path":"a.txt"}"#), false);
    assert!(
        !verdict.allow,
        "configured fallback Deny must survive: {verdict:?}"
    );
    assert_eq!(verdict.refusal_code, REFUSAL_UNATTENDED);
}

#[test]
fn headless_unsandboxed_media_ask_fails_closed_without_overriding_user_rules() {
    let args = raw(r#"{"path":"demo.mp4"}"#);
    let asked = HeadlessGate::new(&Policy::new("ask", &[], &["read_video"], &[]));
    let verdict = asked.check_verdict("read_video", &args, true);
    assert!(
        !verdict.allow,
        "unattended media decode must not run: {verdict:?}"
    );
    assert_eq!(verdict.refusal_code, REFUSAL_UNATTENDED);

    let allowed = HeadlessGate::new(&Policy::new("ask", &["read_video"], &[], &[]));
    assert!(
        allowed.check_verdict("read_video", &args, true).allow,
        "an explicit user Allow remains authoritative"
    );

    let denied = HeadlessGate::new(&Policy::new("allow", &[], &[], &["read_video"]));
    let verdict = denied.check_verdict("read_video", &args, true);
    assert!(
        !verdict.allow,
        "an explicit user Deny remains authoritative"
    );
    assert_eq!(verdict.refusal_code, REFUSAL_DENY_RULE);
}

#[test]
fn memory_writes_ignore_auto_allow_session_rules_and_persisted_allow_rules() {
    let base = Policy::new("allow", &["remember", "forget"], &[], &[]).with_session_allow(&[
        "remember",
        "forget",
        "write_file",
    ]);
    for posture in [mode::ASK, mode::AUTO, mode::DONT_ASK, mode::READ_ONLY] {
        let shaped = policy_for_mode(&base, posture);
        assert_eq!(
            shaped
                .session_allow
                .iter()
                .map(|rule| rule.tool.as_str())
                .collect::<Vec<_>>(),
            vec!["write_file"],
            "{posture} must strip fresh-human session grants"
        );
        for tool in ["remember", "forget"] {
            assert!(
                shaped.ask.iter().any(|rule| rule.tool == tool),
                "{posture} must ask before configured allow rules for {tool}"
            );
        }
    }
    let yolo = policy_for_mode(&base, mode::YOLO);
    assert!(!yolo.ask.iter().any(|rule| rule.tool == "remember"));
    assert!(!yolo.ask.iter().any(|rule| rule.tool == "forget"));
    assert_eq!(
        yolo.session_allow[0].tool, "write_file",
        "YOLO still drops fresh-human session grants"
    );

    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            mode: mode::AUTO,
            timeout: Duration::from_millis(25),
        },
        Arc::new(reasonix_state::sessionstore::Session::new("")),
        rec.clone(),
    );
    let gate = InteractiveGate::new(
        &broker,
        &base,
        &ApprovalConfig {
            mode: mode::AUTO,
            timeout: Duration::from_millis(25),
        },
    );
    for tool in ["remember", "forget"] {
        let verdict = gate.verdict(
            tool,
            &raw(r#"{"name":"x","description":"d","body":"b"}"#),
            false,
        );
        assert!(
            !verdict.allow,
            "auto cannot answer a fresh-human {tool} call"
        );
        assert_eq!(verdict.code, REFUSAL_UNATTENDED, "{verdict:?}");
    }
    assert_eq!(rec.events_of("approval_request").len(), 2);
}

#[test]
fn memory_approval_answers_cannot_grant_session_or_persist_authorization() {
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(100),
        },
        Arc::new(reasonix_state::sessionstore::Session::new("")),
        rec.clone(),
    );
    let gate = Arc::new(InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(100),
        },
    ));
    let args = raw(r#"{"name":"x","description":"d","body":"b"}"#);
    let waiting = gate.clone();
    let handle = std::thread::spawn(move || waiting.verdict("remember", &args, false));
    let id = loop {
        let reqs = rec.events_of("approval_request");
        if let Some(approval) = reqs.first().and_then(|event| event.approval.as_ref()) {
            assert!(approval.fresh, "the card names the fresh-human decision");
            assert!(!approval.allows_session);
            assert!(!approval.allows_persist);
            break approval.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(broker.decide(
        &id,
        DecisionInput {
            allow: true,
            session: true,
            persist: true,
        }
    ));
    assert!(handle.join().expect("gate thread").allow);

    let second = gate.verdict(
        "remember",
        &raw(r#"{"name":"x","description":"d","body":"b"}"#),
        false,
    );
    assert!(
        !second.allow,
        "the first answer cannot authorize a later call"
    );
    assert_eq!(second.code, REFUSAL_UNATTENDED, "{second:?}");
    assert_eq!(rec.events_of("approval_request").len(), 2);
    let receipts = rec.events_of("notice");
    assert!(receipts.iter().any(|event| {
        event
            .decision_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.id == id && receipt.outcome == "allow_once")
    }));
}

#[test]
fn fresh_neighbors_keep_the_session_grants_their_cards_offer() {
    let tool = reasonix_safety::permission::EXTEND_WRITE_PATHS;
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(100),
        },
        Arc::new(reasonix_state::sessionstore::Session::new("")),
        rec.clone(),
    );
    let gate = Arc::new(InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(100),
        },
    ));
    let args = raw(r#"{"path":"/ws/granted"}"#);
    let waiting = gate.clone();
    let call_args = args.clone();
    let handle = std::thread::spawn(move || waiting.verdict(tool, &call_args, false));
    let id = loop {
        let reqs = rec.events_of("approval_request");
        if let Some(approval) = reqs.first().and_then(|event| event.approval.as_ref()) {
            assert!(
                approval.allows_session,
                "{tool} must honor its session grant"
            );
            assert!(
                !approval.allows_persist,
                "{tool} must not persist a fresh grant"
            );
            break approval.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(broker.decide(
        &id,
        DecisionInput {
            allow: true,
            session: true,
            persist: true,
        }
    ));
    assert!(handle.join().expect("gate thread").allow);

    let second = gate.verdict(tool, &args, false);
    assert!(
        second.allow,
        "the declared grant covers the next {tool}: {second:?}"
    );
    assert_eq!(rec.events_of("approval_request").len(), 1);
    assert!(rec.events_of("notice").iter().any(|event| {
        event
            .decision_receipt
            .as_ref()
            .is_some_and(|receipt| receipt.id == id && receipt.outcome == "allow_session")
    }));
}

#[test]
fn approval_timeout_blocks_without_a_fake_auto_allow() {
    // Go `TestApprovalTimeoutDeniesWhenUnanswered`: a positive timeout turns
    // an unanswered prompt into a refusal near the deadline, not an allow.
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(40),
        },
        Arc::new(reasonix_state::sessionstore::Session::new("")),
        Arc::new(reasonix_agent::sink::Discard),
    );
    let gate = InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(40),
        },
    );
    let start = std::time::Instant::now();
    let v = gate.verdict("write_file", &raw(r#"{"path":"a"}"#), false);
    assert!(!v.allow, "unanswered prompt must not run: {v:?}");
    assert_eq!(v.code, REFUSAL_UNATTENDED, "timeout is a host refusal");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "must return near timeout"
    );
}

#[test]
fn ask_timeout_reports_timed_out_identity_and_a_receipt() {
    // Go `TestEffectUnansweredAskIsSkippedAsATimeoutThroughRealBuild`: an
    // unanswered question is a typed timeout with a receipt, never an empty
    // answer a model can read as a person's choice.
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(30),
        },
        session.clone(),
        rec.clone(),
    );
    let q = vec![AskQuestion {
        id: "q1".to_owned(),
        prompt: "pick one".to_owned(),
        ..AskQuestion::default()
    }];
    let start = std::time::Instant::now();
    let result = broker.ask_questions(&q);
    assert!(result.timed_out, "a skip is a timeout identity: {result:?}");
    assert!(result.answers.is_empty());
    assert!(start.elapsed() < Duration::from_secs(2), "near timeout");
    let asks = rec.events_of("ask_request");
    assert_eq!(asks.len(), 1, "the question reached the frontend");
    assert_eq!(asks[0].ask.as_ref().unwrap().id, result.id);
    let receipts = rec.events_of("notice");
    assert!(
        receipts.iter().any(|e| {
            e.code == "decision_receipt"
                && e.decision_receipt.as_ref().is_some_and(|r| {
                    r.id == result.id && r.kind == "ask" && r.outcome == "timed_out"
                })
        }),
        "the frontend heard a timed-out receipt: {receipts:?}"
    );
    let msgs = session.snapshot();
    assert!(
        msgs.iter().any(|m| {
            m.decision_receipts.iter().any(|r| {
                r.as_ref()
                    .is_some_and(|r| r.id == result.id && r.outcome == "timed_out")
            }) || m
                .decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == result.id && r.outcome == "timed_out")
        }),
        "the transcript carries the same receipt identity: {msgs:?}"
    );
}

#[test]
fn answered_ask_carries_selections_and_a_stable_id() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(ApprovalConfig::default(), session, rec.clone());
    let q = vec![AskQuestion {
        id: "q1".to_owned(),
        prompt: "pick".to_owned(),
        ..AskQuestion::default()
    }];
    let asker = BrokerAsker(broker.clone());
    let handle = std::thread::spawn(move || asker.ask(&q));
    // Wait for the ask_request, then answer by that id (Go: AnswerQuestion).
    let id = loop {
        let asks = rec.events_of("ask_request");
        if let Some(a) = asks.first().and_then(|e| e.ask.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(broker.answer(
        &id,
        vec![AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["B".to_owned()]
        }]
    ));
    let answers = handle.join().expect("ask thread");
    assert_eq!(answers.answers.len(), 1);
    assert_eq!(answers.answers[0].question_id, "q1");
    assert_eq!(answers.answers[0].selected, vec!["B"]);
    assert!(answers.timed_out.is_none(), "a person answered");
    let receipts = rec.events_of("notice");
    assert!(
        receipts.iter().any(|e| {
            e.decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.kind == "ask" && r.outcome == "answered")
        }),
        "answered receipt: {receipts:?}"
    );
    assert!(!broker.answer(&id, vec![]), "a duplicate answer is ignored");
}

#[test]
fn cancelled_ask_is_not_recorded_as_an_answer_or_dismissal() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(ApprovalConfig::default(), session.clone(), rec.clone());
    let q = vec![AskQuestion {
        id: "q1".to_owned(),
        prompt: "pick".to_owned(),
        ..AskQuestion::default()
    }];
    let asker = BrokerAsker(broker.clone());
    let handle = std::thread::spawn(move || asker.ask(&q));
    let id = loop {
        let asks = rec.events_of("ask_request");
        if let Some(a) = asks.first().and_then(|e| e.ask.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    broker.cancel_pending();
    let outcome = handle.join().expect("ask thread");
    assert!(outcome.answers.is_empty());
    assert!(outcome.timed_out.is_none(), "cancellation is not a timeout");
    assert!(outcome.cancelled, "the tool must receive cancellation");
    let receipts = rec.events_of("notice");
    assert!(
        receipts.iter().any(|e| {
            e.decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.kind == "ask" && r.outcome == "cancelled")
        }),
        "cancelled receipt: {receipts:?}"
    );
    let msgs = session.snapshot();
    assert!(
        msgs.iter().any(|m| {
            m.decision_receipts.iter().any(|r| {
                r.as_ref()
                    .is_some_and(|r| r.id == id && r.outcome == "cancelled")
            }) || m
                .decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.outcome == "cancelled")
        }),
        "the transcript carries cancellation: {msgs:?}"
    );
}

#[test]
fn an_approval_answer_cannot_consume_an_ask_prompt() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(ApprovalConfig::default(), session, rec.clone());
    let q = vec![AskQuestion {
        id: "q1".to_owned(),
        prompt: "pick".to_owned(),
        ..AskQuestion::default()
    }];
    let asker = BrokerAsker(broker.clone());
    let handle = std::thread::spawn(move || asker.ask(&q));
    let id = loop {
        let asks = rec.events_of("ask_request");
        if let Some(a) = asks.first().and_then(|e| e.ask.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(!broker.decide(
        &id,
        DecisionInput {
            allow: true,
            session: false,
            persist: false,
        }
    ));
    assert_eq!(broker.pending_prompts().asks.len(), 1, "the ask stays live");
    assert!(broker.answer(
        &id,
        vec![AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["B".to_owned()],
        }]
    ));
    assert_eq!(
        handle.join().expect("ask thread").answers[0].selected,
        ["B"]
    );
}

#[test]
fn an_ask_answer_cannot_consume_an_approval_prompt() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(ApprovalConfig::default(), session, rec.clone());
    let gate = InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig::default(),
    );
    let args = raw(r#"{"path":"a"}"#);
    let handle = std::thread::spawn(move || gate.verdict("write_file", &args, false));
    let id = loop {
        let reqs = rec.events_of("approval_request");
        if let Some(a) = reqs.first().and_then(|e| e.approval.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(!broker.answer(&id, vec![]));
    assert_eq!(
        broker.pending_prompts().approvals.len(),
        1,
        "the approval stays live"
    );
    assert!(broker.decide(
        &id,
        DecisionInput {
            allow: true,
            session: false,
            persist: false,
        }
    ));
    assert!(handle.join().expect("gate thread").allow);
}

#[test]
fn cancelled_approval_keeps_cancellation_identity() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(ApprovalConfig::default(), session, rec.clone());
    let gate = InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig::default(),
    );
    let args = raw(r#"{"path":"a"}"#);
    let handle = std::thread::spawn(move || gate.verdict("write_file", &args, false));
    let id = loop {
        let reqs = rec.events_of("approval_request");
        if let Some(a) = reqs.first().and_then(|e| e.approval.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    broker.cancel_pending();
    let verdict = handle.join().expect("gate thread");
    assert!(!verdict.allow);
    assert!(verdict.reason.contains("cancelled"), "{verdict:?}");
    assert!(!verdict.reason.contains("timeout"), "{verdict:?}");
    assert!(rec.events_of("notice").iter().any(|event| {
        event
            .decision_receipt
            .as_ref()
            .is_some_and(|r| r.id == id && r.kind == "tool" && r.outcome == "cancelled")
    }));
}

#[test]
fn tool_decision_receipts_identity_is_allow_once_or_deny() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let broker = ApprovalBroker::new(ApprovalConfig::default(), session, rec.clone());
    let gate = InteractiveGate::new(
        &broker,
        &Policy::new("ask", &[], &[], &[]),
        &ApprovalConfig::default(),
    );
    let args = raw(r#"{"path":"a"}"#);
    let handle = std::thread::spawn(move || gate.verdict("write_file", &args, false));
    let id = loop {
        let reqs = rec.events_of("approval_request");
        if let Some(a) = reqs.first().and_then(|e| e.approval.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(broker.decide(
        &id,
        DecisionInput {
            allow: true,
            session: false,
            persist: false
        }
    ));
    let v = handle.join().expect("gate thread");
    assert!(v.allow, "the human allowed it: {v:?}");
    let receipts = rec.events_of("notice");
    assert!(
        receipts.iter().any(|e| {
            e.decision_receipt
                .as_ref()
                .is_some_and(|r| r.id == id && r.kind == "tool" && r.outcome == "allow_once")
        }),
        "allow_once receipt: {receipts:?}"
    );
}

#[test]
fn go_fresh_human_tools_never_keep_configured_session_allow_rules() {
    let fresh = [
        "plan_approval",
        "remember",
        "forget",
        "mod_check",
        "origin_check",
        "sandbox_escape",
        reasonix_safety::permission::EXTEND_WRITE_PATHS,
        "config_write",
        reasonix_safety::permission::INSTALL_SOURCE_TOOL,
        reasonix_safety::permission::NETWORK_EGRESS,
        reasonix_safety::permission::PAID_SEARCH,
        reasonix_safety::permission::MCP_SIGNIN,
        "mcp_scope_upgrade",
        "setting_change",
        "setting_change_elevated",
    ];
    let mut rules = fresh.to_vec();
    rules.push("write_file");
    let base = Policy::new("allow", &rules, &[], &[]).with_session_allow(&rules);
    for posture in [
        mode::ASK,
        mode::AUTO,
        mode::DONT_ASK,
        mode::READ_ONLY,
        mode::YOLO,
    ] {
        let shaped = policy_for_mode(&base, posture);
        assert_eq!(
            shaped.session_allow.len(),
            1,
            "{posture}: {:?}",
            shaped.session_allow
        );
        assert_eq!(shaped.session_allow[0].tool, "write_file");
    }
}

#[test]
fn public_answer_before_expiry_is_not_lost() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let config = ApprovalConfig {
        mode: mode::ASK,
        timeout: Duration::from_secs(1),
    };
    let broker = ApprovalBroker::new(config, session, rec.clone());
    let q = vec![AskQuestion {
        id: "q1".to_owned(),
        prompt: "pick".to_owned(),
        ..AskQuestion::default()
    }];
    let asker = BrokerAsker(broker.clone());
    let handle = std::thread::spawn(move || asker.ask(&q));
    let id = loop {
        let asks = rec.events_of("ask_request");
        if let Some(a) = asks.first().and_then(|e| e.ask.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(broker.answer(
        &id,
        vec![AskAnswer {
            id: "q1".to_owned(),
            selected: vec!["B".to_owned()],
        }]
    ));
    let result = handle.join().expect("ask thread");
    assert!(result.timed_out.is_none());
    assert!(!result.cancelled);
    assert_eq!(result.answers[0].selected, ["B"]);
}

#[test]
fn public_approval_before_expiry_is_not_lost() {
    let session = Arc::new(reasonix_state::sessionstore::Session::new(""));
    let rec = support::Recorder::shared();
    let config = ApprovalConfig {
        mode: mode::ASK,
        timeout: Duration::from_secs(1),
    };
    let broker = ApprovalBroker::new(config, session, rec.clone());
    let gate = InteractiveGate::new(&broker, &Policy::new("ask", &[], &[], &[]), &config);
    let args = raw(r#"{"path":"a"}"#);
    let handle = std::thread::spawn(move || gate.verdict("write_file", &args, false));
    let id = loop {
        let reqs = rec.events_of("approval_request");
        if let Some(a) = reqs.first().and_then(|e| e.approval.as_ref()) {
            break a.id.clone();
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    assert!(broker.decide(
        &id,
        DecisionInput {
            allow: true,
            session: false,
            persist: false,
        }
    ));
    let verdict = handle.join().expect("gate thread");
    assert!(verdict.allow, "{verdict:?}");
}
