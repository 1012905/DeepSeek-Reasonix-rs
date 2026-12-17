//! 展开、选中与字母跳转：只改树自己的状态
//!
//! 每个操作都是「改状态 → 标记行缓存失效 → 重建行」，重建只在 `rebuild` 里发生一次；
//! 拒绝展开时返回 `Reject`，打开与资源管理器定位只产出 `FilesAction`，
//! 跨屏落点由 `impl View` 收口

use std::path::Path;

use super::tree::count_rows;
use super::{FilesAction, FilesRow, FilesView, Mode, VISIBLE_ROWS_MAX};
use crate::{t, tf};
use rikka_tui::list::{find_next, initial_matches};

impl FilesView {
    pub(super) fn toggle(&mut self, index: usize) -> Option<FilesAction> {
        let row = self.rows.get(index).cloned()?;
        if !row.dir {
            return None;
        }
        if self.expanded.remove(&row.path) {
            self.rows_dirty = true;
            self.rebuild();
            return None;
        }
        if !self.dirs.contains_key(&row.path) {
            self.load_dir(&row.path);
        }
        self.queue_dir_notice(&row.path);
        // 目录读失败不展开：原因已弹 toast，展开着只会看起来像空目录
        if self
            .dirs
            .get(&row.path)
            .is_some_and(|cache| cache.error.is_some())
        {
            return None;
        }
        // 展开前把新增行数数一遍：超过可见行上限就拒绝，别把树切成半截
        let budget = VISIBLE_ROWS_MAX.saturating_sub(self.rows.len());
        let added = count_rows(
            &self.dirs,
            &self.expanded,
            &row.path,
            self.show_hidden,
            budget.saturating_add(1),
        );
        let limit = VISIBLE_ROWS_MAX.to_string();
        if added > budget {
            return Some(FilesAction::Reject(tf(
                "files.too_many",
                &[("limit", &limit)],
            )));
        }
        self.expanded.insert(row.path);
        self.rows_dirty = true;
        self.rebuild();
        None
    }

    pub(super) fn collapse_or_parent(&mut self) {
        let index = self.cursor.selected();
        let Some(row) = self.rows.get(index).cloned() else {
            return;
        };
        if row.dir && self.expanded.remove(&row.path) {
            self.rows_dirty = true;
            self.rebuild();
            let len = self.rows.len();
            self.cursor.select(index.min(len.saturating_sub(1)), len);
            return;
        }
        let Some(parent) = row.path.parent() else {
            return;
        };
        if let Some(parent_index) = self.rows.iter().position(|row| row.path == parent) {
            let len = self.rows.len();
            self.cursor.select(parent_index, len);
        }
    }

    pub(super) fn activate_selected(&mut self) -> Option<FilesAction> {
        let index = self.cursor.selected();
        self.activate(index)
    }

    /// Enter 的落点：文件与目录都插 `@`；展开只剩 →/← 与箭头按钮
    pub(super) fn activate(&mut self, index: usize) -> Option<FilesAction> {
        let row = self.rows.get(index)?.clone();
        Some(FilesAction::Mention {
            path: row.path,
            dir: row.dir,
        })
    }

    /// 双击的落点：目录仍是展开/收起，文件插引用
    pub(super) fn dive(&mut self, index: usize) -> Option<FilesAction> {
        let row = self.rows.get(index)?.clone();
        if row.dir {
            return self.toggle(index);
        }
        Some(FilesAction::Mention {
            path: row.path,
            dir: false,
        })
    }

    /// 打开选中文件：打开方式还没落地，先给一句中性提示
    pub(super) fn open_selected(&self) -> Option<FilesAction> {
        self.selected_row()?;
        Some(FilesAction::Notice(t("files.open_stub").to_owned()))
    }

    /// 资源管理器定位：把路径交给宿主，UI 不 spawn 进程
    pub(super) fn reveal_selected(&self) -> Option<FilesAction> {
        Some(FilesAction::Reveal {
            path: self.selected_row()?.path.clone(),
        })
    }

    /// 当前行
    fn selected_row(&self) -> Option<&FilesRow> {
        self.rows.get(self.cursor.selected())
    }

    /// 字母跳转：树里只在同目录内往后找第一个名字以该字母开头的行；只看改动
    /// 是平铺列表，整张表按显示名匹配。绕回一圈仍没有就不动
    pub(super) fn jump_to(&mut self, letter: char) {
        let index = self.cursor.selected();
        let Some(row) = self.rows.get(index) else {
            return;
        };
        // 树里有层级，只在同目录的兄弟行之间跳；只看改动的行来自不同目录，按整张表跳
        let scope = if self.mode == Mode::Tree {
            row.path.parent().map(Path::to_path_buf)
        } else {
            None
        };
        let len = self.rows.len();
        let found = find_next(&self.rows, index, |candidate| {
            let in_scope = scope
                .as_deref()
                .is_none_or(|dir| candidate.path.parent() == Some(dir));
            in_scope && initial_matches(&candidate.name, letter)
        });
        if let Some(at) = found {
            self.cursor.select(at, len);
        }
    }

    pub(super) fn expand_selected(&mut self) -> Option<FilesAction> {
        let index = self.cursor.selected();
        let row = self.rows.get(index).cloned()?;
        if row.dir && !self.expanded.contains(&row.path) {
            return self.toggle(index);
        }
        None
    }

    pub(super) fn move_selection(&mut self, delta: i32) {
        let len = self.rows.len();
        if self.cursor.move_selection(delta, len) {
            self.rebuild();
        }
    }

    pub(super) fn select_edge(&mut self, end: bool) {
        let len = self.rows.len();
        self.cursor
            .select(if end { len.saturating_sub(1) } else { 0 }, len);
    }

    /// `h` 与底栏按钮共用：隐藏文件开关
    pub(super) fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.rows_dirty = true;
        self.rebuild();
    }

    /// `Ctrl+R`（键位表）落到这里：重读已加载目录并刷新 git
    pub(super) fn refresh(&mut self) -> Option<FilesAction> {
        self.reload_loaded();
        self.rebuild();
        Some(FilesAction::RefreshGit)
    }

    pub(super) fn toggle_changed(&mut self, now_ms: u64) -> Option<FilesAction> {
        if self.mode == Mode::Changed {
            self.mode = Mode::Tree;
            self.rows_dirty = true;
            self.cursor.reset();
            self.rebuild();
            return None;
        }
        if self.git.status.is_none() {
            let message = if self.git_pending {
                t("files.git_pending")
            } else {
                t("files.git_unavailable")
            };
            return Some(FilesAction::Reject(message.to_owned()));
        }
        self.mode = Mode::Changed;
        self.rows_dirty = true;
        self.cursor.reset();
        self.rebuild();
        self.stale(now_ms).then_some(FilesAction::RefreshGit)
    }
}
