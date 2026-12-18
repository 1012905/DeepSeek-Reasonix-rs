//! PATHS-029/030/031: the probe set, its error taxonomy and timeout, the three
//! caching layers, and the exact `## Environment` rendering.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};

use super::*;
use crate::test_support::tempdir;

fn instant(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).expect("test clock")
}

/// The budget these tests hand the probe is the production one, not a tighter
/// one: a `.bat` child is started by cmd.exe, whose cold start on a loaded
/// runner has been measured in seconds, and every test here is about what the
/// probe reports, not about how fast a child process can start. The test for
/// the timeout itself passes its own two-hundred-millisecond budget.
fn host_at(now: DateTime<Utc>) -> ProbeHost {
    ProbeHost {
        now,
        env: child_env(&[]),
        timeout: PROBE_TIMEOUT,
    }
}

/// A `.bat` child is started by cmd.exe, which needs its own location and a
/// system PATH; the rest of the environment is exactly what the test declares.
fn child_env(extra: &[(&str, &str)]) -> Vec<String> {
    let mut env: Vec<(String, String)> = Vec::new();
    #[cfg(windows)]
    for key in ["ComSpec", "SystemRoot"] {
        if let Some(value) = std::env::var_os(key) {
            env.push((key.to_owned(), value.to_string_lossy().into_owned()));
        }
    }
    #[cfg(windows)]
    if let Some(default) = windows_path_default(extra) {
        env.push(("PATH".to_owned(), default));
    }
    env.extend(
        extra
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    env.into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect()
}

/// The system directory a batch tool needs when the test declares no PATH.
#[cfg(windows)]
fn windows_path_default(extra: &[(&str, &str)]) -> Option<String> {
    if extra
        .iter()
        .any(|(key, _)| key.eq_ignore_ascii_case("PATH"))
    {
        return None;
    }
    let root = std::env::var_os("SystemRoot")?;
    let system32 = std::path::Path::new(&root).join("System32");
    Some(system32.display().to_string())
}

/// The PATH a name must be found through, with the system directory kept behind
/// it so a batch tool can still start.
fn path_env(dirs: &[&Path], extra: &[(&str, &str)]) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    for dir in dirs {
        parts.push(dir.display().to_string());
    }
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        let system32 = std::path::Path::new(&root).join("System32");
        parts.push(system32.display().to_string());
    }
    let joined = parts.join(&PROBE_PATH_SEPARATOR.to_string());
    let mut declared = vec![("PATH", joined.as_str())];
    declared.extend_from_slice(extra);
    child_env(&declared)
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    #[cfg(windows)]
    let file = {
        let mut file = dir.join(name);
        file.set_extension("bat");
        file
    };
    #[cfg(not(windows))]
    let file = dir.join(name);
    // Written aside and renamed into place: on Linux a file exec'd immediately
    // after `write` can still be seen as open for writing and answer ETXTBSY,
    // which would be reported as the tool's own failure.
    let staged = file.with_file_name(format!(
        "{}.staged",
        file.file_name().unwrap().to_str().unwrap()
    ));
    std::fs::write(&staged, body).expect("write probe tool");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))
            .expect("make probe tool executable");
    }
    std::fs::rename(&staged, &file).expect("publish probe tool");
    #[cfg(unix)]
    wait_execable(&file);
    file
}

