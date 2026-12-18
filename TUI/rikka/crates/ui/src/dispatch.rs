//! 消息分派：一条消息走一次链，walk 只收集，`apply_ops` 统一改结构
//!
//! 顺序即优先级：焦点 → 根命令 → 指针归属 → 浮层 → 拖拽 → 列 → 屏
//!
//! 每个节点只回答「要发生什么」：结构变更写进 [`Outcome::ops`]，交给宿主做的
//! 写进 `actions`。一批消息逐条走完各自执行，结构一变，下一条重新解析
//! [`FocusPath`]，不拿着旧路径继续投递

#[cfg(feature = "vim")]
use tui_input::EditCommand;
use tui_input::{
    Chord, CopyFailure, KeyCode, KeyEvent, Modifiers, MouseButton, MouseEventKind, Point,
};
use tui_model::{PromptDelivery, SessionId};
use tui_shell::Action;
use tui_shell::AppState;

use crate::command::Reserved;
use crate::focus::FocusEdit;
use crate::popups::{self, HandleCx, PickerKind};
use crate::view::{Cx, ViewTask};
use crate::window::{Applied, CloseScope, DIVIDER_PREFIX, FocusPath, Op, OpenWidth, Slot, Target};
use crate::{Screen, Ui, UiAction, UiState, WindowId, t};

/// 列容器的 Alt 键：分派与快捷键速查共用这一份
pub(crate) const PANE_LEFT: Chord = Chord::new(KeyCode::Left, Modifiers::alt());
pub(crate) const PANE_RIGHT: Chord = Chord::new(KeyCode::Right, Modifiers::alt());
pub(crate) const PANE_NEW: Chord = Chord::new(KeyCode::Char('\\'), Modifiers::alt());
pub(crate) const PANE_CLOSE: Chord = Chord::new(KeyCode::Char('w'), Modifiers::alt());
pub(crate) const PANE_NARROW: Chord = Chord::new(KeyCode::Char(','), Modifiers::alt());
pub(crate) const PANE_WIDEN: Chord = Chord::new(KeyCode::Char('.'), Modifiers::alt());

/// 一次分派产出的东西：结构操作与交给宿主的命令
#[derive(Debug, Default)]
pub struct Outcome {
    /// 交给宿主的命令：`UiAction`
    pub actions: Vec<UiAction>,
    /// 结构操作；walk 期间只收集，走完统一执行
    pub(crate) ops: Vec<Op>,
    /// 视图交回来的跨视图工作：分派层在 `views` 与 `windows` 都可借的位置执行
    pub(crate) tasks: Vec<ViewTask>,
}

impl Outcome {
    /// 合并下游一段的结果：命令与结构操作排队
    pub(crate) fn merge(&mut self, mut other: Outcome) {
        self.actions.append(&mut other.actions);
        self.ops.append(&mut other.ops);
        self.tasks.append(&mut other.tasks);
    }

    /// 打开一屏，落点由路由表定
    pub(crate) fn open(&mut self, screen: Screen) {
        self.open_at(screen, Target::Default, OpenWidth::Auto);
    }

    /// 打开一屏并指定开列宽度：文件树按来源列比例开列走这条
    pub(crate) fn open_with(&mut self, screen: Screen, width: OpenWidth) {
        self.open_at(screen, Target::Default, width);
    }

    /// 原地进入并压住来源屏：落地页最近会话走这条，`Esc` 回得到落地页
    pub(crate) fn open_pushing(&mut self, screen: Screen) {
        self.open_at(screen, Target::Push, OpenWidth::Auto);
    }

    /// 另起一列打开：`Alt+\` 走这条
    pub(crate) fn open_beside(&mut self, screen: Screen) {
        self.open_at(screen, Target::NewColumn, OpenWidth::Auto);
    }

    fn open_at(&mut self, screen: Screen, target: Target, width: OpenWidth) {
        self.ops.push(Op::Open {
            screen,
            target,
            width,
        });
    }

    /// 退一层：弹返回栈；栈空时导航屏关列
    pub(crate) fn back(&mut self) {
        self.ops.push(Op::Back);
    }

    /// 关当前屏：有返回栈先退，没有才交给列级联
    pub(crate) fn close_screen(&mut self) {
        self.ops.push(Op::Close(CloseScope::Screen));
    }

    /// 压一个确认框
    pub(crate) fn confirm(&mut self, confirm: popups::ConfirmOverlay) {
        self.overlay(None, Box::new(confirm));
    }

    /// 压一个浮层；`host` 为空是屏幕级，否则只在宿主可见时画
    pub(crate) fn overlay(&mut self, host: Option<SessionId>, overlay: Box<dyn popups::Overlay>) {
        self.ops.push(Op::OpenOverlay { host, overlay });
    }

    /// 在焦点列里嵌一块子屏；槽位名由宿主屏在 `Surface::slots` 里认领
    pub(crate) fn open_inset(&mut self, screen: Screen, slot: Slot) {
        self.ops.push(Op::OpenInset { screen, slot });
    }

