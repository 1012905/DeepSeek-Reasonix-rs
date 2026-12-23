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
    // Windows stores the path variable's name as `Path`; a name is
    // case-insensitive there, and the child must carry it either way.
    assert!(
        env.iter().any(|e| {
            e.split_once('=')
                .is_some_and(|(name, _)| name.eq_ignore_ascii_case("PATH"))
        }),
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
/// folder asked about, compared link-resolved so an aliased spelling of the opened
/// folder stays one identity, and it survives being checked again.
#[test]
fn open_resolves_the_repository_identity() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let repo = &fx.repo;
    assert!(repo.valid(), "{repo:?}");
    assert!(
        same_tree(&repo.work_tree, &fx.root) && same_tree(&repo.dir, &fx.root),
        "the work tree is the folder opened: {} vs {}",
        repo.work_tree,
        fx.root
    );
    assert!(
        !repo.git_dir.contains("\\?\\"),
        "a Win32 device prefix must not reach git or the wire: {}",
        repo.git_dir
    );
    assert!(same_tree(&repo.git_dir, &format!("{}/.git", fx.root)));
    assert!(same_tree(&repo.common_dir, &repo.git_dir));
    repo.clone().verify().expect("a fresh identity verifies");
    // A subdirectory of the work tree is the same repository, and its own
    // directory for relative operands.
    let nested = std::path::Path::new(&fx.root).join("sub");
    std::fs::create_dir(&nested).expect("create sub");
    let from_sub = Repo::open(&nested, None).expect("a subdirectory is in the work tree");
    assert!(same_tree(&from_sub.work_tree, &fx.root));
    assert!(same_tree(&from_sub.dir, &nested.to_string_lossy()));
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
    let top = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        same_tree(&top, &fx.root),
        "the read left the opened repository for a nested one: {top} vs {}",
        fx.root
    );
}

/// The alias classes the identity comparison met on CI — macOS spells the temp
/// root `/var` and `/private/var`, Windows as a long and an 8.3 name — as one
/// fixture-expressible spelling: opening through an alias, then reading through it.
#[test]
fn an_aliased_spelling_of_the_root_opens_and_reads_as_one_repository() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let Some((holder, alias)) = aliased(&fx.root) else {
        eprintln!("skipping: this filesystem makes no alias for a directory");
        return;
    };
    let repo = Repo::open(std::path::Path::new(&alias), None).expect("the alias opens");
    assert!(repo.valid(), "{repo:?}");
    assert!(
        same_tree(&repo.work_tree, &alias) && same_tree(&repo.dir, &alias),
        "the work tree is the folder opened through the alias: {} vs {}",
        repo.work_tree,
        alias
    );
    std::fs::create_dir_all(std::path::Path::new(&fx.root).join("inner").join(".git"))
        .expect("create nested repository");
    let out = repo
        .run(&["rev-parse", "--show-toplevel"], None)
        .expect("the read runs");
    assert!(out.ok(), "{}", first_line(&out.stderr));
    let top = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    assert!(
        same_tree(&top, &alias),
        "the read left the opened repository for a nested one: {top} vs {alias}"
    );
    drop(holder);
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
        // A machine whose global config signs commits would make the empty
        // gpg.program pin fail the fixture's own commit; the Go fixture pins it too.
        run_git_in(&root, &["config", "commit.gpgsign", "false"]);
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

/// One aliased spelling of `target`, hosted in its own temp dir so dropping the
/// dir drops the alias: a symlink on unix, a junction on Windows (no privilege,
/// where a dir symlink needs one). `None` when the filesystem cannot make one.
#[cfg(unix)]
fn aliased(target: &str) -> Option<(tempfile::TempDir, String)> {
    let holder = scratch();
    let link = holder.path().join("alias");
    std::os::unix::fs::symlink(target, &link).ok()?;
    Some((holder, link.to_string_lossy().into_owned()))
}

#[cfg(windows)]
fn aliased(target: &str) -> Option<(tempfile::TempDir, String)> {
    let holder = scratch();
    let link = holder.path().join("alias");
    let out = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(target)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some((holder, link.to_string_lossy().into_owned()))
}

