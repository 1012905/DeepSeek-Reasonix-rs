//! The WSL enumeration arm, over captured `wsl.exe` bytes.
//!
//! Nothing here runs a real `wsl.exe`: the parser tests hold the bytes a
//! distribution produced, and the only child a test launches is `cmd.exe`, which
//! proves the capture bounds and the exit-code-is-data rule without touching a
//! user's distributions. Go's `REASONIX_LIVE_WSL` leg arrives with the
//! system-directory resolution this lane does not port (see `mod.rs`).

use std::sync::Mutex;

use super::*;
use crate::wsl::error::Unsupported;
use crate::wsl::launcher::read_capped;

/// `wsl.exe`'s piped answer: UTF-16LE with a byte-order mark (Go's `utf16le`).
fn utf16le(text: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    for unit in std::iter::once(0xFEFFu16).chain(text.encode_utf16()) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

const ONE_DISTRO: &str = "NAME STATE VERSION\n* Ubuntu Running 2\n";

/// Scripted runs, each an argv and what that run writes or ends with.
type Answers = Vec<(Vec<String>, Result<Vec<u8>, WslError>)>;

/// `wsl.exe` answering from a table, recording every argv it was handed.
struct Scripted {
    calls: Mutex<Vec<Vec<String>>>,
    list: Result<Vec<u8>, WslError>,
    answers: Answers,
}

impl Scripted {
    /// A machine whose `-l -v` prints `list` and exits zero.
    fn listing(list: &str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            list: Ok(utf16le(list)),
            answers: Vec::new(),
        }
    }

    /// A machine whose `-l -v` exits non-zero: nothing installed, or no answer.
    fn refused(err: WslError) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            list: Err(err),
            answers: Vec::new(),
        }
    }

    /// What the run with this exact argv writes to stdout.
    fn answered(mut self, argv: &[&str], out: &str) -> Self {
        self.answers
            .push((owned(argv), Ok(out.as_bytes().to_vec())));
        self
    }

    /// The run with this exact argv ends in `err`.
    fn failing(mut self, argv: &[&str], err: WslError) -> Self {
        self.answers.push((owned(argv), Err(err)));
        self
    }

    fn argv(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_string()).collect()
}

impl WslRunner for Scripted {
    fn stdout(&self, args: &[&str]) -> Result<Vec<u8>, WslError> {
        self.calls
            .lock()
            .unwrap()
            .push(args.iter().map(|arg| (*arg).to_string()).collect());
        if args.first() == Some(&"-l") {
            return self.list.clone();
        }
        self.answers
            .iter()
            .find(|(key, _)| key.as_slice() == args)
            .map(|(_, answer)| answer.clone())
            .unwrap_or_else(|| Err(WslError::Failed { code: Some(1) }))
    }
}

#[test]
fn the_list_is_read_by_structure_whatever_the_language() {
    for header in [
        "  NAME      STATE           VERSION",
        "  名称      状态            版本",
    ] {
        let out = format!(
            "{header}\r\n* Ubuntu-22.04    Running         2\r\n  Debian          已停止          1\r\n"
        );
        let got = parse_list(&decode(&utf16le(&out))).expect("parse rows");
        assert_eq!(
            vec![
                Distro {
                    name: "Ubuntu-22.04".to_string(),
                    is_default: true,
                    version: 2,
                },
                Distro {
                    name: "Debian".to_string(),
                    is_default: false,
                    version: 1,
                },
            ],
            got,
            "header {header:?}"
        );
    }
}

#[test]
fn every_list_shape_that_is_not_a_row_is_refused() {
    for out in [
        "NAME STATE VERSION\nUbuntu Running\n",
        "NAME STATE VERSION\nUbuntu Running 3\n",
        "NAME STATE VERSION\nUbuntu Running x\n",
        "NAME STATE VERSION\n* \n",
        "NAME STATE VERSION\nUbuntu Running 2 extra\n",
    ] {
        let err = parse_list(out).expect_err("a row that is not a row");
        assert!(
            matches!(err, WslError::Unsupported(Unsupported::ListRow { .. })),
            "{out:?} = {err:?}"
        );
    }
}

#[test]
fn an_empty_answer_is_no_distributions_and_no_error() {
    assert_eq!(Vec::<Distro>::new(), parse_list("").expect("no rows"));
    assert_eq!(
        Vec::<Distro>::new(),
        parse_list("NAME STATE VERSION\r\n\r\n").expect("header only")
    );
}

