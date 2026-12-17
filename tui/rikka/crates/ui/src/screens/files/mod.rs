//! 文件树屏：展开集合、扁平可见行与光标的唯一来源
//!
//! 树只读一个根目录；子目录首次展开时同步读取（`tui-fs` 不读文件内容，本地目录
//! 是毫秒级；Windows 另为留下的条目查一次隐藏属性）。行是自绘命中区，游标与列表
//! 屏共用 `ListCursor`；git 标记、只看改动与拖拽源都在这一层算出来，渲染只消费
//! `FilesRow`
//!
//! 模块分工：`tree` 读目录并摊平成行，`git` 管快照与标记，`nav` 管展开、选中与
//! 字母跳转，`input` 管效果分派，`actions` 管跨屏落点（`impl Ui`）；本文件只留类型定义与
//! `impl View`

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tui_fs::git::{Code, GitError, GitStatus};
use tui_render::{Rect, TextCache};

use crate::focus::{FocusEdit, ViewRoute};
use crate::view::{Cx, Surface, View, ViewTask};
use crate::{Outcome, WindowId};
use rikka_tui::list::ListCursor;
use rikka_tui::notification::NotificationKind;

mod actions;
mod git;
mod input;
mod nav;
#[cfg(test)]
mod tests;
mod tree;
pub(crate) mod view;

use input::{hint_prefix, row_prefix, toggle_prefix};

/// 单目录显示上限：读全量名字后排序再截断
pub(crate) const ROW_LIMIT: usize = 2000;
/// 可见行上限：超过就拒绝继续展开，切片后的平铺列表按它截断
pub(crate) const VISIBLE_ROWS_MAX: usize = 8000;
const PAGE_ROWS: i32 = 10;

#[derive(Debug, Default)]
pub(crate) struct DirCache {
    pub entries: Vec<tui_fs::FsEntry>,
    pub error: Option<String>,
    pub truncated: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FilesRow {
    pub path: PathBuf,
    pub name: String,
    pub depth: u16,
    pub dir: bool,
    pub expanded: bool,
    pub hidden: bool,
    pub mark: Option<RowMark>,
}

/// 行右沿的状态标记：文件是具体字母，目录是聚合的 `•`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowMark {
    File(Code),
    Dir { conflict: bool },
}

/// 一次 git 快照；顺序固定：先比文件，再按行类型
#[derive(Debug, Default)]
pub(crate) struct GitView {
    pub status: Option<GitStatus>,
    pub error: Option<GitError>,
    pub at_ms: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct DirMark {
    pub conflict: bool,
}

/// 目录聚合一次算完：渲染每行只查一次，不再沿祖先链走
#[derive(Debug, Default)]
pub(crate) struct GitMarks {
    files: BTreeMap<PathBuf, Code>,
    dirs: BTreeMap<PathBuf, DirMark>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Tree,
    Changed,
}

/// 从文件树拖出的一行：路径与落点列；`over` 是当前指针下可投放的对话列
#[derive(Debug)]
pub(crate) struct Drag {
    pub root: Arc<Path>,
    pub path: PathBuf,
    pub dir: bool,
    pub over: Option<WindowId>,
}

#[derive(Debug)]
pub(crate) struct FilesView {
    pub root: Arc<Path>,
    /// 发起这一列的列身份：Enter 插入 `@` 的默认落点
    pub origin: WindowId,
    expanded: BTreeSet<PathBuf>,
    dirs: BTreeMap<PathBuf, DirCache>,
    rows: Vec<FilesRow>,
    rows_dirty: bool,
    /// 行数被 `VISIBLE_ROWS_MAX` 切掉过：只在首次越界时弹一次 toast
    capped: bool,
    /// 读目录失败、目录截断与行数越界攒下的右上角通知
    notices: Vec<(NotificationKind, String)>,
    cursor: ListCursor,
    show_hidden: bool,
    mode: Mode,
    git: GitView,
    marks: GitMarks,
    git_request: u64,
    git_pending: bool,
}

/// 一次事件在树里产生的语义结果；跨屏的落点（插入草稿、开列、宿主命令）由 `Ui` 收口
enum FilesAction {
    Back,
    Mention {
        path: PathBuf,
        dir: bool,
    },
    RefreshGit,
    /// 中性提示，例如打开文件还没落地
    Notice(String),
    /// 在资源管理器里定位这一项
    Reveal {
        path: PathBuf,
    },
    Reject(String),
}

impl FilesView {
    pub(crate) fn new(root: Arc<Path>, origin: WindowId) -> Self {
        let load = Arc::clone(&root);
        let mut state = Self {
            root,
            origin,
            expanded: BTreeSet::new(),
            dirs: BTreeMap::new(),
            rows: Vec::new(),
            rows_dirty: true,
            capped: false,
            notices: Vec::new(),
            cursor: ListCursor::default(),
            show_hidden: false,
            mode: Mode::Tree,
            git: GitView::default(),
            marks: GitMarks::default(),
            git_request: 0,
            git_pending: false,
        };
        state.load_dir(load.as_ref());
        state.queue_dir_notice(load.as_ref());
        state.rebuild();
        state
    }

