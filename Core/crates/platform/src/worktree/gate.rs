//! One gate per repository (Go `worktree_gate.go`): `worktree add` creates a
//! new entry's directory before it writes the entry's files, and every
//! worktree command reads each entry's commondir and dies on one it finds
//! empty — so the worktree subcommands of one repository run one at a time in
//! this process, and waiting for the gate honors the operation deadline.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::Instant;

use super::error::WorktreeError;
use super::run::{self, Run};
use crate::git::Repo;

static GATES: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();

fn worktree_gate(common_dir: &str) -> Arc<Mutex<()>> {
    let map = GATES.get_or_init(|| Mutex::new(HashMap::new()));
    let key = crate::path_clean::clean_lexical(Path::new(common_dir))
        .to_string_lossy()
        .into_owned();
    let mut guard = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn hold_gate(
    gate: &Mutex<()>,
    outer: Option<Instant>,
) -> Result<MutexGuard<'_, ()>, WorktreeError> {
    let Some(outer) = outer else {
        return Ok(gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
    };
    loop {
        match gate.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::Poisoned(poisoned)) => {
                return Ok(poisoned.into_inner());
            }
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= outer {
                    return Err(WorktreeError::GitCommand {
                        context: "the repository's worktree gate did not free",
                        detail: "the operation's deadline passed while another worktree command held the gate".to_owned(),
                        stderr: String::new(),
                    });
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
}

/// Runs `git worktree <args...>` for one repository at a time per common dir
/// (Go `runWorktree`).
pub(crate) fn run_worktree(
    repo: &Repo,
    args: &[&str],
    outer: Option<Instant>,
) -> Result<Run, WorktreeError> {
    let gate = worktree_gate(&repo.common_dir);
    let _held = hold_gate(&gate, outer)?;
    let mut full: Vec<&str> = Vec::with_capacity(args.len() + 1);
    full.push("worktree");
    full.extend_from_slice(args);
    run::run(repo, &full, outer)
}
