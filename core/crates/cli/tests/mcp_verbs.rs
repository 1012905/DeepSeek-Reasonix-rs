//! The config-backed `mcp` verbs over a temp home and workspace: add writes
//! the owning source, remove clears it, import merges Claude servers without
//! disturbing `.mcp.json`, and list annotates each server's provenance
//! (CONFIG-027 CLI half).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use reasonix_cli::mcp::{McpAction, McpAddSpec, execute_with};
use reasonix_cli::text::MCP_USAGE;
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome, Route};
use reasonix_config::paths::DirEnv;
use reasonix_config::{Config, RootEnv};

fn dispatch(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|value| (*value).to_owned()).collect();
    reasonix_cli::dispatch(&owned, &BuildInfo::from_build(), &CliEnv::pipe())
}

fn execute(binding: &RootEnv, root: &Path, action: &McpAction) -> (String, String, i32) {
    execute_with(binding, root, action)
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    state: PathBuf,
    workspace: PathBuf,
    claude: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let state = dir.path().join("state");
        let workspace = dir.path().join("workspace");
        let claude = dir.path().join("claude");
        for path in [&home, &state, &workspace, &claude] {
            fs::create_dir_all(path).unwrap();
        }
        Self {
            _dir: dir,
            home,
            state,
            workspace,
            claude,
        }
    }

    /// A home pinned through `REASONIX_RS_HOME`, so the legacy and Claude
    /// sources resolve empty and the fixture cannot read the real profile.
    fn pinned(&self) -> RootEnv {
        let mut vars = BTreeMap::new();
        vars.insert(
            "REASONIX_RS_HOME".to_owned(),
            self.home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "REASONIX_RS_STATE_HOME".to_owned(),
            self.state.to_string_lossy().into_owned(),
        );
        RootEnv {
            env: DirEnv::with_vars(vars, self.workspace.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    /// No pinned Reasonix home: the Claude map stays reachable through
    /// `CLAUDE_CONFIG_DIR`, and every OS root still lands under the fixture.
    fn unpinned(&self) -> RootEnv {
        let mut vars = BTreeMap::new();
        vars.insert(
            "CLAUDE_CONFIG_DIR".to_owned(),
            self.claude.to_string_lossy().into_owned(),
        );
        vars.insert(
            "REASONIX_RS_STATE_HOME".to_owned(),
            self.state.to_string_lossy().into_owned(),
        );
        if cfg!(windows) {
            vars.insert(
                "USERPROFILE".to_owned(),
                self.home.to_string_lossy().into_owned(),
            );
            vars.insert(
                "APPDATA".to_owned(),
                self.home.join("appdata").to_string_lossy().into_owned(),
            );
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                self.home
                    .join("localappdata")
                    .to_string_lossy()
                    .into_owned(),
            );
        } else {
            vars.insert("HOME".to_owned(), self.home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                self.home.join("config").to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                self.home.join("cache").to_string_lossy().into_owned(),
            );
        }
        RootEnv {
            env: DirEnv::with_vars(vars, self.workspace.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        }
    }

    fn user_config(&self) -> PathBuf {
        self.pinned().user_config_path()
    }

    fn project_config(&self) -> PathBuf {
        self.workspace.join("reasonix.toml")
    }

    fn mcp_json(&self) -> PathBuf {
        self.workspace.join(".mcp.json")
    }

    fn claude_json(&self) -> PathBuf {
        self.claude.join(".claude.json")
    }
}

fn stdio(name: &str, command: &str, args: &[&str]) -> McpAddSpec {
    McpAddSpec {
        name: name.to_owned(),
        command: command.to_owned(),
        args: args.iter().map(|value| (*value).to_owned()).collect(),
        ..McpAddSpec::default()
    }
}

fn remote(name: &str, kind: &str, url: &str) -> McpAddSpec {
    McpAddSpec {
        name: name.to_owned(),
        kind: kind.to_owned(),
        url: url.to_owned(),
        ..McpAddSpec::default()
    }
}

#[test]
fn add_writes_a_stdio_entry_into_the_project_config() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();

    let (stdout, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Add(stdio("delta", "npx", &["-y", "delta-mcp"])),
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stderr.is_empty(), "stderr: {stderr}");
    assert!(stdout.contains("delta"), "stdout: {stdout}");

    let body = fs::read_to_string(fixture.project_config()).unwrap();
    assert!(body.contains("name = \"delta\""), "{body}");
    let cfg = Config::load(&[fixture.project_config()]).unwrap();
    let entry = cfg
        .plugins
        .iter()
        .find(|plugin| plugin.name == "delta")
        .expect("the added server reloads");
    assert_eq!(entry.command, "npx");
    assert_eq!(entry.args, vec!["-y".to_owned(), "delta-mcp".to_owned()]);
    assert_eq!(entry.transport(), "stdio");
}

#[test]
fn add_writes_a_remote_transport_that_survives_a_reload() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Add(remote("remote", "http", "https://remote.example/mcp")),
    );
    assert_eq!(code, 0, "stderr: {stderr}");

    let body = fs::read_to_string(fixture.project_config()).unwrap();
    assert!(body.contains("type = \"http\""), "{body}");
    assert!(
        body.contains("url = \"https://remote.example/mcp\""),
        "{body}"
    );
    let cfg = Config::load(&[fixture.project_config()]).unwrap();
    let entry = cfg
        .plugins
        .iter()
        .find(|plugin| plugin.name == "remote")
        .expect("the added remote server reloads");
    assert_eq!(entry.transport(), "http");
    assert_eq!(entry.url, "https://remote.example/mcp");
}

