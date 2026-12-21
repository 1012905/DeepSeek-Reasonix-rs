//! The creation machine (Go `worktree.go` `Create`/`CreateFrom`/
//! `CreateFromProgress`): a new branch and linked worktree under managed
//! storage, based on the source repository's committed head or a chosen ref.
//! Uncommitted source changes are reported, never copied or modified.

use std::time::Instant;

use super::error::WorktreeError;
use super::gate;
use super::inspect::{inspect_from, populate};
use super::rollback;
use super::run::{command_error, digest8, random_id};
use super::{CreateResult, PHASE_CHECKING_OUT, PHASE_CREATING, Progress, base_go, join, parent_go};
use crate::git::Repo;

/// How many times a random branch collision is retried (Go's loop bound).
const ATTEMPTS: usize = 5;

/// Why a create failed (Go's `(Result, error)` pair): a failure after the
/// worktree destination was chosen carries the partial result, because the
/// caller owns the cleanup (Go's "cancelled checkout returns cleanup
/// ownership"). The partial is boxed so the error stays small enough to
/// return by value.
#[derive(Debug)]
pub struct CreateError {
    pub cause: WorktreeError,
    pub partial: Option<Box<CreateResult>>,
}

/// Makes a new branch and linked worktree at `managed_root`, based on the
/// source repository's committed head (Go `Create`). Uncommitted source
/// changes are reported but never copied or modified. When the repository was
/// opened at a subdirectory, the result's workspace root points at the
/// corresponding subdirectory in the new worktree.
pub fn create(
    repo: &Repo,
    managed_root: &str,
    outer: Option<Instant>,
) -> Result<CreateResult, WorktreeError> {
    create_from(repo, managed_root, "", outer)
}

/// Starts an independent branch at a local or remote-tracking ref (Go
/// `CreateFrom`); an empty ref keeps `create`'s committed-head behavior. A
/// failed create rolls its own partial worktree back before returning.
pub fn create_from(
    repo: &Repo,
    managed_root: &str,
    ref_: &str,
    outer: Option<Instant>,
) -> Result<CreateResult, WorktreeError> {
    match create_from_progress(repo, managed_root, ref_, None, outer) {
        Ok(result) => Ok(result),
        Err(err) => {
            let Some(partial) = err.partial.filter(|p| !p.worktree_root.is_empty()) else {
                return Err(err.cause);
            };
            // Go rolls back under context.WithoutCancel: cleanup completes even
            // when the operation's own deadline stopped the create.
            match rollback::discard_unpublished(repo, managed_root, &partial, None) {
                Ok(()) => Err(err.cause),
                Err(rollback_err) => Err(WorktreeError::WithRollback {
                    cause: Box::new(err.cause),
                    rollback: Box::new(rollback_err),
                }),
            }
        }
    }
}