#[cfg(not(any(unix, windows)))]
fn aliased(_target: &str) -> Option<(tempfile::TempDir, String)> {
    None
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

// The read side: parser pins run on byte-literal fixtures; the live cases are
// the ones that say they ask git.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::branches::{branches, parse_refs, same_tree};
use super::commits::{
    CommitError, MAX_COMMIT_FILES, commit_diff, commit_files, parse_name_status_z, valid_commit_id,
};
use super::repos::{Finder, Listing, MAX_DEPTH, MAX_REPOS, MAX_WATCHED, NotListed, discover};
use super::status::{
    MAX_DIFF_BYTES, NEW_FILE_COUNT_LIMIT, ReadError, diff, parse_numstat_z, parse_porcelain_z,
    rel_path, safe_rel, status, take_bytes,
};
use super::summary::{identity, summary};

/// Porcelain v1 with `-z` is two status columns, a space, then the path, and a
/// rename spends a second field on the source, which the entry reports as
/// `old_path`.
#[test]
fn porcelain_z_entries_are_read_by_value() {
    let raw = b"M  staged.txt\0 M unstaged.txt\0AM added.txt\0?? new.txt\0\
                R  new-name.txt\0old-name.txt\0D  gone.txt\0";
    let out = parse_porcelain_z(raw);
    let rows: Vec<(&str, &str, &str, bool, bool)> = out
        .iter()
        .map(|c| {
            (
                c.path.as_str(),
                c.old_path.as_str(),
                c.status.as_str(),
                c.staged,
                c.unstaged,
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("staged.txt", "", "M", true, false),
            ("unstaged.txt", "", "M", false, true),
            ("added.txt", "", "AM", true, true),
            ("new.txt", "", "??", false, true),
            ("new-name.txt", "old-name.txt", "R", true, false),
            ("gone.txt", "", "D", true, false),
        ]
    );
    assert!(out[3].added(), "an untracked path is new");
    assert!(out[5].deleted(), "a removed path is gone");
    assert_eq!(out[4].status, "R", "a rename keeps its own code");
}

/// A `-z` record carries paths verbatim: no quoting and no escaping, so a name
/// holding a quote or a space survives the decode whole.
#[test]
fn porcelain_z_leaves_a_quoted_or_spaced_path_verbatim() {
    let out = parse_porcelain_z(b"M  \"quoted name.txt\"\0?? two words.txt\0");
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].path, "\"quoted name.txt\"");
    assert_eq!(out[1].path, "two words.txt");
}

/// A submodule gitlink differs by its committed SHA (index column) or by its own
/// working tree (work-tree column, lower case); either way it is a row.
#[test]
fn porcelain_z_reads_a_submodule_entry_as_a_change() {
    let out = parse_porcelain_z(b"M  vendor/lib\0 m nested\0");
    let rows: Vec<(&str, &str, bool, bool)> = out
        .iter()
        .map(|c| (c.path.as_str(), c.status.as_str(), c.staged, c.unstaged))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("vendor/lib", "M", true, false),
            ("nested", "m", false, true),
        ]
    );
}

/// Ignored paths appear only when the caller asked for them, and a record shorter
/// than one status pair plus its separator is not an entry at all.
#[test]
fn porcelain_z_keeps_only_complete_records() {
    assert!(parse_porcelain_z(b"").is_empty());
    assert!(parse_porcelain_z(b"\0").is_empty());
    assert!(parse_porcelain_z(b"??x").is_empty());
    let out = parse_porcelain_z(b"!! ignored/dir/\0");
    assert_eq!(out.len(), 1);
    assert_eq!(
        (out[0].status.as_str(), out[0].path.as_str()),
        ("!!", "ignored/dir/")
    );
}

/// A plain numstat record is the counts and the path; `-` is git declining to
/// count, which is not zero; and a rename's counts are filed under the new name,
/// which is the name porcelain status reports.
#[test]
fn numstat_z_counts_and_rename_records_are_decoded() {
    let raw = b"12\t3\tfile.go\0-\t-\timg.png\0\x007\t0\t\0old.go\0new.go\0";
    let out = parse_numstat_z(raw);
    assert_eq!(out.len(), 3);
    assert_eq!(
        (out["file.go"].added, out["file.go"].removed),
        (Some(12), Some(3))
    );
    assert_eq!(
        (out["img.png"].added, out["img.png"].removed),
        (None, None),
        "a binary file is not a file changed by nothing"
    );
    assert_eq!(
        (out["new.go"].added, out["new.go"].removed),
        (Some(7), Some(0))
    );
    assert!(
        !out.contains_key("old.go"),
        "the source of a rename is no row"
    );
}

/// A truncated rename record is dropped rather than read as a short line, because
/// trimming the record first would eat the tab that marks it.
#[test]
fn numstat_z_drops_a_record_it_cannot_complete() {
    assert!(parse_numstat_z(b"1\t2\t\0old.go\0").is_empty());
    assert!(parse_numstat_z(b"no tabs here\0").is_empty());
    assert!(parse_numstat_z(b"1\t2\t\0").is_empty());
}

/// A status path stays inside the base it was taken relative to: a traversal, the
/// base itself, and anything above it answer empty, and a kept path is
/// slash-separated whatever the platform.
#[test]
fn rel_path_keeps_a_status_path_inside_its_base() {
    let base = if cfg!(windows) { r"C:\work" } else { "/work" };
    let inside = if cfg!(windows) {
        r"C:\work\inside.txt"
    } else {
        "/work/inside.txt"
    };
    let outside = if cfg!(windows) {
        r"C:\other\out.txt"
    } else {
        "/other/out.txt"
    };
    assert_eq!(rel_path(base, "a/b.txt"), "a/b.txt");
    // A backslash is a separator only where the OS reads it as one, so a Unix
    // file literally named `a\b.txt` keeps the name git printed.
    let backslash = if cfg!(windows) { "a/b.txt" } else { "a\\b.txt" };
    assert_eq!(rel_path(base, "a\\b.txt"), backslash);
    assert_eq!(rel_path(base, "./a/../b.txt"), "b.txt");
    assert_eq!(rel_path(base, "../out.txt"), "");
    assert_eq!(rel_path(base, "a/../../out.txt"), "");
    assert_eq!(rel_path(base, "."), "");
    assert_eq!(rel_path(base, ".."), "");
    assert_eq!(rel_path(base, "  "), "");
    assert_eq!(rel_path(base, inside), "inside.txt");
    assert_eq!(rel_path(base, outside), "");
    // A leading dash is a path to this function: porcelain never prints one that
    // way, and `safe_rel` is what refuses a caller's argument.
    assert_eq!(rel_path(base, "-dash.txt"), "-dash.txt");
}

