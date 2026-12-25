//! The WSL connection arm: what a bind accepts, and the exact `wsl.exe` argument
//! vector every command is handed.
//!
//! Nothing runs a real distribution. The doubles answer the way `wsl.exe` does and
//! record the argv they were given, so a quoting or flag change reddens here.

use std::sync::{Arc, Mutex};

use reasonix_platform::wsl::{
    self, Distro, Unsupported, WslCommand, WslError, WslResult, WslRunner,
};
use reasonix_remote::error::ExecError;
use reasonix_remote::exec::Cancel;
use reasonix_remote::wslconn::{PathError, Untranslatable, WslConn};

/// The listing `wsl.exe` prints for a machine with two distributions.
const LISTING: &str = "NAME STATE VERSION\n* Ubuntu Running 2\n  Debian Stopped 1\n";

fn rows(args: &[&[&str]]) -> Vec<Vec<String>> {
    args.iter()
        .map(|row| row.iter().map(|arg| (*arg).to_string()).collect())
        .collect()
}

#[derive(Default)]
struct Recorder(Mutex<Vec<Vec<String>>>);

impl Recorder {
    fn push(&self, args: &[&str]) {
        self.0
            .lock()
            .unwrap()
            .push(args.iter().map(|arg| (*arg).to_string()).collect());
    }

    fn all(&self) -> Vec<Vec<String>> {
        self.0.lock().unwrap().clone()
    }
}

/// Answers `wsl.exe` from a table keyed on the whole argv; an argv nobody scripted
/// answers exit 1 rather than a silent success.
struct FakeCommand {
    recorder: Recorder,
    answers: Vec<(Vec<String>, WslResult)>,
}

impl FakeCommand {
    fn new(answers: Vec<(&[&str], WslResult)>) -> Self {
        Self {
            recorder: Recorder::default(),
            answers: answers
                .into_iter()
                .map(|(argv, res)| (argv.iter().map(|a| a.to_string()).collect(), res))
                .collect(),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.recorder.all()
    }
}

impl WslCommand for FakeCommand {
    fn run(&self, _stdin: Option<&[u8]>, args: &[&str]) -> Result<WslResult, WslError> {
        self.recorder.push(args);
        let asked: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        Ok(self
            .answers
            .iter()
            .find(|(argv, _)| *argv == asked)
            .map(|(_, res)| res.clone())
            .unwrap_or_else(|| status(1)))
    }
}

/// Answers the listing run and records it.
struct FakeList {
    recorder: Recorder,
    answer: Result<Vec<u8>, WslError>,
}

impl FakeList {
    fn listing(text: &str) -> Self {
        Self {
            recorder: Recorder::default(),
            answer: Ok(text.as_bytes().to_vec()),
        }
    }

    /// A `wsl.exe` answer that came back piped, so it is UTF-16LE.
    fn utf16(text: &str) -> Self {
        let mut bytes = Vec::new();
        for unit in std::iter::once(0xFEFFu16).chain(text.encode_utf16()) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        Self {
            recorder: Recorder::default(),
            answer: Ok(bytes),
        }
    }

