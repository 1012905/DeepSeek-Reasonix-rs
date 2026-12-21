//! The ancestor check before any apply (Go `apply_ancestors.go`): git trees
//! name directory entries, not paths reached through directory links, so every
//! ancestor of a change is checked before hashing leaves or publishing any
//! sibling change.

use std::collections::HashMap;

use super::candidate::Change;
use super::error::WorktreeError;
use super::{from_slash, is_local, join, parent_go};

/// Every ancestor of every deletion must be a real directory (Go
/// `checkApplyAncestors`): a change whose parent is a link — a leaf the tree
/// never names through — is a conflict, and a change that escapes the folder
/// the snapshot was taken of is refused outright.
pub(crate) fn check_apply_ancestors(
    work_tree: &str,
    changes: &[Change],
) -> Result<(), WorktreeError> {
    let mut checked: HashMap<String, bool> = HashMap::new();
    let mut conflicts: Vec<String> = Vec::new();
    for change in changes {
        let native = from_slash(&change.path);
        if !is_local(&native) {
            return Err(WorktreeError::OutsideWorkspace(change.path.clone()));
        }
        let mut parents: Vec<String> = Vec::new();
        let mut parent = parent_go(&native);
        while parent != "." {
            let next = parent_go(&parent);
            if next == parent {
                return Err(WorktreeError::OutsideWorkspace(change.path.clone()));
            }
            parents.push(parent.clone());
            parent = next;
        }
        parents.reverse();
        for ancestor in &parents {
            let blocked = match checked.get(ancestor) {
                Some(blocked) => *blocked,
                None => match std::fs::symlink_metadata(join(work_tree, &[ancestor])) {
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                    Err(err) => {
                        return Err(WorktreeError::AncestorInspect(format!("{ancestor}: {err}")));
                    }
                    Ok(meta) => {
                        let blocked = !meta.is_dir();
                        checked.insert(ancestor.clone(), blocked);
                        blocked
                    }
                },
            };
            if blocked {
                conflicts.push(change.path.clone());
                break;
            }
        }
    }
    if !conflicts.is_empty() {
        return Err(WorktreeError::ApplyConflict(conflicts));
    }
    Ok(())
}
