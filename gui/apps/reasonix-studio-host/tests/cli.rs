//! Exit-code contract of the host binary (docs/contracts/host.md §1.3): 2 on
//! an undefined flag, 1 on every startup failure, 0 only for a clean drain.

use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_reasonix-studio-host")
}

fn run(args: &[&str]) -> i32 {
    let out = Command::new(bin())
        .args(args)
        .env_remove("REASONIX_STUDIO_HANDSHAKE_TIMEOUT_MS")
        .output()
        .expect("spawn the host binary");
    out.status.code().unwrap_or(-1)
}

/// A scratch tree under the workspace target directory, which is writable on
/// every runner where the system temp path may not be.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../target/tmp/host-cli")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    dir
}

#[test]
fn an_undefined_flag_exits_two_with_usage() {
    let out = Command::new(bin()).arg("-bogus").output().expect("spawn");
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("flag provided but not defined: -bogus"),
        "stderr: {err}"
    );
    assert!(err.contains("usage:"), "stderr carries usage: {err}");
}

#[test]
fn a_schedule_child_is_recognized_by_its_arguments() {
    // Recognition is a boolean in the reference; the codes are the ones the
    // supervisor reads (host.md §5.3): 2 for argv that names no single run.
    assert_eq!(run(&["schedule", "exec", "sch_x/1"]), 1);
    assert_eq!(run(&["schedule", "exec"]), 2);
    assert_eq!(run(&["schedule", "exec", "sch_x/1", "sch_y/2"]), 2);
    assert_eq!(run(&["schedule", "exec", "   "]), 2);
}

#[test]
fn a_schedule_child_never_reaches_the_host_flag_parser() {
    let out = Command::new(bin())
        .args(["schedule", "exec", "sch_x/1", "-page", "dist", "-bogus"])
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !err.contains("flag provided but not defined"),
        "the child argv reached the flag parser: {err}"
    );
    assert!(err.contains("usage: reasonix schedule exec"), "{err}");
}

#[test]
fn an_update_handoff_never_reaches_the_flag_parser() {
    // A handoff child's argv belongs to the update machinery; parsed as host
    // flags it would die as an undefined flag and the parent would read EOF.
    let handoffs: [&[&str]; 2] = [
        &["--reasonix-mac-update-handoff", "-to-version", "1.2.3"],
        &["--reasonix-tree-handoff", "C:/stage.handoff.json"],
    ];
    for args in handoffs {
        let out = Command::new(bin()).args(args).output().expect("spawn");
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !err.contains("flag provided but not defined"),
            "the handoff argv reached the flag parser: {err}"
        );
    }
}

/// One staged-tree plan, as the updater writes it beside the staged tree
/// (Go `update.WriteTreeHandoff`).
fn tree_plan(name: &str, relaunch: &str) -> std::path::PathBuf {
    let dir = scratch(name);
    let plan = dir.join("stage.handoff.json");
    std::fs::write(
        &plan,
        serde_json::json!({
            "version": "v2",
            "installDir": "C:/Studio",
            "stagingDir": "C:/stage",
            "backupDir": "C:/Studio/.reasonix-update",
            "files": [{"path": "app.exe", "sha256": "aa"}],
            "relaunch": relaunch,
            "waitPids": [42],
        })
        .to_string(),
    )
    .expect("write the plan");
    plan
}

#[test]
fn a_tree_handoff_reads_its_plan_before_it_answers() {
    // The swap body belongs to the update platform slice (§8.3), so the child
    // cannot install anything yet; what it must do is resolve its own argv and
    // answer instead of dying on the host flag parser.
    let plan = tree_plan("tree-plan", "");
    let out = Command::new(bin())
        .arg("--reasonix-tree-handoff")
        .arg(&plan)
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("tree handoff: the staged-tree swap is not ported"),
        "{err}"
    );
    assert!(!err.contains("flag provided but not defined"), "{err}");
}

#[test]
fn a_tree_handoff_that_cannot_relaunch_says_which_step_failed() {
    let plan = tree_plan("tree-relaunch", "C:/no-such-install/Reasonix Studio.exe");
    let out = Command::new(bin())
        .arg("--reasonix-tree-handoff")
        .arg(&plan)
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("tree handoff: relaunch:"), "{err}");
}

