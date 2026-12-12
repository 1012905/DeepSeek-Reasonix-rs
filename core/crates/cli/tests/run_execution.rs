//! `reasonix run` one-shot execution: prompt resolution, the boot load, a real
//! turn over a fake wire, the completion classifier, and the fail-closed
//! approval posture. The fake provider is a loopback SSE server (the same seam
//! the session and assembly suites use); no model answers anything here.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use reasonix_cli::run_cmd::{self, RunOutcome, RunPaths, StdinText};
use reasonix_config::RootEnv;
use reasonix_session::hub::HubPaths;

/// One run's scratch tree: a home with no config, a workspace, and a state
/// root, all sealed inside a temp dir.
struct Scratch {
    _dir: TempDir,
    home: PathBuf,
    ws: PathBuf,
    state: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("scratch");
        let home = dir.path().join("home");
        let ws = dir.path().join("ws");
        let state = dir.path().join("state");
        for path in [&home, &ws, &state] {
            std::fs::create_dir_all(path).expect("scratch dir");
        }
        Self {
            _dir: dir,
            home,
            ws,
            state,
        }
    }

    fn paths(&self) -> RunPaths {
        RunPaths {
            cwd: self.ws.clone(),
            root_env: RootEnv::for_home(&self.home.to_string_lossy()),
            hub_paths: HubPaths {
                state_root: self.state.clone(),
            },
        }
    }

    fn write_config(&self, provider_base: &str) {
        std::fs::write(
            self.home.join("config.toml"),
            format!(
                "default_model = \"vendor/m\"\n\n[[providers]]\nname = \"vendor\"\nkind = \"openai\"\nbase_url = \"{provider_base}/v1\"\nmodel = \"m\"\n"
            ),
        )
        .expect("config");
    }
}

fn options(argv: &[&str]) -> run_cmd::RunOptions {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    run_cmd::options_from_args(&owned).expect("the matrix accepts this invocation")
}

fn execute(
    options: &run_cmd::RunOptions,
    stdin: StdinText<'_>,
    paths: &RunPaths,
) -> (RunOutcome, String) {
    let mut stderr = Vec::new();
    let outcome = run_cmd::run(options, stdin, paths, &mut stderr);
    (outcome, String::from_utf8_lossy(&stderr).into_owned())
}

fn chunked_sse(frames: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn text_frame(text: &str) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!(r#"{{"choices":[{{"delta":{{"content":"{escaped}"}}}}]}}"#)
}

fn tool_call_frame(index: usize, id: &str, name: &str, arguments: &str) -> String {
    let escaped = arguments.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"{{"choices":[{{"delta":{{"tool_calls":[{{"index":{index},"id":"{id}","function":{{"name":"{name}","arguments":"{escaped}"}}}}]}}}}]}}"#
    )
}

fn usage_frame(prompt: i64, completion: i64, finish: &str) -> String {
    format!(
        r#"{{"choices":[{{"delta":{{}},"finish_reason":"{finish}"}}],"usage":{{"prompt_tokens":{prompt},"completion_tokens":{completion},"total_tokens":{}}}}}"#,
        prompt + completion
    )
}

/// A loopback SSE server answering one provider request per body, on its own
/// thread and runtime (the run builds its own runtime, so a server inside it
/// would nest).
fn serve_responses(responses: Vec<Vec<u8>>) -> String {
    let (ready, bound) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("server runtime");
        runtime.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
            let addr = listener.local_addr().expect("addr");
            ready.send(format!("http://{addr}")).expect("announce");
            let mut queue = responses.into_iter();
            'connections: loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                loop {
                    let Some(response) = queue.next() else {
                        break 'connections;
                    };
                    let mut buf = vec![0u8; 65536];
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    if sock.write_all(&response).await.is_err() {
                        break;
                    }
                }
            }
        });
    });
    bound.recv().expect("server announces its address")
}

/// Nothing to run is a usage hint, exit 2, not an empty turn.
#[test]
fn an_empty_prompt_prints_the_usage_hint() {
    let scratch = Scratch::new();
    let (outcome, stderr) = execute(&options(&[]), StdinText::Tty, &scratch.paths());
    assert_eq!(outcome.code, 2);
    assert!(outcome.stdout.is_empty());
    assert_eq!(stderr, "usage: reasonix -p [--model NAME] <task>\n");
}

