//! The argument vector (Go `gitcmd.go`): the baseline `-c` pins, the caller's
//! extra config layered after them, and the per-subcommand flags that disable
//! repository-configured programs. Pure — no process, no repository — so the
//! pins are checkable without git installed.

use crate::git::{Argv, OptionRefused};

/// The null device, spelled as the platform names it (Go `os.DevNull`).
pub const DEV_NULL: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// The hooks pin, spelled inside the constant because a `concat!` cannot read
/// one (Go `"core.hooksPath=" + os.DevNull`).
const HOOKS_PIN: &str = if cfg!(windows) {
    "core.hooksPath=NUL"
} else {
    "core.hooksPath=/dev/null"
};

/// The `-c` override set every invocation carries (Go `baseConfig`).
///
/// An empty `core.fsmonitor` rather than `false`: git before 2.35.2 reads
/// "false" as a hook name, and an index refresh executes it when the repository
/// sets one. `gpg.*.program` are empty because a signature format runs them for
/// any signed object whatever the repository names, and `diff.submodule=short`
/// because an inline submodule diff starts a git process that reads that
/// submodule's own config.
pub const BASE_CONFIG: &[&str] = &[
    "core.fsmonitor=",
    "maintenance.auto=false",
    "gc.auto=0",
    HOOKS_PIN,
    "log.showSignature=false",
    "merge.verifySignatures=false",
    "gpg.program=",
    "gpg.ssh.program=",
    "gpg.x509.program=",
    "diff.submodule=short",
    "safe.bareRepository=explicit",
];

/// The subcommands a user's own `submodule.recurse=true` would carry into each
/// submodule, where that submodule's config applies (Go `noRecurse`).
const NO_RECURSE: &[&str] = &[
    "checkout",
    "switch",
    "restore",
    "reset",
    "merge",
    "read-tree",
];

/// Git's global options that take their value as the next argument when not
/// written with `=` (Go `globalsWithValue`).
const GLOBALS_WITH_VALUE: &[&str] = &[
    "-C",
    "-c",
    "--git-dir",
    "--work-tree",
    "--namespace",
    "--config-env",
    "--super-prefix",
    "--attr-source",
];

/// Global options that load configuration or code from a place the caller did
/// not name (Go `globalRefused`). The first entry is checked outright.
const GLOBAL_REFUSED: &[&str] = &["-c", "--config-env", "--exec-path"];

/// Long options that start a program or write a named file, for every
/// subcommand (Go `longRefused`). Git accepts any unambiguous prefix, so each
/// is matched by prefix.
const LONG_REFUSED: &[&str] = &[
    "--upload-pack",
    "--receive-pack",
    "--exec",
    "--config",
    "--ext-diff",
    "--textconv",
    "--output",
    "--open-files-in-pager",
    "--remote",
];

/// Short option letters that do the same, per subcommand (Go `shortRefused`).
/// A letter is refused anywhere in a bundle such as `-qu`.
const SHORT_REFUSED: &[(&str, char)] = &[
    ("clone", 'u'),
    ("clone", 'c'),
    ("fetch", 'u'),
    ("pull", 'u'),
    ("ls-remote", 'u'),
    ("grep", 'O'),
    ("rebase", 'x'),
];

/// Subcommands where `--remote` names a ref filter or a submodule mode rather
/// than a program source (Go `remoteOK`).
const REMOTE_OK: &[&str] = &["branch", "submodule", "for-each-ref"];

/// The hardened argv for one invocation on the running platform (Go `Args`):
/// the baseline pins, the caller's extra config after them, `-C <dir>`, then the
/// caller's arguments with their subcommand flags. A call site can add config,
/// never drop it.
pub fn args(dir: &str, extra_config: &[String], argv: &[String]) -> Argv {
    args_for(std::env::consts::OS, dir, extra_config, argv)
}

/// The argv for a named platform (Go `argsFor`), so the Windows-only pin is
/// reachable from a test on any runner.
pub fn args_for(goos: &str, dir: &str, extra_config: &[String], args: &[String]) -> Argv {
    let mut out: Argv = Vec::with_capacity(BASE_CONFIG.len() * 2 + args.len() + 4);
    for cfg in BASE_CONFIG {
        out.push("-c".to_owned());
        out.push((*cfg).to_owned());
    }
    if goos == "windows" {
        out.push("-c".to_owned());
        out.push("core.longpaths=true".to_owned());
    }
    for cfg in extra_config {
        if !cfg.is_empty() {
            out.push("-c".to_owned());
            out.push(cfg.clone());
        }
    }
    if subcommand_index(args).is_some_and(|sub| NO_RECURSE.contains(&args[sub].as_str())) {
        out.push("-c".to_owned());
        out.push("submodule.recurse=false".to_owned());
    }
    if !dir.is_empty() {
        out.push("-C".to_owned());
        out.push(dir_operand(dir));
    }
    out.extend(harden_subcommand(args));
    out
}

