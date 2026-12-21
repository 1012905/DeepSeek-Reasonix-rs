//! The repository-defined drivers (Go `drivers.go` + `programs.go`): the `-c`
//! entries that empty every filter and merge driver a repository's own config
//! names, so an inspecting command runs no program the repository chose.
//!
//! Anything not listed as driver-free is inspected, so an unknown or
//! content-reading subcommand fails closed.

use crate::git::RepositoryDrivers;
use crate::git::args::subcommand_index;
use crate::git::run::{Spawned, run_git};
use std::time::Instant;

/// The config scopes a repository's author controls; includes are reported
/// under the scope of the file that includes them (Go `repositoryScopes`).
pub const REPOSITORY_SCOPES: &[&str] = &["local", "worktree"];

/// Subcommands that never convert file content or recurse into submodules,
/// whatever their options: they handle refs, the index and tree objects (Go
/// `driverFree`). Anything not named here is listed.
const DRIVER_FREE: &[&str] = &[
    "version",
    "rev-parse",
    "symbolic-ref",
    "write-tree",
    "ls-tree",
    "rev-list",
    "show-ref",
    "for-each-ref",
    "merge-base",
];

/// Whether the subcommand at `sub` cannot run a repository's drivers.
pub fn driver_free(sub: Option<usize>, args: &[String]) -> bool {
    sub.is_some_and(|i| DRIVER_FREE.contains(&args[i].as_str()))
}

/// The keys through which a git read runs a program: change detection, content
/// conversion, external diff, signature checks (Go `programKeys`).
pub const PROGRAM_KEYS: &str = r"^(core\.fsmonitor|diff\.external|diff\..+\.(textconv|command)|filter\..+\.(clean|smudge|process)|gpg\.program|gpg\..+\.program)$";

/// The keys whose values name a driver an invocation would run (Go
/// `drivers.go:37`).
pub const DRIVER_KEYS: &str = r"^(filter|merge)\.|^submodule\.recurse$";

/// Whether `sub` names a subcommand whose drivers must be listed before it runs.
pub fn needs_drivers(args: &[String]) -> bool {
    let sub = subcommand_index(args);
    sub.is_some() && !driver_free(sub, args)
}

/// The `-c` entries that neutralize one repository's drivers for the command
/// `args` names, or the refusal to start it at all. The listing runs with the
/// same leading global options, so `-C` and `--git-dir` resolve the repository
/// the invocation will.
pub fn driver_overrides(
    dir: &str,
    repo_env: &[String],
    args: &[String],
    deadline: Option<Instant>,
) -> Result<Vec<String>, RepositoryDrivers> {
    let Some(sub) = subcommand_index(args) else {
        return Ok(Vec::new());
    };
    if DRIVER_FREE.contains(&args[sub].as_str()) {
        return Ok(Vec::new());
    }
    let globals: Vec<String> = args[..sub].to_vec();
    let mut listing = list_config(dir, repo_env, &globals, DRIVER_KEYS, true, deadline);
    let mut scoped = true;
    if listing.stopped {
        return Err(refused(&listing));
    }
    if listing.code == Some(129) {
        // Git before 2.26 has no --show-scope; every definition is then
        // treated as repository-authored.
        listing = list_config(dir, repo_env, &globals, DRIVER_KEYS, false, deadline);
        scoped = false;
        if listing.stopped {
            return Err(refused(&listing));
        }
    }
    if listing.ok() {
        return overrides_for(&listing.stdout, scoped);
    }
    // Exit 1 is git answering "no such key", which is an answer.
    if listing.code == Some(1) {
        return Ok(Vec::new());
    }
    Err(refused(&listing))
}

