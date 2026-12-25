use super::*;

#[test]
fn parse_mode_accepts_every_alias_and_refuses_unknown() {
    for (raw, want) in [
        ("ask", mode::ASK),
        (" Auto ", mode::AUTO),
        ("allow", mode::AUTO),
        ("dontAsk", mode::DONT_ASK),
        ("dont-ask", mode::DONT_ASK),
        ("deny", mode::DONT_ASK),
        ("YOLO", mode::YOLO),
        ("bypass", mode::YOLO),
        ("readOnly", mode::READ_ONLY),
        ("read-only", mode::READ_ONLY),
    ] {
        assert_eq!(parse_mode(raw), Some(want), "{raw}");
    }
    assert_eq!(parse_mode("surprise"), None);
    assert_eq!(parse_mode(""), None);
}

#[test]
fn policy_mode_shapes_only_the_fallback() {
    let base = Policy::new("ask", &[], &["bash(rm*)"], &["bash(git push*)"]);
    let auto = policy_for_mode(&base, mode::AUTO);
    assert_eq!(auto.mode, Decision::Allow);
    assert_eq!(
        auto.ask.len(),
        3,
        "explicit and memory asks stay under auto"
    );
    assert_eq!(auto.deny.len(), 1, "deny stays under every mode");
    let ro = policy_for_mode(&base, mode::READ_ONLY);
    assert!(ro.read_only);
}

#[test]
fn a_revoke_takes_the_rule_and_the_call_it_covered() {
    let mut manager = Manager::new();
    manager.grant("bash", "git status");
    assert!(manager.grant_allows("bash", "git status --short"));
    assert_eq!(manager.revoke_session_grant("Bash(git status:*)"), 1);
    assert!(manager.session_grants().is_empty());
    assert!(
        !manager.grant_allows("bash", "git status --short"),
        "the call the revoked rule covered is asked again"
    );
}

#[test]
fn revoking_an_ungranted_rule_is_neither_an_error_nor_a_revocation() {
    let mut manager = Manager::new();
    manager.grant("bash", "git status");
    let before = manager.grants.clone();
    assert_eq!(manager.revoke_session_grant("Bash(git push:*)"), 0);
    assert_eq!(manager.grants, before, "an absent rule changes nothing");
    assert_eq!(manager.revoke_session_grant("Bash(git status:*)"), 1);
}

#[test]
fn an_empty_rule_takes_every_grant_and_counts_them() {
    let mut manager = Manager::new();
    manager.grant("bash", "git status");
    manager.grant("browser_open", "https://example.com");
    manager.grant("write_file", "/ws/a.go");
    let before = manager.grants.len();
    assert_eq!(manager.revoke_session_grant(""), before);
    assert!(manager.grants.is_empty());
    assert!(manager.session_grants().is_empty());
    assert!(!manager.grant_allows("bash", "git status"));
    assert!(!manager.grant_allows("write_file", "/ws/a.go"));
}

#[test]
fn two_pairs_under_one_rule_are_all_taken() {
    // A call's subject is the argument as written, while the rule trims it, so
    // `{"path":"/ws/a"}` and `{"path":" /ws/a "}` store two distinct pairs that
    // both derive one rule line. Dropping only the first would keep the rule
    // listed and the write allowed.
    let mut manager = Manager::new();
    manager.grant(reasonix_safety::permission::EXTEND_WRITE_PATHS, "/ws/a");
    manager.grant(reasonix_safety::permission::EXTEND_WRITE_PATHS, " /ws/a ");
    assert_eq!(manager.grants.len(), 2);
    assert_eq!(
        manager.session_grants(),
        vec![format!(
            "{}=/ws/a",
            reasonix_safety::permission::EXTEND_WRITE_PATHS
        )]
    );
    assert_eq!(
        manager.revoke_session_grant(&format!(
            "{}=/ws/a",
            reasonix_safety::permission::EXTEND_WRITE_PATHS
        )),
        2
    );
    assert!(manager.grants.is_empty());
    assert!(!manager.grant_allows(reasonix_safety::permission::EXTEND_WRITE_PATHS, "/ws/a"));
}

#[test]
fn a_revoke_leaves_a_covering_neighbour_authorizing() {
    // Trap: one call can rest on two rules. Revoking the narrow one must not
    // silently un-authorise what the broad remaining pair still covers.
    let mut manager = Manager::new();
    manager.grant("bash", "git status");
    manager.grant("bash", "");
    assert_eq!(manager.grants.len(), 2);
    assert!(manager.grant_allows("bash", "git status --short"));
    assert_eq!(manager.revoke_session_grant("Bash(git status:*)"), 1);
    assert_eq!(manager.session_grants(), vec!["bash".to_owned()]);
    assert!(
        manager.grant_allows("bash", "git status --short"),
        "the remaining bare-tool grant still answers the call"
    );
}

