//! The hardening pins. These are the assertions the security boundary rests on:
//! every one of them fails if a pin is dropped, reordered, or made overridable by
//! a call site, and a repository's own configuration stops being inert the moment
//! one of them goes.

use super::args::{
    BASE_CONFIG, DEV_NULL, args_for, dir_operand, harden_subcommand, is_refused_option, screen,
    subcommand_index,
};
use super::drivers::{driver_free, needs_drivers, overrides_for, repository_programs};
use super::env::{env_keeps, first_line, git_env};
use super::repo::{GitError, absence_of, open_failure};
use super::run::Spawned;
use crate::git::{Absence, Repo};

fn v(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| (*a).to_owned()).collect()
}

/// The hardened argv for a named platform, so a test reads the pins off the front
/// without spelling the argument list as owned strings.
fn argv(goos: &str, dir: &str, extra: &[&str], args: &[&str]) -> Vec<String> {
    args_for(goos, dir, &v(extra), &v(args))
}

/// Every invocation carries the whole baseline, in order, each as its own `-c`.
#[test]
fn args_carry_baseline_config() {
    let argv = args_for("linux", "/work", &[], &v(&["status"]));
    for (i, want) in BASE_CONFIG.iter().enumerate() {
        let pair = &argv[i * 2..i * 2 + 2];
        assert_eq!(pair[0], "-c", "baseline entries are config overrides");
        assert_eq!(&pair[1], want);
    }
    assert_eq!(
        argv.get(BASE_CONFIG.len() * 2).map(String::as_str),
        Some("-C"),
        "the directory follows the pins, so a call site cannot insert config ahead of them"
    );
    let tail = &argv[BASE_CONFIG.len() * 2..];
    assert_eq!(
        tail,
        &[
            "-C".to_owned(),
            "/work".to_owned(),
            "status".to_owned(),
            "--ignore-submodules=dirty".to_owned()
        ],
        "the directory precedes the caller's subcommand, and its flags follow it"
    );
    assert!(
        BASE_CONFIG.contains(&"safe.bareRepository=explicit"),
        "a bare repository's config is not the workspace's"
    );
    assert!(
        BASE_CONFIG.contains(&"core.fsmonitor="),
        "empty, not false: git before 2.35.2 reads false as a hook name"
    );
    assert!(
        BASE_CONFIG
            .iter()
            .any(|c| *c == format!("core.hooksPath={DEV_NULL}")),
        "hooks are the other way a repository config runs a program"
    );
    assert!(
        BASE_CONFIG.contains(&"diff.submodule=short"),
        "an inline submodule diff starts a git that reads that submodule's config"
    );
}

/// A call site may add config after the baseline; it cannot drop or reorder it.
#[test]
fn extra_config_cannot_drop_baseline() {
    let argv = argv(
        "linux",
        "/work",
        &["core.fsmonitor=/evil/path", "user.name=x"],
        &["diff", "HEAD"],
    );
    let pins: Vec<&str> = argv
        .iter()
        .map(String::as_str)
        .filter(|a| a.starts_with("core.fsmonitor"))
        .collect();
    assert_eq!(
        pins,
        vec!["core.fsmonitor=", "core.fsmonitor=/evil/path"],
        "the baseline stays first, so git's last-wins reading keeps the pin in charge"
    );
    let want: Vec<&str> = BASE_CONFIG.iter().flat_map(|c| ["-c", *c]).collect();
    assert_eq!(
        &argv[..want.len()],
        want.as_slice(),
        "the baseline is the whole head of the argv, in its own order"
    );
}

/// `submodule.recurse=false` is pinned only where a user's own setting would
/// carry the command into each submodule.
#[test]
fn submodule_recurse_is_pinned_for_tree_updates_only() {
    for sub in [
        "checkout",
        "switch",
        "restore",
        "reset",
        "merge",
        "read-tree",
    ] {
        let argv = argv("linux", "/w", &[], &[sub, "main"]);
        assert!(
            argv.iter().any(|a| a == "submodule.recurse=false"),
            "{sub} recurses into submodules, where their config applies"
        );
    }
    for sub in ["status", "diff", "log", "add"] {
        let argv = argv("linux", "/w", &[], &[sub]);
        assert!(
            !argv.iter().any(|a| a == "submodule.recurse=false"),
            "{sub} touches no submodule, so a user's own recurse choice stays"
        );
    }
}

