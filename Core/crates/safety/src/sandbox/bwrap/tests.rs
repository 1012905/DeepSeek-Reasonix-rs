//! The bubblewrap argv, the host probe, and the faults that refuse a launch.
//!
//! Every test here runs on the host doing the building, which is the point of
//! the module's shape: the bytes a Linux confinement ships are decided by
//! functions that touch no filesystem and spawn no process.

use super::*;
use crate::sandbox::{
    EgressRoute, MODE_ENFORCE, ShellKind, UNAVAILABLE_PREFIX, command as confine, session_temp_env,
};
use std::sync::Mutex;

fn enforce() -> Spec {
    Spec {
        mode: String::from(MODE_ENFORCE),
        network: true,
        ..Spec::default()
    }
}

fn sh() -> Shell {
    Shell {
        kind: ShellKind::Bash,
        path: String::from("/bin/bash"),
        ..Shell::default()
    }
}

fn strs(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| String::from(*s)).collect()
}

fn probe(net: bool) -> Vec<String> {
    probe_argv(net).iter().map(|s| String::from(*s)).collect()
}

/// The nodes a built device argv binds, in bound order.
fn bound_nodes(argv: &[String]) -> Vec<String> {
    argv.windows(3)
        .filter(|w| w[0] == "--dev-bind")
        .map(|w| w[1].clone())
        .collect()
}

/// Every mount a confined command can write through, in argv order.
fn writable_targets(argv: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        match argv[i].as_str() {
            "--dev" | "--tmpfs" => {
                out.push(argv[i + 1].clone());
                i += 2;
            }
            "--bind" | "--dev-bind" => {
                out.push(argv[i + 2].clone());
                i += 3;
            }
            "--ro-bind" => i += 3,
            _ => i += 1,
        }
    }
    out
}

