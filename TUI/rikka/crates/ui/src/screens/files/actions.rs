//! 跨屏落点：`/files` 入口、列开关、git 请求、`@` 提及与拖拽
//!
//! 视图本身不持兄弟视图与窗口集合，所有需要它们的动作都在这一层收口；`Ui` 的
//! 方法分散在屏模块里是实现惯例，调用点只认类型

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tui_fs::git::{GitError, GitStatus};
use tui_shell::AppState;

use crate::window::{AnchorLife, CloseScope, Op, OpenWidth, Target};
use crate::{Outcome, Screen, Ui, WindowId, t, tf};

use super::Drag;

/// 唤起文件树时占来源列宽度的百分比：来源列是对话页或落地页
///
/// 只在开列那一刻生效；给不出这个宽度就退该屏的最小宽
const FILES_WIDTH_PERCENT: u16 = 30;

impl Ui {
    /// `/files` 的入口：根解析与提示共用 `files_screen`，打开走 `Op::Open`
    pub fn open_files(&mut self, start: Option<PathBuf>) {
        let Some(screen) = self.files_screen(start) else {
            return;
        };
        self.apply_ops(vec![Op::Open {
            screen,
            target: Target::Default,
            width: OpenWidth::Source(FILES_WIDTH_PERCENT),
        }]);
    }

    /// 文件树的根：`/files` 与 `Ctrl+B` 共用；不是目录就提示并返回 `None`
    fn files_screen(&mut self, start: Option<PathBuf>) -> Option<Screen> {
        let start =
            start.unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        let expanded = tui_fs::expand_tilde(&start.to_string_lossy());
        let joined = if expanded.is_absolute() {
            expanded
        } else {
            std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(expanded)
        };
        let root = tui_fs::normalize(&joined);
        if !tui_fs::is_dir(&root).unwrap_or(false) {
            let path = tui_fs::display_slash(&root);
            self.action_failed(tf("files.not_dir", &[("path", &path)]));
            return None;
        }
        Some(Screen::Files(Arc::from(root)))
    }

    /// 落地页底角选中的 cwd；没有选过时为空
    pub fn launchpad_cwd(&self) -> Option<PathBuf> {
        self.state.views.launchpad().cwd.clone()
    }

    /// `Ctrl+B`：焦点列是文件树就关列，对话/落地页按 cwd 开树，其余屏忽略
    pub(crate) fn toggle_files(&mut self, app: &AppState, outcome: &mut Outcome) {
        match self.focused_screen().clone() {
            Screen::Files(_) => {
                outcome.ops.push(Op::Close(CloseScope::Column));
            }
            Screen::Chat(session) => {
                let cwd = app
                    .sessions
                    .get(&session)
                    .and_then(|entry| entry.meta.cwd.clone())
                    .map(PathBuf::from);
                if let Some(screen) = self.files_screen(cwd) {
                    outcome.open_with(screen.clone(), OpenWidth::Source(FILES_WIDTH_PERCENT));
                    // 从对话唤起：对话被销毁时树一起关
                    outcome.ops.push(Op::Bind {
                        screen,
                        anchor: Screen::Chat(session),
                        life: AnchorLife::Destroyed,
                    });
                }
            }
            Screen::Launchpad => {
                let cwd = self.state.views.launchpad().cwd.clone();
                if let Some(screen) = self.files_screen(cwd) {
                    outcome.open_with(screen, OpenWidth::Source(FILES_WIDTH_PERCENT));
                }
            }
            _ => {}
        }
    }

    /// 请求一次 git 快照：编号自增，回过期的结果按编号丢弃
    pub(crate) fn queue_files_git(&mut self, root: &Arc<Path>) {
        let Some(state) = self.state.views.files_mut(root.as_ref()) else {
            return;
        };
        let request = state.request_git();
        self.state
            .outbox
            .files_git
            .push((Arc::clone(root), request));
    }

    /// app 每轮取走待提交的 git 请求；同根重复提交由 worker 的键控板合并
    pub fn take_files_git(&mut self) -> Vec<(Arc<Path>, u64)> {
        std::mem::take(&mut self.state.outbox.files_git)
    }

    /// 资源管理器定位：路径进 outbox，宿主下一轮执行
    pub(crate) fn queue_files_reveal(&mut self, path: PathBuf) {
        self.state.outbox.files_reveal.push(path);
    }

    /// app 每轮取走待执行的定位请求
    pub fn take_files_reveal(&mut self) -> Vec<PathBuf> {
        std::mem::take(&mut self.state.outbox.files_reveal)
    }

    /// worker 的结果：编号对不上就整条丢掉，不碰当前快照
    pub fn files_git_ready(
        &mut self,
        root: &Path,
        request: u64,
        result: Result<GitStatus, GitError>,
    ) -> bool {
        let now_ms = self.state.clock.now_ms;
        let Some(state) = self.state.views.files_mut(root) else {
            return false;
        };
        state.apply_git(request, result, now_ms)
    }