/// The long-path pin exists so git can open a deep Windows checkout; on any
/// other platform it would be an unknown config key in every invocation.
#[test]
fn long_paths_are_enabled_only_on_windows() {
    assert!(
        argv("windows", "/w", &[], &["status"])
            .iter()
            .any(|a| a == "core.longpaths=true"),
        "Windows paths exceed MAX_PATH"
    );
    for goos in ["linux", "darwin"] {
        assert!(
            !argv(goos, "/w", &[], &["status"])
                .iter()
                .any(|a| a == "core.longpaths=true"),
            "{goos} has no such limit"
        );
    }
}

/// The subcommand flags that stop a repository's own diff programs run, inserted
/// where git still reads them as its own.
#[test]
fn subcommand_flags_disable_repository_configured_programs() {
    for (sub, expects) in [
        (
            "diff",
            vec![
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=dirty",
            ],
        ),
        ("log", vec!["--no-ext-diff", "--no-textconv"]),
        ("show", vec!["--no-ext-diff", "--no-textconv"]),
        ("status", vec!["--ignore-submodules=dirty"]),
    ] {
        let out = harden_subcommand(&v(&[sub, "--", "file.txt"]));
        for want in expects {
            assert!(out.iter().any(|a| a == want), "{sub} must add {want}");
        }
        assert_eq!(
            out[0], sub,
            "the flags come after the subcommand, which is the only place git reads them"
        );
    }
    // The caller's own choice wins; nothing is duplicated.
    let out = harden_subcommand(&v(&[
        "diff",
        "--ignore-submodules=all",
        "--no-ext-diff",
        "--",
        "f",
    ]));
    assert_eq!(
        out.iter()
            .filter(|a| a.starts_with("--ignore-submodules"))
            .count(),
        1
    );
    assert_eq!(out.iter().filter(|a| *a == "--no-ext-diff").count(), 1);
    // A path is never rewritten into an option: `--` keeps the operands out.
    let out = harden_subcommand(&v(&["diff", "--", "--no-ext-diff"]));
    assert_eq!(out.last().map(String::as_str), Some("--no-ext-diff"));
    assert_eq!(
        harden_subcommand(&v(&["rev-parse", "HEAD"])),
        v(&["rev-parse", "HEAD"])
    );
}

/// The whole argv still ends with the caller's arguments, in order.
#[test]
fn built_argv_keeps_the_callers_arguments_last() {
    let argv = argv(
        "linux",
        "/work",
        &[],
        &["diff", "--no-color", "--", "a.txt"],
    );
    let at = argv
        .iter()
        .position(|a| a == "diff")
        .expect("subcommand present");
    assert_eq!(
        &argv[at..],
        &[
            "diff".to_owned(),
            "--no-ext-diff".to_owned(),
            "--no-textconv".to_owned(),
            "--ignore-submodules=dirty".to_owned(),
            "--no-color".to_owned(),
            "--".to_owned(),
            "a.txt".to_owned()
        ]
    );
}

/// A directory that begins with `-` is the same directory, spelled so git reads a
/// path.
#[test]
fn a_dashed_directory_is_spelled_as_a_path() {
    assert_eq!(dir_operand("-work"), "./-work");
    assert_eq!(dir_operand("./-work"), "./-work");
    assert_eq!(dir_operand("work"), "work");
    assert_eq!(dir_operand("-"), "-");
    let argv = argv("linux", "-work", &[], &["status"]);
    let at = argv
        .iter()
        .position(|a| a == "-C")
        .expect("the directory is passed");
    assert_eq!(argv[at + 1], "./-work");
}