#[test]
fn the_prefix_is_byte_exact_for_each_network_and_temp_shape() {
    let tree = strs(&["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);

    assert_eq!(
        base_args(&enforce(), &[], &[]),
        [tree.clone(), strs(&["--tmpfs", "/tmp"])].concat(),
        "a spec that shares the host network does not ask for a network namespace"
    );
    assert_eq!(
        base_args(
            &Spec {
                network: false,
                ..Spec::default()
            },
            &[],
            &[]
        ),
        [
            strs(&["--unshare-net"]),
            tree.clone(),
            strs(&["--tmpfs", "/tmp"])
        ]
        .concat(),
        "and one that denies it closes the namespace first"
    );
    assert_eq!(
        base_args(
            &Spec {
                session_temp: String::from("/sess/1"),
                network: false,
                ..Spec::default()
            },
            &[],
            &[]
        ),
        [
            strs(&["--unshare-net"]),
            tree.clone(),
            strs(&["--bind", "/sess/1", "/tmp"])
        ]
        .concat(),
        "the session directory replaces /tmp rather than joining it"
    );
    assert_eq!(
        base_args(
            &Spec {
                session_temp: String::from("   "),
                ..Spec::default()
            },
            &[],
            &[]
        ),
        [strs(&["--unshare-net"]), tree, strs(&["--tmpfs", "/tmp"])].concat(),
        "a blank session temp is no session temp: /tmp is a fresh empty tmpfs"
    );
}

#[test]
fn every_write_root_binds_in_listed_order_after_the_temp_mount() {
    let spec = Spec {
        session_temp: String::from("/sess/1"),
        ..Spec::default()
    };
    let head = strs(&[
        "--unshare-net",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--bind",
        "/sess/1",
        "/tmp",
    ]);

    assert_eq!(base_args(&spec, &[], &[]), head, "no roots is no bind");
    assert_eq!(
        base_args(&spec, &strs(&["/ws"]), &[]),
        [head.clone(), strs(&["--bind", "/ws", "/ws"])].concat(),
        "one root is one bind whose source and destination are the same path"
    );
    assert_eq!(
        base_args(&spec, &strs(&["/ws", "/home/u/.cache"]), &[]),
        [
            head,
            strs(&[
                "--bind",
                "/ws",
                "/ws",
                "--bind",
                "/home/u/.cache",
                "/home/u/.cache"
            ])
        ]
        .concat(),
        "roots keep the order the caller listed them in"
    );
}

#[test]
fn the_device_block_sits_between_the_proc_mount_and_the_temp_mount() {
    let spec = Spec {
        session_temp: String::from("/sess/1"),
        ..Spec::default()
    };
    assert_eq!(
        base_args(
            &spec,
            &strs(&["/ws"]),
            &strs(&["--dev-bind", "/dev/null", "/dev/null"])
        ),
        strs(&[
            "--unshare-net",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--dev-bind",
            "/dev/null",
            "/dev/null",
            "--bind",
            "/sess/1",
            "/tmp",
            "--bind",
            "/ws",
            "/ws",
        ]),
        "Go appends the nodes after /proc and before the temporary mount"
    );
}

#[test]
fn the_launch_runs_the_resolved_interpreter() {
    let spec = enforce();
    assert_eq!(
        args(&spec, &[], &[], &sh(), "echo hi"),
        [base_args(&spec, &[], &[]), sh().argv("echo hi")].concat(),
        "the wrapped argv is the prefix and the argv the seam would have run"
    );
}

#[test]
fn the_device_cap_binds_the_first_sixty_four_sorted_nodes() {
    let many: Vec<String> = (0..=MAX_BOUND_DEVICES)
        .map(|i| format!("/dev/tty{i}"))
        .collect();
    let capped = device_bind_args(&strs(&["/dev/tty*"]), &|_| many.clone(), &|_| true);
    assert_eq!(
        bound_nodes(&capped).len(),
        MAX_BOUND_DEVICES,
        "a broad glob cannot turn the sandbox's /dev back into the host's"
    );
    assert_eq!(
        capped[..3],
        strs(&["--dev-bind", "/dev/tty0", "/dev/tty0"]),
        "the bound set is the sorted head, not an arbitrary slice"
    );

    let exact: Vec<String> = (0..MAX_BOUND_DEVICES)
        .map(|i| format!("/dev/tty{i}"))
        .collect();
    assert_eq!(
        bound_nodes(&device_bind_args(
            &strs(&["/dev/tty*"]),
            &|_| exact.clone(),
            &|_| true
        ))
        .len(),
        MAX_BOUND_DEVICES,
        "the boundary itself is allowed whole"
    );
}

#[test]
fn a_device_pattern_binds_only_a_real_node_directly_under_dev() {
    let found = |_: &str| strs(&["/dev/sda", "/dev/null"]);
    let not_a_node = |p: &str| !p.ends_with("sda");

    assert_eq!(
        bound_nodes(&device_bind_args(&strs(&["/dev/*"]), &found, &|_| true)),
        strs(&["/dev/null", "/dev/sda"]),
        "nodes are sorted for a bound order the spec cannot shuffle"
    );
    assert!(
        device_bind_args(&strs(&["/etc/*", "dev/null", "/dev"]), &found, &|_| true).is_empty(),
        "a pattern that names nothing under /dev binds nothing"
    );
    assert!(
        device_bind_args(&strs(&["/dev/../etc/shadow"]), &found, &|_| true).is_empty(),
        "a traversal out of /dev binds nothing, however the glob resolves it"
    );
    assert_eq!(
        bound_nodes(&device_bind_args(
            &strs(&["/dev/*", "/dev/n*"]),
            &found,
            &|_| true
        )),
        strs(&["/dev/null", "/dev/sda"]),
        "overlapping patterns bind a node once"
    );
    assert_eq!(
        bound_nodes(&device_bind_args(&strs(&["/dev/*"]), &found, &not_a_node)),
        strs(&["/dev/null"]),
        "a regular file or a symlink left in the glob results is not a device"
    );
}

#[test]
fn nested_roots_collapse_to_the_outermost_bind() {
    assert_eq!(
        collapse_nested(&strs(&["/a/b/c", "/a/b", "/ab", "/a.rs"])),
        strs(&["/a/b", "/ab", "/a.rs"]),
        "a nested root adds nothing its ancestor does not already grant"
    );
    assert!(path_within("/a", "/a") && path_within("/a", "/a/b"));
    assert!(
        path_within("/a/", "/a/b"),
        "a trailing separator is the same directory"
    );
    assert!(path_within("/", "/anything"));
    assert!(
        !path_within("/a", "/ab") && !path_within("/a", "/a.rs") && !path_within("/a", "/"),
        "a shared prefix is not a parent"
    );
}

/// A real directory the test owns, under whatever the host calls its temp root:
/// the bind rules need an existing directory, not a path spelling.
fn created_dir(label: &str) -> String {
    let unique = format!("reasonix-bwrap-{}-{}", label, std::process::id());
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).expect("the fixture directory is created");
    dir.to_string_lossy().into_owned()
}

/// Whether one bound root grants `root`: it is that directory or an ancestor.
fn bind_grants(bound: &str, root: &str) -> bool {
    bound == root || path_within(bound, root)
}

/// Where `path` is a mount's destination: the index of the flag that put it
/// there, so an order claim compares two positions instead of two strings.
fn mount_naming(argv: &[String], path: &str) -> Option<usize> {
    (0..argv.len()).find(|&i| match argv[i].as_str() {
        "--tmpfs" => argv.get(i + 1).map(String::as_str) == Some(path),
        "--bind" | "--ro-bind" | "--dev-bind" => argv.get(i + 2).map(String::as_str) == Some(path),
        _ => false,
    })
}

#[test]
fn write_binds_drop_missing_roots_and_the_replaced_tmp() {
    let existing = created_dir("bind");
    let gone = "/definitely/not/a/directory/reasonix-bwrap";
    let spec = Spec {
        write_roots: strs(&[existing.as_str(), gone, VIRTUAL_TEMP, existing.as_str()]),
        ..Spec::default()
    };
    let binds = write_binds(&spec);
    let named: Vec<&str> = binds.iter().map(|b| b.as_str()).collect();
    let granted: Vec<&str> = named
        .iter()
        .filter(|b| bind_grants(b, &existing))
        .copied()
        .collect();

    assert_eq!(
        granted.len(),
        1,
        "an existing directory binds once, as itself or as the outermost root covering it"
    );
    if backend_write_dirs()
        .iter()
        .any(|d| d != &existing && d != VIRTUAL_TEMP && path_within(d, existing.as_str()))
    {
        assert!(
            !named.contains(&existing.as_str()),
            "a root inside a cache the backend already binds collapses to that cache"
        );
    } else {
        assert!(
            named.contains(&existing.as_str()),
            "an existing directory binds under the name it was given"
        );
    }
    assert!(
        !named.contains(&gone),
        "a root that is not a directory binds nothing"
    );
    assert!(
        !named.contains(&VIRTUAL_TEMP),
        "the session temp owns /tmp; a host /tmp bind would undo the replacement"
    );
    let _ = std::fs::remove_dir_all(&existing);
}

/// The case the temp root's own identity was standing in for: the replaced
/// directory is excluded by rule, and the shipped argv carries its replacement.
#[test]
fn the_replaced_temp_root_binds_nothing_and_the_argv_mounts_a_tmpfs_instead() {
    let spec = Spec {
        write_roots: strs(&[VIRTUAL_TEMP, "/definitely/not/a/directory/reasonix-bwrap"]),
        ..Spec::default()
    };
    let binds = write_binds(&spec);
    assert!(
        !binds.iter().any(|b| b == VIRTUAL_TEMP),
        "the root the engine replaces is never a write bind"
    );

    let argv = wrap("/usr/bin/bwrap", &spec, &sh(), "cat a > /tmp/b");
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == VIRTUAL_TEMP),
        "the composed argv replaces the temp root with a private tmpfs"
    );
    assert!(
        !argv
            .windows(3)
            .any(|w| w[0] == "--bind" && w[2] == VIRTUAL_TEMP),
        "and binds no host directory over that mount, which would reopen it"
    );
}