    /// 收掉显示这一屏的那块子屏
    pub(crate) fn close_inset(&mut self, screen: Screen) {
        self.ops.push(Op::CloseInset { screen });
    }

    /// 中性提示：右上角说一句，不是失败
    pub(crate) fn info(&mut self, message: impl Into<String>) {
        self.tasks.push(ViewTask::Info(message.into()));
    }

    /// 明确拒绝：输入不能照这样执行，提示用失败样式
    pub(crate) fn reject(&mut self, message: impl Into<String>) {
        self.tasks.push(ViewTask::Reject(message.into()));
    }

    /// 保留命令的两种落点：换屏留在 ui，其余交给 app
    pub(crate) fn reserved(&mut self, command: Reserved) {
        match command {
            Reserved::Show(screen) => self.open(screen),
            Reserved::Providers => {
                self.actions.push(UiAction::LoadManageSupport);
                self.open(Screen::Providers);
            }
            // 直达会话：从落地页进入时把它压进返回栈，`Esc` 回得去
            Reserved::Resume(session) => self.open_pushing(Screen::Chat(session)),
            Reserved::Action(action) => self.actions.push(action),
        }
    }
}

/// 适配器生命周期锁：退出确认优先于挂起
#[derive(Clone, Copy, PartialEq, Eq)]
enum LifecycleLock {
    Suspend,
    Exit,
}

fn lifecycle_lock(app: &AppState) -> Option<LifecycleLock> {
    if app.exit_request.is_some() {
        Some(LifecycleLock::Exit)
    } else if app.suspend.is_some() {
        Some(LifecycleLock::Suspend)
    } else {
        None
    }
}

impl Ui {
    /// 一批消息逐条走链：每条走完立即执行它产出的结构操作
    ///
    /// 结构一变，下一条消息重新解析焦点路径，不丢消息也不拿旧路径投递
    pub fn dispatch(&mut self, app: &AppState, effects: &[crate::Effect]) -> Outcome {
        let mut total = Outcome::default();
        // 视图在第一次渲染前就要存在：首批按键与 Ctrl+C 都得有落点
        let screen = self.focused_view().clone();
        self.ensure_view(app, &screen, self.focused_column());
        for message in effects {
            let mut outcome = self.dispatch_one(app, message);
            if !outcome.ops.is_empty() {
                let applied = self.apply_ops(std::mem::take(&mut outcome.ops));
                outcome.actions.extend(applied.commands);
            }
            total.merge(outcome);
        }
        total
    }

    /// 一条消息：先落状态，再按优先级找第一个接手的人
    fn dispatch_one(&mut self, app: &AppState, message: &crate::Effect) -> Outcome {
        let mut outcome = Outcome::default();
        match message {
            crate::Effect::Focus(focused) => {
                self.state.interaction.focused = *focused;
                if !*focused {
                    // 失焦拿不到抬起：调宽就地取消，调宽高亮也要收掉
                    self.state.windows.end_resize();
                    self.state.interaction.pinned_tooltip = None;
                } else if let Screen::Files(root) = self.focused_screen().clone() {
                    // 重新聚焦是一次刷新时机：文件树趁这一下重取 git 快照
                    self.queue_files_git(&root);
                }
                return outcome;
            }
            // 悬停是屏共用的：行的悬停高亮、选择器跟随等屏内语义仍由下面的分派
            // 决定，这里只记指针下的按钮与停留起点
            crate::Effect::Hover(target) => {
                if self.state.interaction.hover != *target {
                    self.state.interaction.hover = target.clone();
                    self.state.interaction.hover_since = self.state.clock.now_ms;
                }
            }
            // 抬鼠/失焦的 `None` 按当时焦点投递：焦点已经转走时旧视图收不到，
            // 贴边推进在分派层按 surface 收口，不能只让焦点视图知道手势没了
            crate::Effect::SelectionDrag {
                surface,
                edge: None,
            } => {
                for (_, view) in self.state.views.chats_mut() {
                    view.cancel_transcript_drag(surface);
                }
            }
            _ => {}
        }
        // 生命周期锁先于根命令：挂起吞掉全部输入，退出确认只把消息交给自己的浮层
        match lifecycle_lock(app) {
            Some(LifecycleLock::Suspend) => return outcome,
            Some(LifecycleLock::Exit) => {
                let path = self.focus_path(app);
                if let Some(index) = path.overlay {
                    self.lifecycle_exit_effects(app, index, message, &mut outcome);
                }
                return outcome;
            }
            None => {}
        }
        // 根命令不经过视图：任何窗口都吞不掉它们
        #[cfg(feature = "vim")]
        if self.vim_effects(app, message) {
            return outcome;
        }
        if self.root_effects(app, message, &mut outcome) {
            return outcome;
        }
        // 提示层：钉住的先于屏接管点击与 Esc；点击绑定在命中时钉住并吞掉点击
        if self.tooltip_effects(app, message, &mut outcome) {
            return outcome;
        }
        self.pointer_effects(app, message);
        let path = self.focus_path(app);
        if let Some(index) = path.overlay {
            // 浮层是下层视图的屏障：收起后这条到此为止，下一条重新取路径
            self.state.windows.end_resize();
            self.overlay_effects(app, index, message, &mut outcome);
            return outcome;
        }
        // 拖拽是跨列的：在屏分派之前收口，落点由指针几何决定
        if self.drag_effects(app, message) {
            return outcome;
        }
        if matches!(message, crate::Effect::Action(Action::ToggleSidePanel)) {
            self.toggle_files(app, &mut outcome);
            return outcome;
        }
        if self.column_effects(app, message, &mut outcome) {
            return outcome;
        }
        // 焦点在子屏上：宿主屏收不到这条消息，子屏是屏障
        let target = match path.inset {
            Some(inset) => self
                .state
                .windows
                .inset_screen(inset)
                .cloned()
                .map(|screen| (screen, true)),
            None => self
                .state
                .windows
                .screen_at(path.column)
                .cloned()
                .map(|screen| (screen, false)),
        };
        if let Some((screen, inset)) = target {
            self.view_effects(app, path.column, &screen, inset, message, &mut outcome);
        }
        for task in std::mem::take(&mut outcome.tasks) {
            self.run_task(task, app);
        }
        outcome
    }