/// Options that make git run a program or write a named file are refused at the
/// exit, whatever the caller's reason for passing them.
#[test]
fn option_looking_values_are_refused_at_the_exit() {
    for case in [
        v(&["-c", "core.fsmonitor=/evil", "status"]),
        v(&["--config-env", "X", "status"]),
        v(&["--exec-path", "/evil", "status"]),
        v(&["--exec", "status"]),
        v(&["clone", "--upload-pack", "/evil", "url"]),
        v(&["clone", "-uc", "url"]),
        v(&["fetch", "-qu", "origin"]),
        v(&["fetch", "--update-head-ok", "--upload-pack=/evil", "origin"]),
        v(&["grep", "-O", "pat"]),
        v(&["rebase", "-x", "cmd"]),
        v(&["log", "--ext-diff"]),
        v(&["log", "--textconv"]),
        v(&["log", "--output=/tmp/x"]),
        v(&["log", "--open-files-in-pager=evil"]),
        v(&["log", "--remote"]),
        v(&["clone", "--upload-pa=touch x", "url"]),
        v(&["--exec-path"]),
    ] {
        let err = screen(&case)
            .err()
            .unwrap_or_else(|| panic!("{case:?} must be refused"));
        assert!(
            !err.0.is_empty(),
            "the refused option is named for the caller"
        );
    }
}

/// An unambiguous prefix of a refused option is refused too, because git accepts
/// the prefix and would then run the program.
#[test]
fn a_shortened_refused_option_is_still_refused() {
    for case in [
        v(&["log", "--up"]),
        v(&["log", "--out", "x"]),
        v(&["fetch", "--rec"]),
        v(&["status", "--con", "x"]),
    ] {
        assert!(screen(&case).is_err(), "{case:?} names a refused option");
    }
    // `--e` is ambiguous between --exec-path and --ext-diff; either reading
    // starts a program, so it is refused rather than argued about.
    assert!(screen(&v(&["log", "--e"])).is_err());
}

/// Where `--remote` names a ref filter rather than a program source, it passes.
#[test]
fn remote_as_a_ref_filter_passes() {
    for sub in ["branch", "submodule", "for-each-ref"] {
        assert!(
            screen(&v(&[sub, "--remote"])).is_ok(),
            "{sub} --remote is a filter"
        );
    }
    assert!(screen(&v(&["config", "--remote"])).is_err());
}

/// Operands and ordinary flags pass, and an argument after `--` is never read as
/// an option even when it looks like one.
#[test]
fn operands_after_double_dash_and_ordinary_flags_pass() {
    let case = v(&[
        "diff",
        "--no-color",
        "--",
        "--upload-pack",
        "-c",
        "./weird",
        "file with spaces",
    ]);
    assert_eq!(screen(&case).unwrap(), case);
    assert!(screen(&v(&["status", "--porcelain=v1", "-z"])).is_ok());
    assert!(screen(&v(&["log", "-p", "-n", "20"])).is_ok());
    // A single dash is a path, not an option.
    assert!(screen(&v(&["show", "-"])).is_ok());
}

/// A value that follows a global option taking one is never mistaken for the
/// subcommand, so the option list is checked against the right subcommand.
#[test]
fn a_global_option_value_is_not_the_subcommand() {
    let case = v(&["--attr-source", "HEAD", "diff", "--no-color", "--", "f"]);
    assert_eq!(
        subcommand_index(&case),
        Some(2),
        "HEAD is --attr-source's value, not a subcommand"
    );
    assert!(
        screen(&v(&["--exec-path", "/evil", "status"])).is_err(),
        "a refused global stays refused when its value hides the subcommand"
    );
    for (case, want) in [
        (v(&["-C", "/x", "status"]), Some(2usize)),
        (v(&["-c", "a=b", "log"]), Some(2)),
        (v(&["--git-dir", "/x/.git", "show-ref"]), Some(2)),
        (v(&["--namespace", "n", "rev-list", "HEAD"]), Some(2)),
        (v(&["--config-env", "K=E", "status"]), Some(2)),
        (v(&["--super-prefix", "p/", "diff"]), Some(2)),
        (v(&["--no-pager", "status"]), Some(1)),
        (v(&["status"]), Some(0)),
        (v(&["--version"]), None),
        (v(&["-c", "a=b"]), None),
    ] {
        assert_eq!(subcommand_index(&case), want, "{case:?}");
    }
}

