//! Wave 48 CLI rows end to end: session query resolution and copy decisions,
//! the account flow, the doctor/report verb matrices, trust's provider
//! boundary, upgrade release selection, review/setup decisions, and the
//! exit-code matrix.
//!
//! Rows: CLI-023, CLI-024, CLI-030, CLI-037, CLI-038, CLI-040, CLI-043,
//! CLI-044, CLI-045, CLI-048, CLI-049.

use reasonix_cli::account::{
    AccountError, AccountPort, AccountUser, DeviceGrant, PollAction, PollResponse, login,
    next_poll, whoami,
};
use reasonix_cli::exit_codes::{
    AGENT_CHILD_REFUSED, LOGIN_CANCELLED, RunCompletion, UNTRUSTED_FOLDER,
};
use reasonix_cli::report_review_setup::{
    PendingReport, ReportAction, ReportRequest, ReviewDiff, SetupDecision, classify_review_diff,
    decide_setup, parse_report_args, render_report_list, render_report_preview,
    report_preview_only,
};
use reasonix_cli::session_copy::{
    CopyDecision, CopyError, NoticeStream, copy_notice_line, copy_plan, decide_copy,
};
use reasonix_cli::session_query::{
    SessionCandidate, SessionQueryError, picker_label, resolve_session_query,
};
use reasonix_cli::trust::{PendingProgram, TrustAnswers, TrustOptions, TrustState, plan_trust};
use reasonix_cli::upgrade::{
    REQUIRED_ASSETS, Release, ReleaseAsset, find_asset, is_stable_tag, platform_asset_name,
    release_has_complete_assets, verify_checksum,
};
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

// ---------------------------------------------------------------------------
// CLI-023: session query resolution.
// ---------------------------------------------------------------------------

fn candidate(path: &str, title: &str, preview: &str) -> SessionCandidate {
    SessionCandidate {
        path: path.to_owned(),
        branch_id: reasonix_cli::session_query::branch_id(path),
        custom_title: title.to_owned(),
        topic_title: String::new(),
        preview: preview.to_owned(),
        turns: 4,
        last_activity_minute: "2026-11-17 09:41".to_owned(),
        recovered: false,
    }
}

#[test]
fn session_query_resolves_exact_partial_machine_and_ambiguous() {
    let rows = vec![
        candidate("/s/abc-1.jsonl", "", "fix parser"),
        candidate("/s/def.jsonl", "ledger cleanup", ""),
    ];
    assert_eq!(
        resolve_session_query("abc-1", &rows, |_| None),
        Ok("/s/abc-1.jsonl".to_owned())
    );
    assert_eq!(
        resolve_session_query("ledger", &rows, |_| None),
        Ok("/s/def.jsonl".to_owned())
    );
    let machine = "session_0123456789abcdef0123456789abcdef";
    assert_eq!(
        resolve_session_query(machine, &rows, |_| Some(machine.to_owned())),
        Ok("/s/abc-1.jsonl".to_owned())
    );
    assert_eq!(
        resolve_session_query(machine, &rows, |_| None),
        Err(SessionQueryError::MachineIdentityUnavailable)
    );
    assert!(matches!(
        resolve_session_query("e", &rows, |_| None),
        Err(SessionQueryError::Ambiguous { .. })
    ));
    let err = resolve_session_query("nothing", &rows, |_| None).unwrap_err();
    assert_eq!(
        reasonix_cli::session_query::report_session_query_error(&err),
        "error: no session matches \"nothing\"\n"
    );
    assert!(picker_label(&rows[1]).contains("4 turns · ledger cleanup"));
}

// ---------------------------------------------------------------------------
// CLI-024: copy decisions and notice stream.
// ---------------------------------------------------------------------------

#[test]
fn session_copy_guard_plan_and_notice_stream() {
    assert_eq!(
        decide_copy("", false, true, "text", false, copy_plan(None, "", "")),
        Err(CopyError::RequiresSession)
    );
    let decision = decide_copy(
        "/s/a.jsonl",
        false,
        true,
        "text",
        false,
        copy_plan(Some("m"), "T", ""),
    )
    .unwrap();
    assert!(matches!(
        decision,
        CopyDecision::Copy {
            notice: NoticeStream::Stdout,
            ..
        }
    ));
    assert_eq!(
        copy_notice_line("/s/b.jsonl"),
        "continuing in a session copy: /s/b.jsonl\n"
    );
    assert_eq!(copy_plan(None, "", "").title, None);
}

// ---------------------------------------------------------------------------
// CLI-030: login/whoami flow and exit 130.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Port {
    token: String,
    wait: Option<Result<(String, Option<AccountUser>), AccountError>>,
    me: Option<Result<AccountUser, AccountError>>,
}

