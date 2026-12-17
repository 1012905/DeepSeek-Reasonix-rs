//! 视图实例：`Screen` 身份到视图的唯一映射
//!
//! 核心只从这里拿视图；`match Screen` 只在 `get` / `ensure` 里出现一次。视图自己
//! 持有状态，管理器不持视图实例，两者靠 `Screen` 对齐
//!
//! `ensure` 负责建实例（文件树要记发起列）；`prune` 跟着前端与列身份回收，
//! 关列不销毁对话草稿，只有会话真被删掉才丢

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use tui_model::SessionId;
use tui_shell::AppState;

use super::View;
use crate::Screen;
use crate::screens::chat::ChatView;
use crate::screens::files::FilesView;
use crate::screens::guide::GuideView;
use crate::screens::launchpad::LaunchpadView;
use crate::screens::pages::{Page, PageView};
use crate::screens::providers::ProvidersView;
use crate::screens::sessions::SessionsView;
use crate::screens::trajectory::TrajectoryView;
use crate::window::WindowId;
use rikka_tui::editor::Editor;
use rikka_tui::notification::NotificationKind;

#[derive(Default)]
pub(crate) struct ViewStates {
    launchpad: LaunchpadView,
    guide: GuideView,
    sessions: SessionsView,
    providers: ProvidersView,
    chat: BTreeMap<SessionId, ChatView>,
    pages: BTreeMap<Page, PageView>,
    files: BTreeMap<Arc<Path>, FilesView>,
    trajectory: BTreeMap<SessionId, TrajectoryView>,
    /// 新建对话草稿的 vim 初值；已有草稿由 `set_vim` 同步
    vim: bool,
}

impl ViewStates {
    /// 按身份取视图；没有实例时返回 `None`（渲染第一帧前可能还没建）
    pub(crate) fn get(&self, screen: &Screen) -> Option<&dyn View> {
        match screen {
            Screen::Launchpad => Some(&self.launchpad),
            Screen::Guide => Some(&self.guide),
            Screen::Sessions => Some(&self.sessions),
            Screen::Providers => Some(&self.providers),
            Screen::Chat(session) => self.chat.get(session).map(|view| view as &dyn View),
            Screen::Files(root) => self.files.get(root).map(|view| view as &dyn View),
            Screen::Trajectory(session) => {
                self.trajectory.get(session).map(|view| view as &dyn View)
            }
            Screen::Settings => self.page(Page::Settings),
            Screen::Help => self.page(Page::Help),
            Screen::Doctor => self.page(Page::Doctor),
        }
    }

    pub(crate) fn get_mut(&mut self, screen: &Screen) -> Option<&mut dyn View> {
        match screen {
            Screen::Launchpad => Some(&mut self.launchpad),
            Screen::Guide => Some(&mut self.guide),
            Screen::Sessions => Some(&mut self.sessions),
            Screen::Providers => Some(&mut self.providers),
            Screen::Chat(session) => self.chat.get_mut(session).map(|view| view as &mut dyn View),
            Screen::Files(root) => self.files.get_mut(root).map(|view| view as &mut dyn View),
            Screen::Trajectory(session) => self
                .trajectory
                .get_mut(session)
                .map(|view| view as &mut dyn View),
            Screen::Settings => self.page_mut(Page::Settings),
            Screen::Help => self.page_mut(Page::Help),
            Screen::Doctor => self.page_mut(Page::Doctor),
        }
    }

    /// 取走各视图攒下的右上角通知：首次建树读根目录的失败/截断在首次渲染补进通知队列
    pub(crate) fn take_notices(&mut self) -> Vec<(NotificationKind, String)> {
        self.files
            .values_mut()
            .flat_map(FilesView::take_notices)
            .collect()
    }

    /// 建实例并返回；`column` 是这一列的身份，文件树的提及落点按它记
    pub(crate) fn ensure(&mut self, screen: &Screen, column: WindowId) -> &mut dyn View {
        match screen {
            Screen::Launchpad => &mut self.launchpad,
            Screen::Guide => &mut self.guide,
            Screen::Sessions => &mut self.sessions,
            Screen::Providers => &mut self.providers,
            Screen::Chat(session) => self.chat_entry(session),
            Screen::Files(root) => {
                if !self.files.contains_key(root) {
                    self.files
                        .insert(Arc::clone(root), FilesView::new(Arc::clone(root), column));
                }
                self.files
                    .get_mut(root)
                    .expect("files view was just inserted")
            }
            Screen::Trajectory(session) => self.trajectory_entry(session),
            Screen::Settings => self.page_entry(Page::Settings),
            Screen::Help => self.page_entry(Page::Help),
            Screen::Doctor => self.page_entry(Page::Doctor),
        }
    }

