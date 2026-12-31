//! The Seatbelt profile, the `sandbox-exec` probe, and the faults that refuse a
//! launch.
//!
//! Every test here runs on the host doing the building, which is the point of the
//! module's shape: the profile a macOS confinement ships is decided by functions
//! that touch no Seatbelt and, but for the real-probe arm, spawn no process.

use super::*;
use crate::sandbox::{MODE_ENFORCE, ShellKind, UNAVAILABLE_PREFIX, command as confine};
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// Go `TestSbplString`, case for case.
#[test]
fn the_sbpl_quoting_escapes_backslash_then_quote() {
    let cases: &[(&str, &str)] = &[
        ("/tmp", "\"/tmp\""),
        ("/path/with\"quote", "\"/path/with\\\"quote\""),
        ("/path/with\\backslash", "\"/path/with\\\\backslash\""),
        ("/both\"and\\", "\"/both\\\"and\\\\\""),
        ("", "\"\""),
    ];
    for (input, want) in cases {
        assert_eq!(sbpl_string(input), *want, "sbpl_string({input:?})");
    }
}

/// The whole text for a fixed write set, both network arms: the header, the
/// denial, one grant per directory, in Go's order and spacing.
#[test]
fn the_profile_is_byte_exact_for_each_network_shape() {
    let dirs = strs(&["/ws", "/dev", "/private/tmp"]);
    let open = "(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*\n    \
                (subpath \"/ws\")\n    (subpath \"/dev\")\n    (subpath \"/private/tmp\")\n)\n";
    assert_eq!(profile_for(&dirs, true), open);
    assert_eq!(
        profile_for(&dirs, false),
        format!("{open}(deny network*)\n")
    );
}

/// The fail-open arm: an empty write set must not reopen the denial it follows.
#[test]
fn an_empty_write_set_emits_no_allow_block_at_all() {
    assert_eq!(
        profile_for(&[], true),
        "(version 1)\n(allow default)\n(deny file-write*)\n"
    );
    let cases: [&[String]; 2] = [&[], &[String::from("/ws")]];
    for dirs in cases {
        let text = profile_for(dirs, true);
        assert!(
            !text.contains("(allow file-write*)\n"),
            "a bare allowance matches every write and SBPL takes the last match: {text}"
        );
    }
}

#[test]
fn the_granted_set_skips_blanks_and_folds_by_platform() {
    assert_eq!(
        granted_dirs("macos", &strs(&["/tmp", "/TMP ", ""])),
        strs(&["/tmp"]),
        "a case-insensitive host grants the directory once"
    );
    assert_eq!(
        granted_dirs("linux", &strs(&["/tmp", "/TMP", "  "])),
        strs(&["/tmp", "/TMP"]),
        "the first spelling is the one the profile names"
    );
    assert_eq!(
        granted_dirs("windows", &strs(&["A:\\a", "a:\\A"])),
        strs(&["A:\\a"])
    );
    assert_eq!(fold_for("linux", "/TMP"), "/TMP");
    assert_eq!(fold_for("macos", "/TMP"), "/tmp");
}

/// Go `TestWriteAllowDirs*`: the caller's roots lead, `/dev` and the session temp
/// ride along, and no blank or duplicate entry reaches the profile.
#[test]
fn the_write_set_names_the_caller_roots_beside_the_backend_dirs() {
    let root = created_dir("reasonix-seatbelt-root");
    let temp = created_dir("reasonix-seatbelt-temp");
    let spec = Spec {
        write_roots: strs(&[root.as_str(), "", root.as_str()]),
        session_temp: temp.clone(),
        ..enforce()
    };
    let dirs = write_allow_dirs(&spec);
    assert_eq!(dirs[0], root, "the caller's root leads, as Go's plan does");
    assert!(
        dirs.iter().filter(|d| **d == root).count() == 1,
        "one grant per directory: {dirs:?}"
    );
    assert!(
        dirs.iter().any(|d| d == "/dev"),
        "Go's backend set opens /dev: {dirs:?}"
    );
    assert!(
        dirs.iter().any(|d| d == &temp),
        "the session temp is writable even beside no cache grant: {dirs:?}"
    );
    assert!(
        dirs.iter().all(|d| !d.is_empty()),
        "a blank root never reaches the profile"
    );
}

