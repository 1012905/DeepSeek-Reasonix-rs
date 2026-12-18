//! crate 级单元测试：保留命令映射、代理轮换与导航栈

use super::*;

/// 弹一层：`Esc` 的结构操作从屏发到管理器
fn back(ui: &mut Ui) -> bool {
    ui.apply_ops(vec![crate::window::Op::Back]).structural
}

#[test]
fn navigation_pushes_the_previous_screen_and_back_pops_it() {
    let mut ui = Ui::new();
    assert!(ui.show(Screen::Sessions));
    assert_eq!(ui.state.windows.focused().back, vec![Screen::Launchpad]);
    // 同屏不算导航，不重复入栈
    assert!(!ui.show(Screen::Sessions));
    assert_eq!(ui.state.windows.focused().back, vec![Screen::Launchpad]);

    assert!(back(&mut ui));
    assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
    assert!(ui.state.windows.focused().back.is_empty());
}

#[test]
fn back_with_an_empty_stack_lands_on_the_root_screen() {
    let mut ui = Ui::new();
    ui.show(Screen::Help);
    // 弹掉出生屏后栈就空了；栈空时导航屏再退一步是关列，最后一列回落地页
    let _ = back(&mut ui);
    assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
    assert!(ui.state.windows.focused().back.is_empty());
    assert!(!back(&mut ui), "已在根屏，不该有结构变化");
}

#[test]
fn the_back_stack_evicts_the_oldest_screen_at_the_cap() {
    let mut ui = Ui::new();
    for screen in [
        Screen::Sessions,
        Screen::Settings,
        Screen::Sessions,
        Screen::Settings,
        Screen::Sessions,
        Screen::Settings,
        Screen::Sessions,
        Screen::Settings,
        Screen::Sessions,
    ] {
        ui.show(screen);
    }
    let back = &ui.state.windows.focused().back;
    assert_eq!(back.len(), BACK_STACK_MAX);
    assert_eq!(back[0], Screen::Sessions, "挤掉的是最老的一层");
}

#[test]
fn a_chat_screen_never_enters_the_back_stack() {
    let mut ui = Ui::new();
    let session = SessionId::new("s-1");
    // 导航栈只放页面：对话靠 `open_chat` 附着，绕过它会开出同会话的第二列
    assert!(!ui.show(Screen::Chat(session.clone())));
    assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
    assert!(ui.state.windows.focused().back.is_empty());
    assert!(ui.state.views.chat(&session).is_none());
}

#[test]
fn open_chat_keeps_the_page_it_was_entered_from_in_back() {
    let mut ui = Ui::new();
    let session = SessionId::new("s-1");
    ui.show(Screen::Sessions);
    ui.show(Screen::Settings);
    assert_eq!(ui.open_chat(&session, ui.focused_column()), None);
    assert_eq!(ui.state.windows.screen(), &Screen::Chat(session));
    assert_eq!(
        ui.state.windows.focused().back,
        vec![Screen::Launchpad, Screen::Sessions, Screen::Settings],
        "进入会话不烧掉来路：Esc 逐层退回去"
    );
}

#[test]
fn a_chat_column_is_unique_per_session() {
    let mut ui = Ui::new();
    let first = SessionId::new("s-1");
    let second = SessionId::new("s-2");
    ui.open_chat(&first, ui.focused_column());
    ui.show(Screen::Sessions);
    // 停在页面上的会话再打开：回到那一列，不另开
    ui.open_chat(&first, ui.focused_column());
    assert_eq!(ui.state.windows.items().len(), 1);
    assert_eq!(ui.state.windows.screen(), &Screen::Chat(first.clone()));

    // 换会话：同一列换绑，旧会话交给调用方 detach
    assert_eq!(
        ui.open_chat(&second, ui.focused_column()),
        Some(first.clone())
    );
    assert_eq!(ui.state.windows.items().len(), 1, "换绑不开新列");
    assert_eq!(ui.state.windows.screen(), &Screen::Chat(second));
}

