//! 路由表：屏只发语义请求，落哪一列由这里定
//!
//! 一张表把「看什么」翻成落点：导航屏默认替换来源列并压返回；会话从落地页
//! （最近会话压落地页、首句新建清栈）或会话屏（列表压栈）原地进入，其余落点
//! 新列；身份已存在的屏只聚焦
//!
//! 这里只算落点与落地，不执行关闭；结构操作全部由分派层的 `apply_ops` 收口

use std::sync::Arc;

use tui_model::SessionId;

use crate::window::{
    AnchorLife, Applied, CHAT_MIN_WIDTH, InsetId, Open as ColumnOpen, OpenWidth, Slot,
    TRAJECTORY_MIN_WIDTH, Target, min_width,
};
use crate::{AttachTarget, Screen, Ui, UiAction, WindowId, t, tf};

/// 路由表算出的落点
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Landing {
    /// 同身份的列已经开着：只聚焦
    Focus(WindowId),
    /// 同身份的屏已经是一列的子屏：连宿主列一起聚焦那一块
    FocusInset(InsetId),
    /// 复用这一列：导航屏替换来源列；会话原地进入，`Push` 时把来源屏压进返回栈
    Reuse(WindowId),
    /// 新开一列
    NewColumn,
    /// 放不下：还差多少列宽
    TooNarrow(u16),
}

impl Ui {
    /// 路由表：屏不知道自己在第几列，这里按它发的东西决定落点
    ///
    /// - 页面：已开→聚焦；否则替换来源列；`NewColumn` 新列；文件树默认也新列
    /// - 会话：已开→聚焦；停在返回栈→叫回来；落地页与会话屏→原地进入；
    ///   其余落点新列，默认落点放不下才退回来源列
    pub(crate) fn landing(&self, screen: &Screen, target: Target, total: u16) -> Landing {
        let in_place = matches!(target, Target::Default | Target::Push);
        if let Screen::Chat(_) = screen {
            if let Some(id) = self.state.windows.showing(screen) {
                return Landing::Focus(id);
            }
            if let Some(id) = self.state.windows.parking(screen) {
                return Landing::Reuse(id);
            }
            // 落地页是出生页：首句发出、选中最近会话都把它原地换掉；
            // 最近会话走 `Push`，落地页留在返回栈；明确要新列时仍然新开
            if in_place && matches!(self.focused_screen(), Screen::Launchpad) {
                return Landing::Reuse(self.focused_column());
            }
            // 会话屏的 Enter 是「进入」：本列换成对话、列表压进返回栈，Esc 回列表；
            // 明确要新列时仍然新开
            if in_place && matches!(self.focused_screen(), Screen::Sessions) {
                return Landing::Reuse(self.focused_column());
            }
            return match self.state.windows.fits(CHAT_MIN_WIDTH, total) {
                Ok(()) => Landing::NewColumn,
                // 默认落点放不下就退回来源列：按 Enter 总要能打开会话，
                // 拒绝只留给明确要求新列的一方
                Err(_) if in_place => Landing::Reuse(self.focused_column()),
                Err(missing) => Landing::TooNarrow(missing),
            };
        }
        if let Some(id) = self.state.windows.showing(screen) {
            return Landing::Focus(id);
        }
        // 同一屏身份全帧只显示一份：已经在子屏里就聚焦那一块，不再开列
        if let Some(id) = self.state.windows.inset_showing(screen) {
            return Landing::FocusInset(id);
        }
        // 轨迹是只读旁列：默认与明确新列都开在对话右侧，绝不顶掉对话列
        if matches!(screen, Screen::Trajectory(_)) {
            return match self.state.windows.fits(TRAJECTORY_MIN_WIDTH, total) {
                Ok(()) => Landing::NewColumn,
                Err(missing) => Landing::TooNarrow(missing),
            };
        }
        // 文件树是内容屏：默认落点也是来源列左侧的新列，不顶掉对话；
        // 放不下就拒绝，改去挤已有列会让发起它的对话消失
        let content = matches!(screen, Screen::Files(_));
        if in_place && !content {
            return Landing::Reuse(self.focused_column());
        }
        match self.state.windows.fits(min_width(screen), total) {
            Ok(()) => Landing::NewColumn,
            Err(missing) => Landing::TooNarrow(missing),
        }
    }