#[test]
fn a_tree_handoff_naming_no_plan_is_a_usage_answer() {
    let out = Command::new(bin())
        .arg("--reasonix-tree-handoff")
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("usage: reasonix-studio-host --reasonix-tree-handoff <plan>"),
        "{err}"
    );
}

#[test]
fn a_tree_handoff_plan_missing_its_fields_is_refused() {
    let dir = scratch("tree-incomplete");
    let plan = dir.join("stage.handoff.json");
    std::fs::write(&plan, "{}").unwrap();
    let out = Command::new(bin())
        .arg("--reasonix-tree-handoff")
        .arg(&plan)
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("is incomplete"), "{err}");
}

#[test]
fn a_mac_handoff_reads_its_own_flag_set() {
    // The child's argv is the update's, not this host's: a missing required
    // field is a handoff answer (2), and a legacy path argument is undefined
    // for the handoff's own flag set.
    let incomplete = Command::new(bin())
        .args(["--reasonix-mac-update-handoff", "-to-version", "v2"])
        .output()
        .expect("spawn");
    assert_eq!(incomplete.status.code(), Some(2));
    let err = String::from_utf8_lossy(&incomplete.stderr);
    assert!(
        err.contains("macOS update handoff: missing required handoff arguments"),
        "{err}"
    );

    let unknown = Command::new(bin())
        .args([
            "--reasonix-mac-update-handoff",
            "-to-version",
            "v2",
            "-created-at",
            "2026-07-28T00:00:00Z",
            "-transaction-id",
            &"a".repeat(64),
            "-old-app",
            "/tmp/Unrelated.app",
        ])
        .output()
        .expect("spawn");
    assert_eq!(unknown.status.code(), Some(2));
    let err = String::from_utf8_lossy(&unknown.stderr);
    assert!(
        err.contains("flag provided but not defined: -old-app"),
        "{err}"
    );
}

#[test]
fn an_ordinary_launch_is_not_taken_over_by_a_handoff() {
    let out = Command::new(bin())
        .arg("-instance-id")
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("io.reasonix.studio"),
        "the instance id should be answered: {stdout}"
    );
}

#[test]
fn the_strip_mode_only_answers_for_a_stated_application() {
    let dir = scratch("strip");
    let exe = dir.join("Reasonix Studio.exe");
    std::fs::write(&exe, b"x").unwrap();
    for (name, app) in [
        ("no application", None),
        ("a path that is nothing", Some(dir.join("missing.exe"))),
        ("a directory", Some(dir.clone())),
    ] {
        let mut cmd = Command::new(bin());
        cmd.arg("-strip-package-grants");
        if let Some(app) = app {
            cmd.arg("-studio-app").arg(app);
        }
        let out = cmd.output().expect("spawn");
        assert_eq!(out.status.code(), Some(2), "{name}");
        assert!(out.stdout.is_empty(), "{name}: {:?}", out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("strip-package-grants:"), "{name}: {err}");
    }
}

#[cfg(not(windows))]
#[test]
fn the_strip_mode_reports_one_line_of_json() {
    let dir = scratch("strip-clean");
    let exe = dir.join("Reasonix Studio.exe");
    std::fs::write(&exe, b"x").unwrap();
    let out = Command::new(bin())
        .args(["-strip-package-grants", "-studio-app"])
        .arg(&exe)
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "{\"stripped\":[],\"refused\":[],\"unread\":[]}\n"
    );
}

#[cfg(windows)]
#[test]
fn the_strip_mode_refuses_an_unwired_pass_by_name() {
    // Divergence, tested rather than assumed away: the Windows access-entry
    // rewrite is not wired, so the mode says so and fails instead of reporting
    // a clean pass over a tree it did not touch.
    let dir = scratch("strip-windows");
    let exe = dir.join("Reasonix Studio.exe");
    std::fs::write(&exe, b"x").unwrap();
    let out = Command::new(bin())
        .args(["-strip-package-grants", "-studio-app"])
        .arg(&exe)
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not wired for this platform"), "{err}");
}

