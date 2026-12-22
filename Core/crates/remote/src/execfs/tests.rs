//! The execfs behaviour suite.
//!
//! Every path literal below is a far-side POSIX path handed to a recorded
//! script; none of them is a host path, and nothing touches a local filesystem.
//! The assertions therefore mean the same thing on the Windows and the Linux
//! gates, and no test here is cfg-gated.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::*;
use crate::exec::{ExecResult, ScriptFuture, ScriptRequest};
use crate::volume::mode_of;

#[derive(Debug, Clone)]
pub struct Call {
    pub op: String,
    pub body: String,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub command_line: String,
}

/// Shares a recorded call log with a test after the runner is moved into the
/// file layer.
#[derive(Clone)]
pub struct Recorder(Arc<Mutex<Vec<Call>>>);

impl Recorder {
    pub fn all(&self) -> Vec<Call> {
        self.0.lock().unwrap().clone()
    }

    pub fn last(&self) -> Call {
        let all = self.all();
        all.into_iter().next_back().expect("a recorded script call")
    }

    pub fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
}

impl Default for FakeRunner {
    fn default() -> Self {
        Self::new()
    }
}

/// Records every script it is handed and replays canned answers, so the suite
/// never needs an SSH server. In the image of Go's `local`/`shortWrite` doubles.
pub struct FakeRunner {
    calls: Arc<Mutex<Vec<Call>>>,
    replies: Mutex<VecDeque<ExecResult>>,
    transport: Mutex<Vec<Option<ExecError>>>,
}

impl FakeRunner {
    pub fn new() -> Self {
        Self {
            calls: Arc::new(Mutex::new(Vec::new())),
            replies: Mutex::new(VecDeque::new()),
            transport: Mutex::new(Vec::new()),
        }
    }

    /// Queues one canned answer. A script run past the queue fails the test
    /// loudly instead of inventing a silent success.
    pub fn reply(self, result: ExecResult) -> Self {
        self.replies.lock().unwrap().push_back(result);
        self
    }

    pub fn fail_transport(self, error: ExecError) -> Self {
        self.transport.lock().unwrap().push(Some(error));
        self
    }

    pub fn recorder(&self) -> Recorder {
        Recorder(self.calls.clone())
    }
}

impl Runner for FakeRunner {
    fn script<'a>(&'a self, req: ScriptRequest<'a>) -> ScriptFuture<'a> {
        let recorded = Call {
            op: req.op.to_string(),
            body: req.body.to_string(),
            args: req.args.iter().map(|arg| arg.to_string()).collect(),
            stdin: req.stdin.map(<[u8]>::to_vec),
            command_line: command_line(req.body, req.args),
        };
        self.calls.lock().unwrap().push(recorded.clone());
        let transport = self.transport.lock().unwrap().pop().flatten();
        let reply = self.replies.lock().unwrap().pop_front();
        Box::pin(async move {
            if let Some(error) = transport {
                return Err(error);
            }
            match reply {
                Some(result) => Ok(result),
                None => panic!(
                    "the file layer ran a script nobody answered: {}",
                    recorded.op
                ),
            }
        })
    }
}

/// Builds the layer under test over a recording runner.
fn layer(runner: FakeRunner) -> (Execfs, Recorder) {
    let recorder = runner.recorder();
    (Execfs::new(Box::new(runner)), recorder)
}

fn answer(stdout: &[u8]) -> ExecResult {
    ExecResult {
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
        exit_code: 0,
    }
}

fn status(exit_code: i32, stdout: &[u8], stderr: &[u8]) -> ExecResult {
    ExecResult {
        stdout: stdout.to_vec(),
        stderr: stderr.to_vec(),
        exit_code,
    }
}

fn cancel() -> Cancel {
    Cancel::new()
}