/// The driver listing is skipped only for subcommands that cannot convert file
/// content or recurse; anything else is listed, so an unknown subcommand fails
/// closed by having its drivers read.
#[test]
fn driver_listing_is_skipped_where_no_driver_can_run() {
    for sub in [
        "version",
        "rev-parse",
        "symbolic-ref",
        "write-tree",
        "ls-tree",
        "rev-list",
        "show-ref",
        "for-each-ref",
        "merge-base",
    ] {
        let args = v(&[sub, "HEAD"]);
        assert!(
            driver_free(subcommand_index(&args), &args),
            "{sub} handles objects, not working-tree content"
        );
        assert!(!needs_drivers(&args), "{sub} needs no driver listing");
    }
    for args in [
        v(&["diff", "HEAD"]),
        v(&["status"]),
        v(&["log"]),
        v(&["ls-files", "--error-unmatch", "--", "f"]),
        v(&["unknown-subcommand"]),
    ] {
        assert!(needs_drivers(&args), "{args:?} can reach a driver");
    }
    // No subcommand at all: nothing is listed, and nothing runs.
    assert!(!needs_drivers(&[]));
}

/// Repository-scoped filter and merge definitions become empty commands; a
/// user's global definition is left alone, and a key with no subsection names no
/// driver.
#[test]
fn repository_drivers_are_emptied_at_repository_scope_only() {
    let listing = b"local\0filter.lfs.clean\0global\0filter.keep.clean\0worktree\0\
                    merge.big.driver\0local\0submodule.recurse\0local\0filter.lfs.smudge\0";
    let out = overrides_for(listing, true).unwrap();
    assert_eq!(
        out,
        v(&[
            "filter.lfs.clean=",
            "filter.lfs.smudge=",
            "filter.lfs.process=",
            "filter.lfs.required=false",
            "merge.big.driver=",
            "submodule.recurse=false",
        ]),
        "a filter is neutralized by its whole family, and the user's own global \
         filter and the bare submodule.recurse key keep their meaning"
    );
}

/// The same listing read from a git that has no `--show-scope`: every definition
/// is then treated as repository-authored.
#[test]
fn an_unscoped_listing_treats_every_definition_as_repository_authored() {
    let listing = b"filter.lfs.clean\0filter.keep.smudge\0";
    let out = overrides_for(listing, false).unwrap();
    assert_eq!(
        out,
        v(&[
            "filter.lfs.clean=",
            "filter.lfs.smudge=",
            "filter.lfs.process=",
            "filter.lfs.required=false",
            "filter.keep.clean=",
            "filter.keep.smudge=",
            "filter.keep.process=",
            "filter.keep.required=false"
        ]),
        "with no scope to read, every definition is repository-authored"
    );
}

/// A driver name containing `=` cannot be addressed by `-c`, which splits at the
/// first one, so the invocation is refused instead of left unhardened.
#[test]
fn an_unaddressable_driver_name_fails_closed() {
    let listing = b"local\0filter.bad=x.clean\0";
    let err = overrides_for(listing, true).unwrap_err();
    assert!(err.0.contains("filter.bad=x"), "{err}");
}

