//! worktree 目录布局：仓库目录名、分支 slug 与稳定 hash

use std::path::{Path, PathBuf};

use crate::path::{display_slash, normalize};

/// worktree 根下的仓库目录：仓库名 slug + 主 checkout 路径的 8 位 hash
pub fn worktree_repo_dir(root: &Path, main: &Path) -> PathBuf {
    let name = main
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "repo".to_owned());
    let key = worktree_key(main);
    root.join(format!("{}-{:08x}", slug(&name), fnv1a(&key) as u32))
}

/// 某个分支在 worktree 根下的路径；`ordinal` 为 0 用分支 slug，其余追加 `-n`
pub fn worktree_path(root: &Path, main: &Path, branch: &str, ordinal: u32) -> PathBuf {
    let leaf = slug(branch);
    let leaf = if ordinal == 0 {
        leaf
    } else {
        format!("{leaf}-{ordinal}")
    };
    worktree_repo_dir(root, main).join(leaf)
}

/// 仓库键：主 checkout 词法归一化后的显示串；Windows 段名不区分大小写
fn worktree_key(main: &Path) -> String {
    let text = display_slash(&normalize(main));
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// 目录/分支名 slug：保留字母数字与 `-_.`，其余折成 `-`，首尾的 `-` 与 `.` 去掉
fn slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut dash = false;
    for ch in text.chars() {
        if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            out.push(ch);
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_matches(|ch| matches!(ch, '-' | '.'));
    if trimmed.is_empty() {
        "repo".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// FNV-1a 64：路径短、稳定，不引新依赖
fn fnv1a(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_paths_are_stable_and_flatten_branch_names() {
        let root = Path::new("/wt-root");
        let main = Path::new("/work/agent-tui");
        let first = worktree_path(root, main, "feat/x", 0);
        assert_eq!(first, worktree_path(root, main, "feat/x", 0));
        assert_eq!(first.file_name().unwrap(), "feat-x");
        assert_eq!(
            worktree_path(root, main, "feat/x", 2).file_name().unwrap(),
            "feat-x-2"
        );
        let repo = worktree_repo_dir(root, main);
        assert_eq!(repo.parent(), Some(root));
        let name = repo.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("agent-tui-"), "{name}");
        assert_eq!(name.len(), "agent-tui-".len() + 8);
    }
}