#[test]
fn an_empty_root_list_leaves_only_the_two_replaced_filesystems_writable() {
    assert_eq!(
        writable_targets(&base_args(&Spec::default(), &[], &[])),
        strs(&["/dev", "/tmp"]),
        "with no roots the command writes a private /dev and an empty /tmp, and nothing else"
    );
    let built = base_args(
        &Spec {
            session_temp: String::from("/sess/1"),
            ..Spec::default()
        },
        &strs(&["/ws"]),
        &strs(&["--dev-bind", "/dev/null", "/dev/null"]),
    );
    assert_eq!(
        writable_targets(&built),
        strs(&["/dev", "/dev/null", "/tmp", "/ws"]),
        "the session bind is the /tmp it replaces, not a second one"
    );
}

#[test]
fn the_namespace_gate_and_the_probe_ask_for_the_same_network() {
    let cases: Vec<(&str, Spec, bool)> = vec![
        ("network shared", enforce(), false),
        (
            "network denied",
            Spec {
                network: false,
                ..enforce()
            },
            true,
        ),
        (
            "egress routed",
            Spec {
                egress: Some(Arc::new(StubRoute)),
                ..enforce()
            },
            true,
        ),
        ("nothing asked", Spec::default(), true),
    ];
    for (label, spec, wants_net) in cases {
        let host = Scripted::usable();
        let engine = BwrapSandbox::with_host(host.clone());
        assert!(
            engine.host_binary(&spec).is_ok(),
            "{label}: the request reaches the host"
        );
        assert_eq!(
            *host.asks.lock().unwrap(),
            vec![wants_net],
            "{label}: one question, and it is the one the argv will act on"
        );
        assert_eq!(unshares_net(&spec), wants_net, "{label}");
        assert_eq!(
            base_args(&spec, &[], &[]).first().map(|s| s.as_str()),
            if wants_net {
                Some("--unshare-net")
            } else {
                Some("--ro-bind")
            },
            "{label}: the prefix closes the namespace the probe was asked about"
        );
    }
}

