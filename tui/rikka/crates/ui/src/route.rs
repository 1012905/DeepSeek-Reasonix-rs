//! 屏与版面：焦点列的身份、点击归列与补帧判定
//!
//! 落点由 `routes.rs` 的路由表定，键位上下文由 `focus.rs` 回答。这里只回答
//! 「这一列是谁」「指针落在哪一列」与「这一帧要不要重画」；会话级的东西
//! （草稿、浮层、caret）一律问视图

use tui_model::SessionId;
use tui_render::Rect;
use tui_shell::AppState;

use crate::view::Cx;
use crate::window::{AnchorLife, WindowId};
use crate::{Screen, Ui, UiState, t};

impl Ui {
    /// 焦点列换屏并压返回栈；同屏重复调用不算导航
    ///
    /// `Chat` 只从 `open_chat`/`attach` 进，这里拒绝且不建视图
    pub fn show(&mut self, screen: Screen) -> bool {
        let changed = self.state.windows.show(screen.clone());
        if changed {
            self.state.views.ensure(&screen, self.focused_column());
        }
        changed | self.settle()
    }

    /// 把会话放进 `at` 那一列；返回被顶替的会话，调用方负责 detach
    pub fn open_chat(&mut self, session: &SessionId, at: WindowId) -> Option<SessionId> {
        // 先建视图：附着之后的第一批按键不能因为还没渲染而丢掉
        self.state.views.chat_entry(session);
        let displaced = self.state.windows.open_chat_at(session, at);
        self.settle();
        displaced
    }

    /// 把一屏的生命周期绑到锚屏：锚屏按 `life` 失活时，绑定屏按关屏语义退出
    ///
    /// 两侧都必须已在列里（当前屏或返回栈），否则返回 false 且不注册；同一屏
    /// 重复绑定覆盖旧锚
    pub fn bind_screen(&mut self, screen: Screen, anchor: Screen, life: AnchorLife) -> bool {
        self.state.windows.bind(screen, anchor, life)
    }

    /// 焦点列的身份：建会话时用来记住「首句从哪一列发出」
    pub fn focused_column(&self) -> WindowId {
        self.state.windows.focused().id
    }

    pub(crate) fn focused_screen(&self) -> &Screen {
        self.state.windows.screen()
    }

    /// 键盘当前归谁：焦点在子屏就是子屏，否则是焦点列的屏
    pub(crate) fn focused_view(&self) -> &Screen {
        self.state.windows.focused_view()
    }

    /// 焦点列里的会话；停在页面上的列、或键盘收在子屏里时没有会话
    pub fn focused_session(&self, app: &AppState) -> Option<&SessionId> {
        if self.state.windows.focused_inset().is_some() {
            return None;
        }
        let session = self.state.windows.focused_chat()?;
        app.sessions.get(session).map(|_| session)
    }