#[test]
fn the_all_variant_adds_rows_and_no_new_shape() {
    // `wsl -l -v --all` prints the same columns, with the distros a normal
    // listing hides: they are rows, so they are read as rows.
    let rows = parse_list(
        "  NAME  STATE  VERSION\n* Ubuntu  Running  2\n  docker-desktop  Stopped  1\n  docker-desktop-data  Stopped  1\n",
    )
    .expect("--all rows");
    assert_eq!(3, rows.len());
    assert_eq!(
        vec!["Ubuntu", "docker-desktop", "docker-desktop-data"],
        rows.iter().map(|d| d.name.as_str()).collect::<Vec<_>>()
    );
    assert!(rows[0].is_default);
    assert!(!rows[1].is_default);
}

#[test]
fn decode_takes_utf8_as_it_is_and_utf16_as_it_is() {
    assert_eq!("hi\n", decode("\u{FEFF}hi\n".as_bytes()));
    assert_eq!("hi\n", decode(&utf16le("hi\n")));
    // A piped answer whose last pair is cut is dropped, not read as a NUL.
    assert_eq!("hi", decode(&[b'h', 0, b'i', 0, b'x']));
    // Go's utf16.Decode replaces an unpaired surrogate; so does this.
    assert_eq!("\u{FFFD}", decode(&[0x00, 0xD8]));
}

#[test]
fn an_architecture_nobody_builds_for_is_unsupported() {
    assert_eq!("amd64", parse_arch("x86_64\n").expect("intel"));
    assert_eq!("arm64", parse_arch("aarch64\n").expect("arm"));
    assert_eq!("arm64", parse_arch("arm64\r").expect("mac arm"));
    for arch in ["riscv64", "", "x86_32"] {
        let err = parse_arch(arch).expect_err("not a kernel target");
        assert!(
            matches!(err, WslError::Unsupported(Unsupported::Arch { .. })),
            "{arch:?} = {err:?}"
        );
    }
}

#[test]
fn check_asks_a_listed_distribution_with_the_fixed_argv() {
    let runner = Scripted::listing(ONE_DISTRO)
        .answered(&["-d", "Ubuntu", "--exec", "uname", "-m"], "x86_64\n")
        .answered(&["-d", "Ubuntu", "--exec", "id", "-un"], "dev\n");
    let probe = check(&runner, "Ubuntu").expect("probe");
    assert_eq!("amd64", probe.arch);
    assert_eq!("dev", probe.user);
    assert_eq!(2, probe.distro.version);
    assert_eq!(
        vec![
            owned(&["-l", "-v"]),
            owned(&["-d", "Ubuntu", "--exec", "uname", "-m"]),
            owned(&["-d", "Ubuntu", "--exec", "id", "-un"]),
        ],
        runner.argv()
    );
}

#[test]
fn a_name_that_is_not_listed_never_reaches_wsl_exe() {
    let runner = Scripted::listing(ONE_DISTRO);
    for name in ["Other", "--shutdown", "Ubuntu; calc", ""] {
        let err = check(&runner, name).expect_err("not an installed distribution");
        assert_eq!(
            WslError::NoDistro {
                name: name.to_string()
            },
            err
        );
    }
    let listing = owned(&["-l", "-v"]);
    let calls = runner.argv();
    assert!(!calls.is_empty(), "the listing was never asked for");
    assert!(
        calls.iter().all(|call| *call == listing),
        "wsl.exe was run with {calls:?}"
    );
}

#[test]
fn a_distribution_that_will_not_answer_is_ruled_out() {
    let mute = Scripted::listing(ONE_DISTRO).failing(
        &["-d", "Ubuntu", "--exec", "uname", "-m"],
        WslError::Failed { code: Some(1) },
    );
    let err = check(&mute, "Ubuntu").expect_err("no answer");
    assert_eq!(
        WslError::Unsupported(Unsupported::NoAnswer {
            distro: "Ubuntu".to_string(),
            command: "uname",
        }),
        err
    );
    assert!(err.is_unsupported());

    let unknown = Scripted::listing(ONE_DISTRO)
        .answered(&["-d", "Ubuntu", "--exec", "uname", "-m"], "riscv64\n");
    assert!(
        check(&unknown, "Ubuntu")
            .expect_err("riscv64")
            .is_unsupported()
    );
}

#[test]
fn nothing_installed_is_an_empty_list_but_no_wsl_is_unavailable() {
    let none = Scripted::refused(WslError::Failed { code: Some(1) });
    assert_eq!(Vec::<Distro>::new(), list(&none).expect("no distributions"));
    let gone = Scripted::refused(WslError::Unavailable);
    assert!(list(&gone).expect_err("no wsl.exe").is_unavailable());
}