#[test]
fn add_updates_the_source_that_already_owns_the_name() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();
    fs::write(
        fixture.user_config(),
        "[[plugins]]\nname = \"alpha\"\ncommand = \"alpha-old\"\n",
    )
    .unwrap();

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Add(stdio("alpha", "alpha-new", &[])),
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(
        !fixture.project_config().exists(),
        "an owned user entry must not be duplicated into the project file"
    );

    let cfg = Config::load(&[fixture.user_config()]).unwrap();
    let entry = cfg
        .plugins
        .iter()
        .find(|plugin| plugin.name == "alpha")
        .expect("the user entry stays");
    assert_eq!(entry.command, "alpha-new");
}

#[test]
fn remove_clears_the_declaring_source_and_leaves_the_others() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();
    fs::write(
        fixture.user_config(),
        "[[plugins]]\nname = \"alpha\"\ncommand = \"alpha-mcp\"\n",
    )
    .unwrap();
    fs::write(
        fixture.project_config(),
        "[[plugins]]\nname = \"beta\"\ncommand = \"beta-mcp\"\n",
    )
    .unwrap();

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Remove {
            name: "beta".to_owned(),
        },
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let body = fs::read_to_string(fixture.project_config()).unwrap();
    assert!(!body.contains("beta"), "{body}");
    let user = fs::read_to_string(fixture.user_config()).unwrap();
    assert!(user.contains("alpha"), "{user}");
}

#[test]
fn remove_drops_only_the_target_from_mcp_json() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();
    fs::write(
        fixture.mcp_json(),
        r#"{
  "future_root": true,
  "mcpServers": {
    "keep": {"command": "keep-mcp", "unknown": 1},
    "drop": {"command": "drop-mcp"}
  }
}"#,
    )
    .unwrap();

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Remove {
            name: "drop".to_owned(),
        },
    );
    assert_eq!(code, 0, "stderr: {stderr}");
    let root: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(fixture.mcp_json()).unwrap()).unwrap();
    assert_eq!(root["future_root"], serde_json::Value::Bool(true));
    assert!(root["mcpServers"].get("drop").is_none());
    assert_eq!(root["mcpServers"]["keep"]["unknown"], serde_json::json!(1));
}

#[test]
fn remove_of_an_unknown_name_fails_closed() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Remove {
            name: "ghost".to_owned(),
        },
    );
    assert_eq!(code, 1);
    assert!(stderr.contains("ghost"), "stderr: {stderr}");
}

#[test]
fn import_merges_claude_servers_deduped_and_preserves_mcp_json_fields() {
    let fixture = Fixture::new();
    let binding = fixture.unpinned();
    fs::write(
        fixture.mcp_json(),
        r#"{
  "future_root": true,
  "mcpServers": {
    "keep": {"command": "keep-local", "unknown": 7},
    "shadow": {"command": "shadow-local"}
  }
}"#,
    )
    .unwrap();
    fs::write(
        fixture.project_config(),
        "[[plugins]]\nname = \"shadow\"\ncommand = \"shadow-declared\"\n",
    )
    .unwrap();
    fs::write(
        fixture.claude_json(),
        r#"{"mcpServers": {
  "keep": {"command": "keep-claude"},
  "fresh": {"command": "fresh-claude"},
  "shadow": {"command": "shadow-claude"}
}}"#,
    )
    .unwrap();

    let (stdout, stderr, code) = execute(&binding, &fixture.workspace, &McpAction::Import);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("Imported 1"), "stdout: {stdout}");
    assert!(stdout.contains("1 already configured"), "stdout: {stdout}");
    assert!(stdout.contains("\"shadow\""), "stdout: {stdout}");
    assert!(stdout.contains("project_config"), "stdout: {stdout}");

    let body = fs::read_to_string(fixture.mcp_json()).unwrap();
    let root: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(root["future_root"], serde_json::Value::Bool(true));
    assert_eq!(root["mcpServers"]["keep"]["command"], "keep-local");
    assert_eq!(root["mcpServers"]["keep"]["unknown"], serde_json::json!(7));
    assert_eq!(
        root["mcpServers"]["fresh"]["command"], "fresh-claude",
        "{body}"
    );
    assert_eq!(root["mcpServers"]["shadow"]["command"], "shadow-local");

    let (_, _, code) = execute(&binding, &fixture.workspace, &McpAction::Import);
    assert_eq!(code, 0);
    assert_eq!(
        body,
        fs::read_to_string(fixture.mcp_json()).unwrap(),
        "a second import is a no-op"
    );
}