    /// 这一帧画得出的对话列里的会话：请求对账按列各跑一遍
    ///
    /// 折叠列不画也不补帧；身份与绑定都还在，宽回来第一帧就恢复
    pub(crate) fn chat_sessions(&self, app: &AppState) -> Vec<SessionId> {
        self.state
            .windows
            .items()
            .iter()
            .filter(|column| !self.state.windows.folded().contains(&column.id))
            .filter_map(|column| match &column.screen {
                Screen::Chat(session) if app.sessions.get(session).is_some() => {
                    Some(session.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// 点击落在哪一列：给列身份，折叠列不在矩形表里
    ///
    /// 页边距角上的折叠标记不归任何列，点它不换焦点；标记下若是某一列的
    /// 顶行，那个格子仍然属于那一列
    pub(crate) fn column_at(&self, point: tui_input::Point) -> Option<WindowId> {
        let (left, right) = self.state.windows.fold_sides(self.state.windows.folded());
        let last = self.state.windows.frame_width().saturating_sub(1);
        if point.y == 0 && ((left && point.x == 0) || (right && point.x == last)) {
            return None;
        }
        self.state
            .windows
            .rects()
            .iter()
            .find(|placed| placed.rect.contains(point.x, point.y))
            .map(|placed| placed.id)
    }

    /// 指针落在哪条分隔线上：返回左右两列的身份，折叠列不在矩形表里
    ///
    /// 分隔列本身不属于任何列，按下它就是开始调宽，不换焦点；折叠标记在角上，
    /// 不在分隔列的位置
    pub(crate) fn divider_at(&self, point: tui_input::Point) -> Option<(WindowId, WindowId)> {
        self.state.windows.rects().windows(2).find_map(|pair| {
            let left = pair[0].rect;
            let divider = Rect::new(left.x.saturating_add(left.width), left.y, 1, left.height);
            divider
                .contains(point.x, point.y)
                .then_some((pair[0].id, pair[1].id))
        })
    }

    /// 终端标题：焦点列的会话标题或屏名，后面缀产品名
    ///
    /// 只回答「该是什么」，发不发由 app 按变化判定
    pub fn window_title(&self, app: &AppState) -> String {
        let name = t("app.name");
        let page = match self.focused_view() {
            Screen::Launchpad | Screen::Guide => return name.to_owned(),
            Screen::Chat(session) => app
                .sessions
                .get(session)
                .map(|entry| entry.meta.title.clone())
                .unwrap_or_else(|| name.to_owned()),
            Screen::Sessions => t("sessions.title").to_owned(),
            Screen::Settings => t("settings.title").to_owned(),
            Screen::Providers => t("providers.title").to_owned(),
            Screen::Help => t("help.title").to_owned(),
            Screen::Doctor => t("doctor.title").to_owned(),
            Screen::Files(root) => root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| tui_fs::display_slash(root)),
            // 轨迹列绑着会话：终端标题跟会话名一致，抬头里再带「轨迹」
            Screen::Trajectory(session) => app
                .sessions
                .get(session)
                .map(|entry| entry.meta.title.clone())
                .unwrap_or_else(|| name.to_owned()),
        };
        format!("{page} · {name}")
    }

    /// 可见的对话列落后于前端状态就要补帧，非焦点列也算
    ///
    /// 落后有两种：流式重建到了 50 ms 窗口，或 working 秒数跳变。两者都不会
    /// 由事件驱动，由 app 在每轮循环里补一帧
    pub fn wants_frame(&self, app: &AppState, width: u16, now_ms: u64) -> bool {
        // 悬浮提示只在停留计时到期前后补帧：到点这一帧才会出现；挂起与退出确认期间不补
        if app.suspend.is_none()
            && app.exit_request.is_none()
            && crate::tooltip::wants_frame(&self.state.interaction, now_ms)
        {
            return true;
        }
        if app.suspend.is_none()
            && app.exit_request.is_none()
            && self.state.notifications.needs_frame(now_ms)
        {
            return true;
        }
        let chats = self.chat_columns(width);
        // 贴边拖选只在画得出的对话列里推进；导航离开对话后残留的 drag 不能
        // 让整个前端一直空转
        if self.state.views.chats().any(|(session, view)| {
            view.field.drag.is_some() && chats.iter().any(|(_, chat, _)| *chat == session)
        }) {
            return true;
        }
        // 落地页草稿的贴边拖选同样要逐帧推进；不在任何可见列里就不补帧
        if self.state.views.launchpad().field.drag.is_some()
            && self.state.windows.items().iter().any(|column| {
                !self.state.windows.folded().contains(&column.id)
                    && matches!(&column.screen, Screen::Launchpad)
            })
        {
            return true;
        }
        // 会话级窗口只在焦点宿主那一列画；藏在后台的动画同样不能补帧
        let host = self.popup_host(app).cloned();
        if self.state.windows.overlays().iter().any(|entry| {
            entry.overlay.animating(now_ms)
                && match &entry.host {
                    None => true,
                    Some(session) => host.as_ref() == Some(session),
                }
        }) {
            return true;
        }
        chats.into_iter().any(|(column, session, width)| {
            self.chat_wants_frame(app, column, session, width, now_ms)
        })
    }

    /// 这一帧画得出的对话列与各自的列宽；还没画过第一帧时只有焦点列
    fn chat_columns(&self, width: u16) -> Vec<(WindowId, &SessionId, u16)> {
        self.state
            .windows
            .items()
            .iter()
            .filter(|column| !self.state.windows.folded().contains(&column.id))
            .filter_map(|column| {
                let Screen::Chat(session) = &column.screen else {
                    return None;
                };
                // 宽度取这一列上一帧的矩形；还没画过（刚开列、刚切过去）就按
                // 整帧宽算，否则第一帧的落后判不出来
                let width = self
                    .state
                    .windows
                    .rects()
                    .iter()
                    .find(|placed| placed.id == column.id)
                    .map_or(width, |placed| placed.rect.width);
                Some((column.id, session, width.max(1)))
            })
            .collect()
    }

    fn chat_wants_frame(
        &self,
        app: &AppState,
        column: WindowId,
        session: &SessionId,
        width: u16,
        now_ms: u64,
    ) -> bool {
        let UiState {
            prefs,
            #[cfg(feature = "media")]
            media,
            windows,
            views,
            logo_art,
            ..
        } = &self.state;
        let cx = Cx {
            app,
            theme: prefs.theme,
            hover: None,
            keymap: &prefs.keymap,
            theme_catalog: &prefs.theme_catalog,
            kernels: &prefs.kernels,
            #[cfg(feature = "media")]
            media,
            drag: None,
            protocol: prefs.image_protocol,
            #[cfg(feature = "media")]
            cell_px: prefs.image_cell_px,
            #[cfg(feature = "media")]
            geometry: prefs.image_geometry,
            #[cfg(feature = "media")]
            media_mode: prefs.media_mode,
            #[cfg(feature = "media")]
            avatar: prefs.avatar,
            utc_offset_seconds: prefs.utc_offset_seconds,
            syntax: prefs.syntax,
            host_tools: &prefs.host_tools,
            logo: &prefs.logo,
            logo_art,
            system: &prefs.system,
            now_ms,
            column,
            width,
            focused: false,
            owner: None,
            overlay: windows.session(session),
            inset_room: None,
            insets: &[],
        };
        views
            .get(&Screen::Chat(session.clone()))
            .is_some_and(|view| view.wants_frame(&cx))
    }
}