/// Splits a command line the way a POSIX shell splits words: quotes group, a
/// backslash outside quotes escapes, unquoted IFS whitespace separates, and an
/// empty quoted run is still a word.
///
/// The point of judging quoting with a parser instead of a phrase check is that
/// the parser's verdict on these fixtures is settled by the shell grammar, not by
/// how this file spells anything. `oracle_cases_are_posix_facts` pins it.
pub fn posix_words(line: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            ' ' | '\t' | '\n' => {
                if started {
                    words.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            '\'' => {
                started = true;
                for inner in chars.by_ref() {
                    if inner == '\'' {
                        break;
                    }
                    current.push(inner);
                }
            }
            '"' => {
                started = true;
                while let Some(inner) = chars.next() {
                    match inner {
                        '"' => break,
                        // Inside double quotes only $, `, ", \ and a newline are
                        // special after a backslash; anything else keeps it.
                        '\\' => match chars.next() {
                            Some(next @ ('$' | '`' | '"' | '\\' | '\n')) => current.push(next),
                            Some(next) => {
                                current.push('\\');
                                current.push(next);
                            }
                            None => current.push('\\'),
                        },
                        _ => current.push(inner),
                    }
                }
            }
            // A trailing backslash outside quotes is undefined in POSIX; read it
            // literally so a malformed line cannot swallow the next fixture.
            '\\' => {
                started = true;
                match chars.next() {
                    Some('\n') | None => current.push('\\'),
                    Some(next) => current.push(next),
                }
            }
            other => {
                started = true;
                current.push(other);
            }
        }
    }
    if started {
        words.push(current);
    }
    words
}