    /// 落地：聚焦 / 换屏 / 交回 app 附着 / 新列 / 拒绝并提示
    ///
    /// `width` 只传给真正新开的列：复用已有列、原地进入与附着都不改宽度。
    /// 返回是否改变了窗口（聚焦、换屏或开关列）。会话的原地进入与新列都要先附着，
    /// 那是 IO：命令交给 app，附着完成后再回调 `Ui::attach`
    pub(crate) fn land(
        &mut self,
        screen: Screen,
        target: Target,
        width: OpenWidth,
        applied: &mut Applied,
    ) -> bool {
        let total = self.state.windows.frame_width();
        let landing = self.landing(&screen, target, total);
        let trajectory = match &screen {
            Screen::Trajectory(session) => Some(session.clone()),
            _ => None,
        };
        let changed = match landing {
            Landing::Focus(id) => {
                if let Screen::Files(root) = &screen {
                    // 重新聚焦是一次刷新时机：文件树趁这一下重取 git 快照
                    self.queue_files_git(root);
                }
                self.state.windows.focus_id(id)
            }
            Landing::FocusInset(id) => self.state.windows.focus_inset(id),
            Landing::Reuse(id) => match screen {
                Screen::Chat(session) => {
                    applied.commands.push(UiAction::Attach {
                        session,
                        target: if target == Target::Push {
                            AttachTarget::PushColumn(id)
                        } else {
                            AttachTarget::Column(id)
                        },
                    });
                    false
                }
                screen => self.state.windows.show(screen),
            },
            Landing::NewColumn => match screen {
                Screen::Chat(session) => {
                    applied.commands.push(UiAction::Attach {
                        session,
                        target: AttachTarget::NewColumn(width),
                    });
                    false
                }
                Screen::Files(root) => {
                    let origin = self.focused_column();
                    let opened = matches!(
                        self.state.windows.open_left(
                            Screen::Files(Arc::clone(&root)),
                            origin,
                            total,
                            width
                        ),
                        ColumnOpen::Opened(_)
                    );
                    if opened {
                        self.state.views.files_entry(&root, origin);
                        self.queue_files_git(&root);
                    }
                    opened
                }
                screen => matches!(
                    self.state.windows.open(screen, total, width),
                    ColumnOpen::Opened(_)
                ),
            },
            Landing::TooNarrow(missing) => {
                self.reject(missing);
                true
            }
        };
        // 轨迹列落地后通知前端：不附着会话，投影升到完整档、缺历史就地回放。轨迹是会话的只读旁列，
        // 打开即绑到那张对话上：对话从所有列消失时轨迹按关屏语义一起退出，
        // 只是被页面盖住（停在返回栈里）时留着
        if let Some(session) = &trajectory {
            self.state.windows.bind(
                Screen::Trajectory(session.clone()),
                Screen::Chat(session.clone()),
                AnchorLife::Destroyed,
            );
        }
        if changed
            && let Some(session) = trajectory
            && self
                .state
                .windows
                .showing(&Screen::Trajectory(session.clone()))
                .is_some()
        {
            applied.commands.push(UiAction::View { session });
        }
        changed
    }

    /// 放不下新列：只说差多少，不挤已有列
    pub(crate) fn reject(&mut self, missing: u16) {
        self.action_failed(tf("pane.reject", &[("columns", &missing.to_string())]));
    }