/// Whitespace-only piped stdin is no prompt either.
#[test]
fn a_blank_pipe_prints_the_usage_hint() {
    let scratch = Scratch::new();
    let (outcome, stderr) = execute(
        &options(&[]),
        StdinText::Piped("  \n\t\n"),
        &scratch.paths(),
    );
    assert_eq!(outcome.code, 2);
    assert_eq!(stderr, "usage: reasonix -p [--model NAME] <task>\n");
}

/// Piped stdin supplies the prompt when the argv carries none.
#[test]
fn a_piped_prompt_is_the_task() {
    let resolved =
        run_cmd::resolve_prompt(&[], StdinText::Piped("from the pipe\n")).expect("prompt");
    assert_eq!(resolved, "from the pipe");
    // The positionals win over the pipe.
    let resolved = run_cmd::resolve_prompt(
        &["from the argv".to_owned()],
        StdinText::Piped("from the pipe"),
    )
    .expect("prompt");
    assert_eq!(resolved, "from the argv");
}

/// `--dir` must name a directory; a missing one is a usage error.
#[test]
fn a_missing_dir_exits_two() {
    let scratch = Scratch::new();
    let (outcome, stderr) = execute(
        &options(&["--dir", "nope", "do it"]),
        StdinText::Tty,
        &scratch.paths(),
    );
    assert_eq!(outcome.code, 2);
    assert_eq!(stderr, "error: --dir \"nope\" is not a directory\n");
}

/// An empty home configures no provider: the runtime opens on the placeholder
/// and the turn is refused, exit 1 — never a fabricated answer.
#[test]
fn a_run_without_a_provider_exits_one() {
    let scratch = Scratch::new();
    let (outcome, stderr) = execute(&options(&["say hello"]), StdinText::Tty, &scratch.paths());
    assert_eq!(outcome.code, 1, "{stderr}");
    assert!(outcome.stdout.is_empty());
    assert!(
        stderr.contains("provider.none_configured"),
        "names the missing source: {stderr}"
    );
}

/// A real turn over the fake wire: the assistant text is the run's stdout and
/// the exit code is the classifier's success.
#[test]
fn a_turn_writes_the_assistant_text_to_stdout() {
    let scratch = Scratch::new();
    let base = serve_responses(vec![chunked_sse(&[
        text_frame("Hello from the fake wire."),
        usage_frame(9, 5, "stop"),
        "[DONE]".to_owned(),
    ])]);
    scratch.write_config(&base);

    let (outcome, stderr) = execute(&options(&["say hello"]), StdinText::Tty, &scratch.paths());
    assert_eq!(outcome.code, 0, "{stderr}");
    assert!(
        outcome.stdout.contains("Hello from the fake wire."),
        "stdout carries the assistant text: {:?} ({stderr})",
        outcome.stdout
    );
}

/// A write the ask posture cannot answer without a person fails closed at once,
/// names the tool, and writes nothing.
#[test]
fn a_write_that_needs_a_person_fails_fast_and_names_the_tool() {
    let scratch = Scratch::new();
    let target = scratch.ws.join("approved.txt");
    let args = format!(
        r#"{{"path":"{}","content":"approved"}}"#,
        target.to_string_lossy().replace('\\', "/")
    );
    let base = serve_responses(vec![
        chunked_sse(&[
            tool_call_frame(0, "call_1", "write_file", &args),
            usage_frame(10, 8, "tool_calls"),
            "[DONE]".to_owned(),
        ]),
        chunked_sse(&[
            text_frame("Done."),
            usage_frame(20, 5, "stop"),
            "[DONE]".to_owned(),
        ]),
    ]);
    scratch.write_config(&base);

    let started = std::time::Instant::now();
    let (outcome, stderr) = execute(
        &options(&["write the file"]),
        StdinText::Tty,
        &scratch.paths(),
    );
    assert_eq!(outcome.code, 1, "{stderr}");
    assert!(outcome.stdout.is_empty());
    assert!(
        stderr.contains("approval.needs_human") && stderr.contains("write_file"),
        "names the tool the gate asked about: {stderr}"
    );
    assert!(!target.exists(), "nothing ran before a person answered");
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "failed fast instead of waiting out the approval deadline"
    );
}