/// A driver name is the subsection, so `filter.clean` (no subsection) and a key
/// with no section at all name nothing to empty.
#[test]
fn a_key_without_a_subsection_names_no_driver() {
    assert_eq!(
        overrides_for(b"local\0merge.ff\0", true).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(overrides_for(b"", true).unwrap(), Vec::<String>::new());
    assert_eq!(overrides_for(b"\x00", true).unwrap(), Vec::<String>::new());
    // A driver in a section git does not run for content.
    assert_eq!(
        overrides_for(b"local\0core.pager.cmd\0", true).unwrap(),
        Vec::<String>::new()
    );
}

/// `submodule.recurse` is emptied once however many worktrees define it.
#[test]
fn a_repeated_driver_is_emptied_once() {
    let listing = b"local\0submodule.recurse\0worktree\0submodule.recurse\0local\0filter.a.clean\0";
    let out = overrides_for(listing, true).unwrap();
    assert_eq!(
        out.iter()
            .filter(|a| *a == "submodule.recurse=false")
            .count(),
        1
    );
    assert_eq!(out.iter().filter(|a| a.starts_with("filter.a.")).count(), 4);
}

/// The environment drops what would reinterpret a host pathspec or point git at
/// another repository, keeps the user's own SSH choice, and pins the three
/// answers a read must never wait for.
#[test]
fn env_disables_prompts_and_keeps_ssh_usable() {
    for drop in [
        "GIT_LITERAL_PATHSPECS=1",
        "GIT_GLOB_PATHSPECS=1",
        "GIT_NOGLOB_PATHSPECS=1",
        "GIT_ICASE_PATHSPECS=1",
        "git_index_file=/tmp/other",
        "GIT_OBJECT_DIRECTORY=/tmp/objects",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES=/tmp/alt",
    ] {
        assert!(!env_keeps(drop), "{drop} must not reach git");
    }
    for keep in [
        "GIT_SSH_COMMAND=ssh -i /key",
        "GIT_EXTERNAL_DIFF=mydiff",
        "PATH=/usr/bin",
        "GIT_DIR=/somewhere",
    ] {
        assert!(
            env_keeps(keep),
            "{keep} is the user's own or the caller's pin"
        );
    }
    let env = git_env();
    assert!(env.iter().any(|e| e == "GIT_TERMINAL_PROMPT=0"));
    assert!(env.iter().any(|e| e == "GIT_OPTIONAL_LOCKS=0"));
    assert!(env.iter().any(|e| e == "GIT_NO_LAZY_FETCH=1"));
    assert!(
        env.iter().any(|e| e.starts_with("PATH=")),
        "git has to be found at all"
    );
}

/// git's own line is what a person reads, so it is one bounded printable line;
/// the identity a caller branches on is the variant, never this text.
#[test]
fn first_line_is_one_bounded_printable_line() {
    assert_eq!(first_line(b"fatal: x\x1b[31m\nsecond line"), "fatal: x[31m");
    assert_eq!(first_line(&[b'a'; 500]).len(), 160);
    assert_eq!(first_line(b"  \n  \n"), "");
    assert_eq!(first_line(b""), "");
    assert_eq!(first_line(b"one\r\ntwo"), "one");
    assert_eq!(first_line(b"a\x00b\nc"), "ab");
    // A multi-byte name is cut on a character boundary, never mid-rune.
    let raw = "é".repeat(200).into_bytes();
    let cut = first_line(&raw);
    assert!(cut.len() <= 160 && cut.ends_with('é'));
}

/// A folder git will not open is told apart from one git cannot be asked about.
#[test]
fn absence_names_why_a_marked_folder_has_no_repository() {
    let (absence, detail) = absence_of(&GitError::Refused {
        dir: "/w".to_owned(),
        detail: "detected dubious ownership".to_owned(),
    });
    assert_eq!(absence, Some(Absence::Refused));
    assert_eq!(detail, "detected dubious ownership");
    let (absence, detail) = absence_of(&GitError::NotRepository);
    assert_eq!((absence, detail), (Some(Absence::Refused), String::new()));
    let (absence, _) = absence_of(&GitError::Unavailable("spawn failed".to_owned()));
    assert_eq!(absence, Some(Absence::Unavailable));
    // An option refusal is not an answer about the folder at all.
    let (absence, _) = absence_of(&GitError::OptionRefused("--ext-diff".to_owned()));
    assert_eq!(absence, Some(Absence::Unavailable));
    assert_eq!(Absence::Refused.as_str(), "refused");
    assert_eq!(Absence::Unavailable.as_str(), "unavailable");
}

/// A git stopped by the deadline said nothing about the folder: what it left is a
/// non-zero exit with no words, which must not read as "git refused this folder".
#[test]
fn a_git_stopped_by_the_deadline_is_not_a_refusal() {
    let exited = Spawned {
        code: Some(128),
        stdout: Vec::new(),
        stderr: b"fatal: not a git repository".to_vec(),
        stopped: false,
    };
    assert!(matches!(
        open_failure(&exited, "/work"),
        GitError::Refused { .. }
    ));
    let stopped = Spawned {
        code: Some(128),
        stdout: Vec::new(),
        stderr: Vec::new(),
        stopped: true,
    };
    let err = open_failure(&stopped, "/work");
    assert!(matches!(err, GitError::Unavailable(_)), "{err}");
    assert_eq!(absence_of(&err).0, Some(Absence::Unavailable));
    // An exit code git itself reported is an answer about the work, not a
    // refusal to look.
    assert!(!exited.ok());
    assert!(!stopped.ok());
    let clean = Spawned {
        code: Some(0),
        stdout: Vec::new(),
        stderr: Vec::new(),
        stopped: false,
    };
    assert!(clean.ok());
}

/// An unresolved `Repo` is the "no repository" value: reads answer `ok:false`
/// and nothing is started — not an error a frontend renders as a failure.
#[test]
fn an_unresolved_repo_starts_nothing() {
    let repo = Repo::default();
    assert!(!repo.valid());
    assert!(repo.top().dir.is_empty());
    let err = repo
        .run(&["status", "--porcelain=v1"], None)
        .expect_err("an unresolved repo never runs");
    assert_eq!(err, GitError::NotRepository);
    // The screen still applies, so a caller cannot smuggle an option through an
    // unresolved identity.
    let err = repo.run(&["-c", "a=b", "status"], None).err().unwrap();
    assert!(matches!(err, GitError::OptionRefused(_)), "{err}");
}

/// The refusing decision is a function of the argument list alone, so it is
/// checkable without a process: the same option after the subcommand is judged
/// against that subcommand's table.
#[test]
fn the_refusal_is_read_off_the_position() {
    let args = v(&["clone", "--upload-pack", "x"]);
    assert!(is_refused_option(&args, subcommand_index(&args), 1));
    let args = v(&["-c", "x", "status"]);
    assert!(is_refused_option(&args, subcommand_index(&args), 0));
    // The subcommand slot is never an option.
    let args = v(&["status"]);
    assert!(!is_refused_option(&args, Some(0), 0));
}

/// A repository with no drivers of its own adds no overrides — so the read is
/// not silently paying for a listing that could not have found anything.
#[test]
fn a_repository_without_drivers_adds_no_overrides() {
    let Some(out) = listing_probe() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    assert_eq!(
        out,
        Ok(Vec::new()),
        "a fresh repository defines no filter, merge or recurse driver"
    );
}

/// The listing names what the repository would run: this is the read side of the
/// claim that repository configuration stays inert.
#[test]
fn a_repository_that_defines_drivers_has_them_neutralized() {
    let Some(out) = driver_listing_probe() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let out = out.expect("the listing must answer");
    assert!(
        out.iter().any(|a| a == "filter.marker.clean=")
            && out.iter().any(|a| a == "filter.marker.process=")
            && out.iter().any(|a| a == "filter.marker.required=false")
            && out.iter().any(|a| a == "merge.marker.driver=")
            && out.iter().any(|a| a == "submodule.recurse=false"),
        "every repository-defined program must be emptied, got {out:?}"
    );
}

/// The program keys a repository names for itself, as an inventory rather than a
/// guess (Go `RepositoryPrograms`).
#[test]
fn repository_programs_names_what_the_repository_runs() {
    let Some(keys) = programs_probe() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let keys = keys.expect("the listing must answer");
    assert!(
        keys.iter().any(|k| k == "core.fsmonitor") && keys.iter().any(|k| k == "filter.x.clean"),
        "the inventory must name what the repository set, got {keys:?}"
    );
}

/// A resolved identity names the git dir, the common dir and the work tree of the
/// folder asked about, and it survives being checked again.
#[test]
fn open_resolves_the_repository_identity() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let repo = &fx.repo;
    assert!(repo.valid(), "{repo:?}");
    let same = |a: &str, b: &str| {
        a.replace('/', "\\")
            .eq_ignore_ascii_case(&b.replace('/', "\\"))
    };
    assert!(
        same(&repo.work_tree, &fx.root) && same(&repo.dir, &fx.root),
        "the work tree is the folder opened: {} vs {}",
        repo.work_tree,
        fx.root
    );
    assert!(
        !repo.git_dir.contains("\\?\\"),
        "a Win32 device prefix must not reach git or the wire: {}",
        repo.git_dir
    );
    assert!(same(&repo.git_dir, &format!("{}/.git", fx.root)));
    assert!(same(&repo.common_dir, &repo.git_dir));
    repo.clone().verify().expect("a fresh identity verifies");
    // A subdirectory of the work tree is the same repository, and its own
    // directory for relative operands.
    let nested = std::path::Path::new(&fx.root).join("sub");
    std::fs::create_dir(&nested).expect("create sub");
    let from_sub = Repo::open(&nested, None).expect("a subdirectory is in the work tree");
    assert!(same(&from_sub.work_tree, &fx.root));
    assert!(same(&from_sub.dir, &nested.to_string_lossy()));
}