    /// 在焦点列里嵌一块子屏：位置由宿主屏报出的槽位定
    ///
    /// 同一屏身份全帧只显示一份，所以已在列里开着就把焦点搬过去、不再嵌一份；
    /// 已在某列的子屏里就聚焦那一块。子屏的落位、宽度与让位都不在这里算
    pub(crate) fn land_inset(&mut self, screen: Screen, slot: Slot, applied: &mut Applied) -> bool {
        if !screen.is_insettable() {
            self.action_failed(t("inset.unsupported"));
            return false;
        }
        if let Some(id) = self.state.windows.showing(&screen) {
            self.state.windows.focus_id(id);
            self.info(t("inset.in_column"));
            return true;
        }
        if let Some(id) = self.state.windows.inset_showing(&screen) {
            self.state.windows.focus_inset(id);
            return true;
        }
        let host = self.focused_column();
        let Some((_, replaced)) = self.state.windows.open_inset(screen.clone(), host, slot) else {
            return false;
        };
        // 同槽位换人：旧的只读屏放掉保活
        self.state.windows.detach_screens(replaced, applied);
        // 子屏不附着会话：只让投影进完整档，缺历史就地回放
        if let Screen::Trajectory(session) = screen {
            applied.commands.push(UiAction::View { session });
        }
        true
    }

    /// 把会话放进列；返回被顶替的会话，调用方负责 detach
    ///
    /// `NewColumn` 的宽度门已由路由表先过：这里再做一次是因为整帧
    /// 宽度是上一帧的，终端刚缩窄时退回焦点列，别让附着的会话没有列
    pub fn attach(&mut self, session: &SessionId, target: AttachTarget) -> Option<SessionId> {
        // 先建视图：附着之后的第一次 route_info 就要能报出输入位
        self.state.views.chat_entry(session);
        let displaced = match target {
            AttachTarget::Column(id) => self.state.windows.open_chat_at(session, id),
            AttachTarget::PushColumn(id) => self.state.windows.push_chat_at(session, id),
            AttachTarget::NewColumn(width) => {
                let total = self.state.windows.frame_width();
                match self
                    .state
                    .windows
                    .open(Screen::Chat(session.clone()), total, width)
                {
                    ColumnOpen::Opened(_) | ColumnOpen::Focused => None,
                    ColumnOpen::TooNarrow(_) => {
                        let focused = self.focused_column();
                        self.state.windows.open_chat_at(session, focused)
                    }
                }
            }
        };
        // 换绑可能顶掉旧会话，旧对话上绑着的屏要一起收
        self.settle();
        displaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::{CloseScope, Op};
    use tui_model::{AdapterInfo, CapabilitySet};

    fn session(id: &str) -> SessionId {
        SessionId::new(id)
    }

    fn app() -> tui_shell::AppState {
        tui_shell::Shell::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            CapabilitySet::new(),
        )
        .state
    }

    /// 画一帧才有整帧宽度：开列的宽度判定读的是它
    fn frame(ui: &mut Ui, width: u16) {
        ui.render(&app(), width, 30, 0);
    }

    fn open(ui: &mut Ui, screen: Screen, target: Target) -> Applied {
        open_with(ui, screen, target, OpenWidth::Auto)
    }

    fn open_with(ui: &mut Ui, screen: Screen, target: Target, width: OpenWidth) -> Applied {
        ui.apply_ops(vec![Op::Open {
            screen,
            target,
            width,
        }])
    }