/// A caller-supplied operand is kept inside the tree and out of the option
/// position before it ever reaches git.
#[test]
fn safe_rels_keep_operands_inside_the_tree() {
    for bad in [
        "",
        "   ",
        "-u",
        "--output=/tmp/x",
        "../x",
        "/etc/passwd",
        "a/../../x",
        "a\0b",
        "\0",
    ] {
        assert_eq!(
            safe_rel(bad),
            Err(ReadError::PathOutsideTree),
            "{bad:?} names nothing inside the tree"
        );
    }
    assert_eq!(safe_rel("a/b.txt").unwrap(), "a/b.txt");
    assert_eq!(safe_rel("./a//b.txt").unwrap(), "a/b.txt");
    assert_eq!(safe_rel("a/./b.txt").unwrap(), "a/b.txt");
    assert_eq!(safe_rel("a\\b.txt").unwrap(), backslash_rule());
}

/// What one backslash-spelled operand becomes on the running platform: a
/// separator on Windows, an ordinary character elsewhere.
fn backslash_rule() -> &'static str {
    if cfg!(windows) { "a/b.txt" } else { "a\\b.txt" }
}

#[test]
#[cfg(unix)]
fn a_safe_rel_traversal_out_of_a_real_tree_is_refused() {
    let dir = scratch();
    std::fs::create_dir_all(dir.path().join("sub")).expect("create sub");
    assert_eq!(
        safe_rel("sub/../../escape"),
        Err(ReadError::PathOutsideTree)
    );
    assert_eq!(safe_rel("sub/inside").unwrap(), "sub/inside");
}

/// One path's diff is bounded, and the bound is stated on the answer.
#[test]
fn the_diff_cap_is_stated_and_applied() {
    assert_eq!(MAX_DIFF_BYTES, 512 << 10);
    let long = "x".repeat(MAX_DIFF_BYTES + 1024);
    assert!(long.len() > MAX_DIFF_BYTES);
    assert_eq!(take_bytes(&long, MAX_DIFF_BYTES).len(), MAX_DIFF_BYTES);
    // A cut that lands inside a character keeps the answer valid text.
    let text = "é".repeat(400);
    let cut = take_bytes(&text, 101);
    assert!(cut.len() <= 101 && text.starts_with(&cut), "{cut:?}");
}

/// A commit id is 7 to 64 hex digits — the shape that also keeps a caller's text
/// from ever reaching an option position.
#[test]
fn commit_ids_are_checked_structurally() {
    assert!(valid_commit_id("0123456"));
    assert!(valid_commit_id(&"a".repeat(40)));
    assert!(valid_commit_id(&"F".repeat(64)));
    for bad in [
        "",
        "012345",
        &"a".repeat(65),
        "--output=x",
        "HEAD",
        "deadbeef\0tail",
        "012345g",
    ] {
        assert!(!valid_commit_id(bad), "{bad:?} is no id");
    }
}

/// The two commit refusals are different facts with different identities: text
/// that is not an id at all, and a well-formed id naming nothing in this repo.
#[test]
fn a_live_git_answers_a_bad_commit_and_an_absent_one_differently() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    assert_eq!(
        commit_files(&fx.repo, "not-a-sha", None).unwrap_err(),
        CommitError::BadCommit
    );
    assert_eq!(
        commit_files(&fx.repo, "--output=x", None).unwrap_err(),
        CommitError::BadCommit,
        "an option never reaches git"
    );
    assert_eq!(
        commit_files(&fx.repo, "0000000000000000000000000000000000000000", None).unwrap_err(),
        CommitError::NoSuchCommit,
        "git answered and found nothing"
    );
    assert_eq!(
        commit_diff(
            &fx.repo,
            "000000000000000000000000000000000000000",
            "file.txt",
            None
        )
        .unwrap_err(),
        CommitError::NoSuchCommit
    );
}

/// How many expired-deadline reads the engagement hunt may spend before the test
/// fails loudly instead of passing without ever classifying a stop.
const DEADLINE_ENGAGEMENT_ATTEMPTS: usize = 40;

/// A git stopped by its deadline says nothing about the repository, so it is never
/// answered as a commit that does not exist. Which read the deadline stops is the
/// scheduler's race, so the whitelist is every identity a stopped read can raise here.
#[test]
fn a_live_git_stopped_by_its_deadline_is_not_a_missing_commit() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let head = head_id(&fx);
    for _ in 0..DEADLINE_ENGAGEMENT_ATTEMPTS {
        let expired = Instant::now() - Duration::from_millis(1);
        let Err(err) = commit_files(&fx.repo, &head, Some(expired)) else {
            // A spawn that beats its first poll finishes the whole read, and a
            // stop landing only on the numstat is swallowed upstream, so Ok
            // carries nothing to classify.
            continue;
        };
        // In this fixture git answers 0 or a handled 1 unless a child was stopped,
        // so each whitelisted variant is a deadline stop, never a refusal answer.
        assert!(
            matches!(
                err,
                CommitError::Git(
                    GitError::Unavailable(_)
                        | GitError::RepositoryDrivers(_)
                        | GitError::Exit { .. }
                )
            ),
            "a stopped git is not a refusal: {err:?}"
        );
        return;
    }
    panic!("the deadline never engaged in {DEADLINE_ENGAGEMENT_ATTEMPTS} attempts");
}

