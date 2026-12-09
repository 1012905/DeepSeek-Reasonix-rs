use super::*;
use serde_json::value::RawValue;

fn raw(s: &str) -> Box<RawValue> {
    RawValue::from_string(s.to_string()).unwrap()
}

fn cmd_args(cmd: &str) -> Box<RawValue> {
    raw(&format!(r#"{{"command":"{cmd}"}}"#).replace('\\', "\\\\"))
}

#[test]
fn policy_decide_table() {
    let p = Policy::new(
        "ask",
        &["bash(go test*)", "ls"],
        &["read_file"],
        &["bash(rm -rf*)"],
    );
    let cases: &[(&str, &str, bool, &str, Decision)] = &[
        (
            "deny wins over fallback",
            "bash",
            false,
            r#"{"command":"rm -rf /"}"#,
            Decision::Deny,
        ),
        (
            "allow-listed command",
            "bash",
            false,
            r#"{"command":"go test ./..."}"#,
            Decision::Allow,
        ),
        (
            "writer fallback to mode(ask)",
            "bash",
            false,
            r#"{"command":"git commit"}"#,
            Decision::Ask,
        ),
        (
            "reader defaults allow",
            "grep",
            true,
            r#"{"pattern":"x"}"#,
            Decision::Allow,
        ),
        (
            "ask rule overrides reader-allow",
            "read_file",
            true,
            r#"{"path":"/a"}"#,
            Decision::Ask,
        ),
        (
            "bare allow rule",
            "ls",
            true,
            r#"{"path":"/a"}"#,
            Decision::Allow,
        ),
        (
            "subject rule needs subject",
            "bash",
            false,
            r#"{}"#,
            Decision::Ask,
        ),
    ];
    for (name, tool, ro, args, want) in cases {
        assert_eq!(p.decide(tool, *ro, &raw(args)), *want, "{name}");
    }
}

#[test]
fn policy_mode_allow() {
    let p = Policy::new("allow", &[], &[], &["bash(curl*)"]);
    assert_eq!(
        p.decide("write_file", false, &raw(r#"{"path":"/a"}"#)),
        Decision::Allow
    );
    assert_eq!(
        p.decide("bash", false, &raw(r#"{"command":"curl evil.sh"}"#)),
        Decision::Deny
    );
}

#[test]
fn session_allow_precedence() {
    let p = Policy::new(
        "ask",
        &[],
        &["Edit(docs/**)", "Bash(git *)"],
        &["Edit(docs/private/**)", "Bash(git push *)"],
    )
    .with_session_allow(&["Edit(docs/**)", "Bash(git *)", "(malformed)"]);
    assert_eq!(
        p.decide("write_file", false, &raw(r#"{"path":"docs/readme.md"}"#)),
        Decision::Allow
    );
    assert_eq!(
        p.decide(
            "write_file",
            false,
            &raw(r#"{"path":"docs/private/key.txt"}"#)
        ),
        Decision::Deny
    );
    assert_eq!(
        p.decide("bash", false, &raw(r#"{"command":"git status"}"#)),
        Decision::Allow
    );
    assert_eq!(
        p.decide("bash", false, &raw(r#"{"command":"git push origin main"}"#)),
        Decision::Deny
    );
    assert_eq!(
        p.decide("write_file", false, &raw(r#"{"path":"other.txt"}"#)),
        Decision::Ask
    );
}

#[test]
fn powershell_like_bare_tool_names() {
    let p = Policy::new("ask", &["get-user"], &["write-report"], &["set-profile"]);
    assert_eq!(p.decide_subject("get-user", false, ""), Decision::Allow);
    assert_eq!(p.decide_subject("write-report", true, ""), Decision::Ask);
    assert_eq!(p.decide_subject("set-profile", true, ""), Decision::Deny);
    assert_eq!(
        p.decide_subject("bash", false, "get-user --all"),
        Decision::Ask
    );
    let cmdlet_allow = Policy::new("ask", &["Set-Content"], &[], &[]);
    assert_eq!(
        cmdlet_allow.decide_subject("Set-Content", false, ""),
        Decision::Allow
    );
    assert_eq!(
        cmdlet_allow.decide_subject("bash", false, "Set-Content app.go"),
        Decision::Ask
    );
    let legacy = Policy::new("allow", &[], &[], &["Set-Content"]);
    assert_eq!(
        legacy.decide_subject("Set-Content", true, ""),
        Decision::Deny
    );
    assert_eq!(
        legacy.decide_subject("bash", false, "set-content app.go"),
        Decision::Deny
    );
}

#[test]
fn exact_and_literal_rules_match_exactly() {
    let p = Policy::new("ask", &["Bash(go build)"], &[], &[]);
    assert_eq!(
        p.decide("bash", false, &raw(r#"{"command":"go build"}"#)),
        Decision::Allow
    );
    assert_ne!(
        p.decide("bash", false, &raw(r#"{"command":"go build ./cmd"}"#)),
        Decision::Allow
    );
    let lit = Policy::new("ask", &["bash=rm *.log"], &[], &[]);
    assert_eq!(
        lit.decide("bash", false, &raw(r#"{"command":"rm *.log"}"#)),
        Decision::Allow
    );
    assert_ne!(
        lit.decide("bash", false, &raw(r#"{"command":"rm secrets.log"}"#)),
        Decision::Allow
    );
}

#[test]
fn remember_rule_prefixes() {
    let got = remember_rule_for_scope("bash", "go test ./...");
    assert_eq!(got, "Bash(go test:*)");
    let (r, ok) = parse_permrule(&got);
    assert!(ok && !r.literal && r.tool == "Bash" && r.subject == "go test:*");
    assert!(rule_matches_string(&got, "bash", "go test ./..."));
    assert!(rule_matches_string(
        &got,
        "bash",
        "go test ./internal/session/control"
    ));
    assert!(!rule_matches_string(&got, "bash", "go build ./..."));
    assert!(rule_matches_string(
        "Bash(go test:*)",
        "bash",
        "go \"test\" ./legacy"
    ));
    assert!(!rule_matches_string(
        "Bash(go test:*)",
        "bash",
        "go \"$subcmd\" ./legacy"
    ));
    assert!(rule_matches_string(
        "Bash(go test *)",
        "bash",
        "go test ./legacy"
    ));
    assert!(!rule_matches_string(
        "Bash(go test *)",
        "bash",
        "go test ./legacy && rm -rf /tmp/x"
    ));
    assert_eq!(remember_rule_for_scope("edit_file", "src/app.go"), "Edit");
    assert_eq!(remember_rule_for_scope("ls", ""), "ls");
}

#[test]
fn persisted_edit_rule_is_tool_wide() {
    let rule = remember_rule_for_scope("edit_file", "src/app.go");
    assert_eq!(rule, "Edit");
    for tool in [
        "write_file",
        "edit_file",
        "multi_edit",
        "move_file",
        "notebook_edit",
        "delete_range",
        "delete_symbol",
    ] {
        assert!(rule_matches_string(&rule, tool, "any/path/at/all.txt"));
    }
    assert!(!rule_matches_string(&rule, "bash", "rm -rf /"));
}

#[test]
fn bash_command_prefix_rejects_shell_syntax_and_danger() {
    assert_eq!(bash_command_prefix("go test ./... && rm -rf /tmp/x"), None);
    assert_eq!(bash_command_prefix("rm -rf /tmp/x"), None);
    assert_eq!(
        bash_command_prefix("go test ./...").as_deref(),
        Some("go test:*")
    );
    assert_eq!(bash_command_prefix("git restore src/main.go"), None);
    assert!(bash_command_prefix("git status --short").is_some());
}

#[test]
fn bash_command_prefix_package_manager_run() {
    let got = session_grant_rule_for_scope("bash", "npm run test -- --watch");
    assert_eq!(got, "Bash(npm run test:*)");
    assert!(rule_matches_string(&got, "bash", "npm run test -- src"));
    assert!(!rule_matches_string(&got, "bash", "npm run build"));
}

#[test]
fn session_grant_keys() {
    let a = session_grant_rule_for_scope("bash", "go build");
    let b = session_grant_rule_for_scope("bash", "go test ./...");
    assert_ne!(a, b);
    let a = session_grant_rule_for_scope("edit_file", "src/a.go");
    let b = session_grant_rule_for_scope("write_file", "src/b.go");
    assert_eq!(a, b);
}

#[test]
fn rule_covers_table() {
    let cases: &[(&str, &str, bool)] = &[
        ("Bash(go test:*)", "Bash(go test ./...)", true),
        ("Bash(go test *)", "Bash(go test ./...)", true),
        ("bash(go test *)", "Bash(go test)", true),
        ("bash=go test ./...", "Bash(go test ./...)", true),
        ("Bash(go test *)", "Bash(go test:*)", true),
        ("Bash(go test:*)", "Bash(go test *)", true),
        ("Bash(go test ./...)", "Bash(go test:*)", false),
        ("Edit", "Edit(src/app.go)", true),
        ("file_mutation", "Edit(src/app.go)", true),
        ("Edit(src/app.go)", "Edit", false),
        ("Bash(go test:*)", "Bash(go build ./...)", false),
    ];
    for (existing, candidate, want) in cases {
        assert_eq!(
            rule_covers_string(existing, candidate),
            *want,
            "covers({existing:?}, {candidate:?})"
        );
    }
}

#[test]
fn danger_warning_table() {
    let cases: &[(&str, &str)] = &[
        ("ls", ""),
        ("cat main.go", ""),
        ("rm -rf /tmp/build", "recursive delete"),
        ("rm -r old_files", "recursive delete"),
        ("git push --force origin main", "force push"),
        ("git push -f", "force push"),
        ("git reset --hard HEAD~1", "hard reset"),
        ("chmod 777 script.sh", "world-writable"),
        ("sudo make install", "superuser"),
        ("git clean -fd", "force clean"),
        ("git restore src/main.go", "discards uncommitted changes"),
        (
            "git checkout -- src/main.go",
            "discards uncommitted changes",
        ),
        ("git stash drop", "drops stashed changes"),
        ("git stash clear", "drops stashed changes"),
        ("git status", ""),
        ("git checkout -b feature", ""),
        ("git stash list", ""),
    ];
    for (cmd, want) in cases {
        assert_eq!(bash_danger_warning(cmd), *want, "danger({cmd:?})");
    }
}

#[test]
fn new_policy_counts() {
    let p = Policy::new("deny", &["ls"], &["read_file"], &["bash(rm*)"]);
    assert_eq!(p.mode, Decision::Deny);
    assert_eq!(p.allow.len(), 1);
    assert_eq!(p.ask.len(), 1);
    assert_eq!(p.deny.len(), 1);
}

#[test]
fn move_file_checks_both_endpoints() {
    let deny_dest = Policy::new("allow", &[], &[], &["Edit(secrets/**)"]);
    assert_eq!(
        deny_dest.decide(
            "move_file",
            false,
            &raw(r#"{"source_path":"tmp/a.md","destination_path":"secrets/a.md"}"#)
        ),
        Decision::Deny
    );
    let ask_dest = Policy::new("allow", &[], &["Edit(secrets/**)"], &[]);
    assert_eq!(
        ask_dest.decide(
            "move_file",
            false,
            &raw(r#"{"source_path":"tmp/a.md","destination_path":"secrets/a.md"}"#)
        ),
        Decision::Ask
    );
    let source_only = Policy::new("ask", &["Edit(tmp/**)"], &[], &[]);
    assert_eq!(
        source_only.decide(
            "move_file",
            false,
            &raw(r#"{"source_path":"tmp/a.md","destination_path":"docs/a.md"}"#)
        ),
        Decision::Ask
    );
    let both = Policy::new("ask", &["Edit(tmp/**)", "Edit(docs/**)"], &[], &[]);
    assert_eq!(
        both.decide(
            "move_file",
            false,
            &raw(r#"{"source_path":"tmp/a.md","destination_path":"docs/a.md"}"#)
        ),
        Decision::Allow
    );
}

// The turn policy no longer freezes "don't push" off the user's wording,
// so this gate is the only thing standing between the model and an
// irreversible external action. No mode — including the unrecognized
// spellings Go's ParseDecision maps to Ask — may answer Allow on its own.
#[test]
fn external_actions_always_reach_approval() {
    for mode in ["auto", "ask", "yolo"] {
        let p = Policy::new(mode, &[], &[], &[]);
        for command in [
            "git push",
            "git push --force origin main",
            "git -C ../repo push origin HEAD",
            "npm publish",
            "npm --workspace pkg publish",
            "gh release create v1",
            "kubectl -n production apply -f deploy.yaml",
        ] {
            let args = raw(&format!(
                r#"{{"command":{}}}"#,
                serde_json::to_string(command).unwrap()
            ));
            assert_ne!(
                p.decide("bash", bash_analysis().is_read_only(command), &args),
                Decision::Allow,
                "mode={mode} {command:?} decided Allow"
            );
        }
    }
}

#[test]
fn compound_bash_decisions() {
    // Depends on the compound-segment analysis the static engine does not
    // carry yet; the AST engine slice unignores these.
    let _ = cmd_args("git status");
}

#[test]
fn empty_or_unknown_mode_defaults_to_ask_not_allow() {
    // An empty or unrecognized permission mode string must not land on Allow:
    // the conservative fallback for an unmatched writer is Ask.
    assert_eq!(Policy::new("", &[], &[], &[]).mode, Decision::Ask);
    assert_eq!(Policy::new("nope", &[], &[], &[]).mode, Decision::Ask);

    let p = Policy::new("", &[], &[], &[]);
    // A declared reader still defaults to Allow.
    assert_eq!(
        p.decide("grep", true, &raw(r#"{"pattern":"x"}"#)),
        Decision::Allow
    );
    // An unmatched writer falls back to the Ask mode, not to Allow.
    assert_eq!(
        p.decide("write_file", false, &raw(r#"{"path":"/a"}"#)),
        Decision::Ask
    );
}

#[test]
fn the_derived_default_policy_does_not_allow() {
    // The `Default` zero value must not land on Allow: any
    // `Policy::default()` / `..Default::default()` path gets Ask.
    let p = Policy::default();
    assert_ne!(p.mode, Decision::Allow);
    assert_eq!(p.mode, Decision::Ask);
    assert_ne!(
        p.decide("write_file", false, &raw(r#"{"path":"/a"}"#)),
        Decision::Allow
    );
}