#[test]
fn oracle_cases_are_posix_facts() {
    // Each row is the shell grammar's answer, computed by hand and not from
    // anything this file emits: the judge must not be able to agree with the
    // quoter because it was written from it.
    let cases: &[(&str, &[&str])] = &[
        ("", &[]),
        ("a", &["a"]),
        ("a b", &["a", "b"]),
        ("a  b", &["a", "b"]),
        (" a ", &["a"]),
        ("a\tb", &["a", "b"]),
        ("a\nb", &["a", "b"]),
        ("'a b'", &["a b"]),
        ("''", &[""]),
        ("' '", &[" "]),
        ("'a''b'", &["ab"]),
        ("x'y'z", &["xyz"]),
        // The whole word an embedded single quote becomes, exactly as the quoter
        // spells it: empty run, escaped quote, empty run.
        (r"''\'''", &["'"]),
        (r#""a b" c"#, &["a b", "c"]),
        (r#""a\"b""#, &["a\"b"]),
        (r"a\ b", &["a b"]),
        (r"'$id'", &["$id"]),
        ("'`id`'", &["`id`"]),
        (r"printf 'd%s\0' x", &[r"printf", r"d%s\0", r"x"]),
    ];
    for (line, want) in cases {
        let got = posix_words(line);
        assert_eq!(
            got.iter().map(String::as_str).collect::<Vec<_>>(),
            want.to_vec(),
            "splitting {line:?}"
        );
    }
}

#[tokio::test]
async fn no_operation_ever_puts_a_path_in_the_script_text() {
    // The security contract of the whole layer, asserted on what arrives at the
    // Runner for every operation the file layer has.
    let hostile = "/srv/it's $(touch /pwned)\n\";rm -rf /";
    let (fs, calls) = layer(
        FakeRunner::new()
            .reply(answer(b"1 81a4 2"))
            .reply(answer(b"body"))
            .reply(answer(b""))
            .reply(answer(b""))
            .reply(answer(b""))
            .reply(answer(b""))
            .reply(answer(b""))
            .reply(answer(b"/real"))
            .reply(answer(b"dn\0"))
            .reply(answer(b"bytes"))
            .reply(answer(b""))
            .reply(answer(b"")),
    );
    let c = cancel();
    fs.stat(hostile, &c).await.unwrap();
    fs.read_file(hostile, 16, &c).await.unwrap();
    fs.write_file_atomic(hostile, b"payload", FileMode::from_bits(0o600), &c)
        .await
        .unwrap();
    fs.mkdir_all(hostile, &c).await.unwrap();
    fs.mkdir_exclusive(hostile, &c).await.unwrap();
    fs.chmod(hostile, FileMode::from_bits(0o600), &c)
        .await
        .unwrap();
    fs.remove(hostile, true, &c).await.unwrap();
    fs.real_path(hostile, &c).await.unwrap();
    fs.list(hostile, &c).await.unwrap();
    let mut sink = Vec::new();
    fs.download(hostile, &mut sink, &c).await.unwrap();
    fs.upload_atomic(hostile, b"up", FileMode::from_bits(0o600), &c)
        .await
        .unwrap();
    fs.close(&c).await.unwrap();

    let bodies = [
        stat_script(),
        read_script(),
        write_script(),
        mkdir_all_script(),
        mkdir_script(),
        chmod_script(),
        remove_script(),
        real_path_script(),
        list_script(),
        download_script(),
        write_script(),
    ];
    let all = calls.all();
    assert_eq!(all.len(), bodies.len());
    for (call, body) in all.iter().zip(bodies.iter()) {
        // The script the far side runs is the module's own, byte for byte.
        assert_eq!(&call.body, body, "op {}", call.op);
        assert!(
            !call.body.contains(hostile),
            "the path reached the script text: {}",
            call.body
        );
        // It travels exactly once, as a positional argument.
        assert_eq!(
            call.args.iter().filter(|arg| arg == &hostile).count(),
            1,
            "op {}",
            call.op
        );
        // And after a shell splits the emitted line, it is still one word.
        let words = posix_words(&call.command_line);
        assert_eq!(words[0], "/bin/sh");
        assert_eq!(words[1], "-c");
        assert_eq!(&words[2], body, "op {}: the body split", call.op);
        assert_eq!(words[3], "sh");
        assert_eq!(
            words.iter().filter(|word| word == &hostile).count(),
            1,
            "op {}: the path did not survive as one word: {words:?}",
            call.op
        );
        assert_eq!(
            words.len(),
            4 + call.args.len(),
            "op {} shifted its arguments",
            call.op
        );
    }
}

#[test]
fn file_mode_decodes_the_raw_bits() {
    // Ported from Go execfs/filemode_test.go TestFileModeReadsTheRawBits, which
    // reads five of the format arms; the rest are pinned here because this
    // decoder claims all of them.
    let table: &[(u32, FileMode)] = &[
        (0o100644, FileMode::from_bits(0o644)),
        (0o040755, FileMode::DIR | FileMode::from_bits(0o755)),
        (0o120777, FileMode::SYMLINK | FileMode::from_bits(0o777)),
        (0o104755, FileMode::SETUID | FileMode::from_bits(0o755)),
        (
            0o041777,
            FileMode::DIR | FileMode::STICKY | FileMode::from_bits(0o777),
        ),
        (
            0o020600,
            FileMode::DEVICE | FileMode::CHAR_DEVICE | FileMode::from_bits(0o600),
        ),
        (0o010660, FileMode::NAMED_PIPE | FileMode::from_bits(0o660)),
        (0o140660, FileMode::SOCKET | FileMode::from_bits(0o660)),
        (0o060600, FileMode::DEVICE | FileMode::from_bits(0o600)),
        (
            0o021660,
            FileMode::DEVICE
                | FileMode::CHAR_DEVICE
                | FileMode::STICKY
                | FileMode::from_bits(0o660),
        ),
        (0o102644, FileMode::SETGID | FileMode::from_bits(0o644)),
        (0o000644, FileMode::from_bits(0o644)),
    ];
    for (raw, want) in table {
        assert_eq!(file_mode(*raw), *want, "raw {raw:o}");
    }
    assert!(file_mode(0o040755).is_dir());
    assert!(file_mode(0o120777).is_symlink());
    assert!(!file_mode(0o100644).is_dir());
}

#[tokio::test]
async fn stat_reads_size_mode_and_mtime() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"1024 81a4 1700000000\n")));
    let entry = fs.stat("/srv/state.json", &cancel()).await.unwrap();
    assert_eq!(entry.size, 1024);
    assert_eq!(entry.mode, FileMode::from_bits(0o644));
    assert_eq!(entry.mod_time, 1_700_000_000);
    assert_eq!(entry.name, "state.json");
    assert_eq!(entry.path, "/srv/state.json");
    assert!(!entry.is_dir);
    assert_eq!(calls.last().op, "stat /srv/state.json");

    let (fs, _) = layer(FakeRunner::new().reply(answer(b"4096 41ed 1")));
    let entry = fs.stat("/srv/", &cancel()).await.unwrap();
    assert!(entry.is_dir);
    assert_eq!(entry.name, "srv");
    assert_eq!(entry.mode, FileMode::DIR | FileMode::from_bits(0o755));
}

#[tokio::test]
async fn a_stat_that_does_not_answer_in_shape_is_not_a_zero_entry() {
    let (fs, _) = layer(FakeRunner::new().reply(answer(b"not-an-answer")));
    let error = fs.stat("/x", &cancel()).await.unwrap_err();
    assert!(
        matches!(error, ExecError::Unparsable { ref op, .. } if op == "stat /x"),
        "{error:?}"
    );
}

