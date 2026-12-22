//! The bring-up path, tested against the Go package's own tables. Nothing here
//! needs an SSH server: the two seams the layer runs on — a command runner and a
//! file layer — are faked, and every assertion names a byte the far side receives.

use std::collections::HashMap;
use std::future::ready;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;

use super::error::{BootstrapError, BootstrapKind};
use super::install::{AUTO_ROUTES, Candidate, ensure_binary, locate, outdated, parse_candidates};
use super::json::Object;
use super::lock;
use super::loginenv::LoginEnv;
use super::platform::{
    MIN_BROKERED_PANE_VERSION, MIN_PANE_VERSION, compare_versions, meets_min_version, pane_floor,
    parse_uname, parse_version,
};
use super::shell::{
    RemoteOs, WindowsShell, fetch_command, launch_command, launch_flags, locate_command,
    ps_command, shell_for, stop_command, to_sftp_path, to_shell_path,
};
use super::{
    CliDownload, Clock, Conn, EnvOutcome, ExecFuture, FilesFuture, Install, KernelTooOld,
    NpmUnavailable, Options, PosixShell, ServeState, SleepFuture, StatePaths, paths_for,
};
use crate::error::ExecError;
use crate::exec::{Cancel, ExecResult};
use crate::volume::{
    CallFuture, Entry, FileMode, Files, Kind, Mode, ReadFuture, RealPathFuture, StatFuture,
};

// Go: bootstrap_pure_test.go TestParseUname.
#[test]
fn uname_names_only_a_machine_a_release_is_built_for() {
    let good = [
        ("Linux x86_64", "linux", "amd64"),
        ("Linux aarch64", "linux", "arm64"),
        ("Darwin arm64", "darwin", "arm64"),
        ("Darwin x86_64", "darwin", "amd64"),
        ("Linux armv7l", "linux", "arm"),
        ("  Linux   x86_64  \n", "linux", "amd64"),
    ];
    for (line, os, arch) in good {
        assert_eq!(
            parse_uname(line).ok(),
            Some((os.to_string(), arch.to_string())),
            "uname {line:?}"
        );
    }
    // A Git Bash host answers `uname` with MSYS_NT, which is not a Windows release
    // name; an architecture nobody publishes is refused rather than dialed anyway.
    for line in ["MINGW64_NT-10.0 x86_64", "Linux mips", "garbage"] {
        assert!(parse_uname(line).is_err(), "uname {line:?} was accepted");
    }
}

// Go: bootstrap_pure_test.go TestParseVersion.
#[test]
fn a_version_is_whichever_field_of_the_answer_is_one() {
    for (line, want) in [
        ("reasonix v1.9.0", "1.9.0"),
        ("1.9.0", "1.9.0"),
        ("reasonix version 2.0.1", "2.0.1"),
        ("v1.10.0-rc.1", "1.10.0-rc.1"),
    ] {
        assert_eq!(parse_version(line).as_deref(), Some(want), "parse {line:?}");
    }
    assert_eq!(parse_version("no version here"), None);
}

// Go: bootstrap_pure_test.go TestCompareVersions.
#[test]
fn ordering_is_numeric_and_a_prerelease_is_no_rank() {
    use std::cmp::Ordering;
    let cases = [
        ("1.9.0", "1.9.0", Ordering::Equal),
        ("1.9.0", "1.10.0", Ordering::Less),
        ("1.10.0", "1.9.0", Ordering::Greater),
        ("2.0.0", "1.99.99", Ordering::Greater),
        ("1.9", "1.9.0", Ordering::Equal),
        ("1.9.1-rc.1", "1.9.1", Ordering::Equal),
    ];
    for (a, b, want) in cases {
        assert_eq!(compare_versions(a, b), want, "compare {a} {b}");
        assert_eq!(
            meets_min_version(a, b),
            want != Ordering::Less,
            "floor test of {a} against {b}"
        );
    }
}

// Go: bootstrap_pure_test.go TestPaneFloorRisesOnlyForABrokeredPane and
// TestUsableRefusesAKernelMissingTheBrokerFlags.
#[test]
fn the_floor_rises_only_for_a_brokered_pane() {
    let mut c = Candidate {
        path: "/usr/bin/reasonix".to_string(),
        version: "2.18.0".to_string(),
        flags: HashMap::new(),
    };
    for flag in launch_flags(true) {
        c.flags.insert(flag.to_string(), true);
    }
    assert_eq!(pane_floor(false), MIN_PANE_VERSION);
    assert!(c.usable(pane_floor(false), &launch_flags(false)));
    assert!(!c.usable(pane_floor(true), &launch_flags(true)));
    c.version = MIN_BROKERED_PANE_VERSION.to_string();
    assert!(c.usable(pane_floor(true), &launch_flags(true)));
}

// Go: bootstrap_pure_test.go TestUsableTakesTheFloorAndForgivesAnUnreadableVersion.
#[test]
fn a_source_build_is_usable_and_a_missing_flag_is_not() {
    let mut has = HashMap::new();
    has.insert("port-file".to_string(), true);
    let at = |version: &str, flags: HashMap<String, bool>| Candidate {
        path: "/r".to_string(),
        version: version.to_string(),
        flags,
    };
    let cases: Vec<(&str, Candidate, bool)> = vec![
        ("old line", at("1.31.4", has.clone()), false),
        ("this line", at("2.7.0", has.clone()), true),
        ("the floor itself", at("2.0.0", has.clone()), true),
        ("source build", at("", has.clone()), true),
        ("no port-file flag", at("2.7.0", HashMap::new()), false),
    ];
    for (name, candidate, want) in cases {
        assert_eq!(
            candidate.usable(MIN_PANE_VERSION, &["port-file"]),
            want,
            "{name}"
        );
    }
    // A binary the probe never named has nothing to be usable on.
    assert!(!Candidate::default().usable("", &[]));
}