#[test]
fn a_live_git_lists_a_commit_with_its_files_and_counts() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::write(
        std::path::Path::new(&fx.root).join("file.txt"),
        "one\ntwo\n",
    )
    .expect("write");
    run_git_in(&fx.root, &["add", "-A"]);
    run_git_in(&fx.root, &["commit", "--quiet", "-m", "second"]);
    let id = head_id(&fx);
    let (files, truncated, ok) = commit_files(&fx.repo, &id, None).expect("the commit is readable");
    assert!(ok, "the workspace is a repository");
    assert!(!truncated, "one file is under the ceiling");
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files[0].path, "file.txt");
    assert_eq!(files[0].status, "M");
    assert_eq!(
        (files[0].insertions, files[0].deletions),
        (Some(2), Some(1)),
        "one line replaced by two"
    );
    let (text, truncated) = commit_diff(&fx.repo, &id, "file.txt", None).expect("the diff reads");
    assert!(!truncated);
    assert!(text.contains("-content") && text.contains("+two"), "{text}");
    assert_eq!(
        commit_diff(&fx.repo, &id, "../escape", None).unwrap_err(),
        CommitError::PathOutsideTree,
        "a commit diff cannot be aimed outside the tree"
    );
}

/// A root commit has no first parent, so it is measured against the empty tree
/// rather than answered as nothing.
#[test]
fn a_live_git_lists_what_a_root_commit_added() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let id = head_id(&fx);
    let (files, truncated, ok) = commit_files(&fx.repo, &id, None).expect("readable");
    assert!(ok && !truncated);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(
        (files[0].path.as_str(), files[0].status.as_str()),
        ("file.txt", "A")
    );
    assert_eq!(files[0].insertions, Some(1));
}

#[test]
fn a_live_git_lists_the_working_tree_changes_with_counts() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::write(
        std::path::Path::new(&fx.root).join("file.txt"),
        "one\ntwo\n",
    )
    .expect("write");
    std::fs::write(
        std::path::Path::new(&fx.root).join("fresh.txt"),
        "a\nb\nc\n",
    )
    .expect("write");
    let (changes, ok) = status(&fx.repo, None).expect("the tree answered");
    assert!(ok, "the workspace is a repository");
    let rows: Vec<(&str, &str, Option<i64>)> = changes
        .iter()
        .map(|c| (c.path.as_str(), c.status.as_str(), c.insertions))
        .collect();
    assert!(rows.contains(&("file.txt", "M", Some(2))), "{rows:?}");
    assert!(
        rows.contains(&("fresh.txt", "??", Some(4))),
        "an untracked file's own line count is the addition: {rows:?}"
    );
    assert!(
        !rows.iter().any(|(path, _, _)| path.contains(".git")),
        "an administrative directory is no change: {rows:?}"
    );
    // An unresolved identity is the absence of a repository, not a failure.
    assert!(!status(&Repo::default(), None).expect("nothing asked").1);
}

/// A rename is one row with the source beside it, and the counts ride the new name.
#[test]
fn a_live_git_reads_a_rename_as_one_change_with_its_source() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::rename(
        std::path::Path::new(&fx.root).join("file.txt"),
        std::path::Path::new(&fx.root).join("renamed.txt"),
    )
    .expect("rename");
    run_git_in(&fx.root, &["add", "-A"]);
    let (changes, ok) = status(&fx.repo, None).expect("the tree answered");
    assert!(ok);
    let row = changes
        .iter()
        .find(|c| c.status.contains('R'))
        .unwrap_or_else(|| panic!("no rename row in {changes:?}"));
    assert_eq!(row.path, "renamed.txt");
    assert_eq!(row.old_path, "file.txt");
    assert_eq!(
        status(&fx.repo.top(), None)
            .expect("the work tree answered")
            .0
            .len(),
        changes.len(),
        "asking from the root is the same answer"
    );
}

#[test]
fn a_live_git_diffs_an_untracked_and_a_tracked_file_differently() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::write(
        std::path::Path::new(&fx.root).join("file.txt"),
        "one\ntwo\n",
    )
    .expect("write");
    let (text, truncated) = diff(&fx.repo, "file.txt", None).expect("tracked diff");
    assert!(!truncated);
    assert!(text.contains("-content") && text.contains("+two"), "{text}");
    std::fs::write(
        std::path::Path::new(&fx.root).join("fresh.txt"),
        "brand new\n",
    )
    .expect("write");
    let (text, truncated) = diff(&fx.repo, "fresh.txt", None).expect("untracked diff");
    assert!(!truncated);
    assert!(
        text.contains("+brand new"),
        "an untracked file diffs against the null device: {text}"
    );
    for bad in ["../escape", "-u", "/etc/passwd", ""] {
        assert_eq!(
            diff(&fx.repo, bad, None).unwrap_err(),
            ReadError::PathOutsideTree,
            "{bad:?} is a bad request, not a broken repository"
        );
    }
}