/// One row of the outcome table: the exit status the script answered with, what
/// it is called in the failure, and which identity the caller must see.
type Outcome = (i32, &'static str, fn(&ExecError) -> bool);

#[tokio::test]
async fn outcomes_the_caller_acts_on_each_carry_their_own_identity() {
    // Ported from Go execfs.go `failure`: five statuses, five answers.
    let cases: &[Outcome] = &[
        (EXIT_MISSING, "not found", |e| {
            matches!(e, ExecError::NotFound { .. })
        }),
        (EXIT_IS_DIR, "is a directory", |e| {
            matches!(e, ExecError::IsADirectory { .. })
        }),
        (EXIT_DENIED, "denied", |e| {
            matches!(e, ExecError::PermissionDenied { .. })
        }),
        (EXIT_TOO_LARGE, "too large", |e| {
            matches!(e, ExecError::TooLarge { .. })
        }),
        (7, "some tool's own words", |e| {
            matches!(e, ExecError::Failed { exit: 7, .. })
        }),
    ];
    for (code, name, is_want) in cases {
        let (fs, _) = layer(FakeRunner::new().reply(status(*code, b"tool", b"noise")));
        let error = fs.stat("/p", &cancel()).await.expect_err(name);
        assert!(is_want(&error), "{name}: got {error:?}");
        // The op travels, so a refusal names the file the user asked about.
        assert!(error.to_string().contains("stat /p"), "{name}");
    }
}

#[tokio::test]
async fn a_missing_tool_is_named_not_swallowed() {
    // Ported from Go TestAMissingToolIsNamedNotSwallowed: exit 46 and the tool's
    // name on stdout is what `needs` promises.
    let (fs, _) = layer(FakeRunner::new().reply(status(EXIT_TOOL_MISSING, b"stat", b"")));
    let error = fs.stat("/srv", &cancel()).await.unwrap_err();
    match error {
        ExecError::ToolMissing { tool, .. } => assert_eq!(tool, "stat"),
        other => panic!("got {other:?}, want ToolMissing naming stat"),
    }
}

#[test]
fn every_probe_body_checks_its_tools_first() {
    // The probe is the point of `needs`: a stripped userland answers with the
    // tool's name and status 46 instead of a shell's "not found" in stderr.
    for (name, body, tools) in [
        ("stat", stat_script(), "stat"),
        ("read", read_script(), "head"),
        ("download", download_script(), "stat head"),
        (
            "write",
            write_script(),
            "cat chmod mv rm wc dirname basename",
        ),
        ("mkdirall", mkdir_all_script(), "mkdir"),
        ("mkdir", mkdir_script(), "mkdir"),
        ("chmod", chmod_script(), "chmod"),
        ("remove", remove_script(), "rm rmdir"),
        ("realpath", real_path_script(), "readlink"),
    ] {
        assert!(
            body.starts_with(&format!(r##"for t in {tools}; do command -v "$t""##)),
            "{name} no longer probes {tools:?} first"
        );
        assert!(body.contains("exit 46"), "{name}");
    }
    // list execs nothing but shell builtins, so it is deliberately not probed.
    assert!(!list_script().starts_with("for t in"));
}

#[tokio::test]
async fn a_transport_failure_is_never_read_as_a_missing_file() {
    let (fs, _) = layer(FakeRunner::new().fail_transport(ExecError::Transport {
        op: "stat /x".to_string(),
        message: "connection reset".to_string(),
    }));
    let error = fs.stat("/x", &cancel()).await.unwrap_err();
    assert!(matches!(error, ExecError::Transport { .. }), "{error:?}");
}

#[tokio::test]
async fn a_cancelled_script_keeps_its_identity() {
    let (fs, _) = layer(FakeRunner::new().fail_transport(ExecError::Cancelled {
        op: "stat /x".to_string(),
    }));
    let error = fs.stat("/x", &cancel()).await.unwrap_err();
    assert!(matches!(error, ExecError::Cancelled { .. }), "{error:?}");
}

#[tokio::test]
async fn read_file_truncates_at_max_size_and_reports_the_kind() {
    // Go asks for maxSize+1 so a full file and a cut one differ by a byte.
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"abcdef")));
    let (data, truncated, kind) = fs.read_file("/x", 3, &cancel()).await.unwrap();
    assert_eq!(data, b"abc");
    assert!(truncated);
    assert_eq!(kind, Kind::Text);
    assert_eq!(calls.last().args, vec!["/x".to_string(), "4".to_string()]);
}