impl AccountPort for Port {
    fn current_token(&self) -> String {
        self.token.clone()
    }
    fn me(&mut self, _: &str) -> Result<AccountUser, AccountError> {
        self.me.clone().unwrap_or(Err(AccountError::Unauthorized))
    }
    fn start_device(&mut self) -> Result<DeviceGrant, AccountError> {
        Ok(DeviceGrant {
            device_code: "d".to_owned(),
            user_code: "CODE-1".to_owned(),
            verification_uri: "https://id.example/device".to_owned(),
            interval_seconds: 5,
            expires_in_seconds: 900,
        })
    }
    fn wait_for_approval(
        &mut self,
        _: &DeviceGrant,
    ) -> Result<(String, Option<AccountUser>), AccountError> {
        self.wait.clone().unwrap_or(Err(AccountError::Cancelled))
    }
    fn save_token(&mut self, _: &str) -> Result<String, AccountError> {
        Ok(String::new())
    }
    fn revoke_token(&mut self, _: &str) {}
    fn clear_token(&mut self) -> Result<(), AccountError> {
        Ok(())
    }
}

#[test]
fn login_cancel_exits_one_thirty_and_whoami_keeps_identity_apart() {
    let out = login(&[], &mut Port::default());
    assert_eq!(out.code, LOGIN_CANCELLED);
    assert!(!out.stdout.is_empty());
    assert_eq!(
        next_poll(PollResponse::SlowDown, 5),
        PollAction::RetryIn(10)
    );

    let mut port = Port {
        token: "t".to_owned(),
        me: Some(Err(AccountError::Unreachable("refused".to_owned()))),
        ..Port::default()
    };
    assert_eq!(
        whoami(&[], &mut port).stderr,
        "whoami: cannot reach the identity service: refused\n"
    );
}

// ---------------------------------------------------------------------------
// CLI-037: trust's provider boundary.
// ---------------------------------------------------------------------------

fn program(kind: &str, name: &str) -> PendingProgram {
    PendingProgram {
        kind: kind.to_owned(),
        name: name.to_owned(),
        detail: "detail".to_owned(),
        declaration: "hooks.x".to_owned(),
        files: Vec::new(),
        digest: "digest-1".to_owned(),
    }
}

#[test]
fn trust_withholds_provider_endpoints_unless_allowed() {
    let options = TrustOptions {
        yes: true,
        ..TrustOptions::default()
    };
    let plan = plan_trust(
        &options,
        "/w",
        true,
        TrustState::Undecided,
        vec![program("hook", "lint"), program("provider", "acme")],
        false,
        TrustAnswers::default(),
    );
    assert_eq!(plan.approve.len(), 1);
    assert_eq!(plan.held.len(), 1);
    assert!(plan.stdout.contains("Not approved: [provider] acme"));

    let allowed = plan_trust(
        &TrustOptions {
            yes: true,
            allow_providers: true,
            ..TrustOptions::default()
        },
        "/w",
        true,
        TrustState::Undecided,
        vec![program("provider", "acme")],
        false,
        TrustAnswers::default(),
    );
    assert_eq!(allowed.approve.len(), 1);
    assert!(allowed.held.is_empty());
}

// ---------------------------------------------------------------------------
// CLI-038: doctor verb matrix through dispatch.
// ---------------------------------------------------------------------------

#[test]
fn doctor_verb_matrix_flags_and_usage() {
    let quality = run(&["doctor", "quality"]);
    assert_eq!(quality.code, 2);
    assert_eq!(
        quality.stderr,
        "usage: reasonix doctor quality <branch-id-or-path> [--json]\n"
    );

    let timeout = run(&["doctor", "capabilities", "--timeout", "5s"]);
    assert_eq!(timeout.code, 2);
    assert_eq!(timeout.stderr, "error: --timeout requires --live\n");

    let help = run(&["doctor", "session", "--help"]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.starts_with("usage: reasonix doctor session"));

    let catalogs = run(&["doctor", "catalogs", "x"]);
    assert_eq!(catalogs.code, 2);
    assert_eq!(
        catalogs.stderr,
        "usage: reasonix doctor catalogs [--json]\n"
    );

    let repair = run(&["doctor", "repair", "x"]);
    assert_eq!(repair.code, 2);
    assert!(repair.stderr.starts_with("usage: reasonix doctor repair"));
}

// ---------------------------------------------------------------------------
// CLI-040: report verb matrix.
// ---------------------------------------------------------------------------