    pub(crate) fn rows(&self) -> &[FilesRow] {
        &self.rows
    }

    pub(crate) fn cursor(&self) -> &ListCursor {
        &self.cursor
    }

    pub(crate) fn cursor_mut(&mut self) -> &mut ListCursor {
        &mut self.cursor
    }

    /// 根目录读失败：列表为空时不再写「（空）」，失败原因已经走 toast
    pub(crate) fn root_failed(&self) -> bool {
        self.dirs
            .get(self.root.as_ref())
            .is_some_and(|cache| cache.error.is_some())
    }

    /// 取走攒下的右上角通知：首次建树时在渲染前补进通知队列，事件触发的走 `handle`
    pub(crate) fn take_notices(&mut self) -> Vec<(NotificationKind, String)> {
        std::mem::take(&mut self.notices)
    }

    pub(crate) fn git(&self) -> &GitView {
        &self.git
    }

    pub(crate) fn changed(&self) -> bool {
        self.mode == Mode::Changed
    }

    /// 隐藏文件当前是否显示；底栏的隐藏按钮按它换文案
    pub(crate) fn show_hidden(&self) -> bool {
        self.show_hidden
    }
}

impl View for FilesView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, _cache: &mut TextCache) -> Outcome {
        let mut outcome = Outcome::default();
        let action = self.handle(
            msg,
            &row_prefix(cx.column),
            &hint_prefix(cx.column),
            &toggle_prefix(cx.column),
            cx.now_ms,
        );
        match action {
            Some(FilesAction::Back) => outcome.back(),
            // 跨视图的落点交回分派层：视图不持兄弟视图，也不持窗口集合
            Some(FilesAction::Mention { path, dir }) => outcome.tasks.push(ViewTask::Mention {
                root: Arc::clone(&self.root),
                origin: self.origin,
                path,
                dir,
            }),
            Some(FilesAction::RefreshGit) => outcome.tasks.push(ViewTask::RefreshGit {
                root: Arc::clone(&self.root),
            }),
            Some(FilesAction::Notice(message)) => outcome.tasks.push(ViewTask::Info(message)),
            Some(FilesAction::Reveal { path }) => outcome.tasks.push(ViewTask::Reveal { path }),
            Some(FilesAction::Reject(message)) => outcome.tasks.push(ViewTask::Reject(message)),
            None => {}
        }
        for (kind, text) in self.take_notices() {
            match kind {
                NotificationKind::Error => outcome.tasks.push(ViewTask::Reject(text)),
                _ => outcome.tasks.push(ViewTask::Info(text)),
            }
        }
        outcome
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        view::render_files(self, cx, area, cache)
    }

    fn edit(&mut self, _edit: FocusEdit) -> bool {
        false
    }

    fn route(&self) -> ViewRoute {
        ViewRoute::NONE
    }

    fn claims(&self, _app: &tui_shell::AppState, key: tui_input::KeyEvent) -> bool {
        input::claims(self, key)
    }

    fn shortcuts(&self, _app: &tui_shell::AppState) -> Vec<crate::shortcuts::Entry> {
        input::sheet_entries(self)
    }
}