    fn refused(err: WslError) -> Self {
        Self {
            recorder: Recorder::default(),
            answer: Err(err),
        }
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.recorder.all()
    }
}

impl WslRunner for FakeList {
    fn stdout(&self, args: &[&str]) -> Result<Vec<u8>, WslError> {
        self.recorder.push(args);
        self.answer.clone()
    }
}

fn output(text: &str) -> WslResult {
    WslResult {
        stdout: text.as_bytes().to_vec(),
        stderr: Vec::new(),
        exit_code: 0,
    }
}

fn status(code: i32) -> WslResult {
    WslResult {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit_code: code,
    }
}

/// A connection bound to Ubuntu, with `answers` in front of the command arm.
fn bound(answers: Vec<(&[&str], WslResult)>) -> (Arc<FakeCommand>, WslConn) {
    let list = FakeList::listing(LISTING);
    let command = Arc::new(FakeCommand::new(answers));
    let conn = WslConn::bind(&list, command.clone(), "Ubuntu").expect("bound to Ubuntu");
    (command, conn)
}

#[test]
fn a_bind_only_trusts_a_listed_generation_two_distribution() {
    let list = FakeList::listing(LISTING);
    let command = Arc::new(FakeCommand::new(Vec::new()));
    let conn = WslConn::bind(&list, command.clone(), "Ubuntu").expect("WSL2 is bindable");
    assert_eq!("Ubuntu", conn.distro().name);
    assert!(conn.distro().is_default);
    assert_eq!(2, conn.distro().version);
    // A name nobody listed, and one that is a wsl.exe option, are refused before
    // anything is run.
    for name in ["Windows", "--shutdown", "Ubuntu; calc", ""] {
        assert_eq!(
            WslError::NoDistro {
                name: name.to_string()
            },
            WslConn::bind(&list, command.clone(), name).expect_err("not listed"),
            "{name:?}"
        );
    }
    let err = WslConn::bind(&list, command.clone(), "Debian")
        .expect_err("WSL1 is not a machine the kernel runs on");
    assert_eq!(
        WslError::Unsupported(Unsupported::Generation {
            distro: "Debian".to_string(),
            version: 1,
        }),
        err
    );
    // One listing per bind attempt — the bind, four unlisted names, one WSL1 name —
    // and nothing else ever reached wsl.exe.
    assert_eq!(
        rows(&[
            &["-l", "-v"],
            &["-l", "-v"],
            &["-l", "-v"],
            &["-l", "-v"],
            &["-l", "-v"],
            &["-l", "-v"],
        ]),
        list.calls(),
        "bind asked for something besides the listing"
    );
    assert!(command.calls().is_empty(), "bind ran a command");
}

#[test]
fn a_listing_failure_binds_nothing() {
    // Go's `List` reads a bare non-zero exit as "none installed", so that one is
    // `a_machine_that_exits_non_zero_binds_nothing`; these two are the transport's
    // own answers and must reach the caller unchanged.
    for err in [WslError::Unavailable, WslError::Stopped] {
        let list = FakeList::refused(err.clone());
        let command = Arc::new(FakeCommand::new(Vec::new()));
        let got = WslConn::bind(&list, command, "Ubuntu").expect_err("no bind");
        assert_eq!(err, got, "{err:?} was rewritten");
    }
}

#[test]
fn exec_and_script_and_run_hand_wsl_exe_their_full_argv() {
    let (command, conn) = bound(vec![
        (
            &["-d", "Ubuntu", "--exec", "/bin/sh", "-c", "pwd"],
            output("/home/dev\n"),
        ),
        (
            &[
                "-d",
                "Ubuntu",
                "--exec",
                "/bin/sh",
                "-c",
                "echo \"$1\"",
                "sh",
                "a b",
            ],
            output("a b\n"),
        ),
        (&["-d", "Ubuntu", "--exec", "/bin/true"], status(0)),
    ]);

    let res = conn.exec("pwd").expect("the shell answered");
    assert_eq!("/home/dev\n", String::from_utf8_lossy(&res.stdout));
    assert_eq!(0, res.exit_code);

    let res = conn
        .script(None, "echo \"$1\"", &["a b"])
        .expect("the script answered");
    assert_eq!("a b\n", String::from_utf8_lossy(&res.stdout));

    conn.run(None, &["/bin/true"]).expect("the program ran");

    assert_eq!(
        rows(&[
            &["-d", "Ubuntu", "--exec", "/bin/sh", "-c", "pwd"],
            &[
                "-d",
                "Ubuntu",
                "--exec",
                "/bin/sh",
                "-c",
                "echo \"$1\"",
                "sh",
                "a b"
            ],
            &["-d", "Ubuntu", "--exec", "/bin/true"],
        ]),
        command.calls()
    );
}

#[test]
fn a_command_that_exits_non_zero_is_an_outcome_here_too() {
    let (_command, conn) = bound(vec![(
        &["-d", "Ubuntu", "--exec", "/bin/sh", "-c", "false"],
        status(1),
    )]);
    let res = conn.exec("false").expect("the command ran and lost");
    assert_eq!(1, res.exit_code);
    assert!(res.stdout.is_empty());
}

#[tokio::test]
async fn the_file_layer_is_the_same_command_arm_under_a_cancel() {
    // The execfs binding is real: the file layer runs through this connection, and
    // a caller that gave up is an identity rather than a hung child.
    let (_command, conn) = bound(Vec::new());
    let volume = WslConn::volume(Arc::new(conn));
    let cancel = Cancel::new();
    cancel.cancel();
    let err = volume
        .stat("/home/dev", &cancel)
        .await
        .expect_err("cancelled before it ran");
    assert!(
        matches!(err, ExecError::Cancelled { ref op } if op.starts_with("stat ")),
        "{err:?}"
    );
}

#[test]
fn a_translation_is_the_distributions_answer_or_a_refusal() {
    let (_command, conn) = bound(vec![
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-u", r"C:\work\app"],
            output("/mnt/c/work/app\n"),
        ),
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-u", r"C:\odd"],
            output(r"C:\odd\n"),
        ),
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-w", "/mnt/c/work"],
            output("C:\\work\r\n"),
        ),
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-w", "/home/dev"],
            output("\\\\wsl.localhost\\Ubuntu\\home\\dev\n"),
        ),
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-w", "/odd"],
            output("/odd\n"),
        ),
    ]);

    assert_eq!(
        "/mnt/c/work/app",
        conn.to_linux(r"C:\work\app").expect("mounted drive")
    );
    assert_eq!(
        r"C:\work",
        conn.to_windows("/mnt/c/work").expect("drive form")
    );
    assert_eq!(
        r"\\wsl.localhost\Ubuntu\home\dev",
        conn.to_windows("/home/dev").expect("share form")
    );
    for path in [r"Z:\none", r"C:\odd", "/home/dev", "rel", ""] {
        let err = conn.to_linux(path).expect_err("not translatable");
        assert!(
            matches!(err, PathError::Untranslatable { .. }),
            "to_linux({path:?}) = {err:?}"
        );
    }
    for path in ["/odd", "rel", r"C:\x"] {
        let err = conn.to_windows(path).expect_err("not translatable");
        assert!(
            matches!(err, PathError::Untranslatable { .. }),
            "to_windows({path:?}) = {err:?}"
        );
    }
}