#[test]
fn a_failed_startup_is_recorded_in_the_crash_log() {
    let dir = scratch("crash");
    let crash = dir.join("crash");
    let empty_page = dir.join("no-page");
    std::fs::create_dir_all(&empty_page).unwrap();
    let out = Command::new(bin())
        .arg("-crash-dir")
        .arg(&crash)
        .arg("-page")
        .arg(&empty_page)
        .output()
        .expect("spawn");
    assert_eq!(out.status.code(), Some(1));
    let logs: Vec<_> = std::fs::read_dir(&crash)
        .expect("the crash directory exists")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            name.starts_with("host-") && name.ends_with(".log")
        })
        .collect();
    assert_eq!(logs.len(), 1, "one launch leaves one crash file: {logs:?}");
    let body = std::fs::read_to_string(&logs[0]).unwrap();
    assert!(
        body.starts_with("host exited with code 1: reasonix-studio-host: "),
        "{body}"
    );
    let name = logs[0].file_name().unwrap().to_string_lossy().into_owned();
    let parts: Vec<&str> = name.split('-').collect();
    assert_eq!(parts.len(), 4, "host-<utc>-<version>-<pid>.log: {name}");
    assert_eq!(parts[0], "host");
    assert_eq!(parts[1].len(), 16, "yyyyMMddTHHmmssZ: {name}");
    let pid = parts[3]
        .strip_suffix(".log")
        .expect("the crash suffix: {name}");
    assert!(
        !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()),
        "{name}"
    );
}

#[test]
fn a_clean_exit_leaves_no_crash_log() {
    use std::io::Read as _;
    use std::process::Stdio;
    let dir = scratch("crash-clean");
    let crash = dir.join("crash");
    let mut child = Command::new(bin())
        .env("REASONIX_TELEMETRY", "off")
        .arg("-crash-dir")
        .arg(&crash)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    {
        let mut out = child.stdout.take().expect("stdout piped");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while matches!(out.read(&mut byte), Ok(1)) {
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&buf).starts_with("{\"version\":1,"));
    }
    drop(child.stdin.take());
    assert_eq!(child.wait().expect("wait").code(), Some(0));
    let left: Vec<_> = std::fs::read_dir(&crash)
        .expect("the crash directory exists")
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("host-") && name.ends_with(".log")
        })
        .collect();
    assert!(left.is_empty(), "a clean run keeps nothing: {left:?}");
}

#[test]
fn a_launch_whose_lease_ends_drains_cleanly() {
    // The kernel wiring is live now (docs/contracts/host.md §1.5): a pipe
    // stdin whose parent end closes ends the host with exit 0.
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = Command::new(bin())
        .env("REASONIX_TELEMETRY", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    {
        // Take the handshake off the pipe first: it is the first stdout line.
        let mut out = child.stdout.take().expect("stdout piped");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match out.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    buf.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let line = String::from_utf8_lossy(&buf);
        assert!(
            line.starts_with("{\"version\":1,"),
            "handshake line: {line}"
        );
    }
    // The parent goes away: closing the lease ends the host cleanly.
    drop(child.stdin.take());
    let status = child.wait().expect("wait");
    assert_eq!(status.code(), Some(0), "the host outlived the lease");
}

#[cfg(unix)]
#[test]
fn a_terminated_host_exits_cleanly() {
    // OPT-008's second path: SIGTERM converges to exit 0 like the lease EOF
    // does (both only cancel the one token).
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = Command::new(bin())
        .env("REASONIX_TELEMETRY", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    {
        let mut out = child.stdout.take().expect("stdout piped");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while matches!(out.read(&mut byte), Ok(1)) {
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&buf).starts_with("{\"version\":1,"));
    }
    let id = child.id();
    terminate(id);
    let status = child.wait().expect("wait");
    assert_eq!(status.code(), Some(0), "SIGTERM should drain to exit 0");
}

#[cfg(unix)]
fn terminate(pid: u32) {
    // libc-free signal: the kill(1) coreutil is present on every CI unix.
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("kill");
}

/// Runs one launch to its handshake and returns that first stdout line, then
/// lets the host drain: the handshake names the listener the process bound.
fn one_launch_handshake() -> String {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = Command::new(bin())
        .env("REASONIX_TELEMETRY", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the host");
    let line = {
        let mut out = child.stdout.take().expect("stdout piped");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match out.read(&mut byte) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    buf.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    };
    drop(child.stdin.take());
    let status = child.wait().expect("wait");
    assert_eq!(status.code(), Some(0), "the host outlived the lease");
    line
}

#[test]
fn the_setup_surface_opens_on_the_listener_this_launch_bound() {
    let line = one_launch_handshake();
    let body: serde_json::Value = serde_json::from_str(line.trim_end()).expect("handshake JSON");
    let origin = body["origin"].as_str().expect("origin");
    let hostport = origin
        .strip_prefix("http://")
        .unwrap_or(origin)
        .trim_end_matches('/');
    // host.md §4.3: the address the process bound is the address the credential-
    // writing setup surface is opened on, and it is a loopback one.
    assert_eq!(
        reasonix_assembly::host::provider_setup_for_listener(hostport),
        reasonix_assembly::host::ProviderSetup::Open(hostport.to_owned()),
        "the launch bound {hostport}, which opens no setup surface"
    );
}

/// Runs one launch to its handshake, lets the probe talk to the bound listener
/// while the parent still holds the lease, then closes it and expects exit 0.
fn launch_and_probe(extra: &[&str], probe: impl FnOnce(&str, &str)) {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = Command::new(bin())
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the host");
    let line = {
        let mut out = child.stdout.take().expect("stdout piped");
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match out.read(&mut byte) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    buf.push(byte[0]);
                    if byte[0] == b'\n' {
                        break;
                    }
                }
            }
        }
        String::from_utf8_lossy(&buf).into_owned()
    };
    let handshake: serde_json::Value =
        serde_json::from_str(line.trim_end()).expect("handshake JSON");
    let origin = handshake["origin"].as_str().expect("origin").to_owned();
    let token = handshake["token"].as_str().expect("token").to_owned();
    probe(&origin, &token);
    drop(child.stdin.take());
    assert_eq!(child.wait().expect("wait").code(), Some(0));
}