/// The boundary Go's `TestSandboxEnforcesWrites` checks by running a command,
/// read off the text instead, so it decides the same question on a host that
/// runs no Seatbelt.
#[test]
fn a_write_outside_the_granted_set_is_denied_by_the_generated_text() {
    let root = created_dir("reasonix-seatbelt-work");
    let outside = "/reasonix-outside-probe";
    let spec = Spec {
        write_roots: strs(&[root.as_str()]),
        ..enforce()
    };
    let text = profile(&spec);
    let denied = text
        .find("(deny file-write*)")
        .expect("the profile denies writes before it grants any");
    let granted: Vec<usize> = text
        .match_indices("(subpath ")
        .map(|(at, _)| at)
        .filter(|at| *at > denied)
        .collect();
    assert!(!granted.is_empty(), "{text}");
    assert_eq!(
        granted.len(),
        text.matches("(subpath ").count(),
        "every subpath rule is a write grant, and the profile carries no read rule"
    );
    assert_eq!(
        text.matches("(subpath ").count(),
        write_allow_dirs(&spec).len(),
        "one grant per resolved directory, and no more"
    );
    assert!(
        text[denied..].contains(&format!("(subpath {})", sbpl_string(&root))),
        "the caller's root is granted after the denial"
    );
    for not_granted in [outside, "/", "/etc"] {
        let grant = format!("(subpath {})", sbpl_string(not_granted));
        assert!(
            !text.contains(&grant),
            "{not_granted} is written outside every root: {text}"
        );
    }
}

#[test]
fn the_argv_prefixes_the_profile_before_the_interpreter() {
    let spec = Spec {
        write_roots: strs(&["/ws"]),
        network: false,
        ..enforce()
    };
    let argv = wrap(&spec, &sh(), "echo hi > out");
    assert_eq!(argv[0], "sandbox-exec");
    assert_eq!(argv[1], "-p");
    assert_eq!(argv[2], profile(&spec), "the profile rides as one argument");
    assert_eq!(&argv[3..], &sh().argv("echo hi > out")[..]);
    assert!(argv[2].contains("(deny network*)"));
}

/// The seam with an engine installed: the answer is the host's, never the type's.
#[test]
fn the_engine_wraps_only_where_the_host_can_confine() {
    let engine: Arc<dyn OsSandbox> = Arc::new(SeatbeltSandbox::with_host(Arc::new(AlwaysUsable)));
    let spec = Spec {
        engine: Some(engine),
        ..enforce()
    };
    let (argv, wrapped) = confine(&spec, &sh(), "true");
    assert_eq!(
        wrapped,
        cfg!(target_os = "macos"),
        "a compiled backend claims no protection off macOS"
    );
    assert_eq!(
        argv.first().map(String::as_str),
        Some(if cfg!(target_os = "macos") {
            SANDBOX_EXEC
        } else {
            "/bin/bash"
        }),
        "the wrapped launch starts at sandbox-exec, the unwrapped one at the shell"
    );
}

/// The `wrapped == true` arm, decided by the host answer so a host that runs no
/// Seatbelt still sees the bytes the wrapping ships.
#[test]
fn a_usable_host_wraps_the_launch_and_an_unusable_one_reports_refusal() {
    let spec = Spec {
        write_roots: strs(&["/ws"]),
        ..enforce()
    };
    let (argv, wrapped) = confine_with(true, &spec, &sh(), "true");
    assert!(wrapped, "the backend produced a wrapping");
    assert_eq!(argv[0], SANDBOX_EXEC);
    let (bare, wrapped) = confine_with(false, &spec, &sh(), "true");
    assert!(!wrapped, "no wrapping is the caller's refusal signal");
    assert_eq!(bare, sh().argv("true"), "the launch is exactly unwrapped");
}

#[test]
fn every_fault_leaves_the_launch_unwrapped() {
    let faults = [
        Fault::Missing,
        Fault::Denied,
        Fault::Unrunnable,
        Fault::UnsupportedPlatform,
    ];
    let spec = enforce();
    for fault in faults {
        let host = Arc::new(Scripted {
            answer: Err(fault),
            asks: AtomicUsize::new(0),
        });
        let engine = SeatbeltSandbox::with_host(host.clone());
        let (argv, wrapped) = engine.command(&spec, &sh(), "true");
        assert!(!wrapped, "{fault:?} must never report confinement");
        assert_eq!(argv, sh().argv("true"), "{fault:?}: exactly unwrapped");
        let named = if cfg!(target_os = "macos") {
            fault
        } else {
            Fault::UnsupportedPlatform
        };
        assert_eq!(
            engine.fault(),
            Some(named),
            "{fault:?} is what the caller cites"
        );
        assert_eq!(
            host.asks.load(Ordering::Relaxed),
            if cfg!(target_os = "macos") { 2 } else { 0 },
            "off macOS the claim is refused before the host is asked"
        );
        assert!(
            engine.message().starts_with(UNAVAILABLE_PREFIX),
            "{fault:?} refuses in the seam's own sentence"
        );
    }
}