#[test]
fn report_verb_matrix_and_preview_only() {
    let owned = |raw: &[&str]| raw.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        parse_report_args(&owned(&["show", "abc"])),
        ReportRequest::Run(ReportAction::Show {
            id: "abc".to_owned()
        })
    );
    assert_eq!(
        parse_report_args(&owned(&["list", "x"])),
        ReportRequest::Usage
    );
    assert_eq!(
        parse_report_args(&owned(&["a", "b", "c"])),
        ReportRequest::Usage
    );
    assert_eq!(render_report_list(&[]), "No pending CLI crash reports.\n");
    let report = PendingReport {
        id: "r1".to_owned(),
        captured_at: "2026-11-17T09:41:00Z".to_owned(),
        ..PendingReport::default()
    };
    assert_eq!(
        render_report_preview(&report, "body"),
        "CLI crash report r1\nCaptured: 2026-11-17T09:41:00Z\n\nbody\n"
    );
    assert_eq!(
        report_preview_only("r1"),
        "\nPreview only. Run `reasonix report send r1` to send this report.\n"
    );
}

// ---------------------------------------------------------------------------
// CLI-043: upgrade syntax and asset compatibility.
// ---------------------------------------------------------------------------

fn asset(name: &str, tag: &str) -> ReleaseAsset {
    ReleaseAsset {
        name: name.to_owned(),
        size: 10,
        download_url: format!(
            "https://github.com/esengine/DeepSeek-Reasonix/releases/download/{tag}/{name}"
        ),
    }
}

#[test]
fn upgrade_asset_set_tag_shape_and_checksums() {
    assert!(is_stable_tag("v1.2.3"));
    assert!(!is_stable_tag("v01.2.3"));
    assert_eq!(
        platform_asset_name("windows", "arm64"),
        "reasonix-windows-arm64.zip"
    );
    let release = Release {
        tag_name: "v1.2.3".to_owned(),
        prerelease: false,
        assets: REQUIRED_ASSETS.iter().map(|n| asset(n, "v1.2.3")).collect(),
    };
    assert!(release_has_complete_assets(&release));
    assert!(find_asset(&release, "SHA256SUMS").is_some());
    let mut incomplete = release.clone();
    incomplete.assets.retain(|a| a.name != "SHA256SUMS");
    assert!(!release_has_complete_assets(&incomplete));
    assert_eq!(
        verify_checksum("abc", "SHA256SUMS", "abc  SHA256SUMS\n"),
        Ok(())
    );
    assert_eq!(
        verify_checksum("zzz", "SHA256SUMS", "abc  SHA256SUMS\n"),
        Err("SHA256 mismatch: got zzz, want abc".to_owned())
    );
}

// ---------------------------------------------------------------------------
// CLI-044 / CLI-045: review's empty diff and setup's overwrite refusal.
// ---------------------------------------------------------------------------

#[test]
fn review_empty_diff_is_success_and_setup_refuses_to_clobber() {
    assert_eq!(classify_review_diff(""), ReviewDiff::Empty);
    assert_eq!(
        classify_review_diff("+line"),
        ReviewDiff::Changes("+line".to_owned())
    );
    let out = run(&["review", "--bogus"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        decide_setup(true, false, "/w/reasonix.toml"),
        SetupDecision::Refused {
            message: "/w/reasonix.toml already exists; not overwriting".to_owned()
        }
    );
    assert_eq!(
        decide_setup(true, true, "/w/reasonix.toml"),
        SetupDecision::Proceed { interactive: true }
    );
}

// ---------------------------------------------------------------------------
// CLI-048 / CLI-049: exit matrix and DNS handling.
// ---------------------------------------------------------------------------

#[test]
fn exit_code_matrix_answers_four_seventy_seven_and_one_thirty() {
    assert_eq!(RunCompletion::Finished.exit_code(), 0);
    assert_eq!(RunCompletion::Failed.exit_code(), 1);
    assert_eq!(RunCompletion::UntrustedFolder.exit_code(), UNTRUSTED_FOLDER);
    assert_eq!(AGENT_CHILD_REFUSED, 77);
    assert_eq!(LOGIN_CANCELLED, 130);
    let env = CliEnv {
        agent_child: true,
        ..CliEnv::pipe()
    };
    let argv: Vec<String> = ["remote", "add", "host"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let out = reasonix_cli::dispatch(&argv, &info(), &env);
    assert_eq!(out.code, AGENT_CHILD_REFUSED);
}

#[test]
fn dns_bad_addresses_are_dropped_and_bare_ips_take_53() {
    use reasonix_cli::env::parse_dns_servers;
    assert_eq!(
        parse_dns_servers("1.1.1.1,::1,dns.example,[2001:db8::1]:5353,1.2.3.4:053"),
        vec![
            "1.1.1.1:53".to_owned(),
            "[::1]:53".to_owned(),
            "[2001:db8::1]:5353".to_owned(),
        ]
    );
}