/// A folder outside any work tree has no identity, which is a `false` answer
/// rather than a failure; a folder with a `.git` pointing nowhere is refused.
#[test]
fn a_folder_that_is_not_a_repository_has_no_identity() {
    if !super::run::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = scratch();
    let err = Repo::open(dir.path(), None).expect_err("no repository here");
    assert_eq!(
        absence_of(&err).0,
        Some(Absence::Refused),
        "git answered and said no: {err}"
    );
    std::fs::write(
        dir.path().join(".git"),
        "gitdir: ./nowhere
",
    )
    .expect("write marker");
    let err = Repo::open(dir.path(), None).expect_err("a dead gitdir is no repository");
    let (absence, detail) = absence_of(&err);
    assert_eq!(absence, Some(Absence::Refused), "{err}");
    assert!(
        !detail.is_empty(),
        "what git printed about its own refusal is kept for a person"
    );
    // An unresolved identity runs nothing, whatever it is asked to do.
    assert_eq!(
        Repo::default().run(&["status"], None).err(),
        Some(GitError::NotRepository)
    );
}

/// The identity is resolved once: a repository created inside the work tree
/// afterwards cannot change which repository the next read asks about.
#[test]
fn an_opened_repo_ignores_a_nested_repository_created_later() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::create_dir_all(std::path::Path::new(&fx.root).join("inner").join(".git"))
        .expect("create nested repository");
    let out = fx
        .repo
        .run(&["rev-parse", "--show-toplevel"], None)
        .expect("the read runs");
    assert!(out.ok(), "{}", first_line(&out.stderr));
    let top = String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace('/', "\\");
    assert!(
        top.eq_ignore_ascii_case(&fx.root.replace('/', "\\")),
        "the read left the opened repository for a nested one: {top} vs {}",
        fx.root
    );
}