/// A big generated file is capped and the cap is said, so a panel cannot be
/// filled by one path and a reader is not shown a half-truth.
#[test]
fn a_live_git_caps_one_diff_and_says_so() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let body = "line of generated text\n".repeat(MAX_DIFF_BYTES / 24 + 64);
    std::fs::write(std::path::Path::new(&fx.root).join("file.txt"), &body).expect("write big");
    let (text, truncated) = diff(&fx.repo, "file.txt", None).expect("the diff is readable");
    assert!(truncated, "the panel is told the answer is not whole");
    assert!(text.len() <= MAX_DIFF_BYTES, "{} bytes", text.len());
}

/// A commit's file list comes from the `-z` name-status payload: one status letter
/// per path, a rename spending two fields on its paths, and the numstat counts
/// riding the destination name.
#[test]
fn name_status_z_records_are_decoded_with_their_counts() {
    let mut stat = std::collections::HashMap::new();
    stat.insert(
        "src/new.go".to_owned(),
        super::status::Numstat {
            added: Some(4),
            removed: Some(1),
        },
    );
    stat.insert(
        "img.png".to_owned(),
        super::status::Numstat {
            added: None,
            removed: None,
        },
    );
    let raw = b"M\0README.md\0D\0img.png\0R100\0src/old.go\0src/new.go\0";
    let (files, truncated) = parse_name_status_z(raw, &stat);
    assert!(!truncated);
    let rows: Vec<(&str, &str, &str, Option<i64>)> = files
        .iter()
        .map(|f| {
            (
                f.status.as_str(),
                f.path.as_str(),
                f.old_path.as_str(),
                f.insertions,
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("M", "README.md", "", None),
            ("D", "img.png", "", None),
            ("R", "src/new.go", "src/old.go", Some(4)),
        ],
        "a rename is one row filed under its destination"
    );
}

/// A record whose fields never arrived ends the list rather than being half-read;
/// a whole `-z` payload is NUL-terminated, so its last empty field is no record.
#[test]
fn a_name_status_record_cut_in_the_middle_ends_the_list() {
    let empty = HashMap::new();
    let (files, truncated) = parse_name_status_z(b"M\0kept.go\0R100", &empty);
    assert_eq!(files.len(), 1, "{files:?}");
    assert_eq!(files[0].path, "kept.go");
    assert!(!truncated, "a short tail is not the ceiling");
    let (whole, _) = parse_name_status_z(b"M\0kept.go\0", &empty);
    assert_eq!(whole.len(), 1, "{whole:?}");
    assert!(parse_name_status_z(b"", &empty).0.is_empty());
    assert!(parse_name_status_z(b"\0\0", &empty).0.is_empty());
}

/// The ceiling is a stated truncation, not a silently shorter list.
#[test]
fn the_commit_file_ceiling_is_stated() {
    assert_eq!(MAX_COMMIT_FILES, 500);
    let mut raw = Vec::new();
    for i in 0..MAX_COMMIT_FILES + 1 {
        raw.extend_from_slice(format!("M\0file{i}.txt\0").as_bytes());
    }
    let (files, truncated) = parse_name_status_z(&raw, &std::collections::HashMap::new());
    assert_eq!(files.len(), MAX_COMMIT_FILES);
    assert!(truncated, "a list cut at the ceiling says so");
}
/// One branch record is the name, the HEAD marker, and the work tree holding it:
/// the workspace's own tree is no blocker, a branch nobody else holds carries no
/// work tree, and a row without its HEAD field is not a branch.
#[test]
fn branch_records_are_decoded_by_value() {
    let raw = b"main\0*\0/work\ncode\0 \0/elsewhere\nplain\0 \0\nbroken\n\n";
    let list = parse_refs(raw, "/work");
    let rows: Vec<(&str, bool, &str)> = list
        .iter()
        .map(|b| (b.name.as_str(), b.current, b.worktree.as_str()))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("main", true, ""),
            ("code", false, "/elsewhere"),
            ("plain", false, ""),
        ],
        "the tree the list was read from never blocks itself"
    );
}

/// The bound past which an untracked file's line count is not worth the read.
#[test]
fn an_untracked_count_stops_being_worth_reading() {
    assert_eq!(NEW_FILE_COUNT_LIMIT, 2 << 20);
}

#[test]
fn a_live_git_branch_list_marks_the_current_one() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    run_git_in(&fx.root, &["branch", "second"]);
    let (list, ok) = branches(&fx.repo, None).expect("refs read");
    assert!(ok);
    let rows: Vec<(&str, bool)> = list.iter().map(|b| (b.name.as_str(), b.current)).collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(
        rows.iter().filter(|(_, current)| *current).count(),
        1,
        "{rows:?}"
    );
    assert!(rows.iter().any(|(name, _)| *name == "second"));
    assert!(
        list.iter().all(|b| b.worktree.is_empty()),
        "the workspace's own tree is no blocker: {list:?}"
    );
    assert!(!branches(&Repo::default(), None).expect("nothing asked").1);
}

#[test]
fn a_live_git_names_a_repository_by_its_work_tree_and_branch() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let (info, ok) = identity(&fx.repo, None);
    assert!(ok, "the workspace is a repository");
    let name = std::path::Path::new(&fx.root)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .expect("a named folder");
    assert_eq!(info.name, name, "{info:?}");
    assert!(!info.branch.is_empty() && !info.detached, "{info:?}");
    assert!(
        !identity(&Repo::default(), None).1,
        "no repository, no heading"
    );
}

