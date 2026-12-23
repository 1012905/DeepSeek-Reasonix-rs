//! The tree kill, tested against the case that defeats it: a grandchild that
//! outlives the launcher which made it (Go `internal/base/proc` #3747).
//!
//! Both peers here are this test binary re-executed, so a test reads the real
//! process table rather than a double, and every assertion is about the grandchild
//! being gone — never about which call was made.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use reasonix_platform::process::pid_alive;
use reasonix_platform::proctree::{self, KillOutcome};

/// Turns `helper_peer` into the peer process rather than a test.
const ENV_ROLE: &str = "REASONIX_PROCTREE_ROLE";
/// Prefix of the report line. libtest prints its own banner to the same pipe, so
/// the report is a marked line rather than the first one.
const REPORT: &str = "REASONIX_PROCTREE_PID";
/// How long a peer outlives any kill under test.
const PEER_SLEEP: Duration = Duration::from_secs(60);
/// How long the kernel gets to take a tree down before the test calls it a miss.
const REAP_BUDGET: Duration = Duration::from_secs(10);

/// The peer entry point: re-executed with `ENV_ROLE` it serves that role and
/// exits there, so an orphaned descendant survives its own parent by design.
/// Under a normal test run the marker is absent and this is a no-op.
#[test]
fn helper_peer() {
    let Some(role) = std::env::var(ENV_ROLE).ok() else {
        return;
    };
    if role == "sleeper" {
        report(std::process::id());
        std::thread::sleep(PEER_SLEEP);
        std::process::exit(0);
    }
    if role != "orphan" && role != "nested" {
        std::process::exit(3);
    }
    let Some(grandchild) = spawn_sleeper() else {
        std::process::exit(2);
    };
    report(grandchild);
    if role == "nested" {
        // Staying alive is what keeps the parent chain walkable for the fallback
        // leg; the orphan leg exits here, which is the whole #3747 shape.
        std::thread::sleep(PEER_SLEEP);
    }
    std::process::exit(0);
}

#[test]
fn a_boundary_ended_after_the_launcher_exits_still_holds_the_grandchild() {
    let mut command = peer("orphan");
    let mut tracked = proctree::spawn(&mut command).expect("the launcher starts");
    let grandchild = read_reported_pid(tracked.child());
    let exit = tracked.child().wait().expect("the launcher exits first");
    assert!(exit.success(), "the launcher reported {exit:?}");
    assert!(pid_alive(grandchild), "the grandchild must be running");

    let (_, guard) = tracked.into_parts();
    assert_eq!(guard.kill(), KillOutcome::Proved, "a boundary was armed");
    assert_gone(grandchild, "the boundary must hold what it armed");
}

#[test]
fn a_grandchild_whose_parent_still_lives_dies_through_the_walk() {
    let mut command = peer("nested");
    proctree::configure(&mut command);
    let mut child = command.spawn().expect("the launcher starts");
    let pid = child.id();
    let grandchild = read_reported_pid(&mut child);
    assert!(pid_alive(grandchild), "the grandchild must be running");

    let outcome = proctree::kill(pid);
    let _ = child.wait();
    assert!(
        matches!(outcome, KillOutcome::Proved | KillOutcome::Unprovable),
        "the group signal or the walk ran: {outcome:?}"
    );
    assert_gone(grandchild, "a live parent chain is walkable");
}

/// Arguments that re-execute this binary as the peer. `--nocapture` is
/// load-bearing: the harness's default capture would hold the report back.
fn peer(role: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("test binary path"));
    command
        .args(["helper_peer", "--exact", "--nocapture"])
        .env(ENV_ROLE, role)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// Raises the sleeper as this peer's own child and reads back its pid.
fn spawn_sleeper() -> Option<u32> {
    let mut child = peer("sleeper").spawn().ok()?;
    let reported = wait_for_report(child.stdout.as_mut()?)?;
    if reported == 0 {
        return None;
    }
    // The report, not the reaping: the launcher leaves its child running on purpose.
    Some(reported)
}

/// Writes `pid` on stdout for the process waiting on this peer.
fn report(pid: u32) {
    let stdout = std::io::stdout();
    let mut stdout = stdout.lock();
    let _ = writeln!(stdout, "{REPORT} {pid}");
    let _ = stdout.flush();
}

fn read_reported_pid(child: &mut Child) -> u32 {
    let pipe = child.stdout.as_mut().expect("the peer reports on stdout");
    wait_for_report(pipe).expect("a reported pid")
}

/// libtest writes its own banner to the same pipe, so the report is found by its
/// marker rather than by being first.
fn wait_for_report(pipe: &mut ChildStdout) -> Option<u32> {
    for line in BufReader::new(pipe).lines() {
        let Ok(line) = line else {
            return None;
        };
        if let Some(rest) = line.strip_prefix(REPORT) {
            return rest.trim().parse().ok();
        }
    }
    None
}

fn assert_gone(pid: u32, why: &str) {
    let started = Instant::now();
    while started.elapsed() < REAP_BUDGET {
        if dead(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("grandchild {pid} outlived the kill: {why}");
}

/// Whether the process is finished. An orphan reaped by nobody lingers as a
/// zombie, and `kill -0` counts a zombie as existing, so linux reads the state
/// field rather than trusting existence alone.
fn dead(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        let state = stat.rsplit(')').next().unwrap_or_default().trim_start();
        return state.starts_with('Z') || !pid_alive(pid);
    }
    !pid_alive(pid)
}