/// 绑定关掉的屏不在分派返回值里：Detach 走 outbox，由宿主下一轮取走
#[test]
fn closing_a_bound_screen_queues_its_detach_for_the_host() {
    let mut ui = Ui::new();
    ui.set_viewport(120);
    let anchor = SessionId::new("s-1");
    let bound = SessionId::new("s-2");
    let first = ui.focused_column();
    ui.open_chat(&anchor, first);
    let _ = ui.attach(&bound, AttachTarget::NewColumn(OpenWidth::Auto));
    assert!(ui.bind_screen(
        Screen::Chat(bound.clone()),
        Screen::Chat(anchor.clone()),
        AnchorLife::NotForeground,
    ));

    // 锚屏被页面盖住：绑定屏按关屏语义退出，宿主要拿到 Detach
    ui.open_chat(&anchor, first);
    assert!(ui.show(Screen::Sessions));
    assert_eq!(ui.state.windows.items().len(), 1);
    let actions = ui.take_pending_actions();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { session }] if session == &bound
        ),
        "{actions:?}"
    );
    assert!(ui.take_pending_actions().is_empty());
}

/// `sync` 也可能让锚屏消失：末尾兜底结算，命令照样进 outbox
#[test]
fn sync_settles_a_binding_when_its_anchor_is_gone() {
    use tui_model::{AdapterInfo, CapabilitySet, SessionMeta, SessionStatus};
    use tui_shell::AppState;

    let mut ui = Ui::new();
    ui.set_viewport(120);
    let anchor = SessionId::new("s-1");
    let bound = SessionId::new("s-2");
    let first = ui.focused_column();
    ui.open_chat(&anchor, first);
    let _ = ui.attach(&bound, AttachTarget::NewColumn(OpenWidth::Auto));
    assert!(ui.bind_screen(
        Screen::Chat(bound.clone()),
        Screen::Chat(anchor.clone()),
        AnchorLife::Destroyed,
    ));

    let mut state = AppState::new(
        AdapterInfo {
            id: "test".to_owned(),
            name: "test".to_owned(),
            version: "0".to_owned(),
        },
        CapabilitySet::default(),
    );
    state.sessions.upsert(SessionMeta {
        id: bound.clone(),
        title: "s-2".to_owned(),
        cwd: None,
        status: SessionStatus::Idle,
        updated_at_ms: 0,
        model: None,
        agent: None,
        effort: None,
        permission: None,
    });

    // 锚屏的会话先消失：sync 末尾兜底关掉绑定屏，Detach 进 outbox
    assert!(ui.sync(&state));
    assert_eq!(ui.state.windows.items().len(), 1);
    assert_eq!(ui.state.windows.screen(), &Screen::Launchpad);
    let actions = ui.take_pending_actions();
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { session }] if session == &bound
        ),
        "{actions:?}"
    );
}

/// 前端保留命令与 UI 动作表必须一一对应：漏一个就会变成「前端挡住了，
/// 但按下去什么也不发生」
#[test]
fn every_reserved_command_maps_to_an_action() {
    let session = SessionId::new("s-1");
    for command in tui_shell::RESERVED_COMMANDS {
        // `/vim` 在各种构建里都保留，免得被当成提示词发出去；动作只在 vim 特性下存在
        #[cfg(not(feature = "vim"))]
        if *command == "/vim" {
            continue;
        }
        assert!(
            reserved_command(command, Some(&session), PromptDelivery::Steer).is_some(),
            "{command} 在前端里保留，UI 却没有对应动作"
        );
    }
    for (alias, _) in tui_shell::COMMAND_ALIASES {
        assert!(
            reserved_command(alias, Some(&session), PromptDelivery::Steer).is_some(),
            "{alias} 是别名，UI 却没有对应动作"
        );
    }
}

/// 落地页没有会话：`/compress` 既不能执行，也不该当成提示词发出去
#[test]
fn a_session_alias_without_a_session_is_only_swallowed() {
    assert!(reserved_command("/compress", None, PromptDelivery::Steer).is_none());
    assert!(session_command("/compress"));
}