#[tokio::test]
async fn a_read_exactly_at_the_limit_is_not_truncated() {
    let (fs, _) = layer(FakeRunner::new().reply(answer(b"abcd")));
    let (data, truncated, _) = fs.read_file("/x", 4, &cancel()).await.unwrap();
    assert_eq!(data, b"abcd");
    assert!(!truncated);
}

#[tokio::test]
async fn binary_content_is_classified_on_the_bytes_that_arrive() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"ab\0cd")));
    let (data, truncated, kind) = fs.read_file("/x", 10, &cancel()).await.unwrap();
    assert_eq!(kind, Kind::Binary);
    assert_eq!(data, b"ab\0cd");
    assert!(!truncated);
    assert_eq!(calls.last().body, read_script());
}

#[tokio::test]
async fn a_zero_max_size_reads_the_default_cap() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"hi")));
    fs.read_file("/x", 0, &cancel()).await.unwrap();
    assert_eq!(
        calls.last().args[1],
        (DEFAULT_READ_CAP + 1).to_string(),
        "the default cap is no longer what bounds a preview read"
    );
}

#[tokio::test]
async fn reading_a_directory_is_its_own_answer() {
    let (fs, _) = layer(FakeRunner::new().reply(status(EXIT_IS_DIR, b"", b"")));
    let error = fs.read_file("/srv", 10, &cancel()).await.unwrap_err();
    assert!(matches!(error, ExecError::IsADirectory { .. }), "{error:?}");
}

#[tokio::test]
async fn download_writes_every_byte_at_the_cap_and_nothing_over_it() {
    // Ported from Go TestAFileOverTheTransferLimitIsRefusedByTypeBothWays.
    let body = vec![b'x'; 1024];
    let (fs, _) = layer(FakeRunner::new().reply(answer(&body)));
    let fs = fs.with_transfer_cap(1024);
    let mut sink = Vec::new();
    let written = fs.download("/big", &mut sink, &cancel()).await.unwrap();
    assert_eq!(written, 1024);
    assert_eq!(sink.len(), 1024);

    let (fs, _) = layer(FakeRunner::new().reply(status(EXIT_TOO_LARGE, b"", b"")));
    let fs = fs.with_transfer_cap(1024);
    let mut sink = Vec::new();
    let error = fs.download("/big", &mut sink, &cancel()).await.unwrap_err();
    assert!(
        matches!(error, ExecError::TooLarge { limit: 1024, .. }),
        "{error:?}"
    );
    assert!(sink.is_empty(), "a refused download still wrote bytes");
}

#[tokio::test]
async fn download_asks_the_far_side_for_exactly_the_cap() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")));
    let fs = fs.with_transfer_cap(1024);
    let mut sink = Vec::new();
    fs.download("/f", &mut sink, &cancel()).await.unwrap();
    assert_eq!(
        calls.last().args,
        vec!["/f".to_string(), "1024".to_string()]
    );
    assert_eq!(calls.last().body, download_script());
}

#[tokio::test]
async fn upload_over_the_cap_never_reaches_the_machine() {
    let (fs, calls) = layer(FakeRunner::new());
    let fs = fs.with_transfer_cap(1024);
    let data = vec![0u8; 1025];
    let error = fs
        .upload_atomic("/up", &data, FileMode::from_bits(0o600), &cancel())
        .await
        .unwrap_err();
    assert!(
        matches!(error, ExecError::TooLarge { limit: 1024, .. }),
        "{error:?}"
    );
    assert_eq!(calls.count(), 0, "a refused upload ran a script anyway");
}

#[tokio::test]
async fn upload_at_the_cap_is_written_and_counted() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")));
    let fs = fs.with_transfer_cap(1024);
    let data = vec![7u8; 1024];
    let written = fs
        .upload_atomic("/up", &data, FileMode::from_bits(0o600), &cancel())
        .await
        .unwrap();
    assert_eq!(written, 1024);
    assert_eq!(calls.last().stdin.as_deref(), Some(&data[..]));
    assert_eq!(calls.last().args[1], "600");
}