/// [`create_from`] with per-stage progress (Go `CreateFromProgress`): `report`
/// sees only the stages the machine has actually entered.
pub fn create_from_progress(
    repo: &Repo,
    managed_root: &str,
    ref_: &str,
    report: Option<&dyn Fn(Progress)>,
    outer: Option<Instant>,
) -> Result<CreateResult, CreateError> {
    let refused = |cause| CreateError {
        cause,
        partial: None,
    };
    let info = inspect_from(repo, ref_, outer).map_err(refused)?;
    let managed_root = managed_root.trim();
    if managed_root.is_empty() {
        return Err(refused(WorktreeError::StorageUnavailable));
    }
    create_storage(managed_root).map_err(|err| refused(WorktreeError::StorageCreate(err)))?;

    let repo_key = digest8(&info.repo.common_dir);
    let repo_base = {
        let base = base_go(&info.availability.repo_root);
        let safe = super::run::safe_path_component(&base);
        if safe.is_empty() {
            "repository".to_owned()
        } else {
            safe
        }
    };

    for _ in 0..ATTEMPTS {
        let id = random_id().map_err(refused)?;
        let branch = format!("reasonix/delivery-{}-{}", stamp(), id);
        let worktree_root = join(managed_root, &[&repo_key, &id, &repo_base]);
        let worktree_root = worktree_root.to_string_lossy().into_owned();
        let partial = CreateResult {
            workspace_root: worktree_root.clone(),
            worktree_root: worktree_root.clone(),
            source_root: info.availability.repo_root.clone(),
            branch: branch.clone(),
            head: info.head.clone(),
            source_dirty: info.availability.source_dirty,
        };
        report_progress(
            report,
            Progress {
                phase: PHASE_CREATING.to_owned(),
                branch: branch.clone(),
                workspace_root: worktree_root.clone(),
            },
        );
        match std::fs::metadata(&worktree_root) {
            Ok(_) => continue,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(refused(WorktreeError::DestinationInspect(err.to_string()))),
        }
        let parent = parent_go(&worktree_root);
        if let Err(err) = std::fs::create_dir_all(&parent) {
            return Err(refused(WorktreeError::WorktreeParentCreate(
                err.to_string(),
            )));
        }

        // --no-checkout, then populate through the identity the new worktree
        // resolves to: the reset's driver listing sees an includeIf keyed on
        // that worktree's gitdir or new branch (a checkout during add would
        // not). A random branch collision is retryable; any other failure
        // leaves the partial directory untouched rather than risk deleting
        // user data after git returned an ambiguous failure.
        let out = gate::run_worktree(
            &info.repo,
            &[
                "add",
                "--no-checkout",
                "-b",
                &branch,
                &worktree_root,
                &info.head,
            ],
            outer,
        );
        let out = match out {
            Ok(out) => out,
            Err(err) => {
                return Err(CreateError {
                    cause: WorktreeError::GitCommand {
                        context: "create Git worktree",
                        detail: err.to_string(),
                        stderr: String::new(),
                    },
                    partial: Some(Box::new(partial)),
                });
            }
        };
        if !out.ok() {
            if out.stderr.to_lowercase().contains("already exists") {
                continue;
            }
            return Err(CreateError {
                cause: command_error("create Git worktree", &out),
                partial: Some(Box::new(partial)),
            });
        }
        report_progress(
            report,
            Progress {
                phase: PHASE_CHECKING_OUT.to_owned(),
                branch: branch.clone(),
                workspace_root: worktree_root.clone(),
            },
        );
        populate(&worktree_root, &info.head, outer).map_err(|cause| CreateError {
            cause,
            partial: Some(Box::new(partial.clone())),
        })?;

        let prefix = info.prefix.trim().trim_matches('/').to_owned();
        let selected_root = if !prefix.is_empty() && prefix != "." {
            let selected = join(&worktree_root, &[&prefix]);
            let selected = selected.to_string_lossy().into_owned();
            match std::fs::metadata(&selected) {
                Ok(meta) if meta.is_dir() => selected,
                _ => {
                    return Err(CreateError {
                        cause: WorktreeError::SubdirectoryMissing(prefix),
                        partial: Some(Box::new(partial)),
                    });
                }
            }
        } else {
            worktree_root.clone()
        };
        return Ok(CreateResult {
            workspace_root: selected_root,
            worktree_root,
            source_root: info.availability.repo_root.clone(),
            branch,
            head: info.head.clone(),
            source_dirty: info.availability.source_dirty,
        });
    }
    Err(refused(WorktreeError::Exhausted))
}

fn report_progress(report: Option<&dyn Fn(Progress)>, progress: Progress) {
    if let Some(report) = report {
        report(progress);
    }
}

/// The managed storage directory, private where the platform supports it (Go
/// `os.MkdirAll(managedRoot, 0o700)`).
fn create_storage(managed_root: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(managed_root)
            .map_err(|err| err.to_string())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(managed_root).map_err(|err| err.to_string())
    }
}

/// Go's `20060102-150405` branch stamp, in local time.
fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}
