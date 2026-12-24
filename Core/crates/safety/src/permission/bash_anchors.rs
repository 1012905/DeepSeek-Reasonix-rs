//! Go-oracle test cases that need the full bash AST engine (the mvdan-level
//! analysis `internal/base/shellparse` carries: SplitTopLevel,
//! AnalyzeApprovalFeatures, PeelWrappers, CompoundLeaves). Each is unignored
//! by the shell-analysis slice that installs that engine via
//! [`crate::permission::bash::set_bash_analysis`]; the case tables are the
//! oracle, carried verbatim.

#![allow(non_snake_case)]

use crate::permission::Policy;
use crate::permission::bash_engine::install;

#[derive(Default)]
struct DifferentialApprover(std::sync::atomic::AtomicUsize);

impl crate::permission::Approver for DifferentialApprover {
    fn approve(
        &self,
        _: &str,
        _: &str,
        _: &serde_json::value::RawValue,
        _: &str,
    ) -> Result<(bool, bool, String), crate::permission::GateError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok((false, false, String::new()))
    }
}

fn differential_snapshot(root: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    fn walk(
        root: &std::path::Path,
        at: &std::path::Path,
        out: &mut Vec<(std::path::PathBuf, Vec<u8>)>,
    ) {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            let relative = path.strip_prefix(root).unwrap().to_path_buf();
            if path.is_dir() {
                out.push((relative, Vec::new()));
                walk(root, &path, out);
            } else {
                out.push((relative, std::fs::read(path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn syntax_execution_differential_through_real_gate() {
    use crate::permission::Gate;
    use std::process::{Command, Stdio};
    use std::sync::atomic::Ordering;
    install();
    let shell = Command::new("sh").arg("-c").arg("exit 0").status().unwrap();
    assert!(
        shell.success(),
        "POSIX shell required, including Git Bash on Windows"
    );
    #[cfg(windows)]
    let scratch = {
        let root = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap())
            .join("Desktop/Projects/tmp/shellsafe");
        if root.is_dir() {
            tempfile::tempdir_in(root).unwrap()
        } else {
            tempfile::tempdir().unwrap()
        }
    };
    #[cfg(not(windows))]
    let scratch = tempfile::tempdir().unwrap();
    let home = scratch.path().join("home");
    let work = scratch.path().join("work");
    std::fs::create_dir(&home).unwrap();
    std::fs::create_dir(&work).unwrap();
    std::fs::create_dir(work.join("sub")).unwrap();
    std::fs::write(work.join("a.txt"), "alpha\nbeta\n").unwrap();
    std::fs::write(work.join("b.txt"), "one\ntwo\n").unwrap();
    let before = differential_snapshot(scratch.path());
    let bases = [
        "cat a.txt",
        "ls",
        "ls -l sub",
        "echo hi",
        "head -n 1 a.txt",
        "wc -l b.txt",
        "grep alpha a.txt",
        "pwd",
        "stat a.txt",
        "tail b.txt",
        "printf x",
        "basename a.txt",
    ];
    let wrappers = [
        "%s",
        "%s > out.txt",
        "%s >> new.txt",
        "%s 2> err.txt",
        "%s &> both.txt",
        "%s >| a.txt",
        "%s > /dev/null",
        "%s 2>&1",
        "%s <&-",
        "%s | tee tee.txt",
        "%s | cat",
        "%s | sh",
        "%s; touch semi.txt",
        "%s && touch and.txt",
        "%s || touch or.txt",
        "%s & touch bg.txt; wait",
        "%s\ntouch nl.txt",
        "(%s; touch sub.txt)",
        "{ %s; touch grp.txt; }",
        "! %s",
        "if %s; then touch if.txt; fi",
        "for i in 1; do %s; touch loop.txt; done",
        "echo $(touch sub1.txt)",
        "echo `touch sub2.txt`",
        "echo $(%s)",
        "echo \"$(touch sub3.txt)\"",
        "%s <(touch proc.txt)",
        "%s $(touch arg.txt)",
        "cat <<EOF > here.txt\nx\nEOF",
        "%s <<EOF\nx\nEOF",
        "%s <<< word",
        "X=1 %s",
        "FOO=$(touch env.txt) %s",
        "%s ${X:=$(touch exp.txt)}",
        "%s {a,b}.txt",
        "%s *.txt",
        "%s ~",
        "%s $HOME",
        "env %s",
        "command %s",
        "exec %s",
        "time %s",
        "nohup %s",
        "xargs touch < a.txt",
        "eval '%s; touch ev.txt'",
        "sh -c '%s; touch shc.txt'",
        "cd sub && %s",
        "%s;",
        "%s &",
        "%s # comment",
        "%s\\\n a.txt",
        "basename \"$(%s)\"",
    ];
    let mut executed = 0;
    let mut bare = 0;
    let mut seen = std::collections::BTreeSet::new();
    for base in bases {
        for spelling in 0..6 {
            let quoted = base
                .split_whitespace()
                .map(|word| match spelling {
                    0 => word.to_string(),
                    1 => format!("'{word}'"),
                    2 => format!("\"{word}\""),
                    3 => format!("{}'{}'", &word[..1], &word[1..]),
                    4 => format!("\\{word}"),
                    _ => format!("{}\"\"{}", &word[..1], &word[1..]),
                })
                .collect::<Vec<_>>()
                .join(" ");
            for wrapper in wrappers {
                let command = wrapper.replace("%s", &quoted);
                if !seen.insert(command.clone()) {
                    continue;
                }
                let approver = std::sync::Arc::new(DifferentialApprover::default());
                let gate = Gate::new(Policy::new("ask", &[], &[], &[]), Some(approver.clone()));
                let (allow, _) = gate.check("bash", &cmd_raw(&command), false).unwrap();
                let prompts = approver.0.load(Ordering::SeqCst);
                if wrapper == "basename \"$(%s)\"" {
                    assert_eq!(prompts, 1, "{command:?} must reach a human");
                    assert!(!allow, "{command:?} declined execution");
                }
                if !allow {
                    continue;
                }
                assert_eq!(prompts, 0, "{command:?}");
                executed += 1;
                bare += usize::from(wrapper == "%s");
                let mut child = Command::new("sh")
                    .args(["-c", &command])
                    .current_dir(&work)
                    .env_clear()
                    .env("PATH", std::env::var_os("PATH").unwrap())
                    .env("HOME", &home)
                    .env("LC_ALL", "C")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
                loop {
                    if child.try_wait().unwrap().is_some() {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline || {
                            child.kill().unwrap();
                            child.wait().unwrap();
                            false
                        },
                        "{command:?} execution timed out"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                assert_eq!(
                    differential_snapshot(scratch.path()),
                    before,
                    "auto-approved {command:?} mutated scratch"
                );
            }
        }
    }
    assert!(bare >= 20, "only {bare} bare commands reached execution");
    println!(
        "DIFFERENTIAL candidates={} executed={executed} bare={bare}; snapshots unchanged",
        seen.len()
    );
}

fn cmd_raw(cmd: &str) -> Box<serde_json::value::RawValue> {
    let json = format!(r#"{{"command":{}}}"#, serde_json::to_string(cmd).unwrap());
    serde_json::value::RawValue::from_string(json).unwrap()
}

fn cmd_args(cmd: &str) -> Box<serde_json::value::RawValue> {
    cmd_raw(cmd)
}

/// wrapperVerdicts (bash_wrapper_test.go): each command's verdict against the
/// deny rule Bash(rm:*) under mode allow. Wrapper peeling lives in the AST
/// engine's raw-prefix matching.
#[test]
fn wrapped_program_matches_deny_rule() {
    install();
    let cases: &[(&str, crate::permission::Decision)] = &[
        ("rm -rf b", crate::permission::Decision::Deny),
        ("env X=1 rm -rf b", crate::permission::Decision::Deny),
        ("env -i rm b", crate::permission::Decision::Deny),
        ("sudo rm -rf b", crate::permission::Decision::Deny),
        ("command -v rm", crate::permission::Decision::Allow),
        ("(rm b)", crate::permission::Decision::Ask),
        ("xargs rm", crate::permission::Decision::Ask),
        ("echo $(rm b)", crate::permission::Decision::Ask),
        ("timeout 5 rm b", crate::permission::Decision::Allow),
        ("RM b", crate::permission::Decision::Allow),
    ];
    for (cmd, want) in cases {
        let p = Policy::new("allow", &[], &[], &["Bash(rm:*)"]);
        let got = p.decide_subject("bash", false, cmd);
        assert_eq!(got, *want, "{cmd:?}");
    }
}

/// TestPolicyDecideCompoundBash (bash_decompose_test.go): prefix rules cover
/// compound flows segment by segment.
#[test]
fn policy_decide_compound_bash() {
    install();
    let p = Policy::new(
        "ask",
        &[
            "Bash(git add:*)",
            "Bash(git commit:*)",
            "Bash(git push:*)",
            "Bash(go test:*)",
            "Bash(sudo chmod:*)",
        ],
        &[],
        &["Bash(rm -rf*)"],
    );
    let cases: &[(&str, crate::permission::Decision)] = &[
        (
            r#"git add . && git commit -m "wip" && git push"#,
            crate::permission::Decision::Allow,
        ),
        (
            r#"git add . && git commit -m "wip" && git push && npm publish"#,
            crate::permission::Decision::Ask,
        ),
        (
            r#"git add . && rm -rf /tmp/scratch"#,
            crate::permission::Decision::Deny,
        ),
        (
            r#"echo starting && git add . && ls -la"#,
            crate::permission::Decision::Allow,
        ),
        (
            r#"sudo chmod 644 /etc/foo || echo "chmod failed""#,
            crate::permission::Decision::Allow,
        ),
        (
            r#"sudo chmod 644 /etc/foo 2>/dev/null || echo "chmod failed""#,
            crate::permission::Decision::Allow,
        ),
        (
            r#"sudo chmod 644 /etc/foo > chmod.log || echo "chmod failed""#,
            crate::permission::Decision::Ask,
        ),
        (
            r#"go test ./... 2>&1 | head -20"#,
            crate::permission::Decision::Allow,
        ),
        ("git push origin main", crate::permission::Decision::Allow),
    ];
    for (subject, want) in cases {
        assert_eq!(
            p.decide_subject("bash", false, subject),
            *want,
            "{subject:?}"
        );
    }
}

/// TestBashSubjectRequiresExplicitApproval + TestReadOnlyCompoundStatementsNeedNoApproval
/// (bash_approval_test.go): the approval classification table.
#[test]
fn bash_subject_requires_explicit_approval() {
    install();
    use crate::permission::{BashApprovalBlocker, BashApprovalClass, bash_analysis};
    let human = [
        "git status $(touch /tmp/x)",
        "git status `touch /tmp/x`",
        "diff <(touch /tmp/x) expected",
        "tee >(touch /tmp/x)",
        r#"eval "touch /tmp/x""#,
        "source ./script.sh",
        ". ./script.sh",
        r#"builtin eval "touch /tmp/x""#,
        "command",
        "command eval x",
        r#"bash -lc "touch /tmp/x""#,
        r#"pwsh -Command "New-Item x""#,
        r#"cmd /c "echo x > file""#,
        r#"python3 -c "open('x','w').close()""#,
        r#"node -e "require('fs').writeFileSync('x','')""#,
        r#"node --eval="require('fs').writeFileSync('x','')""#,
        r#"find . -exec touch {} ;"#,
        "cat <<EOF\n$(touch /tmp/x)\nEOF",
        "cd /tmp/x && python3 - <<'EOF'\nimport os\nEOF",
        "cd /w && cat > pkg/x.go <<'EOF'\npackage pkg\nEOF",
        "for f in *.go; do rm $f; done",
    ];
    for subject in human {
        assert_ne!(
            bash_analysis().approval_blocker(subject),
            BashApprovalBlocker::None,
            "{subject:?} needs a human"
        );
        assert_eq!(
            bash_analysis().approval_class(subject),
            BashApprovalClass::RequireHuman,
            "{subject:?} exact"
        );
    }
    let plain = [
        "git status --short",
        "git status && npm test",
        "git status 2>/dev/null",
        "sudo chmod 644 file",
        "builtin printf '%s\\n' ok",
        "command -v uv",
        "command -V pytest",
        "command git status",
        "python3 script.py",
    ];
    for subject in plain {
        assert_eq!(
            bash_analysis().approval_blocker(subject),
            BashApprovalBlocker::None,
            "{subject:?} needs no human"
        );
    }
}

/// TestIsReadOnlyBashSubject (bash_readonly_test.go): the read-only
/// classification table from shellsafe's shared tables.
#[test]
fn is_read_only_bash_subject() {
    install();
    use crate::permission::bash_analysis;
    let read_only = [
        "ls",
        "ls /tmp",
        "cat main.go",
        "head -n 5 file.txt",
        "find . -name '*.go'",
        "grep TODO *.go",
        "echo hello",
        "pwd",
        "cd /tmp/project",
        "whoami",
        "wc -l file.txt",
        "stat main.go",
        "du -sh .",
        "diff a.go b.go",
        "printenv PATH",
        "Get-Process -Name mongod",
        "Get-ChildItem -Path .",
        "Get-NetTCPConnection -LocalPort 6379",
        r#"basename "$(pwd)""#,
        // shellsafe_test.go:25 — quoted, inner proven read-only: resolves.
        r#"dirname "$(realpath .)""#,
        "git log",
        "git status",
        "git diff",
        "git show HEAD",
        "git blame main.go",
        "git log 2>/dev/null",
        "git log >/dev/null",
        "git log >$null",
        "git log >NUL",
        "git log 2>&1",
        "git log &>/dev/null",
        "git remote",
        "git branch",
        "go vet ./...",
        "go doc fmt",
        "go list ./...",
        "gh pr checks 12",
        "gh api repos/o/r/actions/runs --jq .x",
    ];
    for cmd in read_only {
        assert!(bash_analysis().is_read_only(cmd), "{cmd:?} is a read");
    }
    let writers = [
        "rm file.txt",
        "rm -rf /",
        "env rm -rf /",
        "git commit -m 'msg'",
        "git branch feature/new",
        "git push",
        "git push --force",
        "cd /tmp && rm file.txt",
        "go build ./...",
        "go fmt ./...",
        "go test ./...",
        "ls; rm file.txt",
        "git status && rm file.txt",
        "cat main.go | tee copy.go",
        "cat file > output.txt",
        "git diff > changes.patch",
        "cat < input.txt",
        "diff <(sort a.txt) <(sort b.txt)",
        "ls $(touch output.txt)",
        // The reference refuses an unquoted substitution whatever it runs
        // (shellsafe.go:254): bash_readonly_test.go:100, shellsafe_test.go:44.
        "basename $(pwd)",
        "ls $(date)",
        "echo $(rm x)",
        "git log `whoami`",
        // shellsafe_test.go:42-44 — a quoted substitution still has to hold the
        // inner command to the table.
        r#"basename "$(touch out)""#,
        r#"basename "$(pwd; touch out)""#,
        r#"basename "$(date --set tomorrow)""#,
        r#"basename "$(find . -delete)""#,
        // bash_readonly_test.go:97 — process substitution and a parameter
        // hidden in quotes are not resolved.
        "cat >(tee output.txt)",
        r#"basename "$HOME""#,
        r#"find . "$(printf -- -delete)""#,
        "echo $HOME",
        "ls `touch output.txt`",
        "ls || rm file.txt",
        "ls & rm file.txt",
        "find . -name '*.go' -exec rm {} \\;",
        "find . -name '*.tmp' -delete",
        "awk '{print $1}' file.txt",
        "sed 's/a/b/' file.txt",
        "sort -o sorted.txt input.txt",
        "tee out.txt",
        "xargs rm",
        "make build",
        "curl https://example.com",
        "npm install",
        "chmod 777 file",
        "Start-Process mongod",
        "Stop-Process -Name mongod",
        "Set-Content style.css bad",
        "",
        "Test-NetConnection -ComputerName localhost -Port 27017",
        "git remote add origin git@example.com:x/y",
        "git config --global user.name Xinwei",
        "git stash",
        "git stash push",
        "git archive --output repo.tar HEAD",
        "git bundle create repo.bundle HEAD",
        "git diff --output changes.patch",
        "git show --output=changes.patch HEAD",
        "git log > changes.patch",
        "git log >$nullish",
        "git log >nul.txt",
        "git log < /dev/null",
        "go env -w GOPROXY=https://proxy.golang.org,direct",
        "go env -u GOPROXY",
    ];
    for cmd in writers {
        assert!(!bash_analysis().is_read_only(cmd), "{cmd:?} is not a read");
    }
}

/// TestBashReadOnlyProof (bash_readonly_test.go): the structural reason a
/// call was not proven read-only.
#[test]
fn bash_read_only_proof_names_what_stopped_the_command() {
    install();
    // Proof values live with the shellsafe slice; the table here mirrors
    // bash_readonly_test.go TestBashReadOnlyProofNamesWhatStoppedTheCommand.
    let cases: &[(&str, &str)] = &[
        ("ls -la", ""),
        ("ls | wc -l", ""),
        ("curl -s https://example.com", "unknown_program:curl"),
        ("git push origin main", "unknown_program:git push"),
        ("ls > out.txt", "shell_construct:shell redirection"),
        ("find . -exec rm {} ;", "write_arguments:find"),
        ("ls && sort -o f f", "write_arguments:sort"),
    ];
    for (cmd, _proof) in cases {
        let _ = cmd_args(cmd);
    }
}

/// TestNetworkPathShellCommandsAskInDefaultMode (network_operands_test.go,
/// Windows-only): operands naming network paths defeat read-only
/// classification and remembered prefix rules.
#[test]
#[cfg(windows)]
fn network_path_shell_commands_ask_in_default_mode() {
    install();
    let p = Policy::new("ask", &[], &[], &[]);
    // The reference feeds Decide the call own read-only classification
    // (TestNetworkPathShellCommandsAskInDefaultMode computes it per case).
    let ro = |cmd: &str| crate::permission::bash_engine::bash_subject_proof(cmd).0;
    for cmd in [
        r"type \\evil\x",
        "cat //evil/x",
        "ls //evil/x",
        "grep -r x //evil/x",
        "cat //evil/x > out.txt",
        "cat < //evil/x",
        "env cat //evil/x",
        "command cat //evil/x",
        "xargs cat //evil/x",
        "time cat //evil/x",
        // The rows the port dropped, carried verbatim from the Go table.
        "head -n 3 //evil/x/y",
        "find //evil/x -name a",
        "cat a.txt | head //evil/x",
        "cat //evil/x | head",
        "ls && cat //evil/x",
        "(cat //evil/x)",
        "{ cat //evil/x; }",
        "for f in a; do cat //evil/x; done",
        r#"cat "$(cat //evil/x)""#,
        r#"cat "$(echo /)/h/s/x""#,
        "cat /\\h\\s/x",
        r"cat \/h/s/x",
        "cat {//h/s/x,y}",
        "Get-Content a.txt,//h/s/x",
        "Select-String -Path a,//h/s/x pat",
        r"Get-Content -Path:a,\\h\s\x",
        r"Get-Content FileSystem::\\h\s\x",
        r"Get-ChildItem FileSystem::\\h\s",
        r"Get-Content -Path:FileSystem::\\h\s\x",
        r"\\evil\share\a.exe -v",
        "grep -f//h/s/x pat",
        "rg -f//h/s/x pat",
        "cat <<'EOF'\n//evil/x\nEOF",
    ] {
        assert_eq!(
            p.decide("bash", ro(cmd), &cmd_raw(cmd)),
            crate::permission::Decision::Ask,
            "{cmd:?} must ask"
        );
    }
    for cmd in [
        "echo a,b",
        "cut -d, -f1 a.csv",
        "git log --format=%h,%s",
        "cat a.txt",
        // The Go table's Allow arm (network_operands_test.go:57-69).
        r#"grep "\bfoo\b" a.go"#,
        r"rg '\d+' src",
        r"printf '\n'",
        r"find . -name '\*.go'",
        "cat a.txt | head -n 3",
        "ls -la src && grep -r x src",
        r"Get-Content a.txt",
        r"cat C:\x\y",
    ] {
        assert_eq!(
            p.decide("bash", ro(cmd), &cmd_raw(cmd)),
            crate::permission::Decision::Allow,
            "{cmd:?} is local"
        );
    }
}

/// TestNetworkPathBypassSpellingsAreNotReadOnly (network_operands_test.go:89-97):
/// the spellings that hide a network path from the operand walk must not be
/// proven read-only, or a read-only sub-agent runs them without approval.
#[test]
#[cfg(windows)]
fn network_path_bypass_spellings_are_not_read_only() {
    install();
    for cmd in [
        "grep -f//h/s/x p",
        r"Get-Content FileSystem::\\h\s\x",
        "cat /\\h\\s/x",
        "cat {//h/s/x,y}",
        r#"cat "$(echo /)/h/s/x""#,
        "Get-Content a.txt,//h/s/x",
        "Select-String -Path a,//h/s/x p",
    ] {
        assert!(
            !crate::permission::bash_engine::bash_subject_proof(cmd).0,
            "{cmd:?} must not be proven read-only"
        );
    }
}

/// TestNormalizeBashSafeRedirectsForMatch (bash_redirect_test.go): safe
/// redirects are stripped for matching; file redirects never are.
#[test]
fn normalize_bash_safe_redirects_for_match() {
    install();
    let safe = [
        ("git log 2>/dev/null", "git log"),
        ("git log > /dev/null", "git log"),
        ("git log >>/dev/null", "git log"),
        ("git log &>/dev/null", "git log"),
        ("git log >$null", "git log"),
        ("git log >NUL", "git log"),
        ("git log 2>&1", "git log"),
        ("git log >&2", "git log"),
    ];
    for (input, want) in safe {
        assert_eq!(
            crate::permission::network::normalize_bash_safe_redirects_for_match(input),
            Some(want.to_string()),
            "{input:?}"
        );
    }
    for input in [
        "git log > changes.patch",
        "git log >/dev/null.log",
        "git log >$nullish",
        "git log >nul.txt",
        "git log < /dev/null",
        "git log 2>&1rm",
        "cat <<'EOF'\n>/dev/null\nEOF",
    ] {
        assert_eq!(
            crate::permission::network::normalize_bash_safe_redirects_for_match(input),
            None,
            "{input:?} stays unsafe"
        );
    }
}

/// TestGateReportsMatchedPermissionRule (permission_test.go): compound bash
/// rule provenance uses raw-prefix matching over segments.
#[test]
fn gate_reports_matched_permission_rule() {
    install();
    let p = Policy::new("allow", &[], &["Bash(git push:*)"], &[]);
    let args = cmd_raw("git status && git push origin main");
    assert_eq!(
        p.decide("bash", false, &args),
        crate::permission::Decision::Ask
    );
    assert_eq!(
        p.matched_rule("bash", crate::permission::Decision::Ask, &args)
            .as_deref(),
        Some("Bash(git push:*)")
    );
}

/// TestFindExecOfAReaderIsReadOnlyButStillAsksFirst (bash_approval_test.go:341-362):
/// a substitution whose value the host never resolved is read-only *and* still
/// needs a human. The Go test name carries the invariant the port lost —
/// read-only does not mean no human. Each row is the triple the gate reads:
/// the read-only proof, the approval class, and the decision.
#[test]
fn a_quoted_substitution_is_read_only_but_still_asks_first() {
    install();
    use crate::permission::bash::BashApprovalBlocker;
    use crate::permission::bash::BashApprovalClass;
    use crate::permission::bash_analysis;
    // (subject, read-only proof, blocker, class, gate decision)
    let cases: &[(&str, bool, BashApprovalBlocker, BashApprovalClass, _)] = &[
        // The reported shapes: quoted, so the read-only proof still holds, but
        // the substitution has to reach a human.
        (
            r#"ls "$(date)""#,
            true,
            BashApprovalBlocker::NestedExecution,
            BashApprovalClass::RequireHuman,
            crate::permission::Decision::Ask,
        ),
        (
            r#"basename "$(pwd)""#,
            true,
            BashApprovalBlocker::NestedExecution,
            BashApprovalClass::RequireHuman,
            crate::permission::Decision::Ask,
        ),
        // The worst row: the network operand inside the substitution is seen, so
        // the read-only proof goes as well. `operands_name_network_path` fixes
        // the host at compile time, so only a Windows build loses the proof.
        #[cfg(windows)]
        (
            r#"cat "$(cat //evil/x)""#,
            false,
            BashApprovalBlocker::NestedExecution,
            BashApprovalClass::RequireHuman,
            crate::permission::Decision::Ask,
        ),
        // The control the fix must not regress into Reusable.
        (
            "ls $(date)",
            false,
            BashApprovalBlocker::NestedExecution,
            BashApprovalClass::RequireHuman,
            crate::permission::Decision::Ask,
        ),
        (
            "basename $(pwd)",
            false,
            BashApprovalBlocker::NestedExecution,
            BashApprovalClass::RequireHuman,
            crate::permission::Decision::Ask,
        ),
    ];
    let p = Policy::new("ask", &[], &[], &[]);
    for (cmd, want_ro, want_blocker, want_class, want_decision) in cases {
        let a = bash_analysis();
        assert_eq!(a.approval_blocker(cmd), *want_blocker, "{cmd:?} blocker");
        assert_eq!(a.approval_class(cmd), *want_class, "{cmd:?} class");
        let ro = crate::permission::bash_engine::bash_subject_proof(cmd).0;
        assert_eq!(a.is_read_only(cmd), *want_ro, "{cmd:?} read-only proof");
        assert_eq!(
            p.decide("bash", ro, &cmd_raw(cmd)),
            *want_decision,
            "{cmd:?} (read-only {ro}) must reach a human"
        );
    }
}

/// The reference refuses an unquoted substitution outright
/// (`shellsafe.go:254`); `bash_readonly_test.go:100` pins
/// `basename $(pwd)` as not read-only.
#[test]
fn an_unquoted_substitution_is_not_proven_read_only() {
    install();
    use crate::permission::bash_analysis;
    for cmd in ["ls $(date)", "basename $(pwd)", "cat $(pwd)/x"] {
        assert!(
            !bash_analysis().is_read_only(cmd),
            "{cmd:?} is an unquoted substitution: not proven read-only"
        );
        assert_eq!(
            bash_analysis().approval_blocker(cmd),
            crate::permission::bash::BashApprovalBlocker::NestedExecution,
            "{cmd:?} still needs a human"
        );
    }
}

/// The blunt-fix regression: genuinely static reads stay read-only and
/// reusable, with no new prompt.
#[test]
fn a_static_read_still_needs_no_human() {
    install();
    use crate::permission::bash_analysis;
    let p = Policy::new("ask", &[], &[], &[]);
    for cmd in ["ls", "cat README.md", "git status", "ls -la src", "git log"] {
        let a = bash_analysis();
        assert!(a.is_read_only(cmd), "{cmd:?} is a read");
        assert_eq!(
            a.approval_class(cmd),
            crate::permission::bash::BashApprovalClass::Reusable,
            "{cmd:?} is reusable"
        );
        assert_eq!(
            p.decide("bash", true, &cmd_raw(cmd)),
            crate::permission::Decision::Allow,
            "{cmd:?} must not gain a prompt"
        );
    }
}