#[test]
fn each_refusal_says_which_half_of_the_translation_failed() {
    let (_command, conn) = bound(vec![
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-u", r"Z:\none"],
            status(1),
        ),
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-u", r"C:\odd"],
            output(r"C:\odd\n"),
        ),
        (
            &["-d", "Ubuntu", "--exec", "wslpath", "-w", "/odd"],
            output("/odd\n"),
        ),
    ]);
    assert_eq!(
        Untranslatable::Refused,
        reason_of(&conn.to_linux(r"Z:\none").expect_err("unmounted drive"))
    );
    assert_eq!(
        Untranslatable::NotWindowsPath,
        reason_of(&conn.to_linux("/home/dev").expect_err("already linux"))
    );
    assert_eq!(
        Untranslatable::NoLinuxForm,
        reason_of(
            &conn
                .to_linux(r"C:\odd")
                .expect_err("answered a windows path")
        )
    );
    assert_eq!(
        Untranslatable::NotLinuxPath,
        reason_of(&conn.to_windows("rel").expect_err("relative"))
    );
    assert_eq!(
        Untranslatable::NoWindowsForm,
        reason_of(&conn.to_windows("/odd").expect_err("answered a linux path"))
    );
}

fn reason_of(err: &PathError) -> Untranslatable {
    match err {
        PathError::Untranslatable { reason, .. } => *reason,
        PathError::Wsl(wsl) => panic!("the call itself failed: {wsl:?}"),
    }
}

#[test]
fn the_distribution_is_asked_under_its_own_name_and_never_as_an_option() {
    let (command, conn) = bound(vec![(
        &["-d", "Ubuntu", "--exec", "wslpath", "-u", "C:\\"],
        output("/mnt/c\n"),
    )]);
    assert_eq!("/mnt/c", conn.to_linux("C:\\").expect("translated"));
    assert_eq!(1, command.calls().len());
}

#[test]
fn a_piped_listing_binds_the_same_way_a_utf8_one_does() {
    let list = FakeList::utf16(LISTING);
    let command = Arc::new(FakeCommand::new(Vec::new()));
    let conn = WslConn::bind(&list, command, "Ubuntu").expect("bound over UTF-16");
    assert_eq!(2, conn.distro().version);
    assert_eq!(
        vec![
            Distro {
                name: "Ubuntu".to_string(),
                is_default: true,
                version: 2,
            },
            Distro {
                name: "Debian".to_string(),
                is_default: false,
                version: 1,
            },
        ],
        wsl::list(&list).expect("the same two rows")
    );
}

#[test]
fn a_machine_that_exits_non_zero_binds_nothing() {
    // Nothing installed is an empty list, so a bind on it is `NoDistro`; no WSL at
    // all is `Unavailable`. The two are never read as one another.
    let none = FakeList::refused(WslError::Failed { code: Some(1) });
    let command = Arc::new(FakeCommand::new(Vec::new()));
    assert_eq!(
        WslError::NoDistro {
            name: "Ubuntu".to_string()
        },
        WslConn::bind(&none, command.clone(), "Ubuntu").expect_err("nothing installed")
    );
    assert!(command.calls().is_empty());
}