/// Go `unavailableCode` and `remediation` for darwin (`sandbox.go:164-165,
/// 215-216`): four things to do next, and the two the wire already names.
#[test]
fn the_faults_name_distinct_probes_and_carry_the_darwin_sentence() {
    assert_ne!(Fault::Missing, Fault::Denied, "absent is not refused");
    assert_ne!(Fault::Denied, Fault::Unrunnable, "denied is not unrunnable");
    for fault in [Fault::Missing, Fault::Denied, Fault::Unrunnable] {
        assert_eq!(fault.code(), "sandbox.no_sandbox_exec", "{fault:?}");
        assert_eq!(
            fault.remediation(),
            "Ensure `sandbox-exec` is installed and usable (the host must allow \
             `sandbox_apply`), or set [sandbox] bash = \"off\" in config.toml / Settings -> \
             Sandbox to restore pre-1.16 unconfined shell execution."
        );
        assert_eq!(
            fault.message(),
            format!("{UNAVAILABLE_PREFIX}{}", fault.remediation())
        );
    }
    assert_eq!(
        Fault::UnsupportedPlatform.code(),
        "sandbox.unsupported_platform"
    );
    assert!(
        Fault::UnsupportedPlatform
            .remediation()
            .contains("unconfined on this platform")
    );
}

#[test]
fn a_usable_host_leaves_the_seam_sentence_generic() {
    let engine = SeatbeltSandbox::with_host(Arc::new(AlwaysUsable));
    if cfg!(target_os = "macos") {
        assert_eq!(engine.message(), unavailable_message());
        assert_eq!(engine.unavailable_message(), unavailable_message());
    } else {
        assert_eq!(engine.fault(), Some(Fault::UnsupportedPlatform));
        assert_eq!(engine.message(), Fault::UnsupportedPlatform.message());
    }
}

#[test]
fn the_probe_asks_the_all_allow_profile_of_a_real_binary() {
    assert_eq!(
        probe_argv(),
        ["-p", "(version 1)(allow default)", "/usr/bin/true"]
    );
    assert_eq!(PROBE_BOUND, Duration::from_secs(10));
    assert_eq!(SANDBOX_EXEC, "sandbox-exec");
}

/// Go `seatbelt_darwin.go:47-50`: a host that refuses `sandbox_apply` is a
/// different thing from a host with no tool, whatever the bool they share.
#[test]
fn a_refused_apply_is_not_a_missing_binary() {
    assert_eq!(classify(Probe::Usable), Ok(()));
    assert_eq!(classify(Probe::Denied).unwrap_err(), Fault::Denied);
    assert_eq!(classify(Probe::Unspawnable).unwrap_err(), Fault::Unrunnable);
    assert_eq!(classify(Probe::TimedOut).unwrap_err(), Fault::Unrunnable);

    let host = ProcessHost::new();
    assert_eq!(
        host.usable_at(None, |_| Probe::Usable).unwrap_err(),
        Fault::Missing,
        "a PATH walk that found nothing asks the binary nothing"
    );
    assert_eq!(
        host.usable_at(Some(""), |_| Probe::Usable).unwrap_err(),
        Fault::Missing,
        "Go's empty-path arm (`seatbelt_darwin.go:60-62`)"
    );
    assert_eq!(
        host.usable_at(Some("/usr/bin/sandbox-exec"), |_| Probe::Denied)
            .unwrap_err(),
        Fault::Denied
    );
    assert_eq!(
        ProcessHost::new().usable_at(Some("/bin/sh"), |_| Probe::Usable),
        Ok(())
    );
}

/// Go `seatbelt_darwin.go:69-77`: a definitive failure is held so no later
/// command pays for it, and a timeout is not, so a slow host cannot poison the
/// process for its whole life.
#[test]
fn a_definitive_probe_is_memoed_and_a_timeout_is_not() {
    let runs = AtomicUsize::new(0);
    let counted = |_: &str| {
        runs.fetch_add(1, Ordering::Relaxed);
        Probe::TimedOut
    };
    let host = ProcessHost::new();
    for _ in 0..3 {
        assert_eq!(
            host.probe("/slow/sandbox-exec", counted).unwrap_err(),
            Fault::Unrunnable
        );
    }
    assert_eq!(
        runs.load(Ordering::Relaxed),
        3,
        "a transient answer is not held against the host"
    );

    let definitive = AtomicUsize::new(0);
    let refused = |_: &str| {
        definitive.fetch_add(1, Ordering::Relaxed);
        Probe::Denied
    };
    for _ in 0..3 {
        assert_eq!(
            host.probe("/refused/sandbox-exec", refused).unwrap_err(),
            Fault::Denied
        );
    }
    assert_eq!(
        definitive.load(Ordering::Relaxed),
        1,
        "exit 71 is proven once per binary path"
    );

    let usable = AtomicUsize::new(0);
    let ok = |_: &str| {
        usable.fetch_add(1, Ordering::Relaxed);
        Probe::Usable
    };
    for _ in 0..2 {
        assert_eq!(host.probe("/good/sandbox-exec", ok), Ok(()));
    }
    assert_eq!(
        usable.load(Ordering::Relaxed),
        1,
        "a usable answer is cached beside a refused one"
    );
    assert!(
        !caches(Probe::TimedOut),
        "the memo rule is Go's, not the fault's"
    );
    assert!(caches(Probe::Denied) && caches(Probe::Unspawnable) && caches(Probe::Usable));
}