/// The workspace itself is the only repository when it is one: nothing inside it is
/// looked for, and `repo=` names it as the empty string.
#[test]
fn a_live_git_workspace_that_is_a_repository_lists_only_itself() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    std::fs::create_dir_all(std::path::Path::new(&fx.root).join("inner/.git")).expect("inner");
    let listing = discover(std::path::Path::new(&fx.root), None).expect("the walk answered");
    assert!(!listing.truncated);
    assert_eq!(listing.repos.len(), 1, "{:?}", listing.repos);
    assert_eq!(listing.repos[0].dir, "");
    assert!(listing.repos[0].repo.valid());
    assert!(listing.find("").expect("the workspace is listed").valid());
    assert_eq!(listing.find("inner"), Err(NotListed));
}

/// Folders below a workspace that is not itself a repository are searched to the
/// stated depth: a repository is kept and not entered, and a folder inside another
/// work tree is not a repository of its own.
#[test]
fn a_live_git_finds_the_repositories_below_a_workspace() {
    let Some(found) = nested_workspace() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let (dir, listing) = found;
    let names: Vec<&str> = listing.repos.iter().map(|f| f.dir.as_str()).collect();
    assert!(names.contains(&"alpha"), "{names:?}");
    assert!(
        names.contains(&"nested/beta"),
        "two levels are searched: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.starts_with("alpha/")),
        "a repository is not entered looking for more: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n.contains(".git")),
        "an administrative directory is no repository: {names:?}"
    );
    assert!(
        !listing.truncated,
        "a handful of folders is under every bound"
    );
    assert_eq!(names, {
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted
    });
    // A name the search did not find is refused, and nothing is read for it.
    assert_eq!(listing.find("../outside"), Err(NotListed));
    assert_eq!(listing.find("alpha/deeper"), Err(NotListed));
    assert!(listing.find("nested/beta").expect("listed").valid());
    drop(dir);
}

/// The bounds a search answers with are the ones the port states.
#[test]
fn a_search_states_its_own_bounds() {
    assert_eq!(MAX_DEPTH, 2);
    assert_eq!(MAX_REPOS, 24);
    assert_eq!(MAX_WATCHED, 2000);
}

/// A cached search answers only its own workspace and is redone when the structure
/// changes: a repository appearing is what invalidates it, not work inside one.
#[test]
fn a_live_git_cached_search_answers_one_workspace_and_rechecks_structure() {
    let Some(found) = nested_workspace() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let (dir, first) = found;
    let finder = Finder::new();
    let again = finder.find(dir.path(), None).expect("the first search");
    assert_eq!(again.repos.len(), first.repos.len(), "{:?}", again.repos);
    assert_eq!(finder.runs(), 1, "the search ran once");
    let cached = finder.find(dir.path(), None).expect("the cached answer");
    assert_eq!(finder.runs(), 1, "a cached answer asks nothing of git");
    assert_eq!(cached.repos.len(), again.repos.len());
    // A repository added below the workspace changes a directory the search read.
    let added = dir.path().join("gamma");
    std::fs::create_dir_all(&added).expect("create gamma");
    run_git_in(&added.to_string_lossy(), &["init", "--quiet"]);
    let after = finder
        .find(dir.path(), None)
        .expect("the search after a change");
    assert!(
        after.repos.iter().any(|f| f.dir == "gamma"),
        "{:?}",
        after.repos
    );
    assert_eq!(finder.runs(), 2, "the structure changed, so it ran again");
    // Work inside a repository moves neither watched directory nor marker.
    let notes = dir.path().join("gamma/notes.txt");
    std::fs::write(&notes, "committed\n").expect("write");
    run_git_in(&added.to_string_lossy(), &["add", "-A"]);
    run_git_in(
        &added.to_string_lossy(),
        &[
            "-c",
            "user.name=Reasonix Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "--quiet",
            "-m",
            "note",
        ],
    );
    let settled = finder
        .find(dir.path(), None)
        .expect("the answer after a commit");
    assert_eq!(finder.runs(), 2, "a commit is not a structure change");
    assert_eq!(settled.repos.len(), after.repos.len());
    // Another workspace is not answered from this one's cache.
    let other = scratch();
    finder
        .find(other.path(), None)
        .expect("the second workspace");
    assert_eq!(finder.runs(), 3, "a cache answers one workspace only");
    drop(dir);
}

/// A symbolic link is not followed out of the workspace, so the repository it
/// names is neither listed nor read.
#[test]
#[cfg(unix)]
fn a_live_git_skips_a_link_out_of_the_workspace() {
    let Some(outside) = single_repo() else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let workspace = scratch();
    std::os::unix::fs::symlink(outside.path(), workspace.path().join("linked")).expect("symlink");
    let listing = discover(workspace.path(), None).expect("the walk answered");
    let names: Vec<&str> = listing.repos.iter().map(|f| f.dir.as_str()).collect();
    assert!(
        !names.contains(&"linked"),
        "a link is not entered as a repository: {names:?}"
    );
    assert_eq!(listing.find("linked"), Err(NotListed));
    drop(outside);
}

/// A folder with no repositories answers an empty list rather than an error, so a
/// frontend shows "no version control" instead of a failure.
#[test]
fn a_live_git_lists_no_repositories_for_a_plain_folder() {
    if !super::run::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let dir = scratch();
    std::fs::create_dir_all(dir.path().join("plain")).expect("create plain");
    std::fs::write(dir.path().join("plain/keep.txt"), "text\n").expect("write");
    let listing = discover(dir.path(), None).expect("the walk answered");
    assert!(listing.repos.is_empty(), "{:?}", listing.repos);
    assert!(!listing.truncated);
    assert_eq!(listing.find(""), Err(NotListed));
}