/// `/rikkatui` 把命令后的要求原样带上：说明由 app 拼在前面
#[test]
fn the_capability_command_carries_the_rest_of_the_line() {
    let session = SessionId::new("s-1");
    assert!(matches!(
        reserved_command(
            "/rikkatui  画 一个 握手图 ",
            Some(&session),
            PromptDelivery::Steer
        ),
        Some(crate::command::Reserved::Action(UiAction::RcipBrief { text, .. }))
            if text == "画 一个 握手图"
    ));
    // 要求是提示词正文：换行与缩进不能被按词拼接吃掉
    assert!(matches!(
        reserved_command(
            "/rikkatui 画一个握手图\n  参与者: A/B\n  顺序: 1→2",
            Some(&session),
            PromptDelivery::Steer
        ),
        Some(crate::command::Reserved::Action(UiAction::RcipBrief { text, .. }))
            if text == "画一个握手图\n  参与者: A/B\n  顺序: 1→2"
    ));
    assert!(matches!(
        reserved_command("/rikkatui", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Action(UiAction::RcipBrief { text, .. }))
            if text.is_empty()
    ));
}

/// `/rikkatui` 在落地页并进首句；没有建会话的能力时仍是保留命令，
/// 不能当成提示词把命令原文发出去
#[test]
fn the_capability_command_without_a_recipient_stays_reserved() {
    assert!(reserved_command("/rikkatui 画个图", None, PromptDelivery::Steer).is_none());
    assert!(session_command("/rikkatui 画个图"));
}

/// `/goal` 在落地页有设定形态：不再被当成无落点的会话命令吞掉
#[test]
fn the_goal_command_has_a_launchpad_form() {
    assert_eq!(goal_args("/goal 收掉契约").as_deref(), Some("收掉契约"));
    assert_eq!(goal_args("/goal").as_deref(), Some(""));
    assert_eq!(
        goal_args("/goal --budget 50k 收掉契约").as_deref(),
        Some("--budget 50k 收掉契约")
    );
    assert!(goal_args("/goals 收掉契约").is_none());
    assert!(!session_command("/goal 收掉契约"));
}

/// 轨迹按会话唯一：有会话就开屏，没有会话时吃掉这一行
#[test]
fn trace_needs_a_session_and_is_swallowed_without_one() {
    let session = SessionId::new("s-1");
    assert!(matches!(
        reserved_command("/trace", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Trajectory(id))) if id == session
    ));
    assert!(matches!(
        reserved_command("/track", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Trajectory(id))) if id == session
    ));
    assert!(reserved_command("/trace", None, PromptDelivery::Steer).is_none());
    assert!(session_command("/trace"));
}

/// 别名和主名必须落到同一个动作
#[test]
fn aliases_land_on_the_same_action_as_their_canonical_command() {
    let session = SessionId::new("s-1");
    assert!(matches!(
        reserved_command("/exit", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Action(UiAction::Quit))
    ));
    assert!(matches!(
        reserved_command("/quit", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Action(UiAction::Quit))
    ));
    assert!(matches!(
        reserved_command("/compress", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Action(UiAction::Compact { .. }))
    ));
    assert!(matches!(
        reserved_command("/clear", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Launchpad))
    ));
    assert!(matches!(
        reserved_command("/resume", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Sessions))
    ));
    assert!(matches!(
        reserved_command("/track", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Trajectory(id))) if id == session
    ));
    assert!(matches!(
        reserved_command("/tree", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Action(UiAction::OpenFiles { .. }))
    ));
    assert!(matches!(
        reserved_command("/new", Some(&session), PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Launchpad))
    ));
    // 落地页本身也是 `/new` 的落点：没有会话不影响判定
    assert!(matches!(
        reserved_command("/new", None, PromptDelivery::Steer),
        Some(crate::command::Reserved::Show(Screen::Launchpad))
    ));
}

/// `/provide` 不依赖会话：落地页和对话栏都开供应商管理屏，由 dispatch 取支持矩阵
#[test]
fn provide_opens_provider_management_from_any_screen() {
    let session = SessionId::new("s-1");
    for session in [None, Some(&session)] {
        assert!(matches!(
            reserved_command("/provide", session, PromptDelivery::Steer),
            Some(crate::command::Reserved::Providers)
        ));
    }
}