#[test]
fn an_egress_route_keeps_the_namespace_shut_until_the_bridge_lands() {
    let spec = Spec {
        network: true,
        egress: Some(Arc::new(StubRoute)),
        ..Spec::default()
    };
    assert!(
        unshares_net(&spec),
        "this build mounts no proxy bridge, so a route keeps the network closed"
    );
    assert!(
        base_args(&spec, &[], &[])
            .iter()
            .any(|a| a == "--unshare-net"),
        "egress falls back to shut, never to open"
    );
}

#[test]
fn the_session_temp_bind_and_the_temp_environment_name_one_path() {
    let dir = "/sessions/7/tmp";
    let spec = Spec {
        session_temp: String::from(dir),
        ..enforce()
    };
    let argv = wrap("/usr/bin/bwrap", &spec, &sh(), "cat a > /tmp/b");
    let bound = argv
        .windows(3)
        .find(|w| w[0] == "--bind" && w[2] == VIRTUAL_TEMP)
        .map(|w| w[1].clone());

    assert_eq!(
        bound.as_deref(),
        Some(dir),
        "the bind is the session directory the caller prepared"
    );
    assert!(
        !argv
            .windows(2)
            .any(|w| w[0] == "--tmpfs" && w[1] == VIRTUAL_TEMP),
        "a bound session temp is not overwritten by an empty tmpfs"
    );

    // bash.rs:618's derivation, so the env and the mount cannot drift apart.
    let engine: Arc<dyn OsSandbox> = Arc::new(BwrapSandbox::with_host(Scripted::usable()));
    let spec = Spec {
        engine: Some(engine),
        ..spec
    };
    let (_argv, wrapped) = confine(&spec, &sh(), "cat a > /tmp/b");
    let env = session_temp_env(dir, wrapped && !dir.is_empty() && cfg!(target_os = "linux"));
    if cfg!(target_os = "linux") {
        assert!(
            wrapped,
            "the engine confined the launch it was asked to confine"
        );
        assert_eq!(
            env,
            strs(&["TMPDIR=/tmp", "TMP=/tmp", "TEMP=/tmp"]),
            "the variables name the mount, so the redirect lands in the session directory"
        );
    } else {
        assert!(
            !wrapped,
            "the Linux engine claims no protection it did not provide"
        );
        assert_eq!(
            env,
            strs(&[
                &format!("TMPDIR={dir}"),
                &format!("TMP={dir}"),
                &format!("TEMP={dir}")
            ]),
            "off Linux the variables keep naming the host directory"
        );
    }
}