/// A workspace that was not there when the answer was kept is searched again once
/// it is: the stamp carries existence, so a folder appearing is a structure change
/// and a cached answer never hides a repository that arrived after it.
#[test]
fn a_live_git_redoes_a_search_when_the_workspace_folder_appears() {
    if !super::run::git_available() {
        eprintln!("skipping: git is not installed");
        return;
    }
    let root = scratch();
    let later = root.path().join("later");
    let finder = Finder::new();
    let first = finder
        .find(&later, None)
        .expect("a missing folder still answers");
    assert!(first.repos.is_empty(), "{:?}", first.repos);
    finder.find(&later, None).expect("the cached answer");
    assert_eq!(finder.runs(), 1, "the same nothing is one answer");
    std::fs::create_dir_all(&later).expect("create the workspace folder");
    run_git_in(&later.to_string_lossy(), &["init", "--quiet"]);
    let after = finder
        .find(&later, None)
        .expect("the walk after the folder appears");
    assert_eq!(
        finder.runs(),
        2,
        "the folder appeared, so the answer is redone"
    );
    assert_eq!(after.repos.len(), 1, "{:?}", after.repos);
    assert_eq!(after.repos[0].dir, "");
}

/// The drift counts are the tree's own: a clean tree drifts by nothing, an edit
/// moves the line counts, an untracked path is counted once and never as lines.
#[test]
fn a_live_git_counts_what_the_tree_has_drifted_by() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let (plain, ok) = identity(&fx.repo, None);
    assert!(ok);
    assert_eq!(summary(&fx.repo, None).0, plain, "a clean tree is no drift");
    std::fs::write(
        std::path::Path::new(&fx.root).join("file.txt"),
        "one\ntwo\n",
    )
    .expect("write");
    std::fs::write(
        std::path::Path::new(&fx.root).join("fresh.txt"),
        "a\nb\nc\n",
    )
    .expect("write");
    let (info, ok) = summary(&fx.repo, None);
    assert!(ok);
    assert_eq!(info.added, 2, "{info:?}");
    assert_eq!(info.removed, 1, "{info:?}");
    assert_eq!(info.untracked, 1, "{info:?}");
    assert_eq!(info.name, plain.name);
    assert_eq!(info.branch, plain.branch);
}

/// Reads HEAD of the fixture, so no test depends on which branch name this
/// machine's `git init` chose.
fn head_id(fx: &Fixture) -> String {
    let out = fx
        .repo
        .run(&["rev-parse", "HEAD"], None)
        .expect("rev-parse");
    assert!(out.ok(), "{}", first_line(&out.stderr));
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .to_ascii_lowercase()
}

/// A workspace that is not itself a repository, with folders below it: two
/// repository tops, one of which holds a deeper repository of its own.
fn nested_workspace() -> Option<(tempfile::TempDir, Listing)> {
    if !super::run::git_available() {
        return None;
    }
    let dir = scratch();
    for name in ["alpha", "nested/beta"] {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).expect("create workspace folder");
        run_git_in(&path.to_string_lossy(), &["init", "--quiet"]);
    }
    let deep = dir.path().join("alpha/deeper");
    std::fs::create_dir_all(&deep).expect("create deeper folder");
    run_git_in(&deep.to_string_lossy(), &["init", "--quiet"]);
    let listing = discover(dir.path(), None).ok()?;
    Some((dir, listing))
}

/// One repository of its own, as the outside target of the link test.
#[cfg(unix)]
fn single_repo() -> Option<tempfile::TempDir> {
    if !super::run::git_available() {
        return None;
    }
    let dir = scratch();
    run_git_in(&dir.path().to_string_lossy(), &["init", "--quiet"]);
    Some(dir)
}

/// The transport is injectable, so the deadline's kill path is reachable with
/// no repository and nothing installed: a live child past its deadline comes
/// back stopped, and being stopped is not an answer the work gave.
#[test]
fn the_deadline_stops_a_live_child() {
    let program: &str = if cfg!(windows) { "ping" } else { "sleep" };
    let args: Vec<String> = if cfg!(windows) {
        ["-n", "30", "127.0.0.1"]
            .iter()
            .map(|a| (*a).to_owned())
            .collect()
    } else {
        vec!["30".to_owned()]
    };
    let started = Instant::now();
    let out = super::run::spawn(
        program,
        "",
        &args,
        &[],
        None,
        Some(started + Duration::from_millis(300)),
    )
    .expect("the OS utility starts");
    assert!(out.stopped, "the deadline stopped it: {out:?}");
    assert!(!out.ok());
    assert!(
        started.elapsed() < Duration::from_secs(15),
        "killed, not waited out: {:?}",
        started.elapsed()
    );
}

/// "git is not installed" and "git refused" are different identities: a program
/// that never started has no output to classify, so only the spawn failure's own
/// class travels, and it is the unavailable one.
#[test]
fn a_program_that_never_started_is_unavailable() {
    let err = super::run::spawn("reasonix-no-such-program-xyz", "", &[], &[], None, None)
        .expect_err("nothing bears that name");
    let git_err = GitError::from(err);
    assert!(matches!(git_err, GitError::Unavailable(_)), "{git_err:?}");
    assert_eq!(absence_of(&git_err).0, Some(Absence::Unavailable));
}

