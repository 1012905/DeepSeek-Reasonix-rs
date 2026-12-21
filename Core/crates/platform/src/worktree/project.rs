//! The managed-checkout to source-project mapping (Go `project.go`): a linked
//! worktree checkout maps back to its main checkout's corresponding folder,
//! while unknown or missing git identities keep their own directory.

use super::identity;
use super::{base_go, go_rel, is_local, is_managed_path, join, parent_go};
use crate::git::real_path;

/// Maps a managed checkout to its main checkout's corresponding folder (Go
/// `ProjectRoot`). Unknown or missing git identities keep their own directory.
pub fn project_root(root: &str, managed_root: &str) -> String {
    if !is_managed_path(root, managed_root) {
        return root.to_owned();
    }
    let info = identity::describe(root);
    if info.repo_dir.is_empty()
        || info.repo_dir == info.git_dir
        || base_go(&info.repo_dir) != ".git"
    {
        return root.to_owned();
    }
    let Some(managed) = real_path(managed_root) else {
        return root.to_owned();
    };
    let managed = managed.to_string_lossy().into_owned();
    if !is_managed_path(&info.checkout_root, &managed)
        || !is_local(&info.prefix)
        || !registered_checkout(&info)
    {
        return root.to_owned();
    }
    join(&parent_go(&info.repo_dir), &[&info.prefix])
        .to_string_lossy()
        .into_owned()
}

/// Whether the worktree registration under the repository's own git dir names
/// this checkout back (Go `registeredCheckout`). The registration read is
/// confined to the repository's git dir: the resolved path must stay inside
/// it, the way Go's `os.Root` read does, so a symlink inside cannot borrow a
/// registration from elsewhere.
fn registered_checkout(info: &identity::Info) -> bool {
    let Some(rel) = go_rel(&info.repo_dir, &info.git_dir) else {
        return false;
    };
    if !is_local(&rel) {
        return false;
    }
    let registration = join(&info.repo_dir, &[&rel, "gitdir"]);
    let Some(real) = real_path(&registration.to_string_lossy()) else {
        return false;
    };
    let Some(repo_real) = real_path(&info.repo_dir) else {
        return false;
    };
    if !is_managed_path(&real.to_string_lossy(), &repo_real.to_string_lossy()) {
        return false;
    }
    let Ok(body) = std::fs::read(&real) else {
        return false;
    };
    let backlink = String::from_utf8_lossy(&body).trim().to_owned();
    if backlink.is_empty() {
        return false;
    }
    let backlink_path = std::path::PathBuf::from(&backlink);
    let backlink_path = if backlink_path.is_absolute() {
        backlink_path
    } else {
        join(&info.git_dir, &[&backlink])
    };
    let Some(marker) = real_path(&backlink_path.to_string_lossy()) else {
        return false;
    };
    if base_go(&marker.to_string_lossy()) != ".git" {
        return false;
    }
    go_rel(&info.checkout_root, &parent_go(&marker.to_string_lossy())).is_some_and(|rel| rel == ".")
}