/// The negative control for this lane: delete `impl OsSandbox for BwrapSandbox`
/// and this test does not build, because nothing else reaches the engine.
#[test]
fn the_engine_is_reachable_through_the_seam() {
    let engine: Arc<dyn OsSandbox> = Arc::new(BwrapSandbox::with_host(Scripted::usable()));
    let spec = Spec {
        engine: Some(engine),
        ..enforce()
    };
    let (argv, wrapped) = confine(&spec, &sh(), "true");
    assert_eq!(wrapped, cfg!(target_os = "linux"));
    assert_eq!(
        argv.first().map(String::as_str),
        Some(if cfg!(target_os = "linux") {
            "/usr/bin/bwrap"
        } else {
            "/bin/bash"
        }),
        "the wrapped launch starts at bubblewrap, and the unwrapped one at the shell"
    );
}

#[test]
fn every_fault_leaves_the_launch_unwrapped() {
    let faults = [
        Fault::Missing,
        Fault::NamespaceDenied,
        Fault::NetworkDenied,
        Fault::Unrunnable,
        Fault::UnsupportedPlatform,
    ];
    let spec = enforce();
    for fault in faults {
        let engine = BwrapSandbox::with_host(Arc::new(Scripted {
            base: Err(fault),
            net: Err(fault),
            path: "/usr/bin/bwrap",
            asks: Mutex::new(vec![]),
        }));
        let (argv, wrapped) = engine.command(&spec, &sh(), "true");
        assert!(!wrapped, "{fault:?} must never report confinement");
        assert_eq!(
            argv,
            sh().argv("true"),
            "{fault:?}: the launch is exactly unwrapped"
        );
        let named = if cfg!(target_os = "linux") {
            fault
        } else {
            Fault::UnsupportedPlatform
        };
        assert_eq!(
            engine.fault_for(&spec),
            Some(named),
            "{fault:?} is what the caller cites"
        );
        assert!(
            engine.message_for(&spec).starts_with(UNAVAILABLE_PREFIX),
            "{fault:?} refuses in the seam's own sentence"
        );
    }
}

#[test]
fn the_faults_name_distinct_identities_and_say_what_to_do() {
    let faults = [
        Fault::Missing,
        Fault::NamespaceDenied,
        Fault::NetworkDenied,
        Fault::Unrunnable,
        Fault::UnsupportedPlatform,
    ];
    let mut codes: Vec<&str> = faults.iter().map(|f| f.code()).collect();
    codes.sort_unstable();
    let unique: Vec<&str> = {
        let mut seen = codes.clone();
        seen.dedup();
        seen
    };
    assert_eq!(codes, unique, "one identity per thing to do next");
    assert_eq!(
        Fault::NamespaceDenied
            .remediation()
            .matches("CAP_SYS_ADMIN")
            .count(),
        1
    );
    assert!(Fault::NetworkDenied.remediation().contains("CAP_NET_ADMIN"));
    assert!(
        Fault::NetworkDenied
            .remediation()
            .contains("network = true")
    );
    assert!(
        !Fault::NamespaceDenied
            .remediation()
            .contains("CAP_NET_ADMIN")
    );
    assert!(Fault::Unrunnable.remediation().contains("bwrap --version"));
    assert!(Fault::Missing.remediation().contains("Install bubblewrap"));
    for fault in faults {
        assert_eq!(
            fault.message(),
            format!("{UNAVAILABLE_PREFIX}{}", fault.remediation())
        );
    }
}