// Go: bootstrap_pure_test.go TestParseCandidatesReadsOneRecordPerBinary.
#[test]
fn one_record_per_binary_in_the_order_the_probe_looked() {
    let out = "bin /usr/bin/reasonix\nver reasonix 1.31.4\nflag port-file yes\nflag provider-broker no\n\
               bin /home/x/.reasonix/remote/bin/reasonix\nver reasonix v2.7.0\nflag port-file yes\nflag provider-broker yes\n\
               bin /opt/old/reasonix\nver reasonix dev\nflag port-file no\n";
    let got = parse_candidates(out);
    assert_eq!(got.len(), 3);
    assert_eq!(got[0].path, "/usr/bin/reasonix");
    assert_eq!(got[0].version, "1.31.4");
    assert_eq!(got[0].flags.get("port-file"), Some(&true));
    assert_eq!(got[0].flags.get("provider-broker"), Some(&false));
    assert_eq!(got[1].path, "/home/x/.reasonix/remote/bin/reasonix");
    assert_eq!(got[1].version, "2.7.0");
    assert_eq!(got[2].path, "/opt/old/reasonix");
    assert!(
        got[2].version.is_empty(),
        "an unreadable version stays absent, not zero"
    );
    assert_eq!(got[2].flags.get("port-file"), Some(&false));
}

// Go: bootstrap_pure_test.go TestOutdatedNamesTheNewestOneTurnedDown.
#[test]
fn outdated_is_the_newest_one_turned_down() {
    let found = vec![
        Candidate {
            path: "/usr/bin/reasonix".into(),
            version: "1.29.0".into(),
            flags: HashMap::new(),
        },
        Candidate {
            path: "/opt/reasonix".into(),
            version: "1.31.4".into(),
            flags: HashMap::new(),
        },
        Candidate {
            path: "/src/reasonix".into(),
            version: String::new(),
            flags: HashMap::new(),
        },
    ];
    assert_eq!(outdated(&found, MIN_PANE_VERSION), "1.31.4");
    let current = vec![Candidate {
        path: "/r".into(),
        version: "2.7.0".into(),
        flags: HashMap::new(),
    }];
    assert_eq!(outdated(&current, MIN_PANE_VERSION), "");
}

