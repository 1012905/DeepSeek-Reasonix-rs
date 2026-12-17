//! 会话屏的工作区：cwd 归到仓库的主 checkout，缓存按 cwd 记一次
//!
//! 适配器只报 `cwd`，支持 worktree 归一与不支持的都走同一条路：子目录与
//! linked worktree 都落回主 checkout，非仓库或读不到就退回 cwd 自身

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use tui_shell::AppState;

use crate::i18n::t;

#[derive(Default)]
pub(super) struct Workspaces {
    /// cwd 的归一化键 → 主 checkout；`None` 表示不是仓库或读不到
    roots: HashMap<String, Option<PathBuf>>,
}

impl Workspaces {
    /// 给会话表里还没算过的 cwd 补结果；只读 `.git` 的几个小文件，命中即返回
    pub(super) fn ensure_sessions(&mut self, app: &AppState) {
        for entry in app.sessions.iter() {
            if let Some(cwd) = entry.meta.cwd.as_deref() {
                self.ensure(cwd);
            }
        }
    }

    fn ensure(&mut self, cwd: &str) {
        let path = Path::new(cwd);
        // 相对路径的 `.git` 会落回进程 cwd，不是会话自己的工作区
        if !path.is_absolute() {
            return;
        }
        let key = key_of(path);
        if self.roots.contains_key(&key) {
            return;
        }
        self.roots.insert(key, tui_fs::git::workspace_root(path));
    }

    pub(super) fn root(&self, cwd: &str) -> Option<&Path> {
        self.roots
            .get(&key_of(Path::new(cwd)))
            .and_then(Option::as_deref)
    }
}

/// 分组键：词法归一化、正斜杠；Windows 下段名与盘符不区分大小写
pub(super) fn key_of(path: &Path) -> String {
    let text = tui_fs::display_slash(&tui_fs::normalize(path));
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// 工作区名：`depth` 是取几段，重名时逐段加父目录前缀
pub(super) fn label_of(path: Option<&Path>, depth: usize) -> String {
    let Some(path) = path else {
        return t("sessions.ungrouped").to_owned();
    };
    let mut parts = Vec::new();
    let mut at = Some(path);
    while parts.len() < depth.max(1) {
        let Some(current) = at else {
            break;
        };
        let Some(name) = current.file_name() else {
            break;
        };
        parts.push(name.to_string_lossy().into_owned());
        at = current.parent();
    }
    if parts.is_empty() {
        tui_fs::display_slash(path)
    } else {
        parts.into_iter().rev().collect::<Vec<_>>().join("/")
    }
}

/// 路径有多少段可加前缀；重名消歧的上限
pub(super) fn path_depth(path: &Path) -> usize {
    path.components()
        .filter(|component| matches!(component, Component::Normal(_)))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let main = root.path().join("main");
        let admin = main.join(".git").join("worktrees").join("side");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("commondir"), "../..\n").unwrap();
        let side = root.path().join("side");
        std::fs::create_dir(&side).unwrap();
        std::fs::write(side.join(".git"), format!("gitdir: {}\n", admin.display())).unwrap();
        let nested = main.join("crates").join("ui");
        std::fs::create_dir_all(&nested).unwrap();
        (root, main, side, nested)
    }

    #[test]
    fn worktrees_and_subdirectories_share_the_main_checkout() {
        let (_root, main, side, nested) = fixture();
        let mut workspaces = Workspaces::default();
        for path in [&main, &side, &nested] {
            workspaces.ensure(&path.to_string_lossy());
        }
        for path in [&side, &nested] {
            assert_eq!(
                workspaces.root(&path.to_string_lossy()),
                Some(main.as_path()),
                "{} 要归到主 checkout",
                path.display()
            );
        }
        assert_eq!(
            workspaces.root(&main.to_string_lossy()),
            Some(main.as_path())
        );
    }

    #[test]
    fn a_directory_outside_git_has_no_root_and_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut workspaces = Workspaces::default();
        workspaces.ensure(&dir.path().to_string_lossy());
        assert_eq!(workspaces.root(&dir.path().to_string_lossy()), None);
    }

    #[test]
    fn labels_extend_with_parent_segments_until_unique() {
        let left = Path::new("/work/app");
        let right = Path::new("/other/app");
        assert_eq!(label_of(Some(left), 1), "app");
        assert_eq!(label_of(Some(left), 2), "work/app");
        assert_eq!(label_of(Some(right), 2), "other/app");
        assert_eq!(path_depth(left), 2);
    }
}