/// One JSON POST to a launch's loopback origin, shaped like the window's own
/// request: the credited host, a matching origin, and the launch credential.
fn post_json(origin: &str, token: &str, path: &str, body: &str) -> (u16, String) {
    use std::io::{Read as _, Write as _};
    let hostport = origin
        .strip_prefix("http://")
        .unwrap_or(origin)
        .trim_end_matches('/');
    let mut stream = std::net::TcpStream::connect(hostport).expect("connect to the launch");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(20)))
        .expect("a read timeout");
    // `reasonix_token` is the frozen cookie name (docs/contracts/host.md §7.2).
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {hostport}\r\nOrigin: {origin}\r\n\
         Cookie: reasonix_token={token}\r\nContent-Type: application/json\r\n\
         Content-Length: {len}\r\nConnection: close\r\n\r\n{body}",
        len = body.len()
    );
    stream
        .write_all(request.as_bytes())
        .expect("write the request");
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("no status line in {response:?}"));
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or_default();
    (status, body)
}

// HOST-031 through the real host: the update family is the capability's, so a
// launch that stated no install mounts none of it, and a stated one answers
// for the build it named, out of the layout beside that application.
#[test]
fn the_update_family_answers_only_for_a_launch_that_states_the_application() {
    launch_and_probe(&[], |origin, token| {
        let (status, body) = post_json(origin, token, "/update/health", "{}");
        assert_eq!(status, 503, "body: {body}");
        assert!(
            body.contains("\"hub.no_runtime_open\""),
            "a nil capability answered as if it had a family: {body}"
        );
    });

    let dir = scratch("stated-update");
    let app = dir.join(if cfg!(windows) {
        "Reasonix Studio.exe"
    } else {
        "reasonix-studio"
    });
    let app = app.to_string_lossy().into_owned();
    launch_and_probe(
        &[
            "-studio-version",
            "9.9.9",
            "-studio-app",
            &app,
            "-studio-app-pid",
            "4242",
        ],
        |origin, token| {
            let (status, body) = post_json(origin, token, "/update/health", "{}");
            assert_eq!(status, 200, "body: {body}");
            let json: serde_json::Value = serde_json::from_str(&body).expect("JSON health");
            assert_eq!(json["current"], "9.9.9");
            assert!(json["last"].is_null(), "no move ran: {json}");
        },
    );
    assert!(
        dir.join("updates").join("staging").is_dir(),
        "the install layout was not the stated application's"
    );
}
