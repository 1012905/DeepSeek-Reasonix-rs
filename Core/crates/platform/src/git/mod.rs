//! The git substrate (Go `internal/platform/gitcmd`): one argument vector in
//! front of one program, hardened so a repository's own configuration cannot
//! run a program while the host is only reading it.
//!
//! This is a security boundary, not a helper. Every read the kernel makes about
//! a working tree goes through [`Repo`], which carries the baseline `-c` pins,
//! the repository-defined-driver overrides, the operand screen, and the
//! environment that drops prompts and credential helpers. A change here that
//! drops a pin is a hole, not a simplification.
//!
//! The write arms for the index, the commit, the branch and the remote
//! (`gitcommit`: stage, unstage, discard, snapshot, commit; `branches`: switch;
//! `gitpush`: preview, push) are here. Proposing a commit message needs a model
//! round trip, so it is not a substrate call and lives above this crate.

mod args;
mod drivers;
mod env;
mod repo;
mod run;

// The read-side families keep the Go package names they mirror (`gitstatus`,
// `gitrepos`, …) so a caller reads `git::status::status` the way Go reads
// `gitstatus.Status`.
pub mod branches;
pub mod commits;
pub mod gitcommit;
pub mod gitpush;
pub mod history;
pub mod repos;
pub mod status;
pub mod summary;

#[cfg(test)]
mod gitcommit_tests;
#[cfg(test)]
mod tests;

pub use args::{
    BASE_CONFIG, DEV_NULL, args, args_for, dir_operand, harden_subcommand, is_refused_option,
    screen, subcommand_index,
};
pub use drivers::{
    DRIVER_KEYS, PROGRAM_KEYS, REPOSITORY_SCOPES, driver_free, driver_overrides, needs_drivers,
    overrides_for, repository_programs,
};
pub use env::{env_keeps, first_line, git_env, storage_override};
pub(crate) use repo::strip_verbatim;
pub use repo::{Absence, GIT_READ_TIMEOUT, GitError, Repo, absence_of, absolute, real_path};
pub use run::{
    GIT_PROGRAM, SpawnError, Spawned, git_available, run_git, spawn, unavailable_probe_timeout,
};

/// What one invocation was asked to do: the caller's subcommand and operands,
/// before any hardening. Kept as owned strings because the argument list grows
/// through the pipeline (screen, driver listing, pins, `-C`).
pub type Argv = Vec<String>;

/// A repository-defined driver could not be listed or neutralized, so the
/// invocation was not started (Go `ErrRepositoryDrivers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryDrivers(pub String);

impl std::fmt::Display for RepositoryDrivers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "repository-defined git drivers cannot be neutralized: {}",
            self.0
        )
    }
}

impl std::error::Error for RepositoryDrivers {}

/// An argument names an option that makes git run a program the caller did not
/// name (Go `ErrOptionRefused`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionRefused(pub String);

impl std::fmt::Display for OptionRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "option runs a program and is refused: {}", self.0)
    }
}

impl std::error::Error for OptionRefused {}