#[test]
fn import_creates_mcp_json_from_a_claude_only_source() {
    let fixture = Fixture::new();
    let binding = fixture.unpinned();
    fs::write(
        fixture.claude_json(),
        r#"{"mcpServers":{"fresh":{"command":"fresh-claude"}}}"#,
    )
    .unwrap();

    let (stdout, stderr, code) = execute(&binding, &fixture.workspace, &McpAction::Import);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stdout.contains("Imported 1"), "stdout: {stdout}");

    let root: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(fixture.mcp_json()).unwrap()).unwrap();
    assert_eq!(root["mcpServers"]["fresh"]["command"], "fresh-claude");
}

#[test]
fn list_annotates_each_server_with_its_source() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();
    fs::write(
        fixture.user_config(),
        "[[plugins]]\nname = \"alpha\"\ncommand = \"alpha-mcp\"\n",
    )
    .unwrap();
    fs::write(
        fixture.project_config(),
        "[[plugins]]\nname = \"beta\"\ntype = \"http\"\nurl = \"https://beta.example\"\n",
    )
    .unwrap();
    fs::write(
        fixture.mcp_json(),
        r#"{"mcpServers":{"gamma":{"command":"gamma-mcp"}}}"#,
    )
    .unwrap();

    let (stdout, stderr, code) = execute(&binding, &fixture.workspace, &McpAction::List);
    assert_eq!(code, 0, "stderr: {stderr}");
    assert!(stderr.is_empty(), "stderr: {stderr}");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines[0], "NAME  SOURCE  TRANSPORT  TARGET");
    assert!(
        lines.contains(&"alpha  user_config  stdio  alpha-mcp"),
        "{stdout}"
    );
    assert!(
        lines.contains(&"beta  project_config  http  https://beta.example"),
        "{stdout}"
    );
    assert!(
        lines.contains(&"gamma  project_mcp_json  stdio  gamma-mcp"),
        "{stdout}"
    );
}

#[test]
fn list_without_servers_prints_the_empty_answer() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();

    let (stdout, stderr, code) = execute(&binding, &fixture.workspace, &McpAction::List);
    assert_eq!(code, 0);
    assert!(stderr.is_empty(), "stderr: {stderr}");
    assert_eq!(stdout, "No MCP servers configured.\n");
}

#[test]
fn add_parses_every_documented_form() {
    let cases: Vec<(&[&str], McpAddSpec)> = vec![
        (
            &["mcp", "add", "delta", "--", "npx", "-y", "delta-mcp"],
            stdio("delta", "npx", &["-y", "delta-mcp"]),
        ),
        (
            &["mcp", "add", "--", "filesystem-server", "--root", "."],
            stdio("filesystem-server", "filesystem-server", &["--root", "."]),
        ),
        (
            &["mcp", "add", "legacy", "npx", "-y", "pkg"],
            stdio("legacy", "npx", &["-y", "pkg"]),
        ),
        (
            &["mcp", "add", "https://example.com/mcp"],
            remote("example", "http", "https://example.com/mcp"),
        ),
        (
            &[
                "mcp",
                "add",
                "remote",
                "--http",
                "https://remote.example/mcp",
            ],
            remote("remote", "http", "https://remote.example/mcp"),
        ),
        (
            &["mcp", "add", "sse", "--sse", "https://sse.example/sse"],
            remote("sse", "sse", "https://sse.example/sse"),
        ),
    ];
    for (argv, expected) in cases {
        let out = dispatch(argv);
        match out.route {
            Route::Mcp {
                action: McpAction::Add(spec),
            } => assert_eq!(spec, expected, "{argv:?}"),
            other => panic!("{argv:?} did not parse to an add action: {other:?}"),
        }
        assert_eq!(out.code, 0, "{argv:?}: {}", out.stderr);
    }
}