#[test]
fn the_seam_refusal_sentence_keeps_its_leading_claim() {
    assert!(unavailable_message().starts_with(UNAVAILABLE_PREFIX));
    assert!(
        unavailable_message().contains("install the OS sandbox backend for this platform"),
        "a host with no backend names no platform-specific fault"
    );
    assert!(
        !Fault::Missing
            .message()
            .contains("install the OS sandbox backend")
    );
    assert_eq!(
        unavailable_message(),
        "bash sandbox requested but unavailable on this host; refusing to run unconfined. \
         Set [sandbox] bash = \"off\" in config.toml / Settings -> Sandbox to run shell commands \
         unconfined, or install the OS sandbox backend for this platform.",
        "sharing the prefix with the faults moved no byte of the generic refusal"
    );
}

#[test]
fn the_probe_asks_the_base_question_first_and_caches_per_requirement() {
    let host = ProcessHost::new();
    let runs: Mutex<Vec<(String, bool)>> = Mutex::new(vec![]);
    let count = |deny_net: bool| -> Vec<(String, bool)> {
        host.probe("/usr/bin/bwrap", deny_net, |binary, net| {
            runs.lock().unwrap().push((String::from(binary), net));
            Ok(())
        })
        .unwrap();
        runs.lock().unwrap().clone()
    };

    assert_eq!(count(false), vec![(String::from("/usr/bin/bwrap"), false)]);
    assert_eq!(
        count(false).len(),
        1,
        "a usable answer is not asked for twice"
    );
    assert_eq!(
        count(true),
        vec![
            (String::from("/usr/bin/bwrap"), false),
            (String::from("/usr/bin/bwrap"), true)
        ],
        "the network variant is its own question, asked once and after the base one"
    );

    let host = ProcessHost::new();
    let runs: Mutex<usize> = Mutex::new(0);
    for _ in 0..3 {
        assert_eq!(
            host.probe("/usr/bin/bwrap", true, |_, _| {
                *runs.lock().unwrap() += 1;
                Err(Fault::NamespaceDenied)
            })
            .unwrap_err(),
            Fault::NamespaceDenied
        );
    }
    assert_eq!(
        *runs.lock().unwrap(),
        1,
        "a refused host is remembered too, and the network probe never runs behind it"
    );
}

#[test]
fn a_missing_binary_short_circuits_every_probe() {
    let host = ProcessHost::new();
    assert_eq!(host.resolve_at(None, false).unwrap_err(), Fault::Missing);
    assert_eq!(host.resolve_at(None, true).unwrap_err(), Fault::Missing);
}

#[test]
fn a_host_that_cannot_take_a_network_namespace_answers_only_the_open_request() {
    let host = Arc::new(Scripted {
        base: Ok(()),
        net: Err(Fault::NetworkDenied),
        path: "/usr/bin/bwrap",
        asks: Mutex::new(vec![]),
    });
    let engine = BwrapSandbox::with_host(host.clone());
    let open = enforce();
    let shut = Spec {
        network: false,
        ..enforce()
    };

    let open_ok = engine.host_binary(&open).is_ok();
    assert_eq!(
        engine.host_binary(&shut).unwrap_err(),
        Fault::NetworkDenied,
        "the base probe cannot prove a network namespace can be taken away"
    );
    assert_eq!(
        *host.asks.lock().unwrap(),
        vec![false, true],
        "availability is derived per request, so the two specs ask different questions"
    );
    assert!(
        open_ok,
        "a launch that shares the host network needs no namespace the probe failed to enter"
    );
    if cfg!(target_os = "linux") {
        let (argv, wrapped) = engine.command(&open, &sh(), "true");
        assert!(wrapped, "so that launch is confined, not refused");
        assert_eq!(argv[0], "/usr/bin/bwrap");
        assert!(
            !engine.command(&shut, &sh(), "true").1,
            "and the other is not"
        );
    } else {
        assert_eq!(
            engine.availability(&open).unwrap_err(),
            Fault::UnsupportedPlatform,
            "the platform gate answers before the host is asked anything"
        );
        assert_eq!(
            *host.asks.lock().unwrap(),
            vec![false, true],
            "and the refusal above added no probe"
        );
    }
}