/// A linked worktree is its own checkout over one object store: it opens with
/// its own git dir and the shared common dir, and the parent's branch list
/// marks the held branch with the work tree that blocks a checkout of it.
#[test]
fn a_live_git_opens_a_linked_worktree_over_the_shared_store() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    run_git_in(
        &fx.root,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "side",
            "linked-wt",
            "HEAD",
        ],
    );
    let link = std::path::Path::new(&fx.root).join("linked-wt");
    let repo = Repo::open(&link, None).expect("the linked work tree opens");
    assert!(repo.valid());
    assert_eq!(
        repo.common_dir, fx.repo.common_dir,
        "one object store, two checkouts"
    );
    assert_ne!(repo.git_dir, fx.repo.git_dir);
    let (info, ok) = identity(&repo, None);
    assert!(ok && !info.detached && info.branch == "side", "{info:?}");
    let (list, _) = branches(&fx.repo, None).expect("the parent lists its refs");
    let side = list
        .iter()
        .find(|b| b.name == "side")
        .expect("side is local");
    assert!(
        !side.worktree.is_empty(),
        "a held branch names its tree: {side:?}"
    );
    // A driver set only in this work tree's per-worktree config is still
    // repository-authored and must not survive into the linked tree's reads.
    let link_dir = link.to_string_lossy().into_owned();
    run_git_in(&link_dir, &["config", "extensions.worktreeConfig", "true"]);
    run_git_in(
        &link_dir,
        &[
            "config",
            "--worktree",
            "filter.local.clean",
            "local-clean %f",
        ],
    );
    let overrides = super::drivers::driver_overrides(&link_dir, &[], &v(&["diff", "HEAD"]), None)
        .expect("the linked tree lists its config");
    assert!(
        overrides.iter().any(|o| o == "filter.local.clean="),
        "a worktree-scope driver is emptied like a local one: {overrides:?}"
    );
}

/// A bare repository has no work tree for the read side to inspect: opening it
/// is refused, never resolved against its object store.
#[test]
fn a_live_bare_repository_is_not_openable_as_a_work_tree() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    let bare = std::path::Path::new(&fx.root).join("bare.git");
    std::fs::create_dir_all(&bare).expect("create the bare dir");
    run_git_in(&bare.to_string_lossy(), &["init", "--quiet", "--bare"]);
    let err = Repo::open(&bare, None).expect_err("a bare repo has no work tree");
    assert!(
        matches!(err, GitError::NotRepository | GitError::Refused { .. }),
        "{err}"
    );
    assert_eq!(absence_of(&err).0, Some(Absence::Refused), "{err}");
}

/// A detached HEAD names itself by the short SHA, marks no branch current, and
/// still answers the drift counts for the commit it checked out.
#[test]
fn a_live_git_names_a_detached_head_by_short_sha() {
    let Some(fx) = Fixture::new(&[]) else {
        eprintln!("skipping: git is not installed");
        return;
    };
    run_git_in(&fx.root, &["checkout", "--detach", "--quiet"]);
    let head = head_id(&fx);
    let (info, ok) = identity(&fx.repo, None);
    assert!(ok, "a detached tree is still a repository");
    assert!(info.detached, "{info:?}");
    assert!(
        !info.branch.is_empty() && head.starts_with(&info.branch),
        "{info:?} vs {head}"
    );
    let (list, _) = branches(&fx.repo, None).expect("refs read");
    assert!(
        list.iter().all(|b| !b.current),
        "detached marks no branch: {list:?}"
    );
    let (sum, sum_ok) = summary(&fx.repo, None);
    assert!(
        sum_ok && sum.added == 0 && sum.removed == 0 && sum.untracked == 0,
        "{sum:?}"
    );
    assert_eq!(sum.branch, info.branch);
}

/// A repository with no commits has no HEAD to measure against: its files are
/// untracked with their own line counts, the branch still names the unborn ref,
/// and every well-formed commit id is "no such commit", never "bad request".
#[test]
fn a_live_git_reads_a_repository_with_no_commits() {
    let Some(()) = with_repo(&[], &[("fresh.txt", "a\nb\n")], |root| {
        let repo = Repo::open(std::path::Path::new(root), None).expect("git answered");
        let (changes, ok) = status(&repo, None).expect("the tree answered");
        assert!(ok);
        assert!(
            changes
                .iter()
                // Go's convention, kept: the newline count plus one, so a
                // newline-terminated file counts its closing line too.
                .any(|c| c.path == "fresh.txt" && c.status == "??" && c.insertions == Some(3)),
            "{changes:?}"
        );
        let (info, id_ok) = identity(&repo, None);
        assert!(
            id_ok && !info.detached && !info.branch.is_empty(),
            "{info:?}"
        );
        assert_eq!(
            commit_files(&repo, "0123456789a", None).unwrap_err(),
            CommitError::NoSuchCommit
        );
        let (text, _) = diff(&repo, "fresh.txt", None).expect("no HEAD needed for the diff");
        assert!(text.contains("+a"), "{text}");
    }) else {
        eprintln!("skipping: git is not installed");
        return;
    };
}