#[test]
fn an_ended_deadline_is_not_reported_as_an_empty_machine() {
    let stopped = Scripted::refused(WslError::Stopped);
    assert_eq!(WslError::Stopped, list(&stopped).expect_err("stopped"));
}

#[test]
fn the_exec_argv_puts_the_distribution_in_its_own_argument() {
    assert_eq!(
        vec!["-d", "Ubuntu", "--exec", "/bin/sh", "-c", "ls"],
        exec_args("Ubuntu", &["/bin/sh", "-c", "ls"])
    );
    // An empty program list is still a fixed argv, and a hostile name is one
    // argument rather than an option.
    assert_eq!(vec!["-d", "-l", "--exec"], exec_args("-l", &[]));
    assert_eq!(
        vec!["-d", "x; calc", "--exec"],
        exec_args("x; calc", &[])
            .into_iter()
            .take(3)
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_windows_path_is_recognized_by_its_shape() {
    for (path, wanted) in [
        (r"C:\Users", true),
        ("c:/x", true),
        ("Z:", true),
        (r"\\wsl.localhost\Ubuntu\x", true),
        (r"\\server\share", true),
        ("/mnt/c/x", false),
        ("/home/a:b", false),
        (r"relative\dir", false),
        (r"1:\x", false),
        ("", false),
        ("C", false),
        (r"\x", false),
        ("é:x", false),
    ] {
        assert_eq!(wanted, is_windows_path(path), "is_windows_path({path:?})");
    }
}

#[test]
fn captured_output_is_cut_at_the_bound_and_still_drained() {
    let payload = vec![b'x'; 4096];
    let mut cursor = std::io::Cursor::new(payload);
    let kept = read_capped(&mut cursor, 100);
    assert_eq!(100, kept.len());
    // The reader ran to the end rather than leaving the child blocked on a pipe.
    assert!(cursor.position() >= 4096);
    assert_eq!(0, read_capped(std::io::Cursor::new(Vec::new()), 100).len());
}

#[cfg(windows)]
#[test]
fn a_command_that_runs_and_fails_is_an_outcome_not_an_error() {
    // The bound and the exit code are the launcher's own claims, so they are
    // proven on a real child. `wsl.exe` is never one of them.
    let shell = std::env::var_os("ComSpec").expect("Windows ships ComSpec");
    let launcher = WslLauncher::at(shell);
    let failed = launcher
        .run(None, &["/c", "exit 3"])
        .expect("the child ran and answered");
    assert_eq!(3, failed.exit_code);
    assert!(failed.stderr.is_empty(), "stderr = {:?}", failed.stderr);

    let said = launcher.run(None, &["/c", "echo hi"]).expect("echo");
    assert_eq!(0, said.exit_code);
    assert!(
        decode(&said.stdout).trim_end().ends_with("hi"),
        "stdout = {:?}",
        String::from_utf8_lossy(&said.stdout)
    );

    let listing = launcher.stdout(&["/c", "exit 7"]).expect_err("non-zero");
    assert_eq!(WslError::Failed { code: Some(7) }, listing);
}

#[cfg(windows)]
#[test]
fn a_wsl_exe_that_is_not_there_is_a_typed_identity_and_not_a_panic() {
    let missing = std::path::Path::new(r"Z:\no-such-directory\wsl.exe");
    let launcher = WslLauncher::at(missing);
    assert!(
        launcher
            .stdout(&[])
            .expect_err("no wsl.exe")
            .is_unavailable()
    );
    assert!(
        launcher
            .run(None, &["-l", "-v"])
            .expect_err("no wsl.exe")
            .is_unavailable()
    );
}

#[cfg(not(windows))]
#[test]
fn the_non_windows_arm_is_a_typed_identity_and_not_a_panic() {
    // Go's `system_other.go` reports no system directory, so every arm is
    // `ErrUnavailable`. The path a caller hands in is never consulted.
    let launcher = WslLauncher::at("/definitely/not/here/wsl.exe");
    assert!(
        launcher
            .stdout(&[])
            .expect_err("not windows")
            .is_unavailable()
    );
    assert!(
        launcher
            .run(None, &["-l", "-v"])
            .expect_err("not windows")
            .is_unavailable()
    );
    assert_eq!(WslError::Unavailable, list(&launcher).expect_err("arm"));
    assert!(
        check(&launcher, "Ubuntu")
            .expect_err("arm")
            .is_unavailable()
    );
}