    /// 视图交回来的跨视图工作：提及插入、git 快照与失败提示
    fn run_task(&mut self, task: ViewTask, app: &AppState) {
        match task {
            ViewTask::Mention {
                root,
                origin,
                path,
                dir,
            } => self.insert_mention(app, &root, origin, &path, dir),
            ViewTask::RefreshGit { root } => self.queue_files_git(&root),
            ViewTask::Reveal { path } => self.queue_files_reveal(path),
            ViewTask::Reject(message) => {
                self.action_failed(message);
            }
            ViewTask::Info(message) => {
                self.info(message);
            }
        }
    }

    /// 键盘当前归谁：可见浮层栈顶，否则焦点列里的子屏，再否则焦点列
    pub(crate) fn focus_path(&self, app: &AppState) -> FocusPath {
        FocusPath {
            column: self.focused_column(),
            inset: self.state.windows.focused_inset(),
            overlay: self.state.windows.overlay_focus(self.popup_host(app)),
        }
    }

    /// vim 在根命令之前截一层：普通模式的裸字符、Esc 与 `Insert` 先问草稿。
    /// 输入位没启用 vim 时全部返回 false，原链路不动
    #[cfg(feature = "vim")]
    fn vim_effects(&mut self, app: &AppState, message: &crate::Effect) -> bool {
        let edit = match message {
            crate::Effect::Key(key) => FocusEdit::VimKey(*key),
            crate::Effect::Action(Action::Escape) => FocusEdit::VimEscape,
            crate::Effect::Action(Action::Edit(EditCommand::ToggleReplace)) => FocusEdit::VimInsert,
            _ => return false,
        };
        self.edit_focus(app, edit)
    }

    /// 根命令：显式退出、右键复制与媒体模式；返回是否已处理
    fn root_effects(
        &mut self,
        app: &AppState,
        message: &crate::Effect,
        outcome: &mut Outcome,
    ) -> bool {
        match message {
            crate::Effect::Action(Action::Quit) => {
                outcome.actions.push(UiAction::Quit);
            }
            #[cfg(feature = "vim")]
            crate::Effect::Action(Action::ToggleVim) => {
                outcome.actions.push(UiAction::SetVim { enabled: None });
            }
            // 右键复制输入位选区：正文选区在输入层就取走了，走到这里的只剩输入位
            // 与 Ctrl+C 的差别是没有「清空正文」「退出」两段兜底——右键只复制，不动内容
            crate::Effect::CopyFocus => {
                if let Some(text) = self
                    .active_text(app)
                    .and_then(|focus| focus.editor.selected_text())
                {
                    self.edit_focus(app, FocusEdit::CancelSelection);
                    outcome.actions.push(UiAction::Copy(text));
                }
            }
            // 复制被拒：右键与 Ctrl+C 都可能撞上流式替换过的文本，说一声，别静默
            crate::Effect::CopyRefused(failure) => {
                self.action_failed(copy_refused_message(*failure));
            }
            // 快捷键速查：根层截获，任何浮层之上都开得出来；已经开着就收起
            crate::Effect::Action(Action::OpenShortcuts) => {
                let open = self
                    .state
                    .windows
                    .overlays()
                    .iter()
                    .any(|entry| entry.overlay.kind() == popups::OverlayId::SHORTCUTS);
                if open {
                    outcome.ops.push(Op::Close(CloseScope::Overlay {
                        host: None,
                        kind: popups::OverlayId::SHORTCUTS,
                    }));
                } else {
                    let screen = self.focused_view().clone();
                    let info = self.route_info(app);
                    let view = self.state.views.get(&screen);
                    let top = self
                        .focus_path(app)
                        .overlay
                        .and_then(|index| self.state.windows.overlays().get(index))
                        .map(|entry| crate::shortcuts::OverlayCx {
                            overlay: entry.overlay.as_ref(),
                            session: entry
                                .host
                                .as_ref()
                                .and_then(|session| app.sessions.get(session)),
                        });
                    let sheet = crate::shortcuts::sheet(
                        app,
                        &self.state.prefs.keymap,
                        crate::shortcuts::SheetCx {
                            context: info.screen,
                            view,
                            overlay: top,
                            edit_keys: info.edit_keys,
                        },
                    );
                    outcome.overlay(None, Box::new(popups::ShortcutsOverlay::new(sheet)));
                }
            }
            // 媒体模式是全局键；浮层或请求面板握着键盘时让位
            #[cfg(feature = "media")]
            crate::Effect::Action(Action::CycleMediaMode)
                if self.focus(app).is_none() && !self.request_panel_open(app) =>
            {
                self.cycle_media_mode();
            }
            _ => return false,
        }
        true
    }

