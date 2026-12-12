//! `serve` / `web` frontend surface (CLI-025): the flags this build implements,
//! the typed refusals for the rest, and the `HostFrontend` handoff.

use std::path::PathBuf;
use std::sync::Mutex;

use reasonix_cli::{
    BuildInfo, CliEnv, CliOutcome, HostFrontend, Route, ServeAuth, ServeOptions, dispatch_with_host,
};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

fn serve_options(out: &CliOutcome) -> &ServeOptions {
    match &out.route {
        Route::Serve {
            options: Some(options),
            ..
        } => options,
        other => panic!("expected a runnable Serve route, got {other:?}"),
    }
}

#[test]
fn serve_defaults_to_the_documented_loopback_and_a_generated_token() {
    let out = run(&["serve"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let options = serve_options(&out);
    assert_eq!(options.addr, "127.0.0.1:8787");
    assert_eq!(
        options.auth,
        ServeAuth::Token {
            token: None,
            token_file: None
        }
    );
    assert_eq!(options.dir, std::env::current_dir().unwrap());
    assert_eq!(options.page, None);
    assert_eq!(options.port_file, None);
    assert_eq!(options.pid_file, None);
}

#[test]
fn serve_assembles_every_implemented_flag() {
    let out = run(&[
        "web",
        "--addr",
        "127.0.0.1:0",
        "--token",
        "wave21-token",
        "--dir",
        "workspace",
        "--page",
        "page",
        "--port-file",
        "serve.port",
        "--pid-file",
        "serve.pid",
        "--no-open",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let options = serve_options(&out);
    assert_eq!(options.addr, "127.0.0.1:0");
    assert_eq!(
        options.auth,
        ServeAuth::Token {
            token: Some("wave21-token".to_owned()),
            token_file: None,
        }
    );
    assert_eq!(options.dir, PathBuf::from("workspace"));
    assert_eq!(options.page, Some(PathBuf::from("page")));
    assert_eq!(options.port_file, Some(PathBuf::from("serve.port")));
    assert_eq!(options.pid_file, Some(PathBuf::from("serve.pid")));
}

#[test]
fn auth_none_is_honored_and_rejects_a_stray_token() {
    let out = run(&["serve", "--auth", "none"]);
    assert_eq!(serve_options(&out).auth, ServeAuth::None);

    for argv in [
        &["serve", "--auth", "none", "--token", "t"][..],
        &["serve", "--auth", "none", "--token-file", "t"][..],
    ] {
        let out = run(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        assert!(out.stderr.contains("requires --auth token"), "{argv:?}");
    }
}

#[test]
fn password_broker_and_the_unimplemented_surface_are_typed_refusals() {
    let cases: &[(&[&str], &str)] = &[
        (
            &["serve", "--auth", "password"],
            "password authentication is not implemented in this build",
        ),
        (
            &["serve", "--password", "x"],
            "--password is not implemented in this build",
        ),
        (
            &["serve", "--password-file", "x"],
            "--password-file is not implemented in this build",
        ),
        (
            &["serve", "--hash-password"],
            "--hash-password is not implemented in this build",
        ),
        (
            &["serve", "--model", "m"],
            "--model is not implemented in this build",
        ),
        (
            &["serve", "--profile", "p"],
            "--profile is not implemented in this build",
        ),
        (
            &["serve", "--preset", "p"],
            "--preset is not implemented in this build",
        ),
        (
            &["serve", "--agent-composition", "a"],
            "--agent-composition is not implemented in this build",
        ),
        (
            &["serve", "--max-steps", "3"],
            "--max-steps is not implemented in this build",
        ),
        (
            &["serve", "--provider-broker-file", "b"],
            "--provider-broker-file is not implemented in this build",
        ),
        (
            &["serve", "--provider-broker-token-file", "t"],
            "--provider-broker-token-file is not implemented in this build",
        ),
        (
            &["serve", "--allow-open-network"],
            "--allow-open-network is not implemented in this build",
        ),
        (
            &["serve", "--behind-proxy"],
            "--behind-proxy is not implemented in this build",
        ),
        (
            &["serve", "--public-url", "https://x"],
            "--public-url is not implemented in this build",
        ),
        (
            &["serve", "--open"],
            "--open is not implemented in this build",
        ),
        (
            &["serve", "--resume", "r"],
            "--resume is not implemented in this build",
        ),
        (
            &["serve", "--session-id", "s"],
            "--session-id is not implemented in this build",
        ),
    ];
    for (argv, message) in cases {
        let out = run(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        assert_eq!(out.stderr, format!("error: {message}\n"), "{argv:?}");
    }
}

#[test]
fn invalid_auth_addr_and_an_open_bind_are_refused_before_binding() {
    let auth = run(&["serve", "--auth", "bogus"]);
    assert_eq!(auth.code, 2);
    assert_eq!(
        auth.stderr,
        "error: invalid --auth bogus; want none or token\n"
    );

    let addr = run(&["serve", "--addr", "example.com:8787"]);
    assert_eq!(addr.code, 2);
    assert!(
        addr.stderr.contains("invalid --addr example.com:8787"),
        "{}",
        addr.stderr
    );

    let open = run(&["serve", "--auth", "none", "--addr", "0.0.0.0:0"]);
    assert_eq!(open.code, 2);
    assert!(
        open.stderr.contains("would let anyone on the network"),
        "{}",
        open.stderr
    );
}

struct FakeHost {
    seen: Mutex<Option<ServeOptions>>,
    code: i32,
}

impl HostFrontend for FakeHost {
    fn serve(&self, opts: ServeOptions) -> i32 {
        *self.seen.lock().unwrap() = Some(opts);
        self.code
    }
}

#[test]
fn a_host_frontend_receives_the_assembled_options_and_its_code_is_returned() {
    let host = FakeHost {
        seen: Mutex::new(None),
        code: 37,
    };
    let argv: Vec<String> = ["serve", "--addr", "127.0.0.1:0", "--token", "t"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let out = dispatch_with_host(&argv, &info(), &CliEnv::pipe(), Some(&host));
    assert_eq!(out.code, 37);
    let seen = host.seen.lock().unwrap().clone().expect("host saw options");
    assert_eq!(seen.addr, "127.0.0.1:0");
    assert_eq!(
        seen.auth,
        ServeAuth::Token {
            token: Some("t".to_owned()),
            token_file: None,
        }
    );
    assert!(matches!(
        out.route,
        Route::Serve {
            options: Some(_),
            ..
        }
    ));
}

#[test]
fn no_host_is_the_typed_refusal_and_exit_two() {
    let code = reasonix_cli::NoHost.serve(ServeOptions {
        addr: "127.0.0.1:0".to_owned(),
        auth: ServeAuth::None,
        dir: PathBuf::from("."),
        page: None,
        port_file: None,
        pid_file: None,
    });
    assert_eq!(code, 2);
}
