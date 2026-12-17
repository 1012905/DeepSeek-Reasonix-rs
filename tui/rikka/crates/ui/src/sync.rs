//! 窗口与前端状态对账：这些事情与版面无关，但必须在画之前做完
//!
//! 只在前端状态变化后跑一遍：请求到了要开窗、请求结算要关窗、补全候选要跟着
//! 草稿重算。渲染期间不再改窗口状态，版面只读

use std::collections::BTreeSet;

use tui_model::caps;
use tui_shell::AppState;

use crate::popups::{self, OverlayId, SyncCx};
use crate::window::Op;
use crate::{Screen, Ui, UiAction};

impl Ui {
    /// 与前端状态对账；宿主在渲染与输入分派之前各调一次。返回是否改动过窗口或前端状态
    pub fn sync(&mut self, app: &AppState) -> bool {
        let mut changed = self.prune_sessions(app);
        changed |= self.prune_files();
        // 列与焦点可能刚变；请求对账按当前折叠集合挑可见列
        self.refresh_folded();
        changed |= self.sync_lifecycle(app);
        changed |= self.sync_requests(app);
        changed |= self.sync_picker(app);
        changed |= self.sync_branch();
        changed |= self.sync_completion(app);
        changed |= self.sync_launchpad_skills(app);
        // 兜底结算：直接落地路径也可能让锚屏消失
        changed |= self.settle();
        changed
    }

    /// 会话被移除：先把列归位、清视图与浮层，别让已经死掉的会话继续占着
    /// `Chat(_)` 身份或留下重复的落地页列
    fn prune_sessions(&mut self, app: &AppState) -> bool {
        let mut dead = BTreeSet::new();
        for column in self.state.windows.items() {
            for screen in column
                .back
                .iter()
                .chain(std::iter::once(&column.screen))
                .chain(column.insets.iter().map(|inset| &inset.screen))
            {
                let session = match screen {
                    Screen::Chat(session) | Screen::Trajectory(session) => session,
                    _ => continue,
                };
                if app.sessions.get(session).is_none() {
                    dead.insert(session.clone());
                }
            }
        }
        for (session, _) in self.state.views.chats() {
            if app.sessions.get(session).is_none() {
                dead.insert(session.clone());
            }
        }
        let mut changed = false;
        for session in dead {
            let mut applied = self
                .state
                .windows
                .apply(vec![Op::SessionGone(session.clone())]);
            changed |= applied.structural;
            // 绑定屏可能跟着这个会话一起被关掉；命令交给宿主下一轮执行
            self.state.outbox.actions.append(&mut applied.commands);
            let had_window = self.state.windows.session(&session).is_some();
            self.state.windows.clear_session(&session);
            changed |= had_window;
            // 会话已不存在：成品缓存按作用域整批清，宿主那边的字节与解析缓存同理
            #[cfg(feature = "media")]
            self.state
                .media
                .clear_scope(&tui_cache::Scope::session(session.as_str()));
            self.state.outbox.forgotten.push(session);
        }
        changed |= self.state.views.prune_chat(app);
        changed
    }

    /// 文件树状态跟着列身份走：既不在屏上、也不在返回栈里的根直接丢，
    /// 关列后重开从根重新加载
    fn prune_files(&mut self) -> bool {
        let mut live = BTreeSet::new();
        for column in self.state.windows.items() {
            for screen in std::iter::once(&column.screen)
                .chain(&column.back)
                .chain(column.insets.iter().map(|inset| &inset.screen))
            {
                if let Screen::Files(root) = screen {
                    live.insert(root.clone());
                }
            }
        }
        self.state.views.prune_files(&live)
    }

    /// 适配器生命周期浮层跟着 `AppState` 走：挂起与退出请求各自成对，
    /// 文案更新时整窗替换；进入锁定态先清掉旧 toast，避免恢复后闪回
    fn sync_lifecycle(&mut self, app: &AppState) -> bool {
        let mut changed = false;
        let suspend = app.suspend.clone();
        if self.state.lifecycle.suspend != suspend {
            self.state.lifecycle.suspend = suspend.clone();
            match suspend {
                Some(notice) => {
                    let now_ms = self.state.clock.now_ms;
                    self.state
                        .windows
                        .set_global(Box::new(popups::SuspendOverlay::new(notice, now_ms)))
                }
                None => self.state.windows.clear_global(OverlayId::SUSPEND),
            }
            changed = true;
        }
        let exit = app.exit_request.clone();
        if self.state.lifecycle.exit != exit {
            self.state.lifecycle.exit = exit.clone();
            match exit {
                Some(notice) => self
                    .state
                    .windows
                    .set_global(Box::new(popups::ExitOverlay::new(notice))),
                None => self.state.windows.clear_global(OverlayId::EXIT),
            }
            changed = true;
        }
        if changed {
            self.state.notifications.clear();
        }
        changed
    }