// Go: bootstrap_pure_test.go TestLaunchCommandQuotesHostilePaths and
// TestShellQuote for the pieces it holds.
#[test]
fn a_hostile_workspace_cannot_break_out_of_the_launch() {
    let hostile = "/tmp/'; rm -rf ~; echo '";
    let cmd = launch_command(&spec("/usr/bin/reasonix", hostile), &short_paths());
    assert!(
        cmd.contains(r#"'/tmp/'\''; rm -rf ~; echo '\'''"#),
        "hostile workspace not escaped:\n{cmd}"
    );
    assert!(
        !cmd.contains("cd /tmp/'; rm -rf"),
        "the quoting was broken:\n{cmd}"
    );
}

fn spec(bin: &str, workspace: &str) -> super::LaunchSpec {
    super::LaunchSpec {
        bin: bin.to_string(),
        workspace: workspace.to_string(),
        broker_addr: String::new(),
    }
}

// Go: bootstrap_pure_test.go TestLaunchCommandDetachAndLogHardening.
#[test]
fn the_detach_is_conditional_and_the_log_is_private() {
    let cmd = launch_command(&spec("/usr/bin/reasonix", "/ws"), &short_paths());
    for want in [
        "--addr 127.0.0.1:0",
        "--auth token",
        "--token-file",
        "--port-file",
        "command -v setsid",
        "$SX nohup",
        "umask 077",
        "chmod 600",
        "echo $!",
    ] {
        assert!(
            cmd.contains(want),
            "launch command missing {want:?}:\n{cmd}"
        );
    }
    assert!(
        !cmd.contains("rm -f"),
        "a launch that deletes may delete a live serve's files"
    );
    assert!(
        !cmd.contains("setsid nohup"),
        "setsid is absent on stock macOS"
    );
}

// Go: bootstrap_pure_test.go TestLaunchCarriesTheBrokerByFilesNotArgv,
// TestLaunchWithoutABrokerNamesNoBrokerFlags, TestLaunchKeepsTheBrokerAddressOffTheCommandLine.
#[test]
fn the_broker_reaches_the_kernel_only_through_its_file() {
    let p = all_paths();
    let mut with = spec("/usr/bin/reasonix", "/ws");
    with.broker_addr = "127.0.0.1:41235".to_string();
    let cmd = launch_command(&with, &p);
    assert!(cmd.contains("--provider-broker-file '/d/e'"), "{cmd}");
    assert!(!cmd.contains("41235"), "the broker address reached argv");

    let plain = launch_command(&spec("/usr/bin/reasonix", "/ws"), &p);
    assert!(
        !plain.contains("provider-broker"),
        "an unset broker reached the command line"
    );

    let mut hostile = spec("/r", "/ws");
    hostile.broker_addr = "127.0.0.1:1'; rm -rf ~; echo '".to_string();
    let cmd = launch_command(&hostile, &p);
    assert!(
        !cmd.contains("rm -rf"),
        "the broker address reached the command line"
    );
}

fn all_paths() -> StatePaths {
    StatePaths {
        dir: "/d".to_string(),
        state_json: "/d/s.json".to_string(),
        token_file: "/d/t".to_string(),
        broker_token_file: "/d/b".to_string(),
        broker_endpoint: "/d/e".to_string(),
        log_file: "/d/l".to_string(),
        port_file: "/d/p".to_string(),
        pid_file: "/d/i".to_string(),
        lock_dir: "/d/k".to_string(),
        lock_owner: "/d/k/owner".to_string(),
    }
}

/// The state directory of one workspace, named the way the layer names it.
fn short_paths() -> StatePaths {
    paths_for("/home/dev", "/home/dev/proj")
}

// Go: bootstrap_pure_test.go TestProbedFlagsAreExactlyTheOnesTheLaunchPasses.
#[test]
fn the_probe_asks_about_exactly_the_flags_the_launch_passes() {
    for with_broker in [false, true] {
        let mut p = all_paths();
        let mut s = spec("/b/reasonix", "/w");
        if with_broker {
            s.broker_addr = "127.0.0.1:1".to_string();
            p.broker_endpoint = "/d/e".to_string();
        }
        let mut passed = long_flags(&launch_command(&s, &p));
        let mut probed = launch_flags(with_broker)
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        passed.sort();
        probed.sort();
        assert_eq!(passed, probed, "with_broker = {with_broker}");
    }
}

fn long_flags(cmd: &str) -> Vec<String> {
    cmd.split_whitespace()
        .filter_map(|word| word.strip_prefix("--").map(str::to_string))
        .collect()
}

// Go: bootstrap_pure_test.go TestLocateCommandReportsEveryCandidateItFinds and
// TestLocateCommandProbesEveryLaunchFlag.
#[test]
fn the_probe_looks_in_every_place_and_answers_yes_or_no() {
    let flags = launch_flags(true);
    let uploaded = "/home/x/.reasonix/remote/bin/reasonix";
    let cmd = locate_command(uploaded, &flags);
    for want in [
        "command -v reasonix",
        uploaded,
        "npm prefix -g",
        "serve --help",
        "--version",
    ] {
        assert!(
            cmd.contains(want),
            "locate does not look for {want:?}:\n{cmd}"
        );
    }
    for flag in &flags {
        assert!(
            cmd.contains(&format!("flag {flag} yes")),
            "no yes-arm for {flag}"
        );
        assert!(
            cmd.contains(&format!("flag {flag} no")),
            "no no-arm for {flag}"
        );
    }
}

// Go: bootstrap_pure_test.go TestStopAndServeAliveCommands.
#[test]
fn stopping_revalidates_ownership_between_the_signals() {
    let p = StatePaths {
        token_file: "/state/ws.token".to_string(),
        port_file: "/state/ws.port".to_string(),
        ..Default::default()
    };
    let stop = stop_command(4321, &p);
    for want in ["kill -TERM 4321", "kill -0 4321", "kill -KILL 4321"] {
        assert!(stop.contains(want), "stop missing {want:?}:\n{stop}");
    }
    assert!(
        stop.matches("ours").count() >= 3,
        "the pid must be re-checked between signals"
    );

    let alive = PosixShell.alive(99, &p);
    for want in [
        "kill -0 99",
        "ps -p 99",
        "*reasonix*serve*",
        "/state/ws.token",
        "/state/ws.port",
    ] {
        assert!(alive.contains(want), "alive missing {want:?}:\n{alive}");
    }
}

// Go: windowsshell_test.go — the far side receives one opaque operand, so what it
// will run is read back rather than guessed at from the outer quoting.
#[test]
fn a_windows_command_arrives_as_its_decoded_script() {
    let encoded = ps_command(&["$env:OS + ' ' + $env:PROCESSOR_ARCHITECTURE"]);
    assert!(
        encoded.starts_with("powershell -NoProfile -NonInteractive -EncodedCommand "),
        "{encoded}"
    );
    let script = decode_ps(&encoded);
    assert!(
        script.starts_with("$ProgressPreference='SilentlyContinue'; "),
        "progress is silenced first: {script}"
    );
    assert!(script.contains("$env:PROCESSOR_ARCHITECTURE"), "{script}");
    // A path with a quote stays one literal inside the script.
    let script = decode_ps(&ps_command(&["$x = 'it''s here'"]));
    assert!(script.contains("$x = 'it''s here'"), "{script}");
}

fn decode_ps(command: &str) -> String {
    let b64 = command.rsplit(' ').next().expect("an operand");
    let raw = BASE64_STANDARD.decode(b64).expect("base64");
    let units: Vec<u16> = raw
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

#[test]
fn one_folder_has_one_spelling_per_side_of_the_connection() {
    assert_eq!(to_sftp_path(r"C:\Users\dev"), "/C:/Users/dev");
    assert_eq!(to_sftp_path("/C:/Users/dev"), "/C:/Users/dev");
    assert_eq!(to_shell_path("/C:/Users/dev"), r"C:\Users\dev");
    assert_eq!(to_shell_path("//UNC/share"), r"\\UNC\share");
    assert_eq!(
        PosixShell.native_path("/home/dev"),
        "/home/dev",
        "a POSIX machine spells its own paths as-is"
    );
    assert_eq!(WindowsShell.native_path("/C:/Users/dev"), r"C:\Users\dev");
    assert_eq!(
        WindowsShell.absolute(r"c:\users\dev").as_deref(),
        Some("/C:/users/dev"),
        "the slug comes from one spelling, upper-cased drive and all"
    );
    assert_eq!(WindowsShell.absolute(r"\\?\C:/x").as_deref(), Some("/C:/x"));
    assert_eq!(WindowsShell.absolute("relative/path"), None);
    assert_eq!(
        WindowsShell.absolute("C:relative"),
        None,
        "drive-relative is not rooted"
    );
    assert_eq!(
        WindowsShell.absolute(r"C:\Users\dev\").as_deref(),
        Some("/C:/Users/dev")
    );
}

#[test]
fn the_shell_for_a_target_is_chosen_by_its_os_name() {
    assert_eq!(shell_for("windows").executable(), "reasonix.exe");
    assert_eq!(shell_for("linux").executable(), "reasonix");
    assert_eq!(shell_for("darwin").executable(), "reasonix");
}

// Go: fetch.go — the digest is checked before the binary is put in place, because a
// host that verified one thing against another the same network handed it verified
// nothing.
#[test]
fn a_fetch_verifies_before_it_replaces() {
    let d = CliDownload {
        url: "https://github.com/o/r/releases/download/v1.2.3/reasonix-linux-amd64.tar.gz"
            .to_string(),
        asset: "reasonix-linux-amd64.tar.gz".to_string(),
        sha256: "a".repeat(64),
        executable: "reasonix".to_string(),
    };
    let cmd = fetch_command(
        &d,
        "/home/dev/.reasonix/remote/bin",
        "/home/dev/.reasonix/remote/bin/reasonix",
    );
    for want in [&"a".repeat(64), "sha256sum -c", "chmod 755", "tar xzf"] {
        assert!(cmd.contains(want), "fetch missing {want:?}:\n{cmd}");
    }
    assert!(
        cmd.find("sha256sum -c").expect("digest check") < cmd.find("mv ").expect("the replace"),
        "the digest must be checked before the binary lands:\n{cmd}"
    );
}

// Go: bootstrap.go:530 validServeAddr.
#[test]
fn only_a_loopback_address_with_a_real_port_is_an_endpoint() {
    for want in ["127.0.0.1:38121", "  127.0.0.1:1  "] {
        assert!(super::valid_serve_addr(want), "{want}");
    }
    for gone in [
        "",
        "127.0.0.1",
        "127.0.0.1:0",
        "127.0.0.1:65536",
        "0.0.0.0:9",
        "localhost:9",
        "127.0.0.2:9",
    ] {
        assert!(!super::valid_serve_addr(gone), "{gone} was accepted");
    }
}

#[test]
fn a_workspace_is_spelled_the_way_the_file_layer_addresses_it() {
    assert_eq!(
        super::resolve_workspace(&PosixShell, "", "/home/dev"),
        "/home/dev"
    );
    assert_eq!(
        super::resolve_workspace(&PosixShell, "~", "/home/dev"),
        "/home/dev"
    );
    assert_eq!(
        super::resolve_workspace(&PosixShell, "~/proj", "/home/dev"),
        "/home/dev/proj"
    );
    assert_eq!(
        super::resolve_workspace(&PosixShell, "/srv/app", "/home/dev"),
        "/srv/app"
    );
    assert_eq!(
        super::resolve_workspace(&PosixShell, "sub/dir", "/home/dev/"),
        "/home/dev/sub/dir"
    );
    assert_eq!(
        super::resolve_workspace(&WindowsShell, r"~\proj", "/C:/Users/dev"),
        "/C:/Users/dev/proj"
    );
}

// Go: ensure_test.go TestEnsureServeInstallNeverErrorsWhenAbsent.
#[tokio::test]
async fn install_never_refuses_before_it_reads_the_machine() {
    let conn = FakeConn::new(vec![]);
    let fs = FakeFs::new();
    let cancel = Cancel::new();
    let opts = Options {
        install: Install::Never,
        min_version: MIN_PANE_VERSION.to_string(),
        ..Default::default()
    };
    let err = ensure_binary(
        &conn,
        &LoginEnv::default(),
        &PosixShell,
        &fs,
        &opts,
        "/home/dev",
        "linux",
        "amd64",
        &cancel,
    )
    .await
    .expect_err("nothing may be installed");
    assert_eq!(err.kind(), BootstrapKind::InstallDisabled);
    assert!(
        conn.commands().iter().all(|c| !c.contains("npm i -g")),
        "a refused install still ran something: {:?}",
        conn.commands()
    );
}

// Go: loginenv.go:169 — the searched PATH is part of the answer, because the next
// move is to fix a PATH rather than to install node.
#[tokio::test]
async fn a_machine_with_no_node_names_what_was_searched() {
    let conn = FakeConn::new(vec![
        ("command -v reasonix", "".to_string(), 0),
        ("npm i -g", "bash: npm: command not found".to_string(), 127),
    ]);
    let fs = FakeFs::new();
    let cancel = Cancel::new();
    let opts = Options {
        install: Install::Npm,
        min_version: MIN_PANE_VERSION.to_string(),
        ..Default::default()
    };
    let env = LoginEnv {
        outcome: EnvOutcome::Captured,
        path: vec!["/home/dev/.nvm/versions/node/v22/bin".to_string()],
    };
    let err = ensure_binary(
        &conn,
        &env,
        &PosixShell,
        &fs,
        &opts,
        "/home/dev",
        "linux",
        "amd64",
        &cancel,
    )
    .await
    .expect_err("npm is not there");
    let BootstrapError::NpmUnavailable(npm) = err else {
        panic!("npm did not run, so that is the answer: {err}");
    };
    assert_eq!(
        npm.searched, env.path,
        "the caller has to see where it looked"
    );
    assert_eq!(npm.outcome, EnvOutcome::Captured);
    assert!(npm.reason.contains("command not found"), "{}", npm.reason);
}

// Go: ensure_test.go — having an old kernel is a different next move from having none.
#[tokio::test]
async fn an_old_kernel_plus_a_failed_install_says_upgrade_rather_than_install() {
    let conn = FakeConn::new(vec![
        (
            "command -v reasonix",
            format!(
                "bin /usr/bin/reasonix\nver reasonix 1.31.4\n{}",
                all_flags_yes(false)
            ),
            0,
        ),
        ("npm i -g", "npm error 404".to_string(), 1),
    ]);
    let fs = FakeFs::new();
    let cancel = Cancel::new();
    let opts = Options {
        install: Install::Npm,
        min_version: MIN_PANE_VERSION.to_string(),
        ..Default::default()
    };
    let err = ensure_binary(
        &conn,
        &LoginEnv::default(),
        &PosixShell,
        &fs,
        &opts,
        "/home/dev",
        "linux",
        "amd64",
        &cancel,
    )
    .await
    .expect_err("1.31.4 is below the floor");
    assert_eq!(
        err,
        BootstrapError::KernelTooOld(KernelTooOld::WithCause {
            found: "1.31.4".to_string(),
            need: MIN_PANE_VERSION.to_string(),
            source: Box::new(
                NpmUnavailable {
                    searched: vec![],
                    outcome: EnvOutcome::Unavailable,
                    reason: "npm error 404".to_string(),
                }
                .into()
            ),
        }),
        "the reader must be told to upgrade over there, not to install here"
    );
}

#[tokio::test]
async fn every_route_failing_is_one_answer_with_the_attempts_inside_it() {
    let conn = FakeConn::new(vec![
        ("command -v reasonix", "".to_string(), 0),
        ("npm i -g", "nope".to_string(), 1),
    ]);
    let fs = FakeFs::new();
    let cancel = Cancel::new();
    let opts = Options {
        install: Install::Auto,
        min_version: MIN_PANE_VERSION.to_string(),
        ..Default::default()
    };
    let err = ensure_binary(
        &conn,
        &LoginEnv::default(),
        &PosixShell,
        &fs,
        &opts,
        "/home/dev",
        "linux",
        "amd64",
        &cancel,
    )
    .await
    .expect_err("auto with nothing installed cannot land");
    let BootstrapError::NoInstallPath { attempts } = err else {
        panic!("every route failed, so the answer is the set: {err}");
    };
    assert_eq!(attempts.len(), AUTO_ROUTES.len());
    assert_eq!(attempts[0].kind(), BootstrapKind::RemoteFetchUnavailable);
    assert_eq!(attempts[1].kind(), BootstrapKind::PlatformMismatch);
    assert_eq!(attempts[2].kind(), BootstrapKind::NoFetcher);
    assert_eq!(attempts[3].kind(), BootstrapKind::NpmUnavailable);
}

// Go: bootstrap_pure_test.go TestLocateTakesTheUsableBinaryNotTheFirstOne.
#[tokio::test]
async fn the_usable_binary_wins_over_the_first_one_found() {
    let uploaded = "/home/x/.reasonix/remote/bin/reasonix";
    let out = format!(
        "bin /usr/bin/reasonix\nver reasonix 1.31.4\n{old}\nbin {uploaded}\nver reasonix v2.7.0\n{fresh}",
        old = all_flags_yes(false),
        fresh = all_flags_yes(false)
    );
    let conn = FakeConn::new(vec![("command -v reasonix", out, 0)]);
    let cancel = Cancel::new();
    let flags = launch_flags(false);
    let got = locate(
        &conn,
        &PosixShell,
        uploaded,
        MIN_PANE_VERSION,
        &flags,
        &cancel,
    )
    .await;
    assert_eq!(got.path, uploaded, "the upload was spent and then ignored");
    assert_eq!(got.version, "2.7.0");
    // With no floor the caller wants whatever is there, and PATH is looked at first.
    let any = locate(&conn, &PosixShell, uploaded, "", &flags, &cancel).await;
    assert_eq!(any.path, "/usr/bin/reasonix");
    // A connection that cannot answer holds no candidate rather than failing.
    let silent = FakeConn::new(vec![("command -v reasonix", "".to_string(), 1)]);
    assert!(
        locate(&silent, &PosixShell, uploaded, "", &flags, &cancel)
            .await
            .path
            .is_empty()
    );
}

/// What a current kernel answers the probe with. The fakes build their output from
/// this so a flag added to the launch cannot leave a fake describing an old kernel.
fn all_flags_yes(with_broker: bool) -> String {
    launch_flags(with_broker)
        .iter()
        .map(|flag| format!("flag {flag} yes\n"))
        .collect()
}

#[tokio::test]
async fn a_port_file_that_never_appears_is_a_launch_that_did_not_start() {
    let fs = FakeFs::new();
    let cancel = Cancel::new();
    let clock = Arc::new(Tick::default());
    let opts = Options {
        clock: Some(clock),
        ..Default::default()
    };
    let err = super::poll_port_file(&fs, "/d/p", &opts, &cancel)
        .await
        .expect_err("nothing published");
    assert_eq!(err.kind(), BootstrapKind::ServeDidNotStart);

    fs.put("/d/p", b"127.0.0.1:43111\n");
    let found = super::poll_port_file(&fs, "/d/p", &opts, &cancel)
        .await
        .expect("published");
    assert_eq!(found, "127.0.0.1:43111");
}

#[tokio::test]
async fn a_cancelled_wait_says_cancelled_not_did_not_start() {
    let fs = FakeFs::new();
    let cancel = Cancel::new();
    cancel.cancel();
    let opts = Options {
        clock: Some(Arc::new(Tick::default())),
        ..Default::default()
    };
    let err = super::poll_port_file(&fs, "/d/p", &opts, &cancel)
        .await
        .expect_err("the caller asked to stop");
    assert!(matches!(err, BootstrapError::Cancelled { .. }), "{err}");
    assert_eq!(
        err.kind(),
        BootstrapKind::Transport,
        "cancelled travels with the transport"
    );
}

// Go: lock.go — a live owner is never taken over, and a reclaimed lock is deleted
// only on the owner this client read.
#[tokio::test]
async fn the_lock_is_held_by_one_client_and_released_by_that_client() {
    let fs = FakeFs::new();
    let p = all_paths();
    let opts = Options {
        clock: Some(Arc::new(Tick::at(1_700_000_000_000))),
        ..Default::default()
    };
    let cancel = Cancel::new();
    let guard = lock::acquire(&fs, &p, &opts, &cancel)
        .await
        .expect("uncontended");
    assert!(
        fs.is_dir(&p.lock_dir),
        "the lock is a directory, so it is atomic"
    );
    let owner = fs.text(&p.lock_owner);
    assert!(
        owner.starts_with("1700000000:"),
        "the stamp is <seconds>:<token>: {owner}"
    );
    assert_eq!(
        fs.perm(&p.lock_owner),
        Some(0o600),
        "the token is not world-readable"
    );

    // A second client must not wait out a fresh owner: it keeps asking, and the
    // owner file it was blocked on is untouched.
    let blocked = Options {
        clock: Some(Arc::new(Tick::frozen(1_700_000_000_000))),
        ..Default::default()
    };
    let second = tokio::time::timeout(
        Duration::from_millis(30),
        lock::acquire(&fs, &p, &blocked, &cancel),
    )
    .await;
    assert!(second.is_err(), "a live owner was taken over");
    assert_eq!(fs.text(&p.lock_owner), owner);

    guard.release().await;
    assert!(!fs.is_dir(&p.lock_dir), "release removed the lock");
    assert!(
        fs.text(&p.lock_owner).is_empty(),
        "and the owner went with it"
    );
}

#[tokio::test]
async fn a_stale_lock_is_reclaimed_and_an_unreadable_one_is_left_alone() {
    let p = all_paths();
    let fs = FakeFs::new();
    fs.mkdir(&p.lock_dir);
    fs.put(&p.lock_owner, b"1699999000:deadbeef\n");
    let opts = Options {
        clock: Some(Arc::new(Tick::at(1_700_000_061_000))),
        ..Default::default()
    };
    let cancel = Cancel::new();
    let guard = lock::acquire(&fs, &p, &opts, &cancel)
        .await
        .expect("a minute-old owner is a crashed one");
    assert!(
        !fs.text(&p.lock_owner).contains("deadbeef"),
        "we wrote our own stamp"
    );
    guard.release().await;

    // A stamp that cannot be read is not evidence of an old owner: an incomplete
    // observation never establishes the right to delete.
    let fs = FakeFs::new();
    fs.mkdir(&p.lock_dir);
    fs.put(&p.lock_owner, b"not a stamp\n");
    let stopped = Cancel::new();
    stopped.cancel();
    let err = match lock::acquire(&fs, &p, &opts, &stopped).await {
        Err(err) => err,
        Ok(_) => panic!("an unreadable stamp was read as a dead owner"),
    };
    assert_eq!(err.kind(), BootstrapKind::Transport);
    assert!(
        fs.text(&p.lock_owner).contains("not a stamp"),
        "the other owner's lock survived"
    );
}

#[test]
fn the_reader_reads_only_the_shape_the_record_is() {
    let object =
        Object::parse(br#"{"a": "b", "n": 3, "t": true, "z": null, "arr": [1, {"x": "}"}]}"#)
            .expect("object");
    assert_eq!(object.string("a"), Some("b"));
    assert_eq!(object.integer("n"), Some(3));
    assert_eq!(object.boolean("t"), Some(true));
    assert_eq!(object.string("z"), None, "null is the absence of a value");
    assert_eq!(object.integer("arr"), None);
    assert_eq!(object.string("missing"), None);
    assert!(
        Object::parse(b"[1,2]").is_err(),
        "a top-level array is not a record"
    );
    assert!(Object::parse(b"7").is_err(), "nor is a bare scalar");
    assert!(
        Object::parse(b"{} ").is_ok(),
        "surrounding whitespace is a file, not a fault"
    );
    assert!(
        Object::parse(b"{} x").is_err(),
        "trailing bytes are a corrupt record"
    );
    assert_eq!(
        Object::parse(br#"{"pid": 1.5}"#)
            .expect("fraction")
            .integer("pid"),
        None,
        "a fraction is absent, never truncated into a pid"
    );
}

#[test]
fn a_string_carries_every_path_a_shell_can_echo() {
    let object = Object::parse(r#"{"p": "a\"b\\c/d\n\te\u0001f日😀g"}"#.as_bytes())
        .expect("every escape a producer writes");
    assert_eq!(object.string("p"), Some("a\"b\\c/d\n\te\u{1}f日😀g"));
    assert!(
        Object::parse(br#"{"p": "\ud83d"}"#).is_err(),
        "a high surrogate with no low one names nothing"
    );
    assert!(
        Object::parse(br#"{"p": "\q"}"#).is_err(),
        "an unknown escape is a corrupt record"
    );
}

// Go: ensure_test.go TestEnsureServeLaunchesWhenAbsent — the whole path, one call.
#[tokio::test]
async fn a_cold_connect_launches_one_serve_and_records_it() {
    let home = "/home/dev";
    let p = paths_for(home, home);
    let conn = FakeConn::new(vec![
        ("uname -sm", "Linux x86_64\n".to_string(), 0),
        (
            "command -v reasonix",
            format!(
                "bin /usr/bin/reasonix\nver reasonix v2.7.0\n{}\n",
                all_flags_yes(false)
            ),
            0,
        ),
        ("kill -0", "1".to_string(), 0),
    ])
    .with_launch(vec![
        (p.port_file.clone(), "127.0.0.1:43111\n".to_string()),
        (p.pid_file.clone(), "2100\n".to_string()),
    ]);
    let fs = conn.files_shared();
    let opts = Options {
        min_version: MIN_PANE_VERSION.to_string(),
        ..Default::default()
    };
    let got = super::ensure_serve(&conn, &opts)
        .await
        .expect("a cold bring-up");
    assert!(!got.reused);
    assert_eq!(got.state.addr, "127.0.0.1:43111");
    assert_eq!(
        got.state.pid, 2100,
        "--pid-file is authoritative over the launcher's echo"
    );
    assert_eq!(got.state.version, "2.7.0");
    assert_eq!(got.state.workspace, home);
    assert_eq!(got.workspace, home);
    assert!(!got.token.is_empty());
    assert_eq!(
        fs.text(&p.token_file),
        got.token,
        "the record's token is the file's"
    );
    assert_eq!(fs.perm(&p.token_file), Some(0o600));
    assert_eq!(
        fs.text(&p.state_json),
        got.state.marshal().trim(),
        "the record was written"
    );

    let launched: Vec<String> = conn
        .commands()
        .into_iter()
        .filter(|c| c.contains("serve --addr"))
        .collect();
    assert_eq!(
        launched.len(),
        1,
        "exactly one serve was started: {:?}",
        conn.commands()
    );
    assert!(
        launched[0].contains("/usr/bin/reasonix"),
        "the located binary was the one launched"
    );

    // Nothing was deleted on the way to the launch: the stale files were cleared by
    // name after the process behind them was known dead.
    assert!(
        conn.commands().iter().all(|c| !c.contains("rm -f")),
        "a launch that deletes may delete a live serve's files"
    );
}

// Go: ensure_test.go TestEnsureServeReusesLiveProcess.
#[tokio::test]
async fn a_live_record_is_reused_and_nothing_is_launched() {
    let home = "/home/dev";
    let p = paths_for(home, home);
    let recorded = ServeState {
        pid: 904,
        addr: "127.0.0.1:39000".to_string(),
        workspace: home.to_string(),
        version: "2.7.0".to_string(),
        token_file: p.token_file.clone(),
        log_file: p.log_file.clone(),
        started_at: 1_700_000_000,
        ..Default::default()
    };
    let conn = FakeConn::new(vec![
        ("uname -sm", "Linux x86_64\n".to_string(), 0),
        ("kill -0", "1".to_string(), 0),
        (
            "command -v reasonix",
            format!("bin /b\nver v2.7.0\n{}\n", all_flags_yes(false)),
            0,
        ),
    ]);
    let fs = conn.files_shared();
    fs.put(&p.state_json, recorded.marshal().as_bytes());
    fs.put(&p.token_file, b"reuse-token\n");
    let opts = Options {
        min_version: MIN_PANE_VERSION.to_string(),
        ..Default::default()
    };
    let got = super::ensure_serve(&conn, &opts)
        .await
        .expect("a reconnect");
    assert!(got.reused);
    assert_eq!(got.state, recorded);
    assert_eq!(got.token, "reuse-token");
    assert!(
        conn.commands().iter().all(|c| !c.contains("serve --addr")),
        "a live serve was launched a second time beside itself"
    );
    assert!(
        conn.commands().iter().all(|c| !c.contains("kill -TERM")),
        "a reused serve was not signalled"
    );
}

// Go: ensure_test.go TestEnsureServeWillNotReuseAKernelBelowTheFloor.
#[tokio::test]
async fn a_live_serve_below_the_floor_is_declined_with_an_identity() {
    let home = "/home/dev";
    let p = paths_for(home, home);
    let recorded = ServeState {
        pid: 904,
        addr: "127.0.0.1:39000".to_string(),
        workspace: home.to_string(),
        version: "1.31.4".to_string(),
        token_file: p.token_file.clone(),
        started_at: 1_700_000_000,
        ..Default::default()
    };
    let conn = FakeConn::new(vec![
        ("uname -sm", "Linux x86_64\n".to_string(), 0),
        ("kill -0", "1".to_string(), 0),
        (
            "command -v reasonix",
            format!(
                "bin /usr/bin/reasonix\nver reasonix 1.31.4\n{}\n",
                all_flags_yes(false)
            ),
            0,
        ),
    ]);
    let fs = conn.files_shared();
    fs.put(&p.state_json, recorded.marshal().as_bytes());
    fs.put(&p.token_file, b"token\n");
    let opts = Options {
        min_version: MIN_PANE_VERSION.to_string(),
        install: Install::Never,
        ..Default::default()
    };
    let err = super::ensure_serve(&conn, &opts)
        .await
        .expect_err("1.31.4 cannot be driven");
    assert_eq!(err.kind(), BootstrapKind::KernelTooOld, "{err}");
    assert!(
        !err.must_not_replace(),
        "an old serve is declined, not defended"
    );
    assert!(
        conn.commands().iter().all(|c| !c.contains("kill -TERM")),
        "a declined serve was left alone"
    );
}

/// A connection answering from a table of `(substring, stdout, exit code)`, plus the
/// files a launched serve would publish.
struct FakeConn {
    table: Vec<(String, String, i32)>,
    on_launch: Vec<(String, String)>,
    seen: Mutex<Vec<String>>,
    fs: Arc<FakeFs>,
}

impl FakeConn {
    fn new(table: Vec<(&str, String, i32)>) -> Self {
        Self {
            table: table
                .into_iter()
                .map(|(needle, out, code)| (needle.to_string(), out, code))
                .collect(),
            on_launch: Vec::new(),
            seen: Mutex::new(Vec::new()),
            fs: Arc::new(FakeFs::new()),
        }
    }

    fn with_launch(mut self, published: Vec<(String, String)>) -> Self {
        self.on_launch = published;
        self
    }

    fn files_shared(&self) -> Arc<FakeFs> {
        self.fs.clone()
    }

    fn commands(&self) -> Vec<String> {
        self.seen.lock().expect("unpoisoned").clone()
    }
}

impl Conn for FakeConn {
    fn exec<'a>(&'a self, command: &'a str, _cancel: &'a Cancel) -> ExecFuture<'a> {
        self.seen
            .lock()
            .expect("unpoisoned")
            .push(command.to_string());
        for (path, body) in &self.on_launch {
            if command.contains("serve --addr") {
                self.fs.put(path, body.as_bytes());
            }
        }
        let (out, code) = self
            .table
            .iter()
            .find(|(needle, _, _)| command.contains(needle.as_str()))
            .map(|(_, out, code)| (out.clone(), *code))
            .unwrap_or_default();
        Box::pin(ready(Ok(ExecResult {
            stdout: out.into_bytes(),
            stderr: Vec::new(),
            exit_code: code,
        })))
    }

    fn files<'a>(&'a self, _cancel: &'a Cancel) -> FilesFuture<'a> {
        let fs: Arc<dyn Files> = self.fs.clone();
        Box::pin(ready(Ok(fs)))
    }
}

/// The far side's state directory, held in a map.
#[derive(Clone, Default)]
struct FakeFs {
    nodes: Arc<Mutex<HashMap<String, Node>>>,
}

#[derive(Default, Clone)]
struct Node {
    data: Vec<u8>,
    dir: bool,
    perm: u32,
}

impl FakeFs {
    fn new() -> Self {
        Self::default()
    }

    fn put(&self, path: &str, data: &[u8]) {
        self.nodes.lock().expect("unpoisoned").insert(
            path.to_string(),
            Node {
                data: data.to_vec(),
                dir: false,
                perm: 0o600,
            },
        );
    }

    fn mkdir(&self, path: &str) {
        self.nodes.lock().expect("unpoisoned").insert(
            path.to_string(),
            Node {
                data: Vec::new(),
                dir: true,
                perm: 0o700,
            },
        );
    }

    fn text(&self, path: &str) -> String {
        self.nodes
            .lock()
            .expect("unpoisoned")
            .get(path)
            .map(|node| String::from_utf8_lossy(&node.data).trim().to_string())
            .unwrap_or_default()
    }

    fn is_dir(&self, path: &str) -> bool {
        self.nodes
            .lock()
            .expect("unpoisoned")
            .get(path)
            .is_some_and(|node| node.dir)
    }

    fn perm(&self, path: &str) -> Option<u32> {
        self.nodes
            .lock()
            .expect("unpoisoned")
            .get(path)
            .map(|node| node.perm)
    }
}

impl Files for FakeFs {
    fn stat<'a>(&'a self, path: &'a str, _cancel: &'a Cancel) -> StatFuture<'a> {
        let found = self.nodes.lock().expect("unpoisoned").get(path).cloned();
        Box::pin(ready(match found {
            Some(node) => Ok(Entry {
                path: path.to_string(),
                size: node.data.len() as i64,
                mode: FileMode::from_bits(if node.dir {
                    FileMode::DIR.bits() | node.perm
                } else {
                    node.perm
                }),
                mod_time: 1_700_000_000,
                is_dir: node.dir,
                ..Default::default()
            }),
            None => Err(ExecError::Transport {
                op: "stat".to_string(),
                message: format!("{path}: no such file"),
            }),
        }))
    }

    fn read_file<'a>(
        &'a self,
        path: &'a str,
        max_size: i64,
        _cancel: &'a Cancel,
    ) -> ReadFuture<'a> {
        let found = self.nodes.lock().expect("unpoisoned").get(path).cloned();
        Box::pin(ready(match found {
            Some(node) if !node.dir => {
                let mut data = node.data;
                data.truncate(max_size.max(0) as usize);
                Ok((data, false, Kind::Text))
            }
            _ => Err(ExecError::Transport {
                op: "read".to_string(),
                message: format!("{path}: unreadable"),
            }),
        }))
    }

    fn write_file_atomic<'a>(
        &'a self,
        path: &'a str,
        data: &'a [u8],
        perm: FileMode,
        _cancel: &'a Cancel,
    ) -> CallFuture<'a> {
        self.put(path, data);
        if let Some(node) = self.nodes.lock().expect("unpoisoned").get_mut(path) {
            node.perm = perm.perm();
        }
        Box::pin(ready(Ok(())))
    }

    fn mkdir_all<'a>(&'a self, path: &'a str, _cancel: &'a Cancel) -> CallFuture<'a> {
        self.mkdir(path);
        Box::pin(ready(Ok(())))
    }

    fn mkdir_exclusive<'a>(&'a self, path: &'a str, _cancel: &'a Cancel) -> CallFuture<'a> {
        let taken = {
            let mut nodes = self.nodes.lock().expect("unpoisoned");
            if nodes.contains_key(path) {
                true
            } else {
                nodes.insert(
                    path.to_string(),
                    Node {
                        data: Vec::new(),
                        dir: true,
                        perm: 0o700,
                    },
                );
                false
            }
        };
        Box::pin(ready(if taken {
            Err(ExecError::Transport {
                op: "mkdir".to_string(),
                message: "exists".to_string(),
            })
        } else {
            Ok(())
        }))
    }

    fn chmod<'a>(&'a self, path: &'a str, perm: FileMode, _cancel: &'a Cancel) -> CallFuture<'a> {
        if let Some(node) = self.nodes.lock().expect("unpoisoned").get_mut(path) {
            node.perm = perm.perm();
        }
        Box::pin(ready(Ok(())))
    }

    fn remove<'a>(&'a self, path: &'a str, recursive: bool, _cancel: &'a Cancel) -> CallFuture<'a> {
        let mut nodes = self.nodes.lock().expect("unpoisoned");
        nodes.remove(path);
        if recursive {
            let prefix = format!("{path}/");
            let gone: Vec<String> = nodes
                .keys()
                .filter(|key| key.starts_with(&prefix))
                .cloned()
                .collect();
            for key in gone {
                nodes.remove(&key);
            }
        }
        Box::pin(ready(Ok(())))
    }

    fn real_path<'a>(&'a self, path: &'a str, _cancel: &'a Cancel) -> RealPathFuture<'a> {
        Box::pin(ready(Ok(match path {
            "~" => "/home/dev".to_string(),
            other => other.to_string(),
        })))
    }

    fn mode(&self) -> Option<Mode> {
        Some(Mode::Exec)
    }
}