    /// 提示层：点外点击、Esc 与提示内容里的点按在这里收口
    ///
    /// 钉住的提示压过一切：点外整次点击吞掉，内容里带前缀的命中执行载荷动作；
    /// 键入与粘贴只收起提示、输入照常下发；普通命中触发点击绑定，并吞掉这次点击
    /// ——绑定即语义
    fn tooltip_effects(
        &mut self,
        app: &AppState,
        message: &crate::Effect,
        outcome: &mut Outcome,
    ) -> bool {
        // 浮层打开时提示一律不出：钉住的也一并收掉
        if !self.state.windows.overlays_is_empty() {
            self.state.interaction.pinned_tooltip = None;
            return false;
        }
        if self.state.interaction.pinned_tooltip.is_some() {
            // Esc、点空白（裸左键抬起）与点可选文字都算点外：整次点击只负责收起
            if popups::dismisses(message)
                || matches!(message, crate::Effect::Caret { .. })
                || matches!(
                    message,
                    crate::Effect::Mouse(event)
                        if matches!(event.kind, MouseEventKind::Up(MouseButton::Left))
                )
            {
                self.state.interaction.pinned_tooltip = None;
                return true;
            }
            match message {
                crate::Effect::Hit { id, action, .. } => {
                    if id.starts_with(crate::tooltip::HIT_PREFIX) {
                        if let Some(action) =
                            action.as_ref().and_then(|payload| payload.get::<Action>())
                        {
                            let follow =
                                self.dispatch_one(app, &crate::Effect::Action(action.clone()));
                            outcome.merge(follow);
                        }
                    } else {
                        self.state.interaction.pinned_tooltip = None;
                    }
                    return true;
                }
                // 键入与粘贴会改写草稿：钉住的提示挡在输入卡上，先收起，这条输入仍交给屏
                crate::Effect::Key(_) | crate::Effect::Paste(_) => {
                    self.state.interaction.pinned_tooltip = None;
                    return false;
                }
                // 按下先吞，抬起时按命中结算：整次点外点击只负责收起
                crate::Effect::Press { .. } => return true,
                // 滚轮放行并收起：锚点可能随滚动移位，下一次悬停重新计时
                crate::Effect::Scroll { .. } => {
                    self.state.interaction.pinned_tooltip = None;
                    return false;
                }
                _ => return false,
            }
        }
        if let crate::Effect::Hit { id, .. } = message
            && let Some(source) = crate::tooltip::click_source(&self.state.interaction, id)
        {
            self.state.interaction.pinned_tooltip = Some(crate::tooltip::PinnedTooltip {
                source: source.id.clone(),
            });
            return true;
        }
        // 普通点击让当前悬停提示重新计时：收起后指针不动也要再等一轮
        if matches!(
            message,
            crate::Effect::Hit { .. } | crate::Effect::Press { .. }
        ) {
            self.state.interaction.hover_since = self.state.clock.now_ms;
        }
        false
    }

    /// 点击先归列、再归子屏：落在子屏里就把键盘交给它，落在宿主内容上就交回
    /// 宿主屏
    ///
    /// 分隔线归管理器：按在它上面是调宽，不是换焦点，也不是文件拖拽源
    fn pointer_effects(&mut self, app: &AppState, message: &crate::Effect) {
        let crate::Effect::Press { point, hit } = message else {
            return;
        };
        self.focus_at(*point);
        // 命中 id 认拖拽源；按在别处就清掉上一次的残留
        self.state.interaction.drag = hit.as_deref().and_then(|id| self.drag_source(id));
        // 浮层握着键盘时列不接手：点击与分隔线都归窗口
        if self.focus(app).is_some() {
            self.state.windows.end_resize();
            return;
        }
        self.state.windows.end_resize();
        if hit
            .as_deref()
            .is_some_and(|id| id.starts_with(DIVIDER_PREFIX))
            && let Some((left, right)) = self.divider_at(*point)
        {
            self.state.windows.begin_resize(left, right, point.x);
            self.state.interaction.drag = None;
        }
    }