#[test]
fn add_repeats_env_and_header_pairs() {
    let out = dispatch(&[
        "mcp",
        "add",
        "remote",
        "--http",
        "https://remote.example/mcp",
        "--header",
        "Authorization=Bearer x",
        "--env",
        "TOKEN=a=b",
    ]);
    match out.route {
        Route::Mcp {
            action: McpAction::Add(spec),
        } => {
            assert_eq!(
                spec.headers.get("Authorization").map(String::as_str),
                Some("Bearer x")
            );
            assert_eq!(spec.env.get("TOKEN").map(String::as_str), Some("a=b"));
        }
        other => panic!("unexpected route: {other:?}"),
    }
}

#[test]
fn add_rejects_bad_arguments_before_touching_a_file() {
    let fixture = Fixture::new();
    let cases: &[(&[&str], &str)] = &[
        (&["mcp", "add"], "mcp add: a command is required"),
        (
            &["mcp", "add", "only-name"],
            "mcp add: a command is required",
        ),
        (&["mcp", "add", "--http"], "mcp add: --http needs a URL"),
        (
            &["mcp", "add", "--env", "NOVALUE"],
            "mcp add: --env wants KEY=VALUE",
        ),
        (
            &[
                "mcp",
                "add",
                "both",
                "--http",
                "https://a.example",
                "--sse",
                "https://b.example",
            ],
            "mcp add: give one of --http, --sse, or a stdio command",
        ),
    ];
    for (argv, message) in cases {
        let out = dispatch(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        assert!(
            out.stderr.starts_with(&format!("error: {message}")),
            "{argv:?}: {}",
            out.stderr
        );
    }
    assert!(!fixture.project_config().exists());
}

#[test]
fn add_and_remove_refuse_a_package_owned_name() {
    let fixture = Fixture::new();
    let binding = fixture.pinned();
    let package_root = fixture.home.join("plugins").join("kit");
    fs::create_dir_all(&package_root).unwrap();
    let state = serde_json::json!({
        "version": 1,
        "plugins": [{
            "name": "kit",
            "root": package_root.to_string_lossy(),
            "version": "0.1.0",
            "enabled": true
        }]
    });
    fs::write(fixture.home.join("plugin-packages.json"), state.to_string()).unwrap();
    let manifest = serde_json::json!({
        "apiVersion": "reasonix.io/plugin/v2",
        "name": "kit",
        "version": "0.1.0",
        "contributes": {"mcpServers": {"owned": {"command": "owned-mcp"}}}
    });
    fs::write(
        package_root.join("reasonix-plugin.json"),
        manifest.to_string(),
    )
    .unwrap();

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Add(stdio("owned", "other", &[])),
    );
    assert_eq!(code, 1, "stderr: {stderr}");
    assert!(
        stderr.contains("managed by an installed plugin package"),
        "stderr: {stderr}"
    );
    assert!(!fixture.project_config().exists());

    let (_, stderr, code) = execute(
        &binding,
        &fixture.workspace,
        &McpAction::Remove {
            name: "owned".to_owned(),
        },
    );
    assert_eq!(code, 1, "stderr: {stderr}");
    assert!(
        stderr.contains("managed by an installed plugin package"),
        "stderr: {stderr}"
    );
}

#[test]
fn remove_requires_exactly_one_name() {
    for argv in [&["mcp", "remove"][..], &["mcp", "rm", "a", "b"][..]] {
        let out = dispatch(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        assert!(
            out.stderr.starts_with("error: mcp remove:"),
            "{argv:?}: {}",
            out.stderr
        );
    }
}

#[test]
fn every_subcommand_answers_help_with_usage() {
    for verb in ["list", "add", "remove", "import"] {
        let out = dispatch(&["mcp", verb, "--help"]);
        assert_eq!(out.stdout, format!("{MCP_USAGE}\n"), "{verb}");
        assert!(out.stderr.is_empty(), "{verb}: {}", out.stderr);
        assert_eq!(out.code, 0, "{verb}");
    }
}

#[test]
fn json_is_not_a_list_or_import_flag() {
    for argv in [
        &["mcp", "list", "--json"][..],
        &["mcp", "ls", "--json"][..],
        &["mcp", "import", "--json"][..],
    ] {
        let out = dispatch(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        let verb = if argv[1] == "ls" { "list" } else { argv[1] };
        assert_eq!(
            out.stderr,
            format!("mcp {verb}: unexpected argument \"--json\"\n"),
            "{argv:?}"
        );
    }
}
