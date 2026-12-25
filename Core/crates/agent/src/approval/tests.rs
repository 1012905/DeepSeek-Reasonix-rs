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