/// `/sessions` 带会话 id 时直达：别名与主名等价，落地页也能用
#[test]
fn sessions_with_an_id_resumes_that_session() {
    let host = SessionId::new("s-1");
    for command in ["/sessions s-2", "/resume s-2"] {
        assert!(
            matches!(
                reserved_command(command, Some(&host), PromptDelivery::Steer),
                Some(crate::command::Reserved::Resume(id)) if id.as_str() == "s-2"
            ),
            "{command}"
        );
    }
    assert!(matches!(
        reserved_command("/resume s-2", None, PromptDelivery::Steer),
        Some(crate::command::Reserved::Resume(id)) if id.as_str() == "s-2"
    ));
}

fn agent(id: &str, is_default: bool) -> tui_model::AgentSpec {
    tui_model::AgentSpec {
        id: id.to_owned(),
        label: id.to_owned(),
        description: None,
        is_default,
    }
}

#[test]
fn cycling_skips_the_implicit_default_instead_of_reselecting_it() {
    let agents = [agent("build", true), agent("plan", false)];
    // 没有显式选择时按默认项算当前项：一下就该走到 plan
    assert_eq!(next_agent_id(&agents, None), Some("plan"));
    assert_eq!(next_agent_id(&agents, Some("build")), Some("plan"));
    assert_eq!(next_agent_id(&agents, Some("plan")), Some("build"));
    // 单项目录不会把同一个 agent 再设一遍
    assert_eq!(next_agent_id(&agents[..1], None), None);
    assert_eq!(next_agent_id(&agents[..1], Some("build")), None);
    assert_eq!(next_agent_id(&[], None), None);
}

#[test]
fn cycling_respects_a_default_that_is_not_first() {
    let agents = [agent("plan", false), agent("build", true)];
    // 默认项在末位，下一项回绕到第一项
    assert_eq!(next_agent_id(&agents, None), Some("plan"));
    assert_eq!(next_agent_id(&agents, Some("build")), Some("plan"));
}

#[test]
fn cycling_restarts_from_the_top_when_the_current_agent_is_gone() {
    let agents = [agent("build", true), agent("plan", false)];
    assert_eq!(next_agent_id(&agents, Some("retired")), Some("build"));
}

/// 提示层测试的宿主状态：空目录就够，渲染落在落地页
fn tooltip_app() -> tui_shell::AppState {
    tui_shell::Shell::new(
        tui_model::AdapterInfo {
            id: "mock".to_owned(),
            name: "Mock".to_owned(),
            version: "0.1.0".to_owned(),
        },
        tui_model::CapabilitySet::new(),
    )
    .state
}

/// 合成一条绑定提示源；渲染后 `refresh` 会用真实命中表覆盖，测试每帧前重播
fn seed_tooltip(
    ui: &mut Ui,
    source: &str,
    trigger: rikka_tui::tooltip::Trigger,
    anchor: tui_render::Rect,
) {
    ui.state.interaction.tooltip_sources = vec![crate::tooltip::TooltipSource {
        id: source.to_owned(),
        hover: source.to_owned(),
        anchor,
        tip: tui_render::HitTip::from_arc(std::sync::Arc::new(rikka_tui::tooltip::Tooltip::text(
            trigger,
            "hint text",
        ))),
    }];
}

fn anchor() -> tui_render::Rect {
    tui_render::Rect::new(10, 10, 6, 1)
}

#[test]
fn a_hover_tip_appears_after_the_dwell_and_leaves_with_the_pointer() {
    use rikka_tui::tooltip::Trigger;

    let app = tooltip_app();
    let mut ui = Ui::new();
    let _ = ui.render(&app, 100, 30, 1_000);
    seed_tooltip(&mut ui, "b", Trigger::hover_after(500), anchor());
    ui.dispatch(&app, &[Effect::Hover(Some("b".to_owned()))]);

    seed_tooltip(&mut ui, "b", Trigger::hover_after(500), anchor());
    let waiting = ui.render(&app, 100, 30, 1_200);
    assert!(
        !waiting.snapshot().text().contains("hint text"),
        "停留未满不显示"
    );

    seed_tooltip(&mut ui, "b", Trigger::hover_after(500), anchor());
    let shown = ui.render(&app, 100, 30, 1_500);
    assert!(shown.snapshot().text().contains("hint text"));

    ui.dispatch(&app, &[Effect::Hover(None)]);
    seed_tooltip(&mut ui, "b", Trigger::hover_after(500), anchor());
    let gone = ui.render(&app, 100, 30, 1_600);
    assert!(!gone.snapshot().text().contains("hint text"));
}