    /// 请求面板跟着待处理请求走：结算、正在应答、能力位画不出都要收；
    /// 每条可见对话列各算一遍，另一列里的请求不能等切过去才建面板
    ///
    /// 新开出来的面板把焦点拉回宿主列：面板画在宿主列，键盘也得跟着在那儿
    fn sync_requests(&mut self, app: &AppState) -> bool {
        let mut changed = false;
        for session_id in self.chat_sessions(app) {
            let Some(entry) = app.sessions.get(&session_id) else {
                continue;
            };
            let view = self.state.views.chat_entry(&session_id);
            let (view_changed, opened) = view.sync_panel(entry, &app.resolved);
            if opened {
                // 请求一到把焦点拉回宿主列：面板画在宿主列，键盘也得跟过去
                self.state.windows.focus_session(&session_id);
            }
            changed |= view_changed;
        }
        changed
    }

    /// 目录或能力位变了：选择器画不出来就收起
    pub(crate) fn sync_picker(&mut self, app: &AppState) -> bool {
        let Some(overlay) = self.state.windows.global_mut(OverlayId::PICKER) else {
            return false;
        };
        let stale = overlay.sync(&SyncCx {
            app,
            session: None,
            draft: None,
            kernels: &self.state.prefs.kernels,
        });
        if stale {
            self.state.windows.clear_global(OverlayId::PICKER);
        }
        stale
    }

    /// 分支浮层只在落地页可用；离开落地页就收起
    fn sync_branch(&mut self) -> bool {
        if matches!(self.focused_screen(), Screen::Launchpad) {
            return false;
        }
        if self.state.windows.global_mut(OverlayId::BRANCH).is_some() {
            self.state.windows.clear_global(OverlayId::BRANCH);
            return true;
        }
        false
    }

    /// 补全候选按焦点屏的草稿重算；token 不再是命令/路径前缀、或没有候选就收起
    ///
    /// 对话屏的补全随会话保存，落地页的补全挂在屏幕级栈上：落地页没有会话，
    /// 草稿从落地页视图取。离开落地页时把全局补全收掉，免得跟着别的屏走
    fn sync_completion(&mut self, app: &AppState) -> bool {
        let screen = self.focused_screen().clone();
        let mut changed = false;
        if !matches!(screen, Screen::Launchpad)
            && self
                .state
                .windows
                .global_mut(OverlayId::COMPLETION)
                .is_some()
        {
            self.state.windows.clear_global(OverlayId::COMPLETION);
            changed = true;
        }
        match &screen {
            Screen::Chat(session_id) => {
                let session_id = session_id.clone();
                let Some(entry) = app.sessions.get(&session_id) else {
                    return changed;
                };
                let crate::UiState {
                    prefs,
                    views,
                    windows,
                    ..
                } = &mut self.state;
                let Some(view) = views.chat(&session_id) else {
                    return changed;
                };
                let Some(overlay) = windows.session_mut(&session_id) else {
                    return changed;
                };
                let close = overlay.sync(&SyncCx {
                    app,
                    session: Some(entry),
                    draft: Some(&view.draft),
                    kernels: &prefs.kernels,
                });
                if close {
                    windows.clear_session(&session_id);
                }
                changed |= close;
            }
            Screen::Launchpad => {
                let crate::UiState {
                    prefs,
                    views,
                    windows,
                    ..
                } = &mut self.state;
                let view = views.launchpad();
                let Some(overlay) = windows.global_mut(OverlayId::COMPLETION) else {
                    return changed;
                };
                let close = overlay.sync(&SyncCx {
                    app,
                    session: None,
                    draft: Some(&view.draft),
                    kernels: &prefs.kernels,
                });
                if close {
                    windows.clear_global(OverlayId::COMPLETION);
                }
                changed |= close;
            }
            _ => {}
        }
        changed
    }

    /// 落地页的技能目录跟着底角目录走：换了目录或还没拉过就补一次，
    /// 离开落地页时把列举收掉，免得跟着别的屏走
    fn sync_launchpad_skills(&mut self, app: &AppState) -> bool {
        let launchpad = matches!(self.focused_screen(), Screen::Launchpad);
        let mut changed = false;
        if !launchpad && self.state.windows.global_mut(OverlayId::SKILLS).is_some() {
            self.state.windows.clear_global(OverlayId::SKILLS);
            changed = true;
        }
        if launchpad && app.has(caps::SKILLS_LIST) {
            let cwd = crate::screens::launchpad::launchpad_cwd(self.state.views.launchpad());
            if app.dir_skills.stale(cwd.as_deref()) {
                // 对账发生在渲染之前：命令交给宿主下一轮执行
                self.state
                    .outbox
                    .actions
                    .push(UiAction::LoadDirSkills { cwd });
            }
        }
        changed
    }
}
