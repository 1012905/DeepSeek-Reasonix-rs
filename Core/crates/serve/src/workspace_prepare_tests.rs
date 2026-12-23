//! The preparation operation's own state machine: the outcome table, the
//! publish gate, and what a closed pane retires. The routes are pinned at their
//! boundary in `tests/workspace_worktree_surface.rs`; the arms here are the ones
//! a request cannot reach in a test's time — the ten-minute window, and a
//! cleanup that failed while holding a directory on disk.

use std::time::{Duration, Instant};

use super::*;

fn outcome(op: &Preparation) -> (String, String, String) {
    let status = op.status();
    (status.phase, status.code, status.detail)
}

/// The window the operation believes it runs inside. Pushing it past by hand
/// pins the mapping of an expired arm; it is not a run that waited ten minutes.
fn expire(op: &Preparation) {
    let past = Instant::now() - Duration::from_secs(1);
    let mut state = op.state.lock().unwrap_or_else(|err| err.into_inner());
    state.deadline = past;
}

#[test]
fn the_outcome_table_ranks_the_causes_as_the_next_action_differs() {
    // A cleanup that failed outranks everything: a directory is still on disk.
    let cleanup = Preparation::new("a", "/source", "refs/heads/main");
    cleanup.cancel();
    expire(&cleanup);
    cleanup.finish(Some(Cause::sentence("checkout failed")), true);
    assert_eq!(
        outcome(&cleanup),
        (
            "cleanup_failed".to_owned(),
            refuse::WORKTREE_CLEANUP_FAILED.to_owned(),
            "checkout failed".to_owned(),
        )
    );

    // Then the cancel, because someone asked this outcome to stop.
    let cancelled = Preparation::new("b", "/source", "refs/heads/main");
    cancelled.cancel();
    expire(&cancelled);
    cancelled.finish(Some(Cause::sentence("checkout failed")), false);
    assert_eq!(
        outcome(&cancelled),
        (
            "cancelled".to_owned(),
            refuse::WORKTREE_CANCELLED.to_owned(),
            "checkout failed".to_owned(),
        )
    );

    // Then the window, which outranks the machine's own classes.
    let expired = Preparation::new("c", "/source", "refs/heads/main");
    expire(&expired);
    expired.finish(Some(Cause::sentence("checkout failed")), false);
    assert_eq!(
        outcome(&expired),
        (
            "failed".to_owned(),
            refuse::WORKTREE_TIMEOUT.to_owned(),
            "checkout failed".to_owned(),
        )
    );

    // A source that went away is a different next action than a git failure.
    let missing = Preparation::new("d", "/source", "refs/heads/gone");
    let cause = Cause::machine(&WorktreeError::SourceUnknown("refs/heads/gone".to_owned()));
    missing.finish(Some(cause), false);
    assert_eq!(
        outcome(&missing),
        (
            "failed".to_owned(),
            refuse::WORKTREE_SOURCE_MISSING.to_owned(),
            WorktreeError::SourceUnknown("refs/heads/gone".to_owned()).to_string(),
        )
    );

    let failed = Preparation::new("e", "/source", "refs/heads/main");
    failed.finish(Some(Cause::sentence("git worktree add failed")), false);
    assert_eq!(
        outcome(&failed),
        (
            "failed".to_owned(),
            refuse::WORKTREE_FAILED.to_owned(),
            "git worktree add failed".to_owned(),
        )
    );

    // Nothing failed and nothing was cleaned: the outcome carries no code.
    let stopped = Preparation::new("f", "/source", "refs/heads/main");
    stopped.finish(Some(Cause::stopped(workspace_switch::Stop::Expired)), false);
    assert_eq!(
        outcome(&stopped),
        (
            "failed".to_owned(),
            refuse::WORKTREE_TIMEOUT.to_owned(),
            "the preparation ran past its ten-minute window".to_owned(),
        )
    );
}

#[test]
fn a_cleanup_failure_keeps_both_sentences() {
    // Go `errors.Join(err, fmt.Errorf("worktree cleanup: %w", cleanupErr))`.
    let op = Preparation::new("g", "/source", "refs/heads/main");
    let not_a_folder = WorktreeError::NotAFolder;
    let cause = Cause::sentence("checkout failed").cleanup(&not_a_folder);
    op.finish(Some(cause), true);
    let (_, _, detail) = outcome(&op);
    assert_eq!(
        detail,
        format!("checkout failed\nworktree cleanup: {not_a_folder}"),
        "the cleanup failure must ride alongside the failure it followed"
    );
}

#[test]
fn a_terminal_phase_freezes_the_status_against_every_late_writer() {
    let op = Preparation::new("h", "/source", "refs/heads/main");
    op.update(&Progress {
        phase: "checking_out".to_owned(),
        branch: "reasonix/delivery-1".to_owned(),
        workspace_root: "/managed/one".to_owned(),
    });
    assert_eq!(op.phase(), "checking_out");
    op.finish(Some(Cause::sentence("checkout failed")), false);
    let settled = op.status();

    // A late progress report, a cancel, and a finish all find it answered.
    op.update(&Progress {
        phase: "binding".to_owned(),
        branch: "late".to_owned(),
        workspace_root: "/late".to_owned(),
    });
    op.cancel();
    op.finish(Some(Cause::sentence("later")), false);
    let after = op.status();
    assert_eq!(after.phase, settled.phase);
    assert_eq!(after.branch, settled.branch);
    assert_eq!(after.workspace_root, settled.workspace_root);
    assert_eq!(after.detail, settled.detail);
}