#[test]
fn a_session_revoke_never_reaches_the_remembered_rule() {
    // The remembered half lives in the composed policy, which this manager does
    // not own, so a config rule spelled like the revoked session rule keeps
    // authorizing (Go: `revokeSessionGrant` clears only `granted`).
    let broker = ApprovalBroker::new(
        ApprovalConfig::default(),
        Arc::new(Session::new("")),
        Arc::new(crate::sink::Discard),
    );
    broker
        .manager
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .grant("bash", "git status");
    let gate = InteractiveGate::new(
        &broker,
        &Policy::new("ask", &["Bash(git status:*)"], &[], &[]),
        &ApprovalConfig {
            mode: mode::ASK,
            timeout: Duration::from_millis(10),
        },
    );
    let args = serde_json::json!({"command": "git status"});
    assert!(gate.verdict("bash", &args, false).allow);
    assert_eq!(broker.revoke_session_grant("Bash(git status:*)"), 1);
    assert!(broker.session_grants().is_empty());
    assert!(
        gate.verdict("bash", &args, false).allow,
        "the remembered allow rule is outside a session revoke"
    );
}

#[test]
fn session_grants_read_back_as_sorted_unique_rules() {
    // Go `approvalManager.sessionGrants`: rule strings from a set, sorted, so a
    // reader sees the same order twice. Fixture derived from the Go builders —
    // bash takes a prefix rule, a file writer answers for the whole group.
    let mut manager = Manager::new();
    manager.grant("browser_open", "https://example.com");
    manager.grant("bash", "go test ./...");
    manager.grant("write_file", "/ws/a.go");
    manager.grant("edit_file", "/ws/b.go");
    assert_eq!(
        manager.session_grants(),
        vec![
            "Bash(go test:*)".to_owned(),
            "Browser=https://example.com".to_owned(),
            "Edit".to_owned(),
        ]
    );

    let broker = ApprovalBroker::new(
        ApprovalConfig::default(),
        Arc::new(Session::new("")),
        Arc::new(crate::sink::Discard),
    );
    assert!(broker.session_grants().is_empty(), "a fresh run grants");
    broker
        .manager
        .lock()
        .expect("approval manager lock")
        .grant("bash", "git status");
    assert_eq!(
        broker.session_grants(),
        vec!["Bash(git status:*)".to_owned()]
    );
}

#[test]
fn an_answer_that_won_the_expiry_lock_is_not_lost() {
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            timeout: Duration::from_millis(10),
            ..ApprovalConfig::default()
        },
        Arc::new(Session::new("")),
        Arc::new(crate::sink::Discard),
    );
    let (tx, rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let manager = broker.manager.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).expect("started channel");
        broker.wait_ask("ask-1", rx)
    });
    started_rx.recv().expect("ask waiter started");
    // answer() removes the id under this lock before delivering the reply.
    let _held = manager.lock().expect("approval manager lock");
    std::thread::sleep(Duration::from_millis(20));
    tx.send(vec![AskAnswer {
        id: "q1".to_owned(),
        selected: vec!["B".to_owned()],
    }])
    .expect("answer channel");
    drop(_held);
    let (answers, timed_out, cancelled) = handle.join().expect("ask waiter");
    assert_eq!(answers[0].selected, vec!["B"]);
    assert!(!timed_out, "the answer won expiry: {answers:?}");
    assert!(!cancelled);
}

#[test]
fn an_in_flight_answer_owner_has_a_bounded_delivery_wait() {
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            timeout: Duration::from_millis(10),
            ..ApprovalConfig::default()
        },
        Arc::new(Session::new("")),
        Arc::new(crate::sink::Discard),
    );
    let (tx, rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let manager = broker.manager.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).expect("started channel");
        broker.wait_ask("ask-1", rx)
    });
    started_rx.recv().expect("ask waiter started");
    let _held = manager.lock().expect("approval manager lock");
    std::thread::sleep(Duration::from_millis(20));
    drop(_held);
    let started = std::time::Instant::now();
    let (answers, timed_out, cancelled) = handle.join().expect("ask waiter");
    assert!(answers.is_empty());
    assert!(timed_out);
    assert!(!cancelled);
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(tx);
}

#[test]
fn an_approval_that_won_the_expiry_lock_is_not_lost() {
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            timeout: Duration::from_millis(10),
            ..ApprovalConfig::default()
        },
        Arc::new(Session::new("")),
        Arc::new(crate::sink::Discard),
    );
    let (tx, rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let manager = broker.manager.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).expect("started channel");
        broker.wait_approval("approval-1", rx)
    });
    started_rx.recv().expect("approval waiter started");
    let _held = manager.lock().expect("approval manager lock");
    std::thread::sleep(Duration::from_millis(20));
    tx.send(Approved {
        allow: true,
        session: false,
        persist: false,
    })
    .expect("approval channel");
    drop(_held);
    assert!(handle.join().expect("approval waiter").is_ok());
}

#[test]
fn an_in_flight_approval_owner_has_a_bounded_delivery_wait() {
    let broker = ApprovalBroker::new(
        ApprovalConfig {
            timeout: Duration::from_millis(10),
            ..ApprovalConfig::default()
        },
        Arc::new(Session::new("")),
        Arc::new(crate::sink::Discard),
    );
    let (tx, rx) = mpsc::channel();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let manager = broker.manager.clone();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).expect("started channel");
        let result = broker.wait_approval("approval-1", rx);
        done_tx.send(result).expect("done channel");
    });
    started_rx.recv().expect("approval waiter started");
    let _held = manager.lock().expect("approval manager lock");
    std::thread::sleep(Duration::from_millis(20));
    drop(_held);
    let result = done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("in-flight approval delivery must be bounded");
    assert!(matches!(result, Err(GateError::TimedOut)), "{result:?}");
    handle.join().expect("approval waiter");
    drop(tx);
}