    /// 栈顶浮层接这一条；收起写成 `Op`，走完之后才落地
    fn overlay_effects(
        &mut self,
        app: &AppState,
        index: usize,
        message: &crate::Effect,
        outcome: &mut Outcome,
    ) {
        let session_id = self.popup_host(app).cloned();
        let screen = self.focused_screen().clone();
        // 补全只拦自己矩形内的滚轮；选择器面板外的滚轮穿给正文
        let through = match message {
            crate::Effect::Scroll { target, .. } => self
                .state
                .windows
                .overlays()
                .get(index)
                .is_none_or(|entry| !entry.overlay.owns_scroll(target.as_deref())),
            _ => false,
        };
        if through {
            if let crate::Effect::Scroll { point, lines, .. } = message {
                self.scroll_screen(*point, *lines);
            }
            return;
        }
        // 点到自己身外：收起，这次点击不给下层
        if let Some(entry) = self.state.windows.overlays().get(index)
            && let Some(owner) = entry.overlay.outside()
            && popups::outside_effect(&owner, message)
        {
            let host = entry.host.clone();
            let kind = entry.overlay.kind();
            outcome
                .ops
                .push(Op::Close(CloseScope::Overlay { host, kind }));
            return;
        }
        // 浮层里的文本选区也先走同一条复制出口；没有选区再把 Ctrl+C 交给
        // 窗口自己的策略：文本位可清就清，否则收起（请求面板除外）
        if matches!(message, crate::Effect::ControlC) {
            let copied = self
                .active_text(app)
                .and_then(|focus| focus.editor.selected_text());
            if let Some(text) = copied {
                self.edit_focus(app, FocusEdit::CancelSelection);
                outcome.actions.push(UiAction::Copy(text));
                return;
            }
            let session = session_id.as_ref().and_then(|id| app.sessions.get(id));
            let result = {
                let UiState { views, windows, .. } = &mut self.state;
                let draft = views.draft_mut(&screen);
                let Some(entry) = windows.overlays_mut().get_mut(index) else {
                    return;
                };
                entry.overlay.control_c(&mut HandleCx {
                    app,
                    session,
                    draft,
                })
            };
            outcome.actions.extend(result.actions);
            for (kind, text) in result.notices {
                self.state.notifications.push(kind, text);
            }
            if let Some(approve) = result.branch_switch {
                self.state
                    .views
                    .launchpad_mut()
                    .settle_branch_start(approve, outcome);
            }
            if result.kernel_cancel {
                self.reopen_startup_selector(outcome);
            }
            if result.close {
                let entry = &self.state.windows.overlays()[index];
                let kind = entry.overlay.kind();
                let host = entry.host.clone();
                outcome
                    .ops
                    .push(Op::Close(CloseScope::Overlay { host, kind }));
                return;
            }
            self.completion_query(app, outcome);
            return;
        }
        let session = session_id.as_ref().and_then(|id| app.sessions.get(id));
        let result = {
            let UiState { views, windows, .. } = &mut self.state;
            let draft = views.draft_mut(&screen);
            let Some(entry) = windows.overlays_mut().get_mut(index) else {
                return;
            };
            entry.overlay.handle(
                &mut HandleCx {
                    app,
                    session,
                    draft,
                },
                message,
            )
        };
        outcome.actions.extend(result.actions);
        for (kind, text) in result.notices {
            self.state.notifications.push(kind, text);
        }
        if let Some((kind, owner, id)) = result.picked {
            self.apply_pick(app, kind, owner, id, outcome);
        }
        if let Some(pick) = result.file_pick {
            self.state.outbox.file_pick = Some(pick);
        }
        if let Some(choice) = result.branch_pick {
            self.state.views.launchpad_mut().set_branch_choice(choice);
        }
        if let Some(approve) = result.branch_switch {
            self.state
                .views
                .launchpad_mut()
                .settle_branch_start(approve, outcome);
        }
        if let Some(pick) = result.kernel_pick {
            let confirm = if pick.startup {
                popups::ConfirmOverlay::kernel_start(&pick.id)
            } else {
                popups::ConfirmOverlay::kernel_restart(&pick.id)
            };
            outcome.ops.push(Op::OpenOverlay {
                host: None,
                overlay: Box::new(confirm),
            });
        }
        if result.kernel_cancel {
            self.reopen_startup_selector(outcome);
        }
        if result.submit
            && let Some(id) = session_id.clone()
            && let Some(view) = self.state.views.chat_mut(&id)
        {
            let skills = session.map_or(&[][..], |entry| entry.skills.as_slice());
            let commands = session.map_or(&[][..], |entry| entry.commands.as_slice());
            let kernels = &self.state.prefs.kernels;
            view.submit(
                skills,
                commands,
                &app.resolved,
                kernels,
                PromptDelivery::Steer,
                outcome,
            );
        } else if result.submit && matches!(screen, Screen::Launchpad) {
            // 落地页的补全里按回车同样走发送：裸 `/skill` 才会直接进列举
            let column = self.focused_column();
            let kernels = &self.state.prefs.kernels;
            self.state
                .views
                .launchpad_mut()
                .submit(app, column, kernels, outcome);
        }
        if result.close {
            let entry = &self.state.windows.overlays()[index];
            let kind = entry.overlay.kind();
            let host = entry.host.clone();
            outcome
                .ops
                .push(Op::Close(CloseScope::Overlay { host, kind }));
            // 窗口已经不在：同一条消息里不再按它问补全候选
            return;
        }
        // 窗口里的选区与复制属于输入层，与对话屏同一条出口
        match message {
            crate::Effect::CopyText(text) => outcome.actions.push(UiAction::Copy(text.clone())),
            crate::Effect::SelectionChanged => {}
            _ => {}
        }
        self.completion_query(app, outcome);
    }