/// Spells a directory that starts with `-` as `./dir`, the same directory, so
/// no `-C` value can be read as an option (Go `dirOperand`).
pub fn dir_operand(dir: &str) -> String {
    if dashed(dir) {
        format!("./{dir}")
    } else {
        dir.to_owned()
    }
}

/// Whether an argument reads as an option rather than an operand.
fn dashed(arg: &str) -> bool {
    arg.starts_with('-') && arg.len() > 1
}

/// The position of the subcommand in `args`, past any global options, or `None`
/// when `args` names none (Go `subcommandIndex`).
pub fn subcommand_index(args: &[String]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if !a.starts_with('-') {
            return Some(i);
        }
        if GLOBALS_WITH_VALUE.contains(&a) {
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

/// Adds the flags that disable repository-configured programs for the
/// subcommands that can invoke them (Go `hardenSubcommand`), right after the
/// subcommand, and only where the caller has not already chosen that option.
pub fn harden_subcommand(args: &[String]) -> Argv {
    let Some(sub) = subcommand_index(args) else {
        return args.to_vec();
    };
    let rest = &args[sub + 1..];
    let name = args[sub].as_str();
    let mut add: Vec<&str> = Vec::new();
    if matches!(name, "diff" | "log" | "show") {
        for flag in ["--no-ext-diff", "--no-textconv"] {
            if !rest.iter().any(|a| a == flag) {
                add.push(flag);
            }
        }
    }
    if matches!(name, "diff" | "status")
        && !rest.iter().any(|a| a.starts_with("--ignore-submodules"))
    {
        add.push("--ignore-submodules=dirty");
    }
    if add.is_empty() {
        return args.to_vec();
    }
    let mut out: Argv = args[..=sub].to_vec();
    out.extend(add.iter().map(|s| (*s).to_owned()));
    out.extend(rest.iter().cloned());
    out
}

/// Refuses an argument that makes git run a program or write a file the caller
/// did not name (Go `screen`): arguments after `--` are operands and are never
/// options, so only a value that is not an option reaches out unchecked.
pub fn screen(args: &[String]) -> Result<Argv, OptionRefused> {
    let sub = subcommand_index(args);
    let mut out: Argv = Vec::with_capacity(args.len());
    let mut operands = false;
    for (i, a) in args.iter().enumerate() {
        if !dashed(a) || operands {
            out.push(a.clone());
            continue;
        }
        if a == "--" {
            operands = true;
            out.push(a.clone());
            continue;
        }
        if is_refused_option(args, sub, i) {
            return Err(OptionRefused(a.clone()));
        }
        out.push(a.clone());
    }
    Ok(out)
}

/// Whether `args[i]` is a refused option (Go `refusedOption`).
pub fn is_refused_option(args: &[String], sub: Option<usize>, i: usize) -> bool {
    let name = args[i].split('=').next().unwrap_or_default();
    let Some(sub) = sub else {
        return name == "-c" || global_name(name);
    };
    if i < sub {
        return name == "-c" || global_name(name);
    }
    if i == sub {
        return false;
    }
    if name.starts_with("--") {
        for denied in LONG_REFUSED {
            if name.len() > 2 && denied.starts_with(name) {
                return *denied != "--remote" || !REMOTE_OK.contains(&args[sub].as_str());
            }
        }
        return false;
    }
    if name.len() < 2 {
        return false;
    }
    let sub_name = args[sub].as_str();
    name[1..].chars().any(|c| {
        SHORT_REFUSED
            .iter()
            .any(|(cmd, ch)| *cmd == sub_name && *ch == c)
    })
}

/// Whether `name` is an unambiguous prefix of a refused global option other than
/// `-c` (Go `globalName`).
fn global_name(name: &str) -> bool {
    GLOBAL_REFUSED[1..]
        .iter()
        .any(|g| name.len() > 2 && g.starts_with(name))
}