/// The same write under `--auto` runs: the captured scenario and the write
/// both land, and the run exits 0.
#[test]
fn an_auto_run_executes_the_write() {
    let scratch = Scratch::new();
    let target = scratch.ws.join("approved.txt");
    let args = format!(
        r#"{{"path":"{}","content":"approved"}}"#,
        target.to_string_lossy().replace('\\', "/")
    );
    let base = serve_responses(vec![
        chunked_sse(&[
            tool_call_frame(0, "call_1", "write_file", &args),
            usage_frame(10, 8, "tool_calls"),
            "[DONE]".to_owned(),
        ]),
        chunked_sse(&[
            text_frame("Done."),
            usage_frame(20, 5, "stop"),
            "[DONE]".to_owned(),
        ]),
    ]);
    scratch.write_config(&base);

    let (outcome, stderr) = execute(
        &options(&["--auto", "write the file"]),
        StdinText::Tty,
        &scratch.paths(),
    );
    assert_eq!(outcome.code, 0, "{stderr}");
    assert!(
        std::fs::read_to_string(&target).is_ok_and(|text| text == "approved"),
        "the auto posture let the write through: {stderr}"
    );
    assert!(outcome.stdout.contains("Done."), "{:?}", outcome.stdout);
}

/// The posture matrix the execution tests rely on: `-y` is auto, `dontAsk`
/// denies, `readOnly` only reads, `acceptEdits` pre-grants the writers.
#[test]
fn the_approval_posture_matrix_maps_every_alias() {
    use reasonix_agent::approval::mode;

    assert_eq!(options(&["x"]).approval.mode, mode::ASK);
    assert_eq!(options(&["-y", "x"]).approval.mode, mode::AUTO);
    assert_eq!(options(&["--yolo", "x"]).approval.mode, mode::YOLO);
    assert_eq!(
        options(&["--dangerously-skip-permissions", "x"])
            .approval
            .mode,
        mode::YOLO
    );
    assert_eq!(
        options(&["--permission-mode", "dontAsk", "x"])
            .approval
            .mode,
        mode::DONT_ASK
    );
    assert_eq!(
        options(&["--permission-mode", "read-only", "x"])
            .approval
            .mode,
        mode::READ_ONLY
    );
    let edits = options(&["--permission-mode", "acceptEdits", "x"]);
    assert_eq!(edits.approval.mode, mode::ASK);
    assert!(edits.approval.allow.contains(&"write_file"));
    assert!(edits.approval.allow.contains(&"edit_file"));
}

/// `--allowed-tools` (both spellings) accumulate into the session grants; the
/// matrix accepts them without a warning.
#[test]
fn the_allowed_tools_list_accumulates_both_spellings() {
    let accepted = options(&[
        "--allowed-tools",
        "Edit",
        "--allowedTools",
        "Bash(git *)",
        "x",
    ]);
    assert_eq!(accepted.allowed_tools, vec!["Edit", "Bash(git *)"]);
    assert!(accepted.warnings.is_empty(), "{:?}", accepted.warnings);
}

/// Accepted-but-unapplied inputs say so instead of passing silently.
#[test]
fn accepted_but_unwired_inputs_warn() {
    let warned = options(&[
        "--max-steps",
        "7",
        "--add-dir",
        "/tmp/other",
        "--preset",
        "delivery",
        "x",
    ]);
    assert_eq!(warned.warnings.len(), 3, "{:?}", warned.warnings);
    assert!(warned.warnings.iter().any(|w| w.contains("--max-steps")));
    assert!(warned.warnings.iter().any(|w| w.contains("--add-dir")));
    assert!(warned.warnings.iter().any(|w| w.contains("--preset")));

    let mut stderr = Vec::new();
    let scratch = Scratch::new();
    let outcome = run_cmd::run(&warned, StdinText::Tty, &scratch.paths(), &mut stderr);
    let stderr = String::from_utf8_lossy(&stderr);
    assert_eq!(outcome.code, 1, "{stderr}");
    assert!(stderr.starts_with("warning: "), "{stderr}");
    assert!(
        stderr.contains("--max-steps is accepted but not applied"),
        "{stderr}"
    );
}