    /// 引导屏的启动确认取消后回到必选的启动组选择器
    fn reopen_startup_selector(&self, outcome: &mut Outcome) {
        if !matches!(self.focused_screen(), Screen::Guide) || self.state.prefs.kernels.is_empty() {
            return;
        }
        let kernels = self.state.prefs.kernels.clone();
        outcome.ops.push(Op::OpenOverlay {
            host: None,
            overlay: Box::new(popups::open_kernels_startup(&kernels)),
        });
    }

    /// 退出确认锁定时只让顶层浮层接消息：不经过根命令、列切换、拖拽与补全
    fn lifecycle_exit_effects(
        &mut self,
        app: &AppState,
        index: usize,
        message: &crate::Effect,
        outcome: &mut Outcome,
    ) {
        // 锁定态但浮层还没对上（sync 尚未跑）：这条消息直接吞掉，不落到下层
        if self
            .state
            .windows
            .overlays()
            .get(index)
            .is_none_or(|entry| entry.overlay.kind() != popups::OverlayId::EXIT)
        {
            return;
        }
        let session_id = self.popup_host(app).cloned();
        let screen = self.focused_screen().clone();
        let session = session_id.as_ref().and_then(|id| app.sessions.get(id));
        let result = {
            let UiState { views, windows, .. } = &mut self.state;
            let draft = views.draft_mut(&screen);
            let Some(entry) = windows.overlays_mut().get_mut(index) else {
                return;
            };
            entry.overlay.handle(
                &mut HandleCx {
                    app,
                    session,
                    draft,
                },
                message,
            )
        };
        outcome.actions.extend(result.actions);
        for (kind, text) in result.notices {
            self.state.notifications.push(kind, text);
        }
        if result.close {
            let entry = &self.state.windows.overlays()[index];
            let kind = entry.overlay.kind();
            let host = entry.host.clone();
            outcome
                .ops
                .push(Op::Close(CloseScope::Overlay { host, kind }));
        }
    }