#[test]
fn a_click_bound_tip_pins_until_an_outside_click_and_esc_clears_it() {
    use rikka_tui::tooltip::Trigger;

    let app = tooltip_app();
    let mut ui = Ui::new();
    let _ = ui.render(&app, 100, 30, 1_000);
    seed_tooltip(&mut ui, "pin", Trigger::click(), anchor());
    // 只有悬停不动它
    ui.dispatch(&app, &[Effect::Hover(Some("pin".to_owned()))]);
    seed_tooltip(&mut ui, "pin", Trigger::click(), anchor());
    let idle = ui.render(&app, 100, 30, 2_000);
    assert!(!idle.snapshot().text().contains("hint text"));

    // 渲染会把源换成真实命中表；点击钉住前重新播种
    seed_tooltip(&mut ui, "pin", Trigger::click(), anchor());
    // 点击钉住，这一下点击不下发到屏
    ui.dispatch(
        &app,
        &[Effect::Hit {
            id: "pin".to_owned(),
            action: None,
            count: 1,
        }],
    );
    assert!(ui.state.interaction.pinned_tooltip.is_some());

    // 点外面：收起并吞掉这次点击
    let outcome = ui.dispatch(
        &app,
        &[Effect::Hit {
            id: "elsewhere".to_owned(),
            action: None,
            count: 1,
        }],
    );
    assert!(ui.state.interaction.pinned_tooltip.is_none());
    assert!(outcome.actions.is_empty());

    // Esc 同样收起
    ui.dispatch(
        &app,
        &[Effect::Hit {
            id: "pin".to_owned(),
            action: None,
            count: 1,
        }],
    );
    assert!(ui.state.interaction.pinned_tooltip.is_some());
    ui.dispatch(&app, &[Effect::Action(Action::Escape)]);
    assert!(ui.state.interaction.pinned_tooltip.is_none());
}

#[cfg(feature = "vim")]
#[test]
fn the_vim_command_toggles_and_accepts_on_off() {
    use crate::command::{Reserved, reserved_command};

    let toggle = reserved_command("/vim", None, tui_model::PromptDelivery::Steer);
    assert!(matches!(
        toggle,
        Some(Reserved::Action(UiAction::SetVim { enabled: None }))
    ));
    let on = reserved_command("/vim on", None, tui_model::PromptDelivery::Steer);
    assert!(matches!(
        on,
        Some(Reserved::Action(UiAction::SetVim {
            enabled: Some(true)
        }))
    ));
    let off = reserved_command("/vim off", None, tui_model::PromptDelivery::Steer);
    assert!(matches!(
        off,
        Some(Reserved::Action(UiAction::SetVim {
            enabled: Some(false)
        }))
    ));
}

#[cfg(feature = "vim")]
#[test]
fn the_vim_switch_reaches_existing_and_new_drafts() {
    let mut ui = Ui::new();
    let session = SessionId::new("s-vim");
    ui.state.views.chat_entry(&session);
    assert!(
        !ui.state
            .views
            .chat(&session)
            .expect("chat")
            .draft
            .vim_enabled()
    );

    ui.set_vim(true);
    assert!(ui.state.views.launchpad().draft.vim_enabled());
    assert!(
        ui.state
            .views
            .chat(&session)
            .expect("chat")
            .draft
            .vim_enabled()
    );

    let fresh = SessionId::new("s-vim-2");
    ui.state.views.chat_entry(&fresh);
    assert!(
        ui.state
            .views
            .chat(&fresh)
            .expect("chat")
            .draft
            .vim_enabled()
    );

    ui.set_vim(false);
    assert!(
        !ui.state
            .views
            .chat(&session)
            .expect("chat")
            .draft
            .vim_enabled()
    );
}
