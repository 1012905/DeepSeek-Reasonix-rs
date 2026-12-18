//! 仓库发现：`.git` 标记、git 目录、主 checkout 与 HEAD 分支
//!
//! 全是文件读取，不起子进程；`.git` 可以是目录，也可以是 worktree/submodule 的
//! `gitdir:` 指针

use std::path::{Path, PathBuf};

use crate::path::normalize;

/// 目录所属仓库的当前分支：从 `dir` 向上找最近的 `.git`，读 `HEAD` 的引用。
/// 分离头没有分支名，返回 `None`
pub fn branch(dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(discover(dir)?.git_dir.join("HEAD")).ok()?;
    // `trim` 吃掉行尾换行；分支名本身不含空白
    let reference = head.trim().strip_prefix("ref: ")?;
    reference.strip_prefix("refs/heads/").map(str::to_owned)
}

/// 目录所属仓库的主 checkout：worktree 归主 checkout，子目录归仓库根
///
/// 纯文件读取：`.git` 是目录时取父目录；是 `gitdir:` 指针时读目标里的
/// `commondir`，公共 git 目录叫 `.git` 且父目录存在，父目录就是主 checkout。
/// submodule 没有 `commondir`，退到指针所在目录的父目录，自成一组
pub fn workspace_root(dir: &Path) -> Option<PathBuf> {
    let repo = discover(dir)?;
    if let Some(common) = common_git_dir(&repo.git_dir)
        && common.is_dir()
        && common.file_name().is_some_and(|name| name == ".git")
        && let Some(root) = common.parent()
        && root.is_dir()
    {
        return Some(root.to_path_buf());
    }
    repo.marker.parent().map(Path::to_path_buf)
}

/// 最近的 `.git` 标记与它指向的 git 目录；文件形态是 worktree/submodule 的指针
fn discover(dir: &Path) -> Option<Repo> {
    // 相对路径的祖先链最后一段是空路径，join 后会落回进程 cwd，跳过
    for path in dir.ancestors().filter(|path| !path.as_os_str().is_empty()) {
        let marker = path.join(".git");
        let Ok(metadata) = std::fs::metadata(&marker) else {
            continue;
        };
        if metadata.is_dir() {
            return Some(Repo {
                git_dir: marker.clone(),
                marker,
            });
        }
        // 指针文件读不出来或没有 `gitdir:` 就当没有仓库，不再往上看
        let pointer = std::fs::read_to_string(&marker).ok()?;
        let target = Path::new(pointer.trim().strip_prefix("gitdir:")?.trim());
        let target = if target.is_absolute() {
            target.to_path_buf()
        } else {
            normalize(&path.join(target))
        };
        return Some(Repo {
            marker,
            git_dir: target,
        });
    }
    None
}

fn common_git_dir(git_dir: &Path) -> Option<PathBuf> {
    let raw = std::fs::read_to_string(git_dir.join("commondir")).ok()?;
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let common = Path::new(raw);
    Some(if common.is_absolute() {
        common.to_path_buf()
    } else {
        normalize(&git_dir.join(common))
    })
}

struct Repo {
    /// 找到的 `.git` 标记：目录或指针文件
    marker: PathBuf,
    git_dir: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_reads_head_from_the_nearest_repository() {
        let repo = tempfile::tempdir().unwrap();
        let git = repo.path().join(".git");
        std::fs::create_dir(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/feat/footer\n").unwrap();
        let nested = repo.path().join("crates").join("ui");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(branch(repo.path()).as_deref(), Some("feat/footer"));
        assert_eq!(
            branch(&nested).as_deref(),
            Some("feat/footer"),
            "子目录归最近的仓库"
        );
    }

    #[test]
    fn workspace_root_is_the_repository_root_for_any_subdirectory() {
        let repo = tempfile::tempdir().unwrap();
        let git = repo.path().join(".git");
        std::fs::create_dir(&git).unwrap();
        let nested = repo.path().join("crates").join("ui");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(workspace_root(repo.path()), Some(repo.path().to_path_buf()));
        assert_eq!(
            workspace_root(&nested),
            Some(repo.path().to_path_buf()),
            "子目录归仓库根"
        );
        let outside = tempfile::tempdir().unwrap();
        assert_eq!(workspace_root(outside.path()), None);
    }

    #[test]
    fn workspace_root_follows_a_worktree_pointer_to_the_main_checkout() {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let admin = main.join(".git").join("worktrees").join("side");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        let side = root.path().join("side");
        std::fs::create_dir(&side).unwrap();
        std::fs::write(side.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();

        assert_eq!(workspace_root(&side), Some(main.clone()));
        assert_eq!(workspace_root(&main), Some(main));
    }

    #[test]
    fn a_submodule_pointer_is_its_own_workspace() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("super").join("lib");
        std::fs::create_dir_all(&sub).unwrap();
        let admin = root
            .path()
            .join("super")
            .join(".git")
            .join("modules")
            .join("lib");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(sub.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();

        assert_eq!(workspace_root(&sub), Some(sub.clone()));
    }

    #[test]
    fn a_separate_git_dir_keeps_the_checkout_as_its_workspace() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path().join("work");
        std::fs::create_dir(&work).unwrap();
        let store = root.path().join("repo.git");
        std::fs::create_dir(&store).unwrap();
        std::fs::write(work.join(".git"), format!("gitdir: {}\n", store.display())).unwrap();

        assert_eq!(workspace_root(&work), Some(work.clone()));
    }

    #[test]
    fn a_directory_that_is_not_a_repository_has_no_workspace_root() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(workspace_root(dir.path()), None);
    }

    #[test]
    fn a_worktree_pointer_resolves_the_branch_from_its_gitdir() {
        let root = tempfile::tempdir().unwrap();
        let git_dir = root
            .path()
            .join("main")
            .join(".git")
            .join("worktrees")
            .join("side");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/side\n").unwrap();
        let tree = root.path().join("side");
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(
            tree.join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        assert_eq!(branch(&tree).as_deref(), Some("side"));
    }

    #[test]
    fn a_detached_head_has_no_branch_name() {
        let repo = tempfile::tempdir().unwrap();
        let git = repo.path().join(".git");
        std::fs::create_dir(&git).unwrap();
        std::fs::write(
            git.join("HEAD"),
            "6f7d2e3a9b8c1d4e5f60718293a4b5c6d7e8f901\n",
        )
        .unwrap();
        assert_eq!(branch(repo.path()), None);
    }

    #[test]
    fn a_repository_without_head_has_no_branch_name() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        assert_eq!(branch(repo.path()), None);
    }
}