    /// 拖拽与调宽：跨列的消息在这里收口；返回是否已处理
    fn drag_effects(&mut self, app: &AppState, message: &crate::Effect) -> bool {
        match message {
            crate::Effect::DragOver { point } => {
                if self.state.windows.dragging().is_some() {
                    self.state.windows.drag_to(point.x);
                    true
                } else if self.state.interaction.drag.is_some() {
                    self.drag_over(*point);
                    true
                } else {
                    false
                }
            }
            crate::Effect::Drop { point } => {
                if self.state.windows.dragging().is_some() {
                    // 落点可能没有配对的 DragOver：松手前按落点再结一次
                    self.state.windows.drag_to(point.x);
                    self.state.windows.end_resize();
                    true
                } else {
                    self.drop_files(app, *point)
                }
            }
            // 终端尺寸变化后指针几何不再可信，拖拽就地取消
            crate::Effect::DragCancel | crate::Effect::Resize { .. } => {
                let mut handled = self.state.windows.end_resize();
                handled |= self.state.interaction.drag.take().is_some();
                handled
            }
            // 普通点击结束一次潜在的拖拽；跳过阈值前它不算拖拽
            crate::Effect::Hit { id, .. } => {
                self.state.interaction.drag = None;
                if id.starts_with(DIVIDER_PREFIX) {
                    // 点分隔线不落到屏：没有拖动的按下在这里收起
                    self.state.windows.end_resize();
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// 列容器接管：`Alt` 系键换列，滚轮按指针位置路由
    ///
    /// 返回是否被列吃掉：吃掉了就不再交给屏
    fn column_effects(
        &mut self,
        app: &AppState,
        message: &crate::Effect,
        outcome: &mut Outcome,
    ) -> bool {
        match message {
            crate::Effect::Key(key) if key.modifiers.alt => self.pane_key(key, outcome),
            crate::Effect::Scroll { point, .. } => {
                // 滚轮按指针位置路由：落在子屏上就滚它自己的内容，落在某一列
                // 的内容上就交给那一列；滚动都不改焦点
                if let Some((column, inset)) = self.state.windows.inset_at(*point)
                    && let Some(screen) = self.state.windows.inset_screen(inset).cloned()
                {
                    self.view_effects(app, column, &screen, true, message, outcome);
                    return true;
                }
                self.scroll_pointer_column(app, message, *point, outcome)
            }
            _ => false,
        }
    }

    /// 屏分派：交给焦点视图，视图自己产出 `Outcome`
    ///
    /// 子屏也是视图，只是不住在列上：它不拥有会话，也不挂会话级浮层，这两样
    /// 只由宿主列回答。`state` 在这里拆成互不重叠的字段借用：`Cx` 只借只读的
    /// 那几项，`views` 拿可变，视图内部再拿自己的状态
    fn view_effects(
        &mut self,
        app: &AppState,
        column: WindowId,
        screen: &Screen,
        inset: bool,
        message: &crate::Effect,
        outcome: &mut Outcome,
    ) {
        let cache = self.renderer.cache();
        let UiState {
            prefs,
            interaction,
            #[cfg(feature = "media")]
            media,
            clock,
            windows,
            views,
            logo_art,
            ..
        } = &mut self.state;
        let cx = Cx {
            app,
            theme: prefs.theme,
            hover: interaction.hover.as_deref(),
            keymap: &prefs.keymap,
            theme_catalog: &prefs.theme_catalog,
            kernels: &prefs.kernels,
            #[cfg(feature = "media")]
            media,
            drag: interaction.drag.as_ref(),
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
            now_ms: clock.now_ms,
            column,
            width: 0,
            focused: false,
            owner: if inset {
                None
            } else {
                windows.session_of(column)
            },
            overlay: match screen {
                Screen::Chat(session) if !inset => windows.session(session),
                _ => None,
            },
            // 输入分派不读子屏事实：版面只由渲染期填
            inset_room: None,
            insets: &[],
        };
        let view = views.ensure(screen, column);
        // 裸 Ctrl+C 的第一段归所有视图共用：输入位或正文有选区就先复制并取消，
        // 没有选区才由视图自己的策略决定清空还是关屏
        if matches!(message, crate::Effect::ControlC) {
            let copied = view
                .text_focus()
                .and_then(|focus| focus.editor.selected_text());
            if let Some(text) = copied {
                view.edit(FocusEdit::CancelSelection);
                outcome.actions.push(UiAction::Copy(text));
                return;
            }
            outcome.merge(view.control_c(&cx));
            return;
        }
        outcome.merge(view.handle(&cx, message, cache));
    }

    /// 建视图实例；会话已不在的对话屏不建，等 `sync` 归位
    fn ensure_view(&mut self, app: &AppState, screen: &Screen, column: WindowId) {
        if let Screen::Chat(session) = screen
            && app.sessions.get(session).is_none()
        {
            return;
        }
        self.state.views.ensure(screen, column);
    }

    /// 结构操作的唯一执行点：打开类在这里落地，绑定与关闭类交给管理器
    pub(crate) fn apply_ops(&mut self, ops: Vec<Op>) -> Applied {
        let mut applied = Applied::default();
        for op in ops {
            match op {
                Op::Open {
                    screen,
                    target,
                    width,
                } => {
                    let changed = self.land(screen, target, width, &mut applied);
                    applied.structural |= changed;
                }
                Op::OpenOverlay { host, overlay } => {
                    match host {
                        Some(session) => self.state.windows.set_session(&session, overlay),
                        None => self.state.windows.set_global(overlay),
                    }
                    applied.structural = true;
                }
                Op::OpenInset { screen, slot } => {
                    let changed = self.land_inset(screen, slot, &mut applied);
                    applied.structural |= changed;
                }
                close => {
                    let done = self.state.windows.apply(vec![close]);
                    applied.commands.extend(done.commands);
                    applied.structural |= done.structural;
                }
            }
        }
        // 打开类可能把别列返回栈里的同身份屏摘掉；统一在批次末尾结算绑定与子屏
        let bound = self.state.windows.reconcile_bindings(&mut applied);
        let insets = self.state.windows.reconcile_insets(&mut applied);
        applied.structural |= bound | insets;
        self.release_media(&applied.commands);
        applied
    }

    /// 结算锚屏失活：绑定屏与列内子屏一起收，宿主命令进 outbox
    pub(crate) fn settle(&mut self) -> bool {
        let mut applied = Applied::default();
        let mut changed = self.state.windows.reconcile_bindings(&mut applied);
        changed |= self.state.windows.reconcile_insets(&mut applied);
        self.release_media(&applied.commands);
        self.state.outbox.actions.extend(applied.commands);
        changed
    }

    /// 屏被关掉时把会话交回宿主：没人再看这个会话，在途媒体与预取队列立即作废
    ///
    /// 成品留着——视图还会再开，重进时不该重新解码
    #[cfg(feature = "media")]
    fn release_media(&mut self, commands: &[UiAction]) {
        let mut closing = Vec::new();
        for command in commands {
            let session = match command {
                UiAction::Detach { session } => session,
                // 轨迹是只读视图：关掉它时对话可能还在别的列上，在途媒体留着
                UiAction::Unview { session }
                    if self
                        .state
                        .windows
                        .showing(&Screen::Chat(session.clone()))
                        .is_none() =>
                {
                    session
                }
                _ => continue,
            };
            closing.push(session.clone());
        }
        for session in closing {
            self.state
                .media
                .release_scope(&tui_cache::Scope::session(session.as_str()));
            if let Some(view) = self.state.views.chat_mut(&session) {
                view.prefetch.clear();
            }
        }
    }

    #[cfg(not(feature = "media"))]
    fn release_media(&mut self, _commands: &[UiAction]) {}

    /// 点击落在哪一列、哪块子屏，就把焦点交给它；事件随后派发给它
    fn focus_at(&mut self, point: Point) -> bool {
        let Some(id) = self.column_at(point) else {
            return false;
        };
        // 列先接住，子屏再盖一层：点进子屏就是把键盘收进那一块
        let mut changed = self.state.windows.focus_id(id);
        changed |= match self.state.windows.inset_at(point) {
            Some((_, inset)) => self.state.windows.focus_inset(inset),
            None => self.state.windows.clear_inset_focus(),
        };
        changed
    }

    /// Alt 系列键；返回是否被列接管（接管了就不再交给屏）
    fn pane_key(&mut self, key: &KeyEvent, outcome: &mut Outcome) -> bool {
        let chord = Chord::from_event(*key);
        let total = self.state.windows.frame_width();
        if chord == PANE_LEFT {
            self.state.windows.focus_left()
        } else if chord == PANE_RIGHT {
            self.state.windows.focus_right()
        } else if chord == PANE_NEW {
            // 焦点已经是落地页，没有第二块可开
            if !matches!(self.focused_screen(), Screen::Launchpad) {
                outcome.open_beside(Screen::Launchpad);
            }
            return true;
        } else if chord == PANE_CLOSE {
            outcome.ops.push(Op::Close(CloseScope::Column));
            return true;
        } else if chord == PANE_NARROW {
            self.state.windows.resize(false, total)
        } else if chord == PANE_WIDEN {
            self.state.windows.resize(true, total)
        } else {
            return false;
        };
        true
    }

    /// 滚轮落在哪一列就交给那一列的屏：滚动不改焦点，焦点列也不例外
    ///
    /// 指针不在任何列上（分隔线、页边距角）时不接手，留给焦点视图
    fn scroll_pointer_column(
        &mut self,
        app: &AppState,
        message: &crate::Effect,
        point: Point,
        outcome: &mut Outcome,
    ) -> bool {
        let Some(id) = self.column_at(point) else {
            return false;
        };
        let Some(index) = self.state.windows.index_of(id) else {
            return false;
        };
        let (column, screen) = {
            let target = &self.state.windows.items()[index];
            (target.id, target.screen.clone())
        };
        self.view_effects(app, column, &screen, false, message, outcome);
        true
    }

    fn apply_pick(
        &mut self,
        app: &AppState,
        kind: PickerKind,
        owner: Option<SessionId>,
        id: String,
        outcome: &mut Outcome,
    ) {
        match (kind, owner) {
            (PickerKind::Model, Some(session)) => outcome
                .actions
                .push(UiAction::SetModel { session, model: id }),
            (PickerKind::Model, None) => {
                // 换模型后旧档位未必还在：新模型声明了才留着，否则退回默认
                let keep = app
                    .models
                    .iter()
                    .find(|model| model.id == id)
                    .is_some_and(|model| {
                        self.state
                            .views
                            .launchpad()
                            .selected_effort
                            .as_ref()
                            .is_some_and(|effort| model.efforts.contains(effort))
                    });
                let launchpad = self.state.views.launchpad_mut();
                if !keep {
                    launchpad.selected_effort = None;
                }
                launchpad.selected_model = Some(id);
            }
            (PickerKind::Agent, Some(session)) => outcome
                .actions
                .push(UiAction::SetAgent { session, agent: id }),
            (PickerKind::Agent, None) => self.state.views.launchpad_mut().selected_agent = Some(id),
            (PickerKind::Permission, Some(session)) => outcome
                .actions
                .push(UiAction::SetPermission { session, mode: id }),
            // 权限没有落地页预选，入口也不会出现；真收到就忽略
            (PickerKind::Permission, None) => {}
            (PickerKind::Effort, Some(session)) => outcome.actions.push(UiAction::SetEffort {
                session,
                effort: id,
            }),
            (PickerKind::Effort, None) => {
                self.state.views.launchpad_mut().selected_effort = Some(id);
            }
        }
    }

    /// 文件补全的候选要跟着草稿重新问适配器；命令补全在 `sync` 里本地重算
    fn completion_query(&mut self, app: &AppState, outcome: &mut Outcome) {
        let Some(session_id) = self.focused_session(app) else {
            return;
        };
        let Some(entry) = app.sessions.get(session_id) else {
            return;
        };
        let Some(view) = self.state.views.chat(session_id) else {
            return;
        };
        let Some(overlay) = self.state.windows.session(session_id) else {
            return;
        };
        let Some(query) = overlay.completion_query(&view.draft) else {
            return;
        };
        if entry.completion_query.as_deref() != Some(query.as_str()) {
            outcome.actions.push(UiAction::CompleteFiles {
                session: session_id.clone(),
                query,
                limit: Some(10),
            });
        }
    }
}

/// 复制被拒的两种原因各有一句人话：选区内容被替换，或拖出手势缓存的范围
fn copy_refused_message(failure: CopyFailure) -> &'static str {
    match failure {
        CopyFailure::Changed => t("error.copy_changed"),
        CopyFailure::Unavailable => t("error.copy_unavailable"),
    }
}
