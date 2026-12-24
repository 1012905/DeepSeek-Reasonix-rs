//! `reasonix run` one-shot execution: prompt resolution, the boot load, a real
//! turn over a fake wire, the completion classifier, and the fail-closed
//! approval posture. The fake provider is a loopback SSE server (the same seam
//! the session and assembly suites use); no model answers anything here.

use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use reasonix_cli::run_cmd::{self, RunOutcome, RunPaths, StdinText};
use reasonix_config::RootEnv;
use reasonix_session::hub::HubPaths;
use reasonix_testkit::relay;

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

/// A loopback SSE relay answering one provider request per body, on its own
/// thread and runtime (the run builds its own runtime, so a server inside it
/// would nest).
fn serve_responses(responses: Vec<Vec<u8>>) -> String {
    relay::threaded(responses).base
}

/// One provider request, chunk-coded like the transport writes it: the parts
/// are separate `write` calls, not separate chunks.
fn framed_request(body: &[u8]) -> Vec<String> {
    let head = "POST /v1/chat/completions HTTP/1.1\r\nhost: 127.0.0.1\r\n\
                content-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n"
        .to_owned();
    let mut pieces = vec![head, format!("{:x}\r\n", body.len())];
    for part in body.chunks(body.len().div_ceil(3).max(1)) {
        pieces.push(String::from_utf8_lossy(part).into_owned());
    }
    pieces.push("\r\n".to_owned());
    pieces.push("0\r\n\r\n".to_owned());
    pieces
}

fn fixed_response(tag: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{tag}",
        tag.len()
    )
}

/// A request the client splits across writes must answer exactly once: the
/// harness frames the request, so queued responses track requests rather than
/// the number of reads the kernel happened to deliver.
#[test]
fn a_split_write_answers_one_queued_response() {
    let bodies: [&[u8]; 3] = [b"{\"n\":1}", b"{\"n\":2}", b"{\"n\":3}"];
    let tags = ["first", "second", "third"];
    let base = serve_responses(
        tags.iter()
            .map(|t| fixed_response(t).into_bytes())
            .collect(),
    );
    let addr = base.trim_start_matches("http://").to_owned();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("client runtime");
    runtime.block_on(async move {
        let mut got = vec![0u8; 128];
        for (body, tag) in bodies.into_iter().zip(tags) {
            // Every answer closes, so the next request is a fresh dial — the
            // queued response tracks the request, not the connection.
            let mut sock = TcpStream::connect(&addr).await.expect("connect");
            for (i, piece) in framed_request(body).iter().enumerate() {
                sock.write_all(piece.as_bytes()).await.expect("write piece");
                sock.flush().await.expect("flush piece");
                // The head lands alone across this gap, as it does on the real
                // transport, which writes the head before it streams the body.
                if i == 0 {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                }
            }
            let n = sock.read(&mut got).await.unwrap_or(0);
            // The relay answers every request with a declared close, so the
            // expected bytes are the queued body with that header rewritten in.
            let answer = relay::declare_close(fixed_response(tag).into_bytes());
            assert_eq!(
                String::from_utf8_lossy(&got[..n]).into_owned(),
                String::from_utf8_lossy(&answer).into_owned(),
                "the split request took exactly one queued response"
            );
        }
    });
}