#[test]
fn the_probe_command_is_a_read_only_tree_running_true() {
    assert_eq!(
        probe(false),
        strs(&[
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--",
            "true"
        ])
    );
    assert_eq!(
        probe(true).first().map(|s| s.as_str()),
        Some("--unshare-net")
    );
    assert_eq!(probe(true).len(), probe(false).len() + 1);
    assert_eq!(PROBE_BOUND, Duration::from_secs(2));
}

#[test]
fn a_program_that_never_started_is_not_a_refused_namespace() {
    assert_eq!(
        capped_status("/nonexistent/binary/reasonix-probe", &["--version"]),
        None,
        "it never ran, so no namespace was denied"
    );
    assert_eq!(
        classify(None, true).unwrap_err(),
        Fault::Unrunnable,
        "a deadline that expired and a socket that closed are one fault here"
    );
    assert_eq!(
        classify(Some(false), false).unwrap_err(),
        Fault::NamespaceDenied,
        "an exit that was asked for no network namespace names the base one"
    );
    assert_eq!(
        classify(Some(false), true).unwrap_err(),
        Fault::NetworkDenied,
        "the same exit, asked for a network namespace, is the other fault"
    );
}

#[derive(Default)]
struct StubRoute;

impl EgressRoute for StubRoute {
    fn env(&self, _token: &str) -> Vec<String> {
        Vec::new()
    }
    fn refusals(&self, _token: &str) -> Vec<String> {
        Vec::new()
    }
}

/// The host that answers the network question without a process, so each fault
/// arm and the ask order are decided on the host doing the building.
struct Scripted {
    base: Result<(), Fault>,
    net: Result<(), Fault>,
    path: &'static str,
    asks: Mutex<Vec<bool>>,
}

impl Scripted {
    fn usable() -> Arc<Self> {
        Arc::new(Self {
            base: Ok(()),
            net: Ok(()),
            path: "/usr/bin/bwrap",
            asks: Mutex::new(vec![]),
        })
    }
}

impl BwrapHost for Scripted {
    fn resolve(&self, deny_net: bool) -> Result<String, Fault> {
        self.asks.lock().unwrap().push(deny_net);
        let outcome = if deny_net { self.net } else { self.base };
        outcome.map(|()| self.path.to_owned())
    }
}

#[cfg(unix)]
mod real_probe {
    use super::*;