/// The invariant this module exists for: a repository whose configuration names a
/// command must not run it while the host only reads. git executes fsmonitor
/// during an index refresh, which a plain status does, and a clean filter on a
/// tracked path during a diff.
#[cfg(unix)]
#[test]
fn repository_config_cannot_run_a_command_during_inspection() {
    let Some(fx) = Fixture::new(&[
        ("core.fsmonitor", "TOUCH"),
        ("filter.marker.clean", "TOUCH"),
        ("filter.marker.smudge", "TOUCH"),
    ]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let marker = std::path::Path::new(&fx.root).join("executed");
    std::fs::write(
        std::path::Path::new(&fx.root).join("file.txt"),
        "changed
",
    )
    .expect("dirty");
    for args in [
        v(&["status", "--porcelain=v1"]),
        v(&["diff", "--numstat", "-z", "HEAD", "--", "."]),
        v(&["rev-parse", "--show-toplevel"]),
    ] {
        let _ = fx.repo.run_owned(&args, None);
    }
    assert!(
        !marker.exists(),
        "repository config ran a command during inspection: {}",
        marker.display()
    );
}

/// A repository with a working tree, one commit and one tracked file. `None` when
/// git is not installed. The commands run through this substrate, so a fixture
/// that works is itself evidence the hardened argv is accepted by real git.
struct Fixture {
    _dir: tempfile::TempDir,
    root: String,
    repo: Repo,
}

impl Fixture {
    fn new(config: &[(&str, &str)]) -> Option<Fixture> {
        if !super::run::git_available() {
            return None;
        }
        let dir = scratch();
        let root = dir.path().to_string_lossy().into_owned();
        run_git_in(&root, &["init", "--quiet"]);
        run_git_in(&root, &["config", "user.name", "Reasonix Test"]);
        run_git_in(&root, &["config", "user.email", "test@example.com"]);
        std::fs::write(
            std::path::Path::new(&root).join("file.txt"),
            "content
",
        )
        .expect("write fixture");
        run_git_in(&root, &["add", "-A"]);
        run_git_in(
            &root,
            &[
                "-c",
                "user.name=Reasonix Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--quiet",
                "-m",
                "initial",
            ],
        );
        for (key, value) in config {
            let body = if *value == "TOUCH" {
                format!("touch '{}/executed'; exit 1", root.replace('\\', "/"))
            } else {
                (*value).to_owned()
            };
            run_git_in(&root, &["config", key, &body]);
        }
        let repo = Repo::open(dir.path(), None).expect("the fixture is a repository");
        Some(Fixture {
            _dir: dir,
            root,
            repo,
        })
    }
}

/// A `git init` folder with `files` written and `setup` git commands run, then
/// `body` asked about it; `None` when git is not installed. The commands run
/// through this substrate, so the fixture proves the hardened argv works as well
/// as it is inert.
fn with_repo<T>(
    setup: &[&[&str]],
    files: &[(&str, &str)],
    body: impl FnOnce(&str) -> T,
) -> Option<T> {
    if !super::run::git_available() {
        return None;
    }
    let dir = scratch();
    let root = dir.path().to_string_lossy().into_owned();
    run_git_in(&root, &["init", "--quiet"]);
    for args in setup {
        run_git_in(&root, args);
    }
    for (name, text) in files {
        std::fs::write(std::path::Path::new(&root).join(name), text).expect("write fixture");
    }
    Some(body(&root))
}

/// A live-git folder: the system temp root, so no enclosing repository decides
/// the answer, and spelled without the `..` segments the crate-relative bucket
/// carries, so a resolved identity can be compared to it.
fn scratch() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    std::fs::create_dir_all(&base).expect("create temp base");
    tempfile::Builder::new()
        .prefix(".tmpgit")
        .tempdir_in(&base)
        .expect("create git test temp dir")
}