    fn page(&self, page: Page) -> Option<&dyn View> {
        self.pages.get(&page).map(|view| view as &dyn View)
    }

    fn page_mut(&mut self, page: Page) -> Option<&mut dyn View> {
        self.pages.get_mut(&page).map(|view| view as &mut dyn View)
    }

    fn page_entry(&mut self, page: Page) -> &mut dyn View {
        self.pages
            .entry(page)
            .or_insert_with(|| PageView::new(page))
    }

    pub(crate) fn chat(&self, session: &SessionId) -> Option<&ChatView> {
        self.chat.get(session)
    }

    pub(crate) fn chat_mut(&mut self, session: &SessionId) -> Option<&mut ChatView> {
        self.chat.get_mut(session)
    }

    /// 建视图的入口：外部编辑器、提及插入与输入位都要求会话已有视图
    pub(crate) fn chat_entry(&mut self, session: &SessionId) -> &mut ChatView {
        let vim = self.vim;
        self.chat
            .entry(session.clone())
            .or_insert_with(|| ChatView::new(session, vim))
    }

    /// 开关 vim：落地页与所有对话草稿就地换模式，新建草稿按新值落
    #[cfg(feature = "vim")]
    pub(crate) fn set_vim(&mut self, enabled: bool) {
        self.vim = enabled;
        self.launchpad.set_vim(enabled);
        for view in self.chat.values_mut() {
            view.set_vim(enabled);
        }
    }

    pub(crate) fn chats(&self) -> impl Iterator<Item = (&SessionId, &ChatView)> {
        self.chat.iter()
    }

    pub(crate) fn chats_mut(&mut self) -> impl Iterator<Item = (&SessionId, &mut ChatView)> {
        self.chat.iter_mut()
    }

    pub(crate) fn launchpad(&self) -> &LaunchpadView {
        &self.launchpad
    }

    pub(crate) fn launchpad_mut(&mut self) -> &mut LaunchpadView {
        &mut self.launchpad
    }

    pub(crate) fn providers_mut(&mut self) -> &mut ProvidersView {
        &mut self.providers
    }

    /// 焦点屏当前的草稿：浮层的 `Draft` 槽与补全的候选重算都问它。
    /// 对话屏与落地页各有一份草稿，其余屏没有
    pub(crate) fn draft_mut(&mut self, screen: &Screen) -> Option<&mut Editor> {
        match screen {
            Screen::Chat(session) => self.chat.get_mut(session).map(|view| &mut view.draft),
            Screen::Launchpad => Some(&mut self.launchpad.draft),
            Screen::Guide => None,
            _ => None,
        }
    }

    /// 页面状态；设置屏也要先有视图才能写配置
    pub(crate) fn page_state_mut(&mut self, page: Page) -> &mut PageView {
        self.pages
            .entry(page)
            .or_insert_with(|| PageView::new(page))
    }

    pub(crate) fn files(&self, root: &Path) -> Option<&FilesView> {
        self.files.get(root)
    }

    pub(crate) fn files_mut(&mut self, root: &Path) -> Option<&mut FilesView> {
        self.files.get_mut(root)
    }

    pub(crate) fn files_entry(&mut self, root: &Arc<Path>, origin: WindowId) -> &mut FilesView {
        self.files
            .entry(Arc::clone(root))
            .or_insert_with(|| FilesView::new(Arc::clone(root), origin))
    }

    /// 会话已被前端删除：连同视图一起丢
    pub(crate) fn prune_chat(&mut self, app: &AppState) -> bool {
        let before = self.chat.len() + self.trajectory.len();
        self.chat
            .retain(|session, _| app.sessions.get(session).is_some());
        self.trajectory
            .retain(|session, _| app.sessions.get(session).is_some());
        before != self.chat.len() + self.trajectory.len()
    }

    pub(crate) fn trajectory_entry(&mut self, session: &SessionId) -> &mut TrajectoryView {
        self.trajectory
            .entry(session.clone())
            .or_insert_with(|| TrajectoryView::new(session))
    }

    /// 文件树跟着列身份走：不在屏上也不在返回栈里的根直接丢
    pub(crate) fn prune_files(&mut self, live: &BTreeSet<Arc<Path>>) -> bool {
        let before = self.files.len();
        self.files.retain(|root, _| live.contains(root));
        before != self.files.len()
    }
}