/// Spawns and immediately stops the tool until the kernel lets it start. A
/// launch failure reaches the probe as `exit <errno text>` (the reference does
/// the same), so an ETXTBSY here would be read as the tool's own exit code.
#[cfg(unix)]
fn wait_execable(file: &Path) {
    use std::process::{Command, Stdio};
    for _ in 0..200 {
        match Command::new(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(mut child) => {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            Err(err) if err.raw_os_error() == Some(26) => {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(_) => return,
        }
    }
    panic!("probe tool never became executable: {}", file.display());
}

#[cfg(windows)]
fn echo_body(text: &str) -> String {
    text.lines()
        .map(|line| format!("@echo {line}\r\n"))
        .collect()
}

#[cfg(not(windows))]
fn echo_body(text: &str) -> String {
    let mut body = String::from("#!/bin/sh\n");
    for line in text.lines() {
        body.push_str(&format!(
            "printf '%s\\n' '{}'\n",
            line.replace('\'', r"'\''")
        ));
    }
    body
}

#[cfg(windows)]
fn stderr_body(text: &str) -> String {
    format!("@echo {text} 1>&2\r\n@exit /b 3\r\n")
}

#[cfg(not(windows))]
fn stderr_body(text: &str) -> String {
    format!("#!/bin/sh\nprintf '%s\\n' '{text}' >&2\nexit 3\n")
}

#[cfg(windows)]
const FAILING_BODY: &str = "@exit /b 3\r\n";
#[cfg(not(windows))]
const FAILING_BODY: &str = "#!/bin/sh\nexit 3\n";

#[cfg(windows)]
const SLOW_BODY: &str = "@ping 127.0.0.1 -n 6 > nul\r\n";
#[cfg(not(windows))]
const SLOW_BODY: &str = "#!/bin/sh\nsleep 5\n";

/// Prints the variable the environment carries, which reaches the child only
/// when it is handed over explicitly.
#[cfg(windows)]
fn marker_body(variable: &str) -> String {
    format!("@echo %{variable}%\r\n")
}

#[cfg(not(windows))]
fn marker_body(variable: &str) -> String {
    format!("#!/bin/sh\nprintf '%s\\n' \"${variable}\"\n")
}

fn one(command: &str, opts: &ProbeOptions, host: &ProbeHost) -> ProbeResult {
    let results = run_probes_with_options(&[command.to_owned()], opts, host);
    assert_eq!(results.len(), 1, "one command answers one result");
    results.into_iter().next().expect("result")
}

fn overrides(entries: &[(&str, &Path)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(name, path)| ((*name).to_owned(), path.display().to_string()))
        .collect()
}

fn test_home() -> String {
    if cfg!(windows) {
        "C:\\Users\\dev".to_owned()
    } else {
        "/home/dev".to_owned()
    }
}

/// `parts` joined under `base` in this platform's spelling.
fn native(base: &str, parts: &[&str]) -> String {
    let mut path = PathBuf::from(base);
    for part in parts {
        path = path.join(part);
    }
    path.display().to_string()
}

// ---------------------------------------------------------------- PATHS-029

#[test]
fn the_default_set_is_the_reference_set() {
    assert_eq!(
        default_probes(),
        [
            "go version",
            "python3 --version",
            "python --version",
            "node --version",
            "npm --version",
            "rustc --version",
            "cargo --version",
            "git version",
            "make --version",
            "rg --version",
            "docker --version",
        ]
        .iter()
        .map(|probe| (*probe).to_owned())
        .collect::<Vec<String>>()
    );
}

#[test]
fn a_timeout_is_its_own_error_and_the_budget_is_two_seconds() {
    assert_eq!(PROBE_TIMEOUT, Duration::from_secs(2));
    assert_eq!(PROBE_WAIT_DELAY, Duration::from_secs(1));
    assert_eq!(ProbeHost::from_process().timeout, PROBE_TIMEOUT);

    let tmp = tempdir();
    let tool = script(tmp.path(), "slowtool", SLOW_BODY);
    let opts = ProbeOptions {
        overrides: overrides(&[("slowtool", &tool)]),
        ..Default::default()
    };
    let host = ProbeHost {
        timeout: Duration::from_millis(200),
        ..host_at(instant(10))
    };
    let result = one("slowtool --version", &opts, &host);
    assert!(
        !result.found,
        "a slow tool is not an installed one: {result:?}"
    );
    assert_eq!(result.error, Some(ProbeFailure::Timeout));
    assert!(
        result.error.as_ref().is_some_and(|e| e.is_transient()),
        "a slow answer must not overwrite a trusted one"
    );
}

#[test]
fn a_name_that_resolves_to_nothing_is_not_found() {
    let host = host_at(instant(20));
    let missing = one(
        "__reasonix_missing_probe__ --version",
        &ProbeOptions::default(),
        &host,
    );
    assert_eq!(missing.error, Some(ProbeFailure::NotFound));
    assert!(!missing.found);
    assert_eq!(missing.binary, "__reasonix_missing_probe__");

    let tmp = tempdir();
    let opts = ProbeOptions {
        overrides: overrides(&[("gone", &tmp.path().join("nothing-here"))]),
        ..Default::default()
    };
    let override_missing = one("gone --version", &opts, &host);
    assert_eq!(
        override_missing.error,
        Some(ProbeFailure::NotFound),
        "an override that is not a file is definitive: {override_missing:?}"
    );
}

#[test]
fn an_override_must_be_absolute_to_be_run() {
    let tmp = tempdir();
    let tool = script(tmp.path(), "reltool", &echo_body("should not run"));
    let relative = Path::new(tool.file_name().unwrap());
    let opts = ProbeOptions {
        overrides: overrides(&[("reltool", relative)]),
        ..Default::default()
    };
    let result = one("reltool --version", &opts, &host_at(instant(30)));
    assert_eq!(result.error, Some(ProbeFailure::NotTrusted));
    assert_eq!(
        result.path, "",
        "an untrusted override never resolves: {result:?}"
    );
}

#[test]
fn a_denied_root_refuses_both_the_override_and_the_path_hit() {
    let tmp = tempdir();
    let tool = script(tmp.path(), "denytool", &echo_body("should not run"));
    let elsewhere = tempdir();

    let override_opts = ProbeOptions {
        overrides: overrides(&[("denytool", &tool)]),
        deny_roots: vec![tmp.path().display().to_string()],
        ..Default::default()
    };
    let denied_override = one("denytool --version", &override_opts, &host_at(instant(40)));
    assert_eq!(denied_override.error, Some(ProbeFailure::NotTrusted));
    assert_eq!(
        denied_override.path,
        tool.display().to_string(),
        "a refusal still records what it refused, so another workspace can re-check it"
    );

    let host = ProbeHost {
        env: path_env(&[tmp.path()], &[]),
        ..host_at(instant(41))
    };
    let found_elsewhere = one(
        "denytool --version",
        &ProbeOptions {
            deny_roots: vec![elsewhere.path().display().to_string()],
            ..Default::default()
        },
        &host,
    );
    assert!(
        found_elsewhere.found,
        "the name resolves through PATH: {found_elsewhere:?}"
    );
    let denied_path = one(
        "denytool --version",
        &ProbeOptions {
            deny_roots: vec![tmp.path().display().to_string()],
            ..Default::default()
        },
        &host,
    );
    assert_eq!(denied_path.error, Some(ProbeFailure::NotTrusted));
}

#[test]
fn a_failure_without_output_carries_its_exit_and_with_output_its_own_line() {
    let tmp = tempdir();
    let quiet = script(tmp.path(), "quiettool", FAILING_BODY);
    let opts = ProbeOptions {
        overrides: overrides(&[("quiettool", &quiet)]),
        ..Default::default()
    };
    let failed = one("quiettool --version", &opts, &host_at(instant(50)));
    assert_eq!(
        failed.error.as_ref().map(ProbeFailure::as_text),
        Some("exit exit status 3".to_owned()),
        "the exit identity is reported, not swallowed"
    );
    assert!(
        failed.error.as_ref().is_some_and(|e| e.is_transient()),
        "a nonzero exit says nothing about whether the tool exists"
    );

    let noisy = script(tmp.path(), "noisytool", &stderr_body("boom"));
    let opts = ProbeOptions {
        overrides: overrides(&[("noisytool", &noisy)]),
        ..Default::default()
    };
    let reported = one("noisytool --version", &opts, &host_at(instant(51)));
    assert_eq!(
        reported.error,
        Some(ProbeFailure::Message("boom".to_owned())),
        "the tool's own first line is the reason: {reported:?}"
    );
    assert!(!reported.error.as_ref().unwrap().is_transient());
}

#[test]
fn a_command_the_parser_rejects_is_typed_as_invalid() {
    let host = host_at(instant(60));
    let rejected = one("go version | tee log", &ProbeOptions::default(), &host);
    assert!(
        matches!(&rejected.error, Some(ProbeFailure::Message(text)) if text.starts_with("invalid command: ")),
        "a rejected command keeps its own identity: {rejected:?}"
    );
    assert_eq!(rejected.binary, "go version | tee log");

    let empty = one("", &ProbeOptions::default(), &host);
    assert_eq!(
        empty.error,
        Some(ProbeFailure::Message("empty command".to_owned()))
    );
}

#[test]
fn a_probe_reports_its_first_line_and_its_resolved_path() {
    let tmp = tempdir();
    let tool = script(
        tmp.path(),
        "linedtool",
        &echo_body("custom version\nignored"),
    );
    let opts = ProbeOptions {
        overrides: overrides(&[("linedtool", &tool)]),
        ..Default::default()
    };
    let result = one("linedtool --version", &opts, &host_at(instant(70)));
    assert!(result.found);
    assert_eq!(result.output, "custom version");
    assert_eq!(result.path, tool.display().to_string());
    assert_eq!(result.command, "linedtool --version");
    assert_eq!(result.binary, "linedtool");
}

#[test]
fn found_results_sort_before_missing_ones() {
    let tmp = tempdir();
    let ztool = script(tmp.path(), "ztool", &echo_body("z 1"));
    let opts = ProbeOptions {
        overrides: overrides(&[("ztool", &ztool)]),
        ..Default::default()
    };
    let results = run_probes_with_options(
        &["atool --version".to_owned(), "ztool --version".to_owned()],
        &opts,
        &host_at(instant(80)),
    );
    assert_eq!(
        results
            .iter()
            .map(|r| (r.binary.as_str(), r.found))
            .collect::<Vec<_>>(),
        vec![("ztool", true), ("atool", false)]
    );
}

#[test]
fn the_command_environment_is_given_to_the_child_explicitly() {
    let tmp = tempdir();
    let tool = script(tmp.path(), "marktool", &marker_body("REASONIX_PROBE_MARK"));
    let opts = ProbeOptions {
        overrides: overrides(&[("marktool", &tool)]),
        ..Default::default()
    };
    let host = ProbeHost {
        env: child_env(&[("REASONIX_PROBE_MARK", "from-host")]),
        ..host_at(instant(90))
    };
    let inherited = one("marktool --version", &opts, &host);
    assert_eq!(inherited.output, "from-host", "result: {inherited:?}");

    let assigned = one(
        "REASONIX_PROBE_MARK=from-command marktool --version",
        &opts,
        &host,
    );
    assert_eq!(
        assigned.output, "from-command",
        "the command's own assignment is appended after the host environment"
    );
}

#[test]
fn a_stdout_line_wins_and_stderr_is_the_fallback() {
    let tmp = tempdir();
    #[cfg(windows)]
    let both = "@echo primary\r\n@echo side 1>&2\r\n";
    #[cfg(not(windows))]
    let both = "#!/bin/sh\nprintf 'primary\\n'\nprintf 'side\\n' >&2\n";
    let tool = script(tmp.path(), "bothtool", both);
    let opts = ProbeOptions {
        overrides: overrides(&[("bothtool", &tool)]),
        ..Default::default()
    };
    let result = one("bothtool --version", &opts, &host_at(instant(95)));
    assert!(result.found, "result: {result:?}");
    assert_eq!(result.output, "primary");

    #[cfg(windows)]
    let only = "@echo side 1>&2\r\n";
    #[cfg(not(windows))]
    let only = "#!/bin/sh\nprintf 'side\\n' >&2\n";
    let tool = script(tmp.path(), "onlyerrtool", only);
    let opts = ProbeOptions {
        overrides: overrides(&[("onlyerrtool", &tool)]),
        ..Default::default()
    };
    let fallback = one("onlyerrtool --version", &opts, &host_at(instant(96)));
    assert_eq!(fallback.output, "side", "result: {fallback:?}");
}

#[cfg(unix)]
#[test]
fn a_path_hit_without_an_executable_bit_is_not_found() {
    let tmp = tempdir();
    let file = tmp.path().join("noexec");
    std::fs::write(&file, "#!/bin/sh\nprintf 'nope\n'\n").expect("write probe tool");
    let host = ProbeHost {
        env: path_env(&[tmp.path()], &[]),
        ..host_at(instant(97))
    };
    let result = one("noexec --version", &ProbeOptions::default(), &host);
    assert_eq!(result.error, Some(ProbeFailure::NotFound));
}

// ---------------------------------------------------------------- PATHS-030

#[test]
fn the_cached_answer_survives_the_tool_changing_its_mind() {
    let tmp = tempdir();
    let tool = script(tmp.path(), "cachedtool", &echo_body("version one"));
    let opts = ProbeOptions {
        overrides: overrides(&[("cachedtool", &tool)]),
        ..Default::default()
    };
    let host = host_at(instant(100));
    let first = one("cachedtool --version", &opts, &host);
    assert_eq!(first.output, "version one");

    script(tmp.path(), "cachedtool", &echo_body("version two"));
    let second = one("cachedtool --version", &opts, &host);
    assert_eq!(second.output, "version one", "five minutes have not passed");
    let live = run_probes_uncached(&["cachedtool --version".to_owned()], &opts, &host);
    assert_eq!(
        live[0].output, "version two",
        "the live probe still sees the change"
    );
}

#[test]
fn the_cache_expires_after_five_minutes() {
    assert_eq!(PROBE_CACHE_TTL, Duration::from_secs(5 * 60));
    let tmp = tempdir();
    let tool = script(tmp.path(), "exptool", &echo_body("version one"));
    let opts = ProbeOptions {
        overrides: overrides(&[("exptool", &tool)]),
        ..Default::default()
    };
    let first = one("exptool --version", &opts, &host_at(instant(200)));
    assert_eq!(first.output, "version one");

    script(tmp.path(), "exptool", &echo_body("version two"));
    let later = host_at(instant(200) + chrono::Duration::seconds(5 * 60 + 1));
    let expired = one("exptool --version", &opts, &later);
    assert_eq!(expired.output, "version two", "the entry aged out");
}

#[test]
fn the_fingerprint_separates_two_overrides_and_ignores_deny_roots() {
    let tmp = tempdir();
    let one_tool = script(tmp.path(), "override-one", &echo_body("version one"));
    let other_tool = script(tmp.path(), "override-two", &echo_body("version two"));
    let command = "overridetool --version".to_owned();
    let host = host_at(instant(300));

    let first = run_probes_with_options(
        std::slice::from_ref(&command),
        &ProbeOptions {
            overrides: overrides(&[("overridetool", &one_tool)]),
            ..Default::default()
        },
        &host,
    );
    let second = run_probes_with_options(
        std::slice::from_ref(&command),
        &ProbeOptions {
            overrides: overrides(&[("overridetool", &other_tool)]),
            ..Default::default()
        },
        &host,
    );
    assert_eq!(first[0].output, "version one");
    assert_eq!(
        second[0].output, "version two",
        "one override's answer is not the other's"
    );

    let key = probe_fingerprint(
        std::slice::from_ref(&command),
        &ProbeOptions::default(),
        &host,
    );
    let with_roots = probe_fingerprint(
        std::slice::from_ref(&command),
        &ProbeOptions {
            deny_roots: vec!["/elsewhere".to_owned()],
            ..Default::default()
        },
        &host,
    );
    assert_eq!(
        key, with_roots,
        "PATH decides what resolves; the roots decide afterwards"
    );

    let trimmed = probe_fingerprint(
        &["  go version  ".to_owned()],
        &ProbeOptions::default(),
        &host,
    );
    let plain = probe_fingerprint(&["go version".to_owned()], &ProbeOptions::default(), &host);
    assert_eq!(
        trimmed, plain,
        "the commands are trimmed before they are keyed"
    );
    assert_ne!(key, plain);

    let other_path = ProbeHost {
        env: path_env(&[tmp.path()], &[]),
        ..host
    };
    assert_ne!(
        key,
        probe_fingerprint(&[command], &ProbeOptions::default(), &other_path),
        "a different PATH resolves different binaries"
    );
}

#[test]
fn one_caller_probes_while_the_others_wait_for_the_answer() {
    let key = "v1\0waittool --version\0path=";
    assert!(cache::begin_probe(key).is_none(), "the first caller leads");
    let call = cache::begin_probe(key).expect("the second caller joins");
    let joined = std::thread::spawn(move || cache::await_call(&call));

    let answer = vec![ProbeResult {
        command: "waittool --version".to_owned(),
        binary: "waittool".to_owned(),
        found: true,
        output: "waited".to_owned(),
        ..Default::default()
    }];
    cache::release_probe(key, &answer);
    assert_eq!(joined.join().expect("waiter"), answer);
    assert!(
        cache::cached_results(key, instant(400)).is_none(),
        "a handed-over answer is not a recorded one"
    );
    assert!(
        cache::begin_probe(key).is_none(),
        "the key is free again once its waiters are served"
    );
}

#[test]
fn two_workspaces_share_one_probe_run_and_a_refusal_is_not_shared() {
    let tmp = tempdir();
    let tool = script(tmp.path(), "localtool", &echo_body("local version"));
    let command = "localtool --version".to_owned();
    let elsewhere = tempdir();
    let host = host_at(instant(500));
    let opts = ProbeOptions {
        overrides: overrides(&[("localtool", &tool)]),
        ..Default::default()
    };

    let allowed = run_probes_with_options(
        std::slice::from_ref(&command),
        &ProbeOptions {
            deny_roots: vec![elsewhere.path().display().to_string()],
            ..opts.clone()
        },
        &host,
    );
    assert!(
        allowed[0].found,
        "the allowing workspace ran it: {allowed:?}"
    );
    assert!(
        !allowed[0].path.is_empty(),
        "no other workspace could check it without a path"
    );

    script(tmp.path(), "localtool", &echo_body("changed after the run"));
    let refused = run_probes_with_options(
        std::slice::from_ref(&command),
        &ProbeOptions {
            deny_roots: vec![tmp.path().display().to_string()],
            ..opts.clone()
        },
        &host,
    );
    assert_eq!(refused[0].error, Some(ProbeFailure::NotTrusted));

    let after = run_probes_with_options(
        &[command],
        &ProbeOptions {
            deny_roots: vec![elsewhere.path().display().to_string()],
            ..opts
        },
        &host,
    );
    assert_eq!(
        after[0].output, allowed[0].output,
        "one workspace's refusal became another's answer"
    );
}

#[test]
fn a_result_with_no_resolved_path_is_not_reused_against_a_deny_root() {
    let host = host_at(instant(600));
    let roots = vec!["/somewhere".to_owned()];
    let no_path = vec![ProbeResult {
        command: "tool --version".to_owned(),
        binary: "tool".to_owned(),
        found: true,
        output: "v1".to_owned(),
        path: String::new(),
        ..Default::default()
    }];
    assert!(
        !reusable_here(&no_path, &roots, &host),
        "answering from it would guess that nothing it ran sits where this workspace refuses"
    );
    assert!(
        reusable_here(&no_path, &[], &host),
        "with nothing denied there is nothing to check it against"
    );
}

#[test]
fn a_fresh_snapshot_answers_across_a_restart_without_the_tool() {
    let tmp = tempdir();
    let snap = tempdir();
    let tool = script(tmp.path(), "snaptool", &echo_body("snaptool 1.0"));
    let command = "snaptool --version".to_owned();
    let opts = ProbeOptions {
        overrides: overrides(&[("snaptool", &tool)]),
        snapshot_dir: Some(snap.path().to_path_buf()),
        ..Default::default()
    };

    let first = run_probes_with_options(
        std::slice::from_ref(&command),
        &opts,
        &host_at(instant(1000)),
    );
    assert_eq!(first[0].output, "snaptool 1.0");
    let before = format_section(
        &first,
        "test/os",
        "/bin/sh",
        &BTreeMap::new(),
        &host_at(instant(1000)),
    );

    std::fs::remove_file(&tool).expect("remove the tool");
    let later = host_at(instant(1000) + chrono::Duration::seconds(60));
    let restarted = run_probes_with_options(&[command], &opts, &later);
    assert_eq!(
        restarted[0].output, "snaptool 1.0",
        "a live probe would now say not found"
    );
    let after = format_section(&restarted, "test/os", "/bin/sh", &BTreeMap::new(), &later);
    assert_eq!(
        after, before,
        "the section is byte-stable across the restart"
    );

    let files: Vec<String> = std::fs::read_dir(snap.path().join(PROBE_SNAPSHOT_DIR))
        .expect("snapshot dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("probes-") && name.ends_with(".json"))
        .collect();
    assert_eq!(files.len(), 1, "one snapshot per fingerprint: {files:?}");
}

#[test]
fn a_snapshot_that_is_not_this_versions_fingerprint_is_not_read() {
    let snap = tempdir();
    let command = "ghosttool --version".to_owned();
    let host = host_at(instant(1100));
    let key = probe_fingerprint(
        std::slice::from_ref(&command),
        &ProbeOptions::default(),
        &host,
    );
    let path = snapshot::snapshot_path(snap.path(), &key);
    std::fs::create_dir_all(path.parent().expect("snapshot parent")).expect("mkdir");

    for body in [
        r#"{"version":1,"fingerprint":"MATCHES","stored_at":"2026-12-01T00:00:00Z","results":[{"Command":"ghosttool --version","Binary":"ghosttool","Output":"stale v1","Found":true,"Error":"","Path":"/bin/ghosttool"}]}"#,
        r#"{"version":2,"fingerprint":"MATCHES","stored_at":"2026-12-01T00:00:00Z","results":[{"Command":"ghosttool --version","Binary":"ghosttool","Output":"other answer","Found":true,"Error":"","Path":"/bin/ghosttool"}]}"#,
    ] {
        std::fs::write(&path, body.replace("MATCHES", &key)).expect("write fixture snapshot");
        let results = run_probes_with_options(
            std::slice::from_ref(&command),
            &ProbeOptions::default(),
            &host,
        );
        assert_eq!(
            results[0].error,
            Some(ProbeFailure::NotFound),
            "the file is not this version's, so it answers nothing"
        );
    }
    assert_eq!(PROBE_SNAPSHOT_VERSION, 2);
}

#[test]
fn the_snapshot_shape_is_the_one_the_reference_reads() {
    let tmp = tempdir();
    let snap = tempdir();
    let tool = script(tmp.path(), "wiretool", &echo_body("wire 1.0"));
    let command = "wiretool --version".to_owned();
    let opts = ProbeOptions {
        overrides: overrides(&[("wiretool", &tool)]),
        snapshot_dir: Some(snap.path().to_path_buf()),
        ..Default::default()
    };
    let host = host_at(instant(1200));
    run_probes_with_options(std::slice::from_ref(&command), &opts, &host);

    let key = probe_fingerprint(&[command], &opts, &host);
    let written = std::fs::read_to_string(snapshot::snapshot_path(snap.path(), &key))
        .expect("snapshot was written");
    // Field order is part of the shape: the reference writes struct order, so
    // one file has to mean the same thing to either build.
    let expected = format!(
        "{{\"version\":2,\"fingerprint\":{},\"stored_at\":\"1970-01-01T00:20:00Z\",\"results\":[{{\"Command\":\"wiretool --version\",\"Binary\":\"wiretool\",\"Output\":\"wire 1.0\",\"Found\":true,\"Error\":\"\",\"Path\":{}}}]}}",
        serde_json::to_string(&key).unwrap(),
        serde_json::to_string(&tool.display().to_string()).unwrap(),
    );
    assert_eq!(written, expected);
}

#[test]
fn a_snapshot_written_by_the_reference_reads_back_into_the_taxonomy() {
    let go_written = "{\"version\":2,\"fingerprint\":\"v1\\u0000go version\\u0000path=\",\"stored_at\":\"2026-12-01T10:00:00.5Z\",\"results\":[{\"Command\":\"go version\",\"Binary\":\"go\",\"Output\":\"go version go1.24 darwin/arm64\",\"Found\":true,\"Error\":\"\",\"Path\":\"C:\\\\go\\\\bin\\\\go.exe\"},{\"Command\":\"docker --version\",\"Binary\":\"docker\",\"Output\":\"\",\"Found\":false,\"Error\":\"exit exit status 1\",\"Path\":\"C:\\\\docker.exe\"},{\"Command\":\"rg --version\",\"Binary\":\"rg\",\"Output\":\"\",\"Found\":false,\"Error\":\"not trusted\",\"Path\":\"\"},{\"Command\":\"make --version\",\"Binary\":\"make\",\"Output\":\"\",\"Found\":false,\"Error\":\"\",\"Path\":\"\"}]}";
    let snapshot: snapshot::Snapshot =
        serde_json::from_str(go_written).expect("a reference snapshot decodes");
    assert_eq!(snapshot.version, PROBE_SNAPSHOT_VERSION);
    assert_eq!(snapshot.fingerprint, "v1\0go version\0path=");
    assert_eq!(
        snapshot.stored_at,
        DateTime::parse_from_rfc3339("2026-12-01T10:00:00.5Z")
            .unwrap()
            .with_timezone(&Utc)
    );
    let texts: Vec<Option<String>> = snapshot
        .results
        .iter()
        .map(|r| r.error.as_ref().map(ProbeFailure::as_text))
        .collect();
    assert_eq!(
        texts,
        vec![
            None,
            Some("exit exit status 1".to_owned()),
            Some("not trusted".to_owned()),
            None
        ],
        "every spelling the reference wrote round trips"
    );
    assert!(snapshot.results[1].is_transient_failure());
    assert!(!snapshot.results[2].is_transient_failure());
    assert!(snapshot.results[2].is_denied());
    assert_eq!(snapshot.results[0].path, "C:\\go\\bin\\go.exe");
}

#[test]
fn an_expired_snapshot_anchors_a_transient_failure_and_yields_to_a_definitive_one() {
    let tmp = tempdir();
    let snap = tempdir();
    let tool = script(tmp.path(), "flaptool", &echo_body("flaptool 1.0"));
    let command = "flaptool --version".to_owned();
    let opts = ProbeOptions {
        overrides: overrides(&[("flaptool", &tool)]),
        snapshot_dir: Some(snap.path().to_path_buf()),
        ..Default::default()
    };
    run_probes_with_options(
        std::slice::from_ref(&command),
        &opts,
        &host_at(instant(1300)),
    );

    script(tmp.path(), "flaptool", FAILING_BODY);
    let flaked = run_probes_with_options(
        std::slice::from_ref(&command),
        &opts,
        &host_at(instant(1300) + chrono::Duration::seconds(24 * 3600 + 60)),
    );
    assert_eq!(
        flaked[0].output, "flaptool 1.0",
        "a slow tool may not rewrite the prompt prefix"
    );

    std::fs::remove_file(&tool).expect("remove the tool");
    let gone = run_probes_with_options(
        &[command],
        &opts,
        &host_at(instant(1300) + chrono::Duration::seconds(48 * 3600 + 120)),
    );
    assert_eq!(
        gone[0].error,
        Some(ProbeFailure::NotFound),
        "a genuinely uninstalled tool is not resurrected forever"
    );
}

#[test]
fn a_denied_run_is_neither_recorded_nor_saved() {
    let tmp = tempdir();
    let snap = tempdir();
    let tool = script(tmp.path(), "saviourtool", &echo_body("should not run"));
    let command = "saviourtool --version".to_owned();
    let opts = ProbeOptions {
        overrides: overrides(&[("saviourtool", &tool)]),
        deny_roots: vec![tmp.path().display().to_string()],
        snapshot_dir: Some(snap.path().to_path_buf()),
    };
    let host = host_at(instant(1400));
    let results = run_probes_with_options(std::slice::from_ref(&command), &opts, &host);
    assert_eq!(results[0].error, Some(ProbeFailure::NotTrusted));

    let key = probe_fingerprint(&[command], &opts, &host);
    assert!(
        cache::cached_results(&key, instant(1400)).is_none(),
        "a run that denied a binary describes this workspace, not this machine"
    );
    assert!(
        !snapshot::snapshot_path(snap.path(), &key).exists(),
        "and it is not what the next boot is told"
    );
}

#[test]
fn two_threads_join_one_probe_run() {
    let tmp = tempdir();
    let counter = tmp.path().join("runs.txt");
    #[cfg(windows)]
    let body = format!(
        "@ping 127.0.0.1 -n 5 > nul\r\n@echo x>>\"{}\"\r\n",
        counter.display()
    );
    #[cfg(not(windows))]
    let body = format!(
        "#!/bin/sh\nsleep 3\nprintf 'x\\n' >> '{}'\n",
        counter.display()
    );
    let tool = script(tmp.path(), "joinrun", &body);
    let command = "joinrun --version".to_owned();
    let opts = ProbeOptions {
        overrides: overrides(&[("joinrun", &tool)]),
        ..Default::default()
    };
    let host = ProbeHost {
        timeout: Duration::from_secs(20),
        ..host_at(instant(1500))
    };
    let key = probe_fingerprint(std::slice::from_ref(&command), &opts, &host);

    let leader = {
        let opts = opts.clone();
        let command = command.clone();
        let host = host.clone();
        std::thread::spawn(move || run_probes_with_options(&[command], &opts, &host))
    };
    while !cache::inflight_exists(&key) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let joiner = {
        let opts = opts.clone();
        let command = command.clone();
        let host = host.clone();
        std::thread::spawn(move || run_probes_with_options(&[command], &opts, &host))
    };

    let led = leader.join().expect("leader run");
    let joined = joiner.join().expect("joined run");
    assert_eq!(led, joined);
    assert!(led[0].found, "the joined run still answers: {led:?}");
    let runs = std::fs::read_to_string(&counter).unwrap_or_default();
    assert_eq!(
        runs.matches('x').count(),
        1,
        "the second caller waited instead of probing again"
    );
}

// ---------------------------------------------------------------- PATHS-031

fn answer(binary: &str, found: bool, output: &str, error: Option<ProbeFailure>) -> ProbeResult {
    ProbeResult {
        command: format!("{binary} --version"),
        binary: binary.to_owned(),
        output: output.to_owned(),
        found,
        error,
        path: String::new(),
    }
}

#[test]
fn the_section_is_the_reference_layout_byte_for_byte() {
    let home = test_home();
    let host = ProbeHost {
        env: child_env(&[("HOME", home.as_str()), ("USERPROFILE", home.as_str())]),
        ..host_at(instant(2000))
    };
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "python3".to_owned(),
        native(&home, &[".pyenv", "shims", "python3"]),
    );
    overrides.insert("go".to_owned(), "/opt/homebrew/bin/go".to_owned());
    let results = vec![
        answer("python3", true, "Python 3.12.0", None),
        answer("go", true, "go version go1.24 darwin/arm64", None),
        answer("docker", false, "", Some(ProbeFailure::NotFound)),
    ];
    let shell = native(&home, &["bin", "bash"]);
    let section = format_section(&results, "darwin/arm64", &shell, &overrides, &host);
    assert_eq!(
        section,
        "## Environment

- OS: darwin/arm64
- Shell used by the bash tool: ~/bin/bash

Configured tools:
- go: /opt/homebrew/bin/go
- python3: ~/.pyenv/shims/python3

Detected tools:
- go: go version go1.24 darwin/arm64
- python3: Python 3.12.0

Not found or unavailable:
- docker: not found

Use detected tools when appropriate. Do not try unavailable tools unless the user installs or configures them."
    );
}

#[test]
fn the_section_is_empty_when_there_is_nothing_to_say() {
    let host = host_at(instant(2100));
    assert_eq!(
        format_section(&[], "", "", &BTreeMap::new(), &host),
        String::new()
    );
}

#[test]
fn a_found_tool_without_output_is_available_and_a_blank_reason_is_not_found() {
    let host = host_at(instant(2200));
    let results = vec![
        answer("javac", true, "", None),
        answer("rustc", false, "", Some(ProbeFailure::Timeout)),
        answer("node", false, "", None),
        answer("pip", false, "", Some(ProbeFailure::NotTrusted)),
    ];
    let section = format_section(&results, "linux/amd64", "", &BTreeMap::new(), &host);
    assert!(
        section.contains("Detected tools:\n- javac: available"),
        "{section}"
    );
    assert!(
        section.contains(
            "Not found or unavailable:\n- node: not found\n- pip: not trusted\n- rustc: timeout"
        ),
        "the block renders every taxonomy text the probe can answer: {section}"
    );
}

#[test]
fn each_block_caps_at_twenty_four_tools_and_says_the_remainder() {
    let host = host_at(instant(2300));
    let mut overrides = BTreeMap::new();
    let mut results = Vec::new();
    for index in 0..MAX_RENDERED_TOOLS + 2 {
        let name = format!("tool{index:02}");
        overrides.insert(name.clone(), format!("/bin/{name}"));
        results.push(answer(&name, true, "ok", None));
        results.push(answer(
            &format!("missing{index:02}"),
            false,
            "",
            Some(ProbeFailure::NotFound),
        ));
    }
    let section = format_section(&results, "test/os", "", &overrides, &host);
    for want in [
        "- ... 2 more configured tools omitted",
        "- ... 2 more detected tools omitted",
        "- ... 2 more unavailable tools omitted",
    ] {
        assert!(section.contains(want), "section missing {want}:\n{section}");
    }
    assert_eq!(MAX_RENDERED_TOOLS, 24);
}

#[test]
fn the_target_names_keep_the_references_spelling() {
    assert_eq!(os_name("macos", "aarch64"), "darwin/arm64");
    assert_eq!(os_name("windows", "x86_64"), "windows/amd64");
    assert_eq!(os_name("linux", "x86"), "linux/386");
    assert_eq!(os_name("linux", "riscv64"), "linux/riscv64");
    assert_eq!(
        default_os_name(),
        os_name(std::env::consts::OS, std::env::consts::ARCH)
    );
}

#[test]
fn configured_tools_render_in_the_home_spelling() {
    let home = test_home();
    let host = ProbeHost {
        env: child_env(&[("HOME", home.as_str()), ("USERPROFILE", home.as_str())]),
        ..host_at(instant(2400))
    };
    let mut overrides = BTreeMap::new();
    overrides.insert("rg".to_owned(), native(&home, &["bin", "rg"]));
    overrides.insert("   ".to_owned(), "/bin/ignored".to_owned());
    let section = format_section(&[], "test/os", "", &overrides, &host);
    assert!(
        section.contains("- rg: ~/bin/rg"),
        "home never reaches the model: {section}"
    );
    assert!(
        !section.contains("ignored"),
        "a blank key names nothing: {section}"
    );
}

#[test]
fn the_failure_text_is_the_taxonomy_the_renderer_prints() {
    let cases = [
        (ProbeFailure::NotFound, "not found"),
        (ProbeFailure::NotTrusted, "not trusted"),
        (ProbeFailure::Timeout, "timeout"),
        (
            ProbeFailure::Exit("exit status 2".into()),
            "exit exit status 2",
        ),
        (ProbeFailure::Message("bad flag".into()), "bad flag"),
    ];
    for (failure, text) in cases {
        assert_eq!(failure.as_text(), text);
        assert_eq!(ProbeFailure::from_text(text), Some(failure));
    }
    assert_eq!(ProbeFailure::from_text(""), None);
    assert!(!ProbeFailure::NotFound.is_transient());
    assert!(!ProbeFailure::NotTrusted.is_transient());
    assert!(ProbeFailure::Timeout.is_transient());
    assert!(ProbeFailure::Exit("exit status 1".into()).is_transient());
}