#[tokio::test]
async fn an_atomic_write_hands_the_script_path_mode_size_and_nonce() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")));
    let fs = fs.with_temp_nonce(|| "fixed".to_string());
    fs.write_file_atomic(
        "/dir/out",
        b"payload",
        FileMode::from_bits(0o644),
        &cancel(),
    )
    .await
    .unwrap();
    let call = calls.last();
    assert_eq!(
        call.args,
        vec![
            "/dir/out".to_string(),
            "644".to_string(),
            "7".to_string(),
            "fixed".to_string()
        ]
    );
    assert_eq!(call.body, write_script());
    // The temp name is built far-side from those four arguments: dir/base/nonce.
    assert!(
        call.body
            .contains(r##"t="$(dirname -- "$1")/.$(basename -- "$1").reasonix-tmp-$4""##),
        "the temp name is no longer the nonce this side controls"
    );
    assert!(call.body.contains("set -C"), "noclobber was dropped");
    assert!(call.body.contains("umask 077"));
}

#[tokio::test]
async fn the_temp_nonce_is_the_name_a_link_could_be_planted_at() {
    // Go's TestAWriteWillNotFollowALinkPlantedAtTheTempName overrides tempNonce
    // to a constant and plants a link; the same override is available here, and
    // the production default is a name nobody can guess.
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")));
    fs.write_file_atomic("/dir/out", b"x", FileMode::from_bits(0o600), &cancel())
        .await
        .unwrap();
    let nonce = calls.last().args[3].clone();
    assert_eq!(nonce.len(), 24, "{nonce:?}");
    assert!(nonce.chars().all(|c| c.is_ascii_hexdigit()), "{nonce:?}");
    assert!(
        calls.last().command_line.contains(&format!("'{nonce}'")),
        "the nonce is not passed as a positional argument"
    );

    let (other, other_calls) = layer(FakeRunner::new().reply(answer(b"")));
    other
        .write_file_atomic("/dir/out", b"x", FileMode::from_bits(0o600), &cancel())
        .await
        .unwrap();
    assert_ne!(nonce, other_calls.last().args[3]);
}