/// The program-running keys a repository defines for itself (Go
/// `RepositoryPrograms`). A listing that fails is an error and never an empty
/// list: "none" and "unknown" are different claims.
pub fn repository_programs(
    dir: &str,
    deadline: Option<Instant>,
) -> Result<Vec<String>, RepositoryDrivers> {
    let out = list_config(dir, &[], &[], PROGRAM_KEYS, true, deadline);
    // 1 is no such key and 128 is not a repository, or a config git itself
    // refuses, in which case a read fails before it can run anything.
    if matches!(out.code, Some(1) | Some(128)) && !out.stopped {
        return Ok(Vec::new());
    }
    if !out.ok() {
        return Err(refused(&out));
    }
    let fields = nul_fields(&out.stdout);
    let mut keys: Vec<String> = Vec::new();
    let mut i = 0;
    while i + 1 < fields.len() {
        let key = &fields[i + 1];
        if REPOSITORY_SCOPES.contains(&fields[i].as_str()) && !key.is_empty() && !keys.contains(key)
        {
            keys.push(key.clone());
        }
        i += 2;
    }
    Ok(keys)
}

/// Runs one `git config` listing with the caller's leading global options.
fn list_config(
    dir: &str,
    repo_env: &[String],
    globals: &[String],
    pattern: &str,
    scoped: bool,
    deadline: Option<Instant>,
) -> Spawned {
    let mut query: Vec<String> = globals.to_vec();
    query.push("config".to_owned());
    if scoped {
        query.push("--show-scope".to_owned());
    }
    query.push("--name-only".to_owned());
    query.push("-z".to_owned());
    query.push("--get-regexp".to_owned());
    query.push(pattern.to_owned());
    let argv = crate::git::args::args(dir, &[], &query);
    run_git(dir, &argv, repo_env, deadline).unwrap_or_else(|err| Spawned {
        code: None,
        stdout: Vec::new(),
        stderr: err.0.into_bytes(),
        stopped: false,
    })
}

/// Turns NUL-separated config key names — each preceded by its scope when
/// scoped — into `-c` entries (Go `overridesFor`). Keys without a subsection
/// name no driver.
pub fn overrides_for(out: &[u8], scoped: bool) -> Result<Vec<String>, RepositoryDrivers> {
    let fields = nul_fields(out);
    let step = if scoped { 2 } else { 1 };
    let mut overrides: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut i = 0;
    while i + step - 1 < fields.len() {
        let scope = fields[i].clone();
        let key = fields[i + step - 1].clone();
        i += step;
        if scoped && !REPOSITORY_SCOPES.contains(&scope.as_str()) {
            continue;
        }
        if key == "submodule.recurse" {
            // Only a repository-authored value is overridden, so a user's own
            // global choice stays in force outside such repositories.
            if !seen.iter().any(|k| k == "submodule.recurse") {
                seen.push(key);
                overrides.push("submodule.recurse=false".to_owned());
            }
            continue;
        }
        let mut parts = key.splitn(2, '.');
        let section = parts.next().unwrap_or_default();
        let rest = parts.next().unwrap_or("");
        let Some(dot) = rest.rfind('.').filter(|d| *d > 0) else {
            continue;
        };
        let name = &rest[..dot];
        let driver = format!("{section}.{name}");
        if seen.contains(&driver) {
            continue;
        }
        seen.push(driver.clone());
        if name.contains('=') {
            // `-c` splits at the first `=`, so such a name cannot be addressed.
            return Err(RepositoryDrivers(format!("driver {driver}")));
        }
        let prefix = format!("{driver}.");
        match section {
            // An empty command is no filter; required=false keeps the
            // now-absent filter from failing the invocation.
            "filter" => overrides.extend(
                ["clean=", "smudge=", "process=", "required=false"]
                    .iter()
                    .map(|tail| format!("{prefix}{tail}")),
            ),
            // An empty driver fails the merge of that path as a conflict.
            "merge" => overrides.push(format!("{prefix}driver=")),
            _ => {}
        }
    }
    Ok(overrides)
}

/// Splits a `-z` listing the way Go does: one trailing NUL trimmed, then the
/// separator.
fn nul_fields(out: &[u8]) -> Vec<String> {
    let trimmed = out.strip_suffix(b"\x00").unwrap_or(out);
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split(|b| *b == 0)
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect()
}

/// The refusal for a listing that did not answer. git's own bounded first line
/// is the detail; the identity is the variant, never this text.
fn refused(out: &Spawned) -> RepositoryDrivers {
    if out.stopped {
        return RepositoryDrivers("the driver listing was stopped by its deadline".to_owned());
    }
    RepositoryDrivers(crate::git::first_line(&out.stderr))
}