    #[test]
    fn files_open_left_of_the_source_column_instead_of_replacing_it() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.open_chat(&session("s-1"), ui.focused_column());
        let root: std::sync::Arc<std::path::Path> =
            std::sync::Arc::from(std::path::Path::new("/tmp"));
        assert!(
            open(
                &mut ui,
                Screen::Files(std::sync::Arc::clone(&root)),
                Target::Default
            )
            .structural
        );
        assert_eq!(ui.state.windows.items().len(), 2, "对话留在原列");
        assert_eq!(
            ui.state.windows.items()[0].screen,
            Screen::Files(root.clone())
        );
        assert_eq!(
            ui.state.windows.items()[1].screen,
            Screen::Chat(session("s-1"))
        );
        assert_eq!(
            ui.state.windows.screen(),
            &Screen::Files(root),
            "新列拿焦点"
        );
    }

    #[test]
    fn files_open_at_thirty_percent_of_the_source_column() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.open_chat(&session("s-1"), ui.focused_column());
        frame(&mut ui, 120);
        let root: std::sync::Arc<std::path::Path> =
            std::sync::Arc::from(std::path::Path::new("/tmp"));
        open_with(
            &mut ui,
            Screen::Files(root),
            Target::Default,
            OpenWidth::Source(30),
        );
        // 120 列的对话让出 36 列给树；整除零头按现有规则归最左列，树拿 37
        assert_eq!(ui.state.windows.widths(120), Some(vec![37, 82]));
    }

    #[test]
    fn a_page_replaces_the_source_column_unless_it_is_already_open() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        assert!(open(&mut ui, Screen::Sessions, Target::Default).structural);
        assert_eq!(ui.state.windows.screen(), &Screen::Sessions);
        assert_eq!(ui.state.windows.focused().back, vec![Screen::Launchpad]);

        // 另一列开着会话屏：从别处再打开只聚焦，不再开第二张
        assert!(open(&mut ui, Screen::Help, Target::NewColumn).structural);
        assert_eq!(ui.state.windows.items().len(), 2);
        let sessions = ui.state.windows.items()[0].id;
        open(&mut ui, Screen::Sessions, Target::Default);
        assert_eq!(ui.state.windows.focused().id, sessions, "焦点搬回会话屏");
        assert_eq!(ui.state.windows.items().len(), 2);
        assert_eq!(
            ui.state.windows.focused().back,
            vec![Screen::Launchpad],
            "焦点回到原来那张会话屏，没动它的返回栈"
        );
    }

    #[test]
    fn a_screen_in_an_inset_is_focused_instead_of_opening_a_column() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.show(Screen::Sessions);
        frame(&mut ui, 120);
        let host = ui.focused_column();
        let (id, _) = ui
            .state
            .windows
            .open_inset(Screen::Help, host, "help")
            .expect("槽位空着");

        // 明确要新列也一样：同一身份已经在子屏里，只把键盘交过去
        let applied = open(&mut ui, Screen::Help, Target::NewColumn);
        assert_eq!(ui.state.windows.items().len(), 1, "不再开第二份");
        assert_eq!(ui.state.windows.focused_inset(), Some(id));
        assert!(applied.structural);
    }

    /// 打开一块子屏：宿主列取当时的焦点列
    fn open_inset(ui: &mut Ui, screen: Screen, slot: &'static str) -> Applied {
        ui.apply_ops(vec![Op::OpenInset { screen, slot }])
    }

    /// 会话屏一列，宿主列就是它
    fn sessions_ui() -> Ui {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.show(Screen::Sessions);
        frame(&mut ui, 120);
        ui
    }

    #[test]
    fn a_screen_that_cannot_be_an_inset_is_refused() {
        let mut ui = sessions_ui();
        for screen in [Screen::Chat(session("s-1")), Screen::Sessions] {
            let applied = open_inset(&mut ui, screen.clone(), "trace");
            assert!(!applied.structural, "{screen:?} 不该能嵌进列里");
            assert_eq!(ui.state.windows.insets().count(), 0, "{screen:?}");
        }
    }

    #[test]
    fn one_slot_holds_one_screen_and_hands_the_old_one_back() {
        let mut ui = sessions_ui();
        let applied = open_inset(&mut ui, Screen::Trajectory(session("s-1")), "trace");
        assert!(applied.structural);
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::View { session }] if session.as_str() == "s-1"
            ),
            "{:?}",
            applied.commands
        );

        // 同槽位换人：旧的那块放掉保活，新的开始看
        let applied = open_inset(&mut ui, Screen::Trajectory(session("s-2")), "trace");
        assert!(applied.structural);
        assert_eq!(ui.state.windows.insets().count(), 1);
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::Unview { session: old }, UiAction::View { session: new }]
                    if old.as_str() == "s-1" && new.as_str() == "s-2"
            ),
            "{:?}",
            applied.commands
        );
    }

    #[test]
    fn a_click_inside_the_inset_takes_the_keyboard_and_esc_gives_it_back() {
        let mut ui = sessions_ui();
        open_inset(&mut ui, Screen::Trajectory(session("s-1")), "trace");
        let inset = ui
            .state
            .windows
            .inset_showing(&Screen::Trajectory(session("s-1")))
            .expect("子屏开着");
        // 宿主还没报槽位：直接登记矩形，模拟下一帧的样子
        ui.state
            .windows
            .set_inset_rect(inset, tui_render::Rect::new(70, 3, 40, 20));

        ui.dispatch(
            &app(),
            &[crate::Effect::Press {
                point: tui_input::Point { x: 80, y: 10 },
                hit: None,
            }],
        );
        assert_eq!(ui.state.windows.focused_inset(), Some(inset));

        // 点回宿主内容：键盘交回宿主屏，子屏还在
        ui.dispatch(
            &app(),
            &[crate::Effect::Press {
                point: tui_input::Point { x: 10, y: 10 },
                hit: None,
            }],
        );
        assert_eq!(ui.state.windows.focused_inset(), None);
        assert_eq!(ui.state.windows.insets().count(), 1);

        // 键盘在子屏上时 Esc 只收子屏，宿主列的返回栈不动
        ui.dispatch(
            &app(),
            &[crate::Effect::Press {
                point: tui_input::Point { x: 80, y: 10 },
                hit: None,
            }],
        );
        let before = ui.state.windows.focused().back.clone();
        ui.dispatch(&app(), &[crate::Effect::Action(tui_shell::Action::Escape)]);
        assert_eq!(ui.state.windows.insets().count(), 0, "子屏收掉了");
        assert_eq!(ui.state.windows.screen(), &Screen::Sessions, "宿主屏还在");
        assert_eq!(ui.state.windows.focused().back, before, "返回栈没被弹");
    }

    #[test]
    fn a_key_the_inset_does_not_handle_never_reaches_the_host() {
        let mut ui = sessions_ui();
        open_inset(&mut ui, Screen::Trajectory(session("s-1")), "trace");
        let inset = ui
            .state
            .windows
            .inset_showing(&Screen::Trajectory(session("s-1")))
            .expect("子屏开着");
        ui.state.windows.focus_inset(inset);

        // `q` 是会话屏的关屏键，轨迹不认：子屏是屏障，不能漏给宿主
        let outcome = ui.dispatch(
            &app(),
            &[crate::Effect::Key(tui_input::KeyEvent {
                code: tui_input::KeyCode::Char('q'),
                modifiers: tui_input::Modifiers::NONE,
            })],
        );
        assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
        assert_eq!(ui.state.windows.screen(), &Screen::Sessions);
        assert_eq!(ui.state.windows.insets().count(), 1);
    }

    #[test]
    fn a_page_asked_for_a_new_column_opens_beside_and_takes_focus() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        open(&mut ui, Screen::Sessions, Target::NewColumn);
        assert_eq!(ui.state.windows.items().len(), 2);
        assert_eq!(ui.state.windows.screen(), &Screen::Sessions);
        assert!(ui.state.windows.focused().back.is_empty(), "新列不压返回");

        // 身份已存在：仍然只聚焦
        open(&mut ui, Screen::Sessions, Target::NewColumn);
        assert_eq!(ui.state.windows.items().len(), 2);
    }

    #[test]
    fn a_narrow_terminal_refuses_the_third_column_and_keeps_the_source() {
        let mut ui = Ui::new();
        frame(&mut ui, 80);
        // 落地页 44 + 分隔 + 会话屏 28 = 73，放得下
        open(&mut ui, Screen::Sessions, Target::NewColumn);
        // 再开一列 44 就要 118
        open(&mut ui, Screen::Help, Target::NewColumn);
        assert_eq!(ui.state.windows.items().len(), 2, "放不下就不开");
    }

    #[test]
    fn a_session_lands_in_the_launchpad_column_it_was_picked_from() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        let applied = open(&mut ui, Screen::Chat(session("s-1")), Target::Default);
        assert!(matches!(
            applied.commands.as_slice(),
            [UiAction::Attach {
                target: AttachTarget::Column(_),
                ..
            }]
        ));
        assert_eq!(ui.state.windows.items().len(), 1);
    }

    #[test]
    fn a_recent_session_from_the_launchpad_pushes_the_launchpad_instead_of_replacing_it() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        let column = ui.focused_column();
        let applied = open(&mut ui, Screen::Chat(session("s-1")), Target::Push);
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::Attach {
                    target: AttachTarget::PushColumn(id),
                    ..
                }] if *id == column
            ),
            "{:?}",
            applied.commands
        );

        ui.attach(&session("s-1"), AttachTarget::PushColumn(column));
        assert_eq!(ui.state.windows.screen(), &Screen::Chat(session("s-1")));
        assert_eq!(
            ui.state.windows.focused().back,
            vec![Screen::Launchpad],
            "落地页留在返回栈"
        );

        let applied = ui.apply_ops(vec![Op::Back]);
        assert!(matches!(
            applied.commands.as_slice(),
            [UiAction::Detach { session }] if session.as_str() == "s-1"
        ));
        assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
        assert!(ui.state.windows.focused().back.is_empty());
    }

    #[test]
    fn a_session_asked_for_a_new_column_attaches_there() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        let applied = open(&mut ui, Screen::Chat(session("s-1")), Target::NewColumn);
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::Attach {
                    target: AttachTarget::NewColumn(_),
                    ..
                }]
            ),
            "落地页选最近会话时也要新列：{:?}",
            applied.commands
        );
        assert_eq!(ui.state.windows.items().len(), 1, "列由 app 附着后再开");
    }

    #[test]
    fn a_session_picked_on_the_sessions_screen_enters_its_own_column_and_keeps_the_list_in_back() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.open_chat(&session("s-1"), ui.focused_column());
        // 第二列开会话屏：左边那条对话列不参与
        open(&mut ui, Screen::Sessions, Target::NewColumn);
        let sessions = ui.focused_column();
        let applied = open(&mut ui, Screen::Chat(session("s-2")), Target::Default);
        // 会话屏自己的列被换掉，不是去换绑左边那条对话列
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::Attach {
                    target: AttachTarget::Column(id),
                    ..
                }] if *id == sessions
            ),
            "{:?}",
            applied.commands
        );
        assert_eq!(ui.state.windows.items().len(), 2);

        // 附着落地：本列变对话，会话屏压在栈底
        ui.attach(&session("s-2"), AttachTarget::Column(sessions));
        assert_eq!(ui.state.windows.screen(), &Screen::Chat(session("s-2")));
        assert_eq!(ui.state.windows.focused().back, vec![Screen::Sessions]);

        // Esc 回列表，并把离开的会话交回宿主
        let applied = ui.apply_ops(vec![Op::Back]);
        assert!(matches!(
            applied.commands.as_slice(),
            [UiAction::Detach { session }] if session.as_str() == "s-2"
        ));
        assert_eq!(ui.state.windows.screen(), &Screen::Sessions);
        assert_eq!(ui.state.windows.focused().back, vec![]);
    }

    #[test]
    fn a_session_picked_on_the_sessions_screen_without_a_chat_column_replaces_it_in_place() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.show(Screen::Sessions);
        let column = ui.focused_column();
        let applied = open(&mut ui, Screen::Chat(session("s-1")), Target::Default);
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::Attach {
                    target: AttachTarget::Column(id),
                    ..
                }] if *id == column
            ),
            "会话屏应原地进入，不开新列：{:?}",
            applied.commands
        );
        assert_eq!(ui.state.windows.items().len(), 1);
    }

    #[test]
    fn a_new_chat_column_keeps_the_list_behind() {
        let mut ui = Ui::new();
        frame(&mut ui, 160);
        ui.show(Screen::Sessions);
        let applied = open(&mut ui, Screen::Chat(session("s-1")), Target::NewColumn);
        assert!(matches!(
            applied.commands.as_slice(),
            [UiAction::Attach {
                target: AttachTarget::NewColumn(_),
                ..
            }]
        ));
        ui.attach(&session("s-1"), AttachTarget::NewColumn(OpenWidth::Auto));
        assert_eq!(ui.state.windows.items().len(), 2);
        assert_eq!(ui.state.windows.items()[0].screen, Screen::Sessions);
        assert_eq!(ui.state.windows.screen(), &Screen::Chat(session("s-1")));
    }

    #[test]
    fn claiming_a_page_drops_the_copy_parked_in_another_column() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        // 第一列换成对话；第二列从设置走到会话屏，设置停在它的返回栈里
        ui.open_chat(&session("s-1"), ui.focused_column());
        open(&mut ui, Screen::Settings, Target::NewColumn);
        open(&mut ui, Screen::Sessions, Target::Default);
        assert_eq!(
            ui.state.windows.items()[1].back,
            vec![Screen::Settings],
            "设置停在第二列的返回栈里"
        );

        // 回到第一列打开设置：只显示这一份，第二列那条失效历史摘掉
        ui.state.windows.focus_left();
        assert!(open(&mut ui, Screen::Settings, Target::Default).structural);
        assert_eq!(ui.state.windows.items()[0].screen, Screen::Settings);
        assert!(
            ui.state.windows.items()[1].back.is_empty(),
            "别列的设置历史摘干净：{:?}",
            ui.state.windows.items()[1].back
        );
    }

    #[test]
    fn esc_pops_the_stack_then_closes_a_navigation_column() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        open(&mut ui, Screen::Sessions, Target::NewColumn);
        // 新列没有返回栈：Esc 直接关列
        assert!(ui.apply_ops(vec![Op::Back]).structural);
        assert_eq!(ui.state.windows.items().len(), 1);
        assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
    }

    #[test]
    fn esc_on_a_chat_or_the_launchpad_never_closes_the_column() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        assert!(!ui.apply_ops(vec![Op::Back]).structural);
        ui.open_chat(&session("s-1"), ui.focused_column());
        assert!(!ui.apply_ops(vec![Op::Back]).structural);
        assert_eq!(ui.state.windows.screen(), &Screen::Chat(session("s-1")));
    }

    #[test]
    fn closing_the_last_column_hands_back_every_session_then_quits() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.open_chat(&session("s-1"), ui.focused_column());
        ui.show(Screen::Sessions);
        let applied = ui.apply_ops(vec![Op::Close(CloseScope::Column)]);
        assert!(matches!(
            applied.commands.as_slice(),
            [UiAction::Detach { session }, UiAction::Quit] if session.as_str() == "s-1"
        ));
    }

    #[test]
    fn a_trajectory_column_follows_the_chat_it_views() {
        let mut ui = Ui::new();
        frame(&mut ui, 120);
        ui.open_chat(&session("s-1"), ui.focused_column());
        let applied = open(&mut ui, Screen::Trajectory(session("s-1")), Target::Default);
        assert_eq!(ui.state.windows.items().len(), 2);
        assert!(
            matches!(
                applied.commands.as_slice(),
                [UiAction::View { session }] if session.as_str() == "s-1"
            ),
            "{:?}",
            applied.commands
        );

        // 焦点回对话列，整列关掉：轨迹列随对话一起关，最后一列换回落地页
        ui.state.windows.focus_left();
        let applied = ui.apply_ops(vec![Op::Close(CloseScope::Column)]);
        assert!(
            applied.commands.iter().any(
                |action| matches!(action, UiAction::Unview { session } if session.as_str() == "s-1")
            ),
            "{:?}",
            applied.commands
        );
        assert_eq!(ui.state.windows.items().len(), 1);
        assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
    }
}