#[test]
fn a_stopped_operation_freezes_its_phase_and_keeps_what_the_machine_found() {
    let op = Preparation::new("i", "/source", "refs/heads/main");
    expire(&op);
    assert_eq!(op.stopped(), Some(workspace_switch::Stop::Expired));
    op.update(&Progress {
        phase: "checking_out".to_owned(),
        branch: "reasonix/delivery-9".to_owned(),
        workspace_root: "/managed/nine".to_owned(),
    });
    // The phase is where the stop left it; the branch and folder still land, so
    // a reader can clean up what the machine made.
    let status = op.status();
    assert_eq!(status.phase, "validating");
    assert_eq!(status.branch, "reasonix/delivery-9");
    assert_eq!(status.workspace_root, "/managed/nine");
}

#[test]
fn the_publish_gate_is_the_only_way_a_cancel_reaches_the_swap() {
    let op = Preparation::new("j", "/source", "refs/heads/main");
    let mut ran = 0;
    let published = PublishGate::Preparation(Arc::clone(&op)).run(|| {
        ran += 1;
        Ok(())
    });
    assert!(
        published.is_ok(),
        "an unstopped preparation could not publish"
    );
    assert_eq!(ran, 1);
    assert_eq!(op.phase(), "ready");

    // A cancel that wins the lock stops the swap outright: the block is never
    // run, and the reader still sees `cancelling`, not a fabricated outcome.
    let op = Preparation::new("k", "/source", "refs/heads/main");
    op.cancel();
    let mut ran = 0;
    let refused = PublishGate::Preparation(Arc::clone(&op)).run(|| {
        ran += 1;
        Ok(())
    });
    assert_eq!(ran, 0, "a cancelled preparation ran the publish block");
    assert!(matches!(
        refused,
        Err(SwitchFailure::Stopped(workspace_switch::Stop::Cancelled))
    ));
    assert_eq!(op.phase(), "cancelling");

    // An operation past its window loses the swap the same way, and the stop it
    // reports is the window rather than a cancel nobody sent.
    let op = Preparation::new("l", "/source", "refs/heads/main");
    expire(&op);
    let mut ran = 0;
    let refused = PublishGate::Preparation(Arc::clone(&op)).run(|| {
        ran += 1;
        Ok(())
    });
    assert_eq!(ran, 0);
    assert!(matches!(
        refused,
        Err(SwitchFailure::Stopped(workspace_switch::Stop::Expired))
    ));

    // The request path has no stop to lose to: it runs the block as given.
    let mut ran = 0;
    let direct = PublishGate::Direct.run(|| {
        ran += 1;
        Ok::<(), SwitchFailure>(())
    });
    assert!(direct.is_ok());
    assert_eq!(ran, 1);
}

#[test]
fn a_closed_pane_retires_the_preparations_it_started() {
    let worktrees = Worktrees::default();
    let pane = worktrees.pane("r1");
    let other = worktrees.pane("r2");
    let retired = Preparation::new("op-1", "/source", "refs/heads/main");
    let untouched = Preparation::new("op-2", "/source", "refs/heads/main");
    record(&pane, "op-1", &retired);
    record(&other, "op-2", &untouched);
    assert!(
        Arc::ptr_eq(&pane, &worktrees.pane("r1")),
        "one pane, one state"
    );

    worktrees.close_pane("r1");

    // Go hub_close.go:28: the outcome is cancelled, and no later request can
    // address it, because the registry left with the pane.
    assert_eq!(retired.phase(), "cancelling");
    let reopened = worktrees.pane("r1");
    assert!(!Arc::ptr_eq(&pane, &reopened));
    assert!(
        reopened
            .entries
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .items
            .is_empty(),
        "a reopened pane inherited a retired operation"
    );
    // Only the closed pane is retired: the other keeps its registry and its run.
    assert_eq!(untouched.phase(), "validating");
    assert!(Arc::ptr_eq(&other, &worktrees.pane("r2")));
    assert_eq!(
        other
            .entries
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .items
            .len(),
        1
    );
    // Closing a pane nobody opened answers nothing and cancels nothing.
    worktrees.close_pane("never");
    worktrees.close_pane("r1");
    assert_eq!(untouched.phase(), "validating");
}

/// Registers one operation in a pane's registry the way `start` does, so the
/// close path has something to find.
fn record(pane: &Arc<PaneWorktrees>, id: &str, op: &Arc<Preparation>) {
    let mut entries = pane.entries.lock().unwrap_or_else(|err| err.into_inner());
    entries.items.insert(
        id.to_owned(),
        Entry {
            selection: WorktreeSelection::default(),
            op: Arc::clone(op),
        },
    );
    entries.order.push(id.to_owned());
}

#[test]
fn the_busy_scan_names_three_settled_phases_and_the_bound_is_the_newest() {
    // `cleanup_failed` is absent on purpose: such an operation still holds a
    // directory, so it reconciles before another attempt may start.
    assert_eq!(SETTLED_PHASES, ["ready", "failed", "cancelled"].as_slice());
    assert_eq!(
        TERMINAL_PHASES,
        ["ready", "failed", "cancelled", "cleanup_failed"].as_slice()
    );
    assert_eq!(PREPARATION_LIMIT, 32);
    assert_eq!(OPERATION_WINDOW, Duration::from_secs(600));
    assert_eq!(CLEANUP_WINDOW, Duration::from_secs(60));
}