    /// The spawn-and-deadline path with a script standing in for bwrap: the exit
    /// status decides which namespace was refused, and a bwrap that will not
    /// finish is cut at the bound instead of waited out.
    #[test]
    fn the_real_probe_reads_a_bwraps_exit_and_holds_its_bound() {
        let dir = std::env::temp_dir().join(format!("reasonix-bwrap-probe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, body).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let host = ProcessHost::new();
        let refused = script("bwrap", "#!/bin/sh\nexit 1\n");
        let usable = script("bwrap-ok", "#!/bin/sh\nexit 0\n");
        let net_only = script(
            "bwrap-net-only",
            "#!/bin/sh\ncase \"$*\" in *--unshare-net*) exit 1;; *) exit 0;; esac\n",
        );
        let hung = script("bwrap-hung", "#!/bin/sh\nwhile :; do :; done\n");
        let started = Instant::now();

        assert_eq!(
            host.resolve_at(refused.to_str(), false).unwrap_err(),
            Fault::NamespaceDenied
        );
        assert_eq!(
            host.resolve_at(refused.to_str(), true).unwrap_err(),
            Fault::NamespaceDenied,
            "a base probe that failed answers for the network request too, which never runs"
        );
        assert_eq!(
            host.resolve_at(net_only.to_str(), true).unwrap_err(),
            Fault::NetworkDenied,
            "one exit status is a different fault when the request was the network"
        );
        assert!(host.resolve_at(usable.to_str(), true).is_ok());
        assert_eq!(
            host.resolve_at(Some("/nonexistent/bwrap"), false)
                .unwrap_err(),
            Fault::Unrunnable
        );
        assert_eq!(
            host.resolve_at(hung.to_str(), false).unwrap_err(),
            Fault::Unrunnable
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the hung bwrap was cut at the bound, not waited out"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The mask list Go's `bwrapForbidReadArgs` builds after the write binds: a
/// directory is replaced by an empty mount, a file by a read-only `/dev/null`,
/// a path under a masked directory rides that mount, and a repeated spelling
/// costs one mount.
#[test]
fn a_masked_directory_is_an_empty_mount_and_a_masked_file_is_dev_null() {
    let entries = vec![
        (String::from("/secrets"), true),
        (String::from("/home/u/.gitconfig"), false),
        (String::from("/secrets/inner"), true),
        (String::from("/secrets"), true),
    ];
    assert_eq!(
        forbid_read_mounts(&entries),
        strs(&[
            "--tmpfs",
            "/secrets",
            "--ro-bind",
            "/dev/null",
            "/home/u/.gitconfig",
        ]),
        "the nested and repeated spellings mount nothing of their own"
    );
}

/// The order is the security claim: a mask mounted before a writable bind is
/// re-exposed by it, so Go appends the masks after every bind.
#[test]
fn the_masks_are_mounted_after_every_write_bind() {
    // A name with no bytes behind it is dropped before the argv is built, so the
    // mask this order protects has to be a directory the host actually has.
    let hidden = created_dir("maskorder");
    let spec = Spec {
        forbid_read_roots: strs(&[&hidden]),
        ..enforce()
    };
    let entries = forbid_read_entries(&spec.forbid_read_roots);
    let built = base_args(
        &spec,
        &strs(&["/ws"]),
        &strs(&["--dev-bind", "/dev/dri", "/dev/dri"]),
    );
    let _ = std::fs::remove_dir_all(&hidden);
    let masked = mount_naming(&built, &entries[0].0).expect("the configured root is masked");
    let bound = mount_naming(&built, "/ws").expect("the write root binds");
    assert!(
        masked > bound,
        "a mask a later bind could re-expose protects nothing"
    );
}

/// The host half, asserted where a filesystem is: an existing directory masks
/// as a directory and an existing file as a file, a name that does not exist
/// masks nothing (passing it would fail the whole sandbox closed), and a path
/// under a masked directory rides that mount instead of costing its own.
#[test]
fn the_configured_read_denials_ride_the_shipped_argv() {
    let hidden = created_dir("mask");
    let dir = std::path::Path::new(&hidden)
        .join("vault")
        .to_string_lossy()
        .into_owned();
    std::fs::create_dir_all(&dir).expect("the fixture directory is created");
    let other = created_dir("maskfile");
    let file = std::path::Path::new(&other)
        .join("credentials")
        .to_string_lossy()
        .into_owned();
    std::fs::write(&file, b"secret").expect("the fixture file is written");
    let nested = format!("{dir}/inner");
    let gone = "/definitely/not/here/reasonix-bwrap";
    let spec = Spec {
        forbid_read_roots: strs(&[&dir, &file, &nested, gone]),
        ..enforce()
    };
    let argv = wrap("/usr/bin/bwrap", &spec, &sh(), "cat secret");
    let entries = forbid_read_entries(&spec.forbid_read_roots);
    let _ = std::fs::remove_dir_all(&hidden);
    let _ = std::fs::remove_dir_all(&other);

    let (dir_path, dir_is_dir) = &entries[0];
    assert!(
        *dir_is_dir,
        "the directory is the entry the argv mounts over"
    );
    let at = mount_naming(&argv, dir_path).expect("the masked directory is mounted empty");
    assert_eq!(argv[at], "--tmpfs");
    let (file_path, file_is_dir) = &entries[1];
    assert!(!file_is_dir, "the credential file is a file, not a tree");
    let at = mount_naming(&argv, file_path).expect("the masked file is replaced");
    assert_eq!(
        (argv[at].as_str(), argv[at + 1].as_str()),
        ("--ro-bind", "/dev/null")
    );
    assert_eq!(
        entries.len(),
        2,
        "the name with no bytes behind it and the path under a mounted tree add no mount"
    );
    assert!(
        mount_naming(&argv, &nested).is_none(),
        "a path under a masked directory is not mounted a second time"
    );
}