    /// Enter 与双击文件的落点：发起列仍是对话就用它，否则取最左的可见对话列
    fn mention_column(&self, origin: WindowId) -> Option<tui_model::SessionId> {
        let visible = |id: WindowId| !self.state.windows.folded().contains(&id);
        if visible(origin)
            && let Some(index) = self.state.windows.index_of(origin)
            && let Screen::Chat(session) = &self.state.windows.items()[index].screen
        {
            return Some(session.clone());
        }
        self.state
            .windows
            .items()
            .iter()
            .filter(|column| visible(column.id))
            .find_map(|column| match &column.screen {
                Screen::Chat(session) => Some(session.clone()),
                _ => None,
            })
    }

    pub(crate) fn insert_mention(
        &mut self,
        app: &AppState,
        root: &Path,
        origin: WindowId,
        path: &Path,
        dir: bool,
    ) {
        let Some(session) = self.mention_column(origin) else {
            self.action_failed(t("files.no_chat"));
            return;
        };
        self.insert_mention_for(app, &session, root, path, dir);
    }

    fn insert_mention_for(
        &mut self,
        app: &AppState,
        session: &tui_model::SessionId,
        root: &Path,
        path: &Path,
        dir: bool,
    ) {
        let cwd = app
            .sessions
            .get(session)
            .and_then(|entry| entry.meta.cwd.clone())
            .map(PathBuf::from);
        let text = mention_text(cwd.as_deref(), root, path, dir);
        let view = self.state.views.chat_entry(session);
        let caret = view.draft.caret();
        let needs_space = caret > 0
            && !view.draft.text()[..caret]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace);
        if needs_space {
            view.draft.insert_text(" ");
        }
        view.draft.insert_text(&format!("@{text} "));
        view.field.touch();
    }

    /// 从命中 id 认拖拽源：`files:<column>:row:<index>` → 那一列那一行
    pub(crate) fn drag_source(&self, hit: &str) -> Option<Drag> {
        let rest = hit.strip_prefix("files:")?;
        let (column, index) = rest.split_once(":row:")?;
        let raw = column.parse::<u64>().ok()?;
        let index = index.parse::<usize>().ok()?;
        let column = self
            .state
            .windows
            .items()
            .iter()
            .find(|column| column.id.raw() == raw)?;
        let Screen::Files(root) = &column.screen else {
            return None;
        };
        let state = self.state.views.files(root.as_ref())?;
        let row = state.rows().get(index)?;
        Some(Drag {
            root: Arc::clone(root),
            path: row.path.clone(),
            dir: row.dir,
            over: None,
        })
    }

    /// 指针下的输入卡：先按几何找列，再判该列对话的输入卡矩形
    fn input_target(&self, point: tui_input::Point) -> Option<WindowId> {
        let id = self.column_at(point)?;
        let index = self.state.windows.index_of(id)?;
        let column = &self.state.windows.items()[index];
        let Screen::Chat(session) = &column.screen else {
            return None;
        };
        let rect = self.state.views.chat(session)?.field.rect;
        (rect.width > 0 && rect.contains(point.x, point.y)).then_some(id)
    }

    /// 拖拽经过：只改高亮目标，不碰草稿
    pub(crate) fn drag_over(&mut self, point: tui_input::Point) -> bool {
        if self.state.interaction.drag.is_none() {
            return false;
        }
        let over = self.input_target(point);
        let Some(drag) = &mut self.state.interaction.drag else {
            return false;
        };
        if drag.over == over {
            return false;
        }
        drag.over = over;
        true
    }

    /// 拖拽松手：指针在输入卡上才插入，落点外静默取消
    pub(crate) fn drop_files(&mut self, app: &AppState, point: tui_input::Point) -> bool {
        let Some(drag) = self.state.interaction.drag.take() else {
            return false;
        };
        let Some(over) = self.input_target(point) else {
            return true;
        };
        let Some(index) = self.state.windows.index_of(over) else {
            return true;
        };
        let Screen::Chat(session) = self.state.windows.items()[index].screen.clone() else {
            return true;
        };
        self.state.windows.focus_id(over);
        self.insert_mention_for(app, &session, &drag.root, &drag.path, drag.dir);
        true
    }
}

/// `@` 后的路径：先试落点会话 cwd，再试树根，都不成立写绝对路径。
/// 分隔符一律 `/`，目录补尾 `/`；不加引号
pub(super) fn mention_text(cwd: Option<&Path>, root: &Path, path: &Path, dir: bool) -> String {
    let relative = cwd
        .and_then(|base| tui_fs::relative_to(base, path))
        .or_else(|| tui_fs::relative_to(root, path));
    let mut text = match relative {
        Some(rel) if rel.as_os_str().is_empty() => ".".to_owned(),
        Some(rel) => tui_fs::display_slash(&rel),
        None => tui_fs::display_slash(path),
    };
    if dir && !text.ends_with('/') {
        text.push('/');
    }
    text
}