#[tokio::test]
async fn a_publish_that_fails_leaves_no_half_written_target() {
    // The far-side `mv` runs only after chmod and the byte count agree; if any of
    // it fails the script removes the temp and exits non-zero, and the file layer
    // reports the failure instead of a written file.
    let (fs, calls) = layer(FakeRunner::new().reply(status(1, b"", b"mv: cannot stat")));
    let error = fs
        .write_file_atomic("/dir/out", b"data", FileMode::from_bits(0o600), &cancel())
        .await
        .unwrap_err();
    assert!(
        matches!(error, ExecError::Failed { exit: 1, .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("mv: cannot stat"));
    let body = &calls.last().body;
    assert!(
        body.contains(r##"} || { rm -f -- "$t"; exit 1; }"##),
        "a failed publish no longer cleans the temp up"
    );
    assert!(
        body.contains(r##"[ "$(wc -c < "$t")" -eq "$3" ] && mv -f -- "$t" "$1""##),
        "the byte count no longer gates the publish"
    );
}

#[tokio::test]
async fn a_truncated_upload_is_not_published() {
    // Ported from Go TestATruncatedUploadIsNotPublished: the stream ended clean
    // with the tail missing, so the far-side byte count disagrees with $3.
    let (fs, calls) = layer(FakeRunner::new().reply(status(1, b"", b"")));
    let error = fs
        .write_file_atomic("/f", b"complete", FileMode::from_bits(0o600), &cancel())
        .await
        .unwrap_err();
    assert!(matches!(error, ExecError::Failed { .. }), "{error:?}");
    assert_eq!(calls.last().args[2], "8");
}

#[tokio::test]
async fn remove_says_recursive_in_the_second_argument_only() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")).reply(answer(b"")));
    fs.remove("/d", true, &cancel()).await.unwrap();
    fs.remove("/f", false, &cancel()).await.unwrap();
    let all = calls.all();
    assert_eq!(all[0].args, vec!["/d".to_string(), "1".to_string()]);
    assert_eq!(all[1].args, vec!["/f".to_string(), "0".to_string()]);
    assert_eq!(all[0].op, "remove /d");
    // A recursive removal is rm -rf; a plain one of a directory is rmdir, which
    // fails rather than deleting contents.
    assert!(all[0].body.contains(r##"exec rm -rf -- "$1""##));
    assert!(all[0].body.contains(r##"exec rmdir -- "$1""##));
    assert_eq!(all[0].body, remove_script());
}

#[tokio::test]
async fn chmod_sends_the_octal_mode_it_was_given() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")));
    fs.chmod("/f", FileMode::from_bits(0o750), &cancel())
        .await
        .unwrap();
    assert_eq!(calls.last().args, vec!["/f".to_string(), "750".to_string()]);
}

#[tokio::test]
async fn the_two_mkdirs_differ_only_in_dash_p() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"")).reply(answer(b"")));
    fs.mkdir_all("/a/b", &cancel()).await.unwrap();
    fs.mkdir_exclusive("/a/b", &cancel()).await.unwrap();
    let all = calls.all();
    assert!(all[0].body.contains(r##"exec mkdir -p -- "$1""##));
    assert!(!all[1].body.contains("mkdir -p"));
    assert!(all[1].body.contains(r##"exec mkdir -- "$1""##));
    assert_eq!(all[0].op, "mkdir /a/b");
}

#[tokio::test]
async fn real_path_trims_the_trailing_newline() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"/home/u/.reasonix\n")));
    assert_eq!(
        fs.real_path("~/.reasonix", &cancel()).await.unwrap(),
        "/home/u/.reasonix"
    );
    assert!(calls.last().body.contains("readlink -f"));
}

#[tokio::test]
async fn list_splits_the_nul_closed_records() {
    let (fs, calls) = layer(FakeRunner::new().reply(answer(b"dsub\0freadme.md\0f\0")));
    let entries = fs.list("/srv", &cancel()).await.unwrap();
    assert_eq!(entries.len(), 2, "a short record is not an entry");
    assert_eq!(entries[0].name, "sub");
    assert!(entries[0].is_dir);
    assert_eq!(entries[0].path, "/srv/sub");
    assert_eq!(entries[1].name, "readme.md");
    assert!(!entries[1].is_dir);
    assert_eq!(entries[1].path, "/srv/readme.md");
    assert_eq!(calls.last().body, list_script());
}

#[tokio::test]
async fn list_of_an_unreadable_directory_is_permission_not_empty() {
    let (fs, _) = layer(FakeRunner::new().reply(status(EXIT_DENIED, b"", b"")));
    let error = fs.list("/srv", &cancel()).await.unwrap_err();
    assert!(
        matches!(error, ExecError::PermissionDenied { .. }),
        "{error:?}"
    );
}

#[tokio::test]
async fn list_builds_paths_from_a_directory_with_a_trailing_slash() {
    let (fs, _) = layer(FakeRunner::new().reply(answer(b"da\0")));
    assert_eq!(fs.list("/srv/", &cancel()).await.unwrap()[0].path, "/srv/a");
    let (fs, _) = layer(FakeRunner::new().reply(answer(b"da\0")));
    assert_eq!(fs.list("/", &cancel()).await.unwrap()[0].path, "/a");
}

#[tokio::test]
async fn close_is_a_no_op_and_leaves_the_connection_to_its_owner() {
    let (fs, calls) = layer(FakeRunner::new());
    fs.close(&cancel()).await.unwrap();
    assert_eq!(calls.count(), 0);
}

#[tokio::test]
async fn the_exec_arm_says_so_through_the_contract() {
    let (fs, _) = layer(FakeRunner::new());
    assert_eq!(mode_of(&fs), Some(Mode::Exec));
    let dyn_layer: &dyn Volume = &fs;
    assert_eq!(dyn_layer.mode(), Some(Mode::Exec));
    let as_files: &dyn Files = &fs;
    assert_eq!(mode_of(as_files), Some(Mode::Exec));
}

/// One row of the script-wire table: the script's name, its builder, and the
/// exact bytes the reference hands to a far-side `/bin/sh`.
type ScriptWire = (&'static str, fn() -> String, &'static str);

/// Each script body, transcribed from the reference's execfs.go byte for byte:
/// a far-side /bin/sh reads these, so a reformatted string is a changed wire.
const SCRIPT_WIRE: &[ScriptWire] = &[
    (
        "stat",
        stat_script,
        r##"for t in stat; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
[ -e "$1" ] || exit 44
exec stat -L -c '%s %f %Y' -- "$1""##,
    ),
    (
        "read",
        read_script,
        r##"for t in head; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
[ -e "$1" ] || exit 44
[ -d "$1" ] && exit 45
exec head -c "$2" -- "$1""##,
    ),
    (
        "download",
        download_script,
        r##"for t in stat head; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
[ -e "$1" ] || exit 44
[ -d "$1" ] && exit 45
[ "$(stat -L -c %s -- "$1")" -le "$2" ] || exit 47
exec head -c "$2" -- "$1""##,
    ),
    (
        "write",
        write_script,
        r##"for t in cat chmod mv rm wc dirname basename; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
t="$(dirname -- "$1")/.$(basename -- "$1").reasonix-tmp-$4"
umask 077
set -C
exec 3> "$t" || exit 1
set +C
{ cat >&3 && exec 3>&- && chmod "$2" "$t" && [ "$(wc -c < "$t")" -eq "$3" ] && mv -f -- "$t" "$1"; } || { rm -f -- "$t"; exit 1; }"##,
    ),
    (
        "remove",
        remove_script,
        r##"for t in rm rmdir; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
[ -e "$1" ] || [ -L "$1" ] || exit 44
if [ -d "$1" ] && [ ! -L "$1" ]; then
  if [ "$2" = 1 ]; then exec rm -rf -- "$1"; else exec rmdir -- "$1"; fi
fi
exec rm -f -- "$1""##,
    ),
    (
        "real_path",
        real_path_script,
        r##"for t in readlink; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
case "$1" in
"~") p=$HOME ;;
"~/"*) p=$HOME/${1#"~/"} ;;
*) p=$1 ;;
esac
exec readlink -f -- "$p""##,
    ),
    (
        "chmod",
        chmod_script,
        r##"for t in chmod; do command -v "$t" >/dev/null 2>&1 || { printf %s "$t"; exit 46; }; done
[ -e "$1" ] || exit 44
exec chmod "$2" -- "$1""##,
    ),
    (
        "list",
        list_script,
        r##"[ -d "$1" ] || { [ -e "$1" ] && exit 45; exit 44; }
[ -r "$1" ] && [ -x "$1" ] || exit 48
cd -- "$1" || exit 1
for f in ./* ./.[!.]* ./..?*; do
  [ -e "$f" ] || [ -L "$f" ] || continue
  if [ -d "$f" ]; then printf 'd%s\0' "${f#./}"; else printf 'f%s\0' "${f#./}"; fi
done
exit 0"##,
    ),
];

#[test]
fn the_script_bodies_are_the_wire() {
    for (name, build, want) in SCRIPT_WIRE {
        assert_eq!(&build(), *want, "body of the {name} script");
    }
}

#[tokio::test]
async fn every_operation_is_reachable_through_the_trait_object() {
    // The contract is what bootstrap drives; the exec arm has to satisfy all of
    // it behind dyn Volume, not only through inherent methods.
    let replies = FakeRunner::new()
        .reply(answer(b"1 81a4 2"))
        .reply(answer(b"text"))
        .reply(answer(b""))
        .reply(answer(b""))
        .reply(answer(b""))
        .reply(answer(b""))
        .reply(answer(b""))
        .reply(answer(b"/r"))
        .reply(answer(b"dn\0"))
        .reply(answer(b"data"))
        .reply(answer(b""));
    let (fs, calls) = layer(replies);
    let dyn_layer: &dyn Volume = &fs;
    let c = cancel();
    dyn_layer.stat("/r", &c).await.unwrap();
    dyn_layer.read_file("/r", 8, &c).await.unwrap();
    dyn_layer
        .write_file_atomic("/r", b"x", FileMode::from_bits(0o600), &c)
        .await
        .unwrap();
    dyn_layer.mkdir_all("/r", &c).await.unwrap();
    dyn_layer.mkdir_exclusive("/r", &c).await.unwrap();
    dyn_layer
        .chmod("/r", FileMode::from_bits(0o600), &c)
        .await
        .unwrap();
    dyn_layer.remove("/r", false, &c).await.unwrap();
    assert_eq!(dyn_layer.real_path("/r", &c).await.unwrap(), "/r");
    assert_eq!(dyn_layer.list("/r", &c).await.unwrap().len(), 1);
    let mut sink = Vec::new();
    dyn_layer.download("/r", &mut sink, &c).await.unwrap();
    dyn_layer
        .upload_atomic("/r", b"y", FileMode::from_bits(0o600), &c)
        .await
        .unwrap();
    dyn_layer.close(&c).await.unwrap();
    assert_eq!(calls.count(), 11);
}