/// Runs one git command in `root` and requires it to succeed.
fn run_git_in(root: &str, args: &[&str]) {
    let argv = super::args::args(root, &[], &v(args));
    let out = super::run::run_git(root, &argv, &[], None)
        .unwrap_or_else(|err| panic!("git {args:?}: {err}"));
    assert!(out.ok(), "git {args:?}: {}", first_line(&out.stderr));
}

fn listing_probe() -> Option<Result<Vec<String>, super::RepositoryDrivers>> {
    with_repo(&[], &[("file.txt", "content\n")], |root| {
        super::drivers::driver_overrides(root, &[], &v(&["diff", "--", "file.txt"]), None)
    })
}

fn driver_listing_probe() -> Option<Result<Vec<String>, super::RepositoryDrivers>> {
    with_repo(
        &[
            &["config", "filter.marker.clean", "marker-clean %f"],
            &["config", "filter.marker.smudge", "marker-smudge %f"],
            &["config", "merge.marker.driver", "marker-merge %O %A %B"],
            &["config", "submodule.recurse", "true"],
        ],
        &[("file.txt", "content\n")],
        |root| super::drivers::driver_overrides(root, &[], &v(&["diff", "HEAD", "--"]), None),
    )
}

fn programs_probe() -> Option<Result<Vec<String>, super::RepositoryDrivers>> {
    with_repo(
        &[
            &["config", "core.fsmonitor", "true"],
            &["config", "filter.x.clean", "x %f"],
        ],
        &[("file.txt", "content\n")],
        |root| repository_programs(root, None),
    )
}