#[test]
fn a_binary_that_never_started_is_not_a_refused_profile() {
    assert_eq!(
        run_probe_within(
            "/nonexistent/reasonix-sandbox-exec",
            Duration::from_millis(200)
        ),
        Probe::Unspawnable,
        "it never ran, so nothing was denied"
    );
}

fn created_dir(label: &str) -> String {
    let dir = std::env::temp_dir().join(format!(
        "{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default()
    ));
    std::fs::create_dir_all(&dir).expect("fixture directory");
    dir.to_string_lossy().into_owned()
}

struct AlwaysUsable;

impl SeatbeltHost for AlwaysUsable {
    fn usable(&self) -> Result<(), Fault> {
        Ok(())
    }
}

/// The host that answers without a process, so each fault arm is decided on the
/// host doing the building.
struct Scripted {
    answer: Result<(), Fault>,
    asks: AtomicUsize,
}

impl SeatbeltHost for Scripted {
    fn usable(&self) -> Result<(), Fault> {
        self.asks.fetch_add(1, Ordering::Relaxed);
        self.answer
    }
}

#[cfg(unix)]
mod real_probe {
    use super::*;

    /// Go `fakeSandboxExec` and the three `TestAvailable*` cases: the exit status
    /// decides the fault, a probe that will not finish is cut at the bound, and
    /// the memo keeps a host from being argued with per command.
    #[test]
    fn the_real_probe_reads_a_sandbox_execs_exit_and_holds_its_bound() {
        let dir = created_dir("reasonix-seatbelt-fake");
        let script = |name: &str, body: &str| {
            let path = std::path::Path::new(&dir).join(name);
            std::fs::write(&path, body).unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path.to_string_lossy().into_owned()
        };
        let refused = script("sandbox-exec-71", "#!/bin/sh\nexit 71\n");
        let usable = script("sandbox-exec-ok", "#!/bin/sh\nexit 0\n");
        let hung = script("sandbox-exec-hung", "#!/bin/sh\nwhile :; do :; done\n");
        let host = ProcessHost::new();

        let runs = AtomicUsize::new(0);
        let count = |path: &str| {
            runs.fetch_add(1, Ordering::Relaxed);
            run_probe_within(path, Duration::from_millis(300))
        };
        assert_eq!(
            host.probe(&refused, count).unwrap_err(),
            Fault::Denied,
            "an installed sandbox-exec that cannot apply a profile is refused"
        );
        assert!(host.probe(&usable, count).is_ok());
        assert_eq!(
            host.probe(&hung, |_| run_probe_within(
                &hung,
                Duration::from_millis(200)
            ))
            .unwrap_err(),
            Fault::Unrunnable,
            "a probe that never finishes is cut at the bound"
        );
        assert_eq!(
            host.probe("/absent/sandbox-exec", |_| Probe::Unspawnable)
                .unwrap_err(),
            Fault::Unrunnable
        );
        assert_eq!(
            runs.load(Ordering::Relaxed),
            2,
            "the refusal and the success are each held once"
        );
        let missing = ProcessHost::new();
        assert_eq!(
            missing.usable_at(Some(refused.as_str()), |_| Probe::Denied),
            Err(Fault::Denied),
            "the fault a real exit carries reaches the caller"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Go's darwin profile denies both operations under each forbid-read root
/// (`seatbelt_darwin.go:102-110`), after the write allowance, because SBPL takes
/// the final match: without the write denial a blind overwrite still works.
#[test]
fn a_forbid_read_root_denies_reads_and_writes_after_the_write_block() {
    let dir = created_dir("seatbelt-mask");
    let roots = strs(&[&dir, &dir, ""]);
    let resolved = forbid_read_dirs(&roots);
    assert_eq!(
        resolved.len(),
        1,
        "a repeated spelling and a blank root each cost no rule"
    );
    let text = profile(&Spec {
        write_roots: strs(&[&dir]),
        forbid_read_roots: roots,
        ..enforce()
    });
    let _ = std::fs::remove_dir_all(&dir);
    let rule = sbpl_string(&resolved[0]);
    assert!(
        text.contains(&format!("(deny file-read* (subpath {rule}))"))
            && text.contains(&format!("(deny file-write* (subpath {rule}))")),
        "the masked root is denied for both operations: {text}"
    );
    assert!(
        text.find("(deny file-read*")
            .expect("the read denial is emitted")
            > text
                .find("(allow file-write*")
                .expect("the write block is emitted"),
        "an earlier write allowance would reopen what the mask denies"
    );
}