#[test]
fn a_connection_that_reports_its_mode_is_reported() {
    assert_eq!(super::files_mode(&FakeFs::new()), Some(Mode::Exec));
    let without = FakeConn::new(vec![]);
    assert_eq!(
        super::files_mode(&*without.fs),
        Some(Mode::Exec),
        "the report says how files travel"
    );
}

/// A clock that moves when asked to wait, so a bounded poll ends without the suite
/// paying twenty seconds for it.
struct Tick {
    now: AtomicI64,
    frozen: bool,
}

impl Tick {
    fn at(millis: i64) -> Self {
        Self {
            now: AtomicI64::new(millis),
            frozen: false,
        }
    }

    /// Time stands still while waits return, so a retry loop cannot manufacture the
    /// staleness that would justify stealing a live owner.
    fn frozen(millis: i64) -> Self {
        Self {
            now: AtomicI64::new(millis),
            frozen: true,
        }
    }
}

impl Default for Tick {
    fn default() -> Self {
        Self::at(1_700_000_000_000)
    }
}

impl Clock for Tick {
    fn unix_millis(&self) -> i64 {
        self.now.load(Ordering::Relaxed)
    }

    fn sleep<'a>(&'a self, for_how_long: Duration) -> SleepFuture<'a> {
        Box::pin(async move {
            if !self.frozen {
                self.now
                    .fetch_add(for_how_long.as_millis() as i64, Ordering::Relaxed);
            }
            // Yielding is what lets a caller's own deadline fire while a wait loop
            // spins on a clock that never advances by itself.
            tokio::task::yield_now().await;
        })
    }
}