/// The seam's framer recognises both body codings and stops at one request,
/// leaving a pipelined follow-on out of the count.
#[test]
fn request_framing_counts_bytes_not_reads() {
    use relay::request_len;
    let chunked = framed_request(b"{\"model\":\"m\"}").concat();
    let whole = chunked.as_bytes();
    assert_eq!(request_len(whole), Some(whole.len()));
    for cut in 0..whole.len() {
        assert_eq!(request_len(&whole[..cut]), None, "prefix of {cut} bytes");
    }
    let two = format!("{chunked}GET / HTTP/1.1\r\nhost: h\r\n\r\n");
    assert_eq!(request_len(two.as_bytes()), Some(chunked.len()));
    let plain = b"POST /v1 HTTP/1.1\r\ncontent-length: 4\r\n\r\nabcdEXTRA".as_slice();
    assert_eq!(request_len(plain), Some(plain.len() - 5));
    assert_eq!(
        request_len(b"POST /v1 HTTP/1.1\r\ncontent-length: 9\r\n\r\nabcd"),
        None
    );
    let head_only = b"GET / HTTP/1.1\r\nhost: h\r\n\r\n".as_slice();
    assert_eq!(request_len(head_only), Some(head_only.len()));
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

/// A folder beside the scratch tree, so the vet sees a root that is neither
/// inside the workspace nor under the state root.
fn side_folder() -> (TempDir, String) {
    let dir = tempfile::Builder::new()
        .prefix("extra-")
        .tempdir_in(".")
        .expect("side folder");
    let canonical = std::fs::canonicalize(dir.path())
        .unwrap_or_else(|_| dir.path().to_path_buf())
        .to_string_lossy()
        .into_owned();
    let real = canonical
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or(canonical);
    (dir, real)
}

/// CONFIG-027: the overlay the composition root applies to its load is the same
/// one a one-shot boots from — a package's skill root and MCP server reach the
/// config the turn is composed under, and an unreadable package warns rather
/// than stopping the run.
#[test]
fn the_installed_package_overlay_reaches_a_one_shot_boot() {
    let scratch = Scratch::new();
    let package = scratch.home.join("packages/alpha");
    std::fs::create_dir_all(&package).expect("package root");
    std::fs::write(
        package.join("reasonix-plugin.json"),
        "{\"apiVersion\":\"reasonix.io/plugin/v2\",\"name\":\"alpha\",\"version\":\"0.1.0\",\
         \"contributes\":{\"mcpServers\":{\"line_counter\":{\"type\":\"stdio\",\"command\":\"line-counter-mcp\"}},\"skills\":\"skills\"}}",
    )
    .expect("manifest");
    std::fs::create_dir_all(scratch.home.join("packages/broken")).expect("broken root");
    std::fs::write(
        scratch.home.join("plugin-packages.json"),
        format!(
            "{{\"version\":1,\"plugins\":[{},{{\"name\":\"broken\",\"root\":{},\"version\":\"1.0.0\",\"enabled\":true}}]}}",
            serde_json::json!({
                "name": "alpha",
                "root": package.to_string_lossy(),
                "version": "0.1.0",
                "enabled": true
            }),
            serde_json::json!(scratch.home.join("packages/broken").to_string_lossy()),
        ),
    )
    .expect("install state");

    let paths = scratch.paths();
    let root = scratch.ws.to_string_lossy().into_owned();
    let mut stderr = Vec::new();
    let config = run_cmd::boot_config(&options(&["x"]), &paths.root_env, &root, &mut stderr);
    let stderr = String::from_utf8_lossy(&stderr).into_owned();

    assert!(
        config
            .skills
            .paths
            .iter()
            .any(|path| path == &package.join("skills").to_string_lossy()),
        "the package skill root is in the booted config: {:?} / {stderr:?}",
        config.skills.paths
    );
    assert!(
        config
            .plugins
            .iter()
            .any(|plugin| plugin.name == "line_counter"),
        "the package MCP server is in the booted config: {:?}",
        config.plugins
    );
    assert!(
        stderr.contains("warning: ") && stderr.contains("broken"),
        "the unreadable package warns on the way through: {stderr}"
    );
}

/// HOST-091: the workspace grant a person saved through the desktop's roots
/// panel widens the write roots a CLI one-shot session actually runs under.
#[test]
fn a_saved_grant_widens_the_one_shot_write_roots() {
    let scratch = Scratch::new();
    let (_aside, parent) = side_folder();
    let extra = std::path::Path::new(&parent).join("shared");
    std::fs::create_dir(&extra).expect("granted folder");
    let granted = std::fs::canonicalize(&extra).expect("granted folder resolves");
    let granted = granted
        .to_string_lossy()
        .strip_prefix(r"\\?\")
        .map(str::to_owned)
        .unwrap_or_else(|| granted.to_string_lossy().into_owned());
    assert!(
        std::path::Path::new(&granted).is_absolute(),
        "the granted path is absolute on every OS: {granted}"
    );
    let paths = scratch.paths();
    let root = scratch.ws.to_string_lossy().into_owned();

    let mut stderr = Vec::new();
    let before =
        run_cmd::boot_spec(&options(&["x"]), &paths.root_env, &root, &mut stderr).allow_write_roots;
    assert!(
        !before.iter().any(|path| path == &granted),
        "the folder starts outside the write roots: {before:?}"
    );

    reasonix_config::project_grants::ProjectGrantStore::new(&scratch.home)
        .update(&root, |mut grant| {
            grant.allow_write.push(granted.clone());
            grant
        })
        .expect("grant saved");

    let mut stderr = Vec::new();
    let after =
        run_cmd::boot_spec(&options(&["x"]), &paths.root_env, &root, &mut stderr).allow_write_roots;
    assert!(
        after.iter().any(|path| path == &granted),
        "the saved grant widens the spec the runtime opens from: {after:?}"
    );
    assert_eq!(
        after
            .iter()
            .filter(|path| *path != &granted)
            .cloned()
            .collect::<Vec<_>>(),
        before,
        "the fold adds the granted root to the configured roots and changes no other"
    );
}

/// A grant whose stored root no longer resolves to itself widens nothing: the
/// fold runs the load-time vet, not a blind merge.
#[test]
fn a_grant_whose_root_moved_widens_nothing() {
    let scratch = Scratch::new();
    let (aside, parent) = side_folder();
    let extra = std::path::Path::new(&parent).join("gone");
    std::fs::create_dir(&extra).expect("granted folder");
    let granted = extra.to_string_lossy().into_owned();
    let paths = scratch.paths();
    let root = scratch.ws.to_string_lossy().into_owned();
    reasonix_config::project_grants::ProjectGrantStore::new(&scratch.home)
        .update(&root, |mut grant| {
            grant.allow_write.push(granted.clone());
            grant
        })
        .expect("grant saved");
    std::fs::remove_dir(&extra).expect("folder removed");

    let mut stderr = Vec::new();
    let spec = run_cmd::boot_spec(&options(&["x"]), &paths.root_env, &root, &mut stderr);
    assert!(
        !spec
            .allow_write_roots
            .iter()
            .any(|path| path == &granted || path.starts_with(&parent)),
        "a moved root is not a write root: {:?}",
        spec.allow_write_roots
    );
    drop(aside);
}
