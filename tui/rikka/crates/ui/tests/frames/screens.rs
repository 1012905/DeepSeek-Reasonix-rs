//! 启动页、设置、帮助与诊断屏

use crate::support::*;

#[cfg(feature = "media")]
const NOTIFICATIONS_ROW: usize = 3;
#[cfg(not(feature = "media"))]
const NOTIFICATIONS_ROW: usize = 2;

#[cfg(feature = "media")]
const RCIP_DOWNS: usize = 4;
#[cfg(not(feature = "media"))]
const RCIP_DOWNS: usize = 3;

#[cfg(feature = "media")]
const TIME_DOWNS: usize = 5;
#[cfg(not(feature = "media"))]
const TIME_DOWNS: usize = 4;

const MOUSE_DOWNS: usize = TIME_DOWNS + 1;

#[test]
fn launchpad_is_shown_without_an_attached_session() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("Tip:"), "{text}");
    assert!(text.contains("█████"), "{text}");
    assert!(frame.cursor().is_some());
}

#[test]
fn the_launchpad_input_card_icon_opens_the_sessions_screen() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let snapshot = frame.snapshot();
    let top = snapshot
        .rows
        .iter()
        .rposition(|row| row.text.contains('╭'))
        .expect("输入卡上边框");
    let row = &snapshot.rows[top + 1];
    let icon = row
        .text
        .chars()
        .position(|ch| ch == '⌸')
        .unwrap_or_else(|| panic!("落地页图标缺失: {}", snapshot.text()));
    // 与对话屏同一套：图标压在首行左边框那一格
    assert_eq!(
        snapshot.rows[top].text.chars().nth(icon),
        Some('╭'),
        "图标要落在边框列: {}",
        row.text
    );
    let tail: String = row.text.chars().skip(icon).collect();
    assert!(tail.starts_with("⌸ ❯"), "图标后紧跟提示符: {}", row.text);

    press(&mut ui, &shell, click_once("launchpad-sessions"));
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "sessions",
        "点图标要进会话列表"
    );
}

#[test]
fn settings_screen_keeps_appearance_adapter_and_about() {
    let shell = shell(full_caps().with(caps::SESSIONS_TITLE));
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    let frame = render(&mut ui, &shell, 100, 40, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("设置"), "{text}");
    assert!(text.contains("主题"), "{text}");
    assert!(text.contains("通知"), "{text}");
    assert!(text.contains("消息注入"), "{text}");
    assert!(text.contains("RCIP 自动注入"), "{text}");
    assert!(text.contains("时间感知"), "{text}");
        assert!(text.contains("Mock"), "{text}");
}

#[test]
fn settings_label_the_built_in_dark_theme() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    ui.set_theme_catalog(vec![ThemeChoice {
        name: "dark".to_owned(),
        display_name: None,
        theme: Theme::dark(),
    }]);
    ui.set_settings(SettingsView {
        theme: "dark".to_owned(),
        ..SettingsView::default()
    });
    let frame = render(&mut ui, &shell, 100, 40, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("深色"), "{text}");
}

#[test]
fn settings_rows_cycle_and_emit_persist_actions() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    ui.set_theme_catalog(vec![
        ThemeChoice {
            name: "light".to_owned(),
            display_name: None,
            theme: Theme::light(),
        },
        ThemeChoice {
            name: "purple".to_owned(),
            display_name: None,
            theme: Theme::purple(),
        },
    ]);
    ui.set_settings(SettingsView {
        theme: "light".to_owned(),
        ..SettingsView::default()
    });

    let actions = type_key(&mut ui, &shell, KeyCode::Right);
    assert!(
        matches!(actions.as_slice(), [UiAction::SetTheme { name }] if name == "purple"),
        "{actions:?}"
    );

    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    ui.set_settings(SettingsView {
        language: LanguageChoice::ZhCn,
        ..SettingsView::default()
    });
    type_key(&mut ui, &shell, KeyCode::Down);
    let actions = type_key(&mut ui, &shell, KeyCode::Right);
    assert!(
        matches!(actions.as_slice(), [UiAction::SetLanguage { language }] if *language == LanguageChoice::EnUs),
        "{actions:?}"
    );

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: format!("settings:{}", NOTIFICATIONS_ROW),
            action: None,

            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::SetNotifications { policy }] if *policy == NotificationChoice::Off),
        "{actions:?}"
    );

    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    ui.set_settings(SettingsView::default());
    for _ in 0..RCIP_DOWNS {
        type_key(&mut ui, &shell, KeyCode::Down);
    }
    let actions = type_key(&mut ui, &shell, KeyCode::Right);
    assert!(
        matches!(actions.as_slice(), [UiAction::SetRcipBrief { enabled }] if *enabled),
        "{actions:?}"
    );

    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    ui.set_settings(SettingsView::default());
    for _ in 0..TIME_DOWNS {
        type_key(&mut ui, &shell, KeyCode::Down);
    }
    let actions = type_key(&mut ui, &shell, KeyCode::Right);
    assert!(
        matches!(actions.as_slice(), [UiAction::SetTimeContext { enabled }] if *enabled),
        "{actions:?}"
    );

    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    ui.set_settings(SettingsView::default());
    for _ in 0..MOUSE_DOWNS {
        type_key(&mut ui, &shell, KeyCode::Down);
    }
    let actions = type_key(&mut ui, &shell, KeyCode::Right);
    assert!(
        matches!(actions.as_slice(), [UiAction::SetMouse { enabled }] if !*enabled),
        "{actions:?}"
    );
}

#[test]
fn theme_switch_rebuilds_transcript_rows() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let now = 10_000;
    render(&mut ui, &shell, 100, 40, now);
    assert!(!ui.wants_frame(&shell.state, 100, now + 100));

    ui.set_theme(Theme::light());
    assert!(
        ui.wants_frame(&shell.state, 100, now + 100),
        "切换主题后正文行必须按新色板重建"
    );
    render(&mut ui, &shell, 100, 40, now + 100);
    assert!(!ui.wants_frame(&shell.state, 100, now + 200));
}

#[test]
fn doctor_screen_lists_capabilities_and_dependency_issues() {
    // `sessions.park` 缺少 `sessions.replay`：节点降级但仍然生效
    let shell = shell(full_caps().with(caps::SESSIONS_PARK));
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Doctor);
    let text = render(&mut ui, &shell, 120, 80, 0).snapshot().text();
    assert!(text.contains("诊断"), "{text}");
    assert!(text.contains("✓ chat.stream"), "{text}");
    assert!(text.contains("· sessions.replay"), "{text}");
    assert!(
        text.contains("~ sessions.park  降级：缺少 sessions.replay"),
        "{text}"
    );
}

#[test]
fn fork_follows_the_blocked_and_degraded_tree() {
    // 缺 park：fork 被阻断，落款不画分叉
    let mut blocked = raw_shell(full_caps().with(caps::SESSIONS_FORK));
    let session = seed_chat(&mut blocked);
    let mut ui = chat_ui(&blocked);
    let frame = render(&mut ui, &blocked, 100, 30, 0);
    assert!(
        !frame
            .hits()
            .iter()
            .any(|hit| hit.id == chat_id(&session, "fork:t-1")),
        "缺少 sessions.park 时 fork 不可见"
    );

    // 只有 park（软缺 replay）：park 降级、fork 仍生效
    let mut degraded = raw_shell(
        full_caps()
            .with(caps::SESSIONS_PARK)
            .with(caps::SESSIONS_FORK),
    );
    let session = seed_chat(&mut degraded);
    let mut ui = chat_ui(&degraded);
    let frame = render(&mut ui, &degraded, 100, 30, 0);
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id == chat_id(&session, "fork:t-1")),
        "降级的 park 仍让 fork 生效"
    );
}

#[test]
fn doctor_covers_every_node_state() {
    let shell = raw_shell(
        CapabilitySet::new()
            .with(caps::CHAT_STREAM)
            .with(caps::MODELS_SWITCH)
            .with(caps::SESSIONS_PARK)
            .with(caps::SESSIONS_EXPORT)
            .with("custom.thing"),
    );
    let mut ui = Ui::new();
    ui.show(Screen::Doctor);
    // 整棵树要一屏放得下：按域展开后行数随能力目录增长，视口跟着抬
    let text = render(&mut ui, &shell, 120, 110, 0).snapshot().text();
    assert!(text.contains("✓ chat.stream"), "生效: {text}");
    assert!(
        text.contains("✗ models.switch  被阻断：缺少 models.list"),
        "blocked_by: {text}"
    );
    assert!(
        text.contains("~ sessions.park  降级：缺少 sessions.replay"),
        "degraded: {text}"
    );
    assert!(
        text.contains("○ sessions.export  未实现"),
        "planned: {text}"
    );
    assert!(text.contains("? custom.thing"), "unknown: {text}");
}

#[test]
fn help_screen_lists_navigation_and_shell_commands() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Help);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("帮助"), "{text}");
    assert!(text.contains("Ctrl+S"), "{text}");
    assert!(text.contains("/help"), "{text}");
    assert!(text.contains("/new"), "{text}");
    assert!(text.contains("/doctor"), "{text}");
    // 速查面板的键位也来自 keymap：帮助页要能查到怎么开
    assert!(text.contains("F1"), "{text}");
    assert!(text.contains("快捷键速查"), "{text}");
}

#[test]
fn help_screen_lists_the_columns_own_adapter_commands() {
    let mut shell = shell(full_caps().with(caps::COMMANDS_LIST));
    let session = seed_chat(&mut shell);
    if let Some(entry) = shell.state.sessions.get_mut(&session) {
        entry.commands = vec![CommandSpec {
            name: "adapter-one".to_owned(),
            description: "来自适配器".to_owned(),
            args_hint: None,
        }];
    }
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Help);
    let frame = render(&mut ui, &shell, 100, 60, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("适配器命令"), "{text}");
    assert!(text.contains("/adapter-one"), "{text}");
}

#[test]
fn a_hidden_chat_column_does_not_advance_its_drag() {
    let mut shell = shell(full_caps());
    let _session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 24, 0);
    press(
        &mut ui,
        &shell,
        Effect::Drag {
            region: s1("draft"),
            edge: Some(DragEdge::Down),
        },
    );
    assert!(ui.wants_frame(&shell.state, 80, 0), "拖选推进要持续补帧");
    ui.show(Screen::Sessions);
    assert!(
        !ui.wants_frame(&shell.state, 80, 0),
        "对话列不画了，残留的拖选不该让整个前端空转"
    );
}

/// vim 开启时落地页草稿也要标出模式，否则敲字没反应看不出原因
#[cfg(feature = "vim")]
#[test]
fn the_launchpad_draft_shows_the_vim_mode() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.set_vim(true);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("❯ NORMAL"), "{text}");
}

#[test]
fn launchpad_disables_input_without_the_create_capability() {
    let shell = shell(CapabilitySet::new().with(caps::CHAT_STREAM));
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("无法从落地页新建"), "{text}");
    assert!(!text.contains("Ctrl+"), "键位提示应整行消失: {text}");
}

/// 字模靠行首空格对齐，行尾空格已被裁掉；逐行居中会把整块拆散
#[test]
fn launchpad_banner_is_centered_as_one_block() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let text = frame.snapshot().text();
    let starts: Vec<usize> = text
        .lines()
        .filter(|line| line.contains('█'))
        .map(|line| line.len() - line.trim_start().len())
        .collect();
    assert_eq!(starts.len(), 5, "{text}");
    let spread = starts.iter().max().unwrap() - starts.iter().min().unwrap();
    assert!(spread <= 1, "banner rows drifted apart: {starts:?}\n{text}");
}

/// 宽度放不下字模时退到二级字符串
#[test]
fn the_launchpad_logo_falls_back_to_the_product_name_when_narrow() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 44, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains(tui_ui::t("app.name")), "{text}");
}

/// 双对象并排：整块居中，对象间留两列
#[test]
fn the_launchpad_logo_pairs_two_objects() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.set_logo(tui_ui::Logo {
        mode: tui_ui::LogoMode::Two {
            left: tui_ui::LogoObject::Art("██\n██"),
            right: tui_ui::LogoObject::Art("▐▌"),
        },
        fallback_one: tui_ui::LogoObject::Art("F"),
        fallback_text: None,
    });
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.lines().any(|line| line.contains("██  ▐▌")), "{text}");
}

#[cfg(feature = "media")]
fn image_logo(kind: fn(tui_ui::ImageLogo) -> tui_ui::LogoObject) -> tui_ui::Logo {
    tui_ui::Logo {
        mode: tui_ui::LogoMode::One {
            object: kind(tui_ui::ImageLogo {
                source: tui_ui::LogoSource::Png(b"png"),
                box_cells: (4, 2),
            }),
        },
        fallback_one: tui_ui::LogoObject::Art("F"),
        fallback_text: None,
    }
}

#[cfg(feature = "media")]
fn logo_surface(width: u32, height: u32) -> Arc<ImageSurface> {
    Arc::new(ImageSurface {
        width,
        height,
        rgba: vec![255; (width * height * 4) as usize],
    })
}

/// 图形协议下真图片登记终端放置，id 带槽位
#[cfg(feature = "media")]
#[test]
fn the_launchpad_logo_emits_a_sixel_placement() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    ui.set_logo(image_logo(tui_ui::LogoObject::Image));
    assert!(ui.set_logo_art(0, logo_surface(32, 32)));
    let frame = render(&mut ui, &shell, 80, 24, 0);
    assert!(
        frame.images().iter().any(|p| p.id == "launchpad-logo:0"),
        "{:?}",
        frame.images()
    );
}

/// 半块协议下同一张图转成彩色文本
#[cfg(feature = "media")]
#[test]
fn the_launchpad_logo_draws_halfblocks_as_text() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::Halfblocks);
    ui.set_logo(image_logo(tui_ui::LogoObject::Halfblocks));
    assert!(ui.set_logo_art(0, logo_surface(4, 4)));
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("▀▀▀▀"), "{text}");
    assert!(frame.images().is_empty(), "{:?}", frame.images());
}

/// 用户显式关图时图片对象整段跳过，落到一级回退
#[cfg(feature = "media")]
#[test]
fn the_launchpad_logo_falls_back_when_images_are_off() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    use_protocol(&mut ui, ImageProtocol::None);
    ui.set_logo(tui_ui::Logo {
        mode: tui_ui::LogoMode::One {
            object: tui_ui::LogoObject::Halfblocks(tui_ui::ImageLogo {
                source: tui_ui::LogoSource::Png(b"png"),
                box_cells: (4, 2),
            }),
        },
        fallback_one: tui_ui::LogoObject::Art("FBACK"),
        fallback_text: None,
    });
    assert!(ui.set_logo_art(0, logo_surface(4, 4)));
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let text = frame.snapshot().text();
    assert!(text.contains("FBACK"), "{text}");
    assert!(frame.images().is_empty(), "{:?}", frame.images());
}

/// 输入卡的整行高度：上边框到对应的下边框
fn input_card_rows(frame: &Frame) -> usize {
    let rows = &frame.snapshot().rows;
    let top = rows
        .iter()
        .rposition(|row| row.text.contains('╭'))
        .expect("输入卡上边框");
    let bottom = rows
        .iter()
        .rposition(|row| row.text.contains('╰'))
        .expect("输入卡下边框");
    bottom - top + 1
}

/// 落地页输入卡随草稿长高，正文最多 8 行；清空后收回最小三行
#[test]
fn the_launchpad_input_card_grows_with_the_draft() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    assert_eq!(input_card_rows(&frame), 3, "空草稿只有正文一行");

    ui.dispatch(&shell.state, &[paste("a\nb\nc\nd\ne")]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert_eq!(input_card_rows(&frame), 7, "五行正文 + 上下边框");

    ui.dispatch(&shell.state, &[paste("\nf\ng\nh\ni\nj")]);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(input_card_rows(&frame), 10, "正文封顶 8 行");

    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(actions.is_empty(), "{actions:?}");
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(input_card_rows(&frame), 3, "清空后收回最小高度");
}

/// 软换行的长草稿里，上下键按视觉行走，不跳硬换行
#[test]
fn up_and_down_move_by_visual_rows_on_the_launchpad() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste(&"a".repeat(200))]);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let before = frame.cursor().expect("caret");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Up,
            modifiers: Modifiers::NONE,
        }),
    );
    let up = render(&mut ui, &shell, 100, 30, 1).cursor().expect("caret");
    assert_eq!(up.y, before.y - 1, "上移一行软换行");
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    let down = render(&mut ui, &shell, 100, 30, 2).cursor().expect("caret");
    assert_eq!(down, before, "下移回到原来的视觉行");
}

/// Ctrl+C 撞上草稿选区时先复制再收选区，不抹掉正文、也不进退出确认
#[test]
fn ctrl_c_copies_the_launchpad_draft_selection() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    press(&mut ui, &shell, paste("hello"));
    press(
        &mut ui,
        &shell,
        Effect::Action(Action::Edit(EditCommand::SelectAll)),
    );
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(text)] if text == "hello"),
        "{actions:?}"
    );
    let text = render(&mut ui, &shell, 80, 24, 0).snapshot().text();
    assert!(text.contains("hello"), "复制不该清草稿: {text}");
}

/// Ctrl+X 与对话草稿同一条出口：选区剪进剪贴板，草稿跟着变短
#[test]
fn ctrl_x_cuts_the_launchpad_selection_to_the_clipboard() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    press(&mut ui, &shell, paste("hello"));
    press(
        &mut ui,
        &shell,
        Effect::Action(Action::Edit(EditCommand::SelectAll)),
    );
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('x'),
            modifiers: Modifiers {
                shift: false,
                ctrl: true,
                alt: false,
            },
        },
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Action(Action::Edit(_))]),
        "{effects:?}"
    );
    let actions = ui.dispatch(&shell.state, &effects).actions;
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(text)] if text == "hello"),
        "{actions:?}"
    );
    let text = render(&mut ui, &shell, 80, 24, 0).snapshot().text();
    assert!(!text.contains("hello"), "{text}");
}

/// 输入卡首/末视觉行的上下键直接把焦点交给最近会话：↓ 从首行、↑ 从末行
#[test]
fn arrow_keys_hand_the_focus_from_the_input_to_the_recent_list() {
    let mut shell = shell(full_caps());
    let mut seq = 500;
    for (id, title, updated) in [("s-1", "旧会话", 1), ("s-2", "新会话", 2)] {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(id),
                    title: title.to_owned(),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: updated,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let text = frame.snapshot().text();
    assert!(!text.contains("● s-2"), "输入卡焦点不画选中高亮: {text}");
    assert!(text.contains("○ s-2"), "未聚焦仍要列出条目: {text}");
    assert!(ui.route_info(&shell.state).editing, "默认聚焦输入卡");

    // 空草稿的 ↓ 不再空转：焦点落到列表，从首行进入
    let down = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(down.as_slice(), [Effect::Action(Action::Edit(_))]),
        "{down:?}"
    );
    ui.dispatch(&shell.state, &down);
    assert!(!ui.route_info(&shell.state).editing, "↓ 把焦点交给最近会话");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("● s-2"), "从首行进入: {text}");
    assert!(text.contains("○ s-1"), "{text}");

    // 列表焦点继续 ↓：选中往下走
    let down = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(down.as_slice(), [Effect::Key(_)]),
        "列表焦点下 ↓ 是裸键: {down:?}"
    );
    ui.dispatch(&shell.state, &down);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("● s-1"), "{text}");
}

/// 多行草稿的 ↑ 先走视觉行；走到首行再交给列表，从末行进入
#[test]
fn up_at_the_first_visual_row_enters_the_recent_list_at_its_last_row() {
    let mut shell = shell(full_caps());
    let mut seq = 500;
    for (id, title, updated) in [("s-1", "旧会话", 1), ("s-2", "新会话", 2)] {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(id),
                    title: title.to_owned(),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: updated,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("a\nb")]);
    render(&mut ui, &shell, 100, 30, 0);
    assert!(ui.route_info(&shell.state).editing, "默认聚焦输入卡");

    // 第一下 ↑ 从第二行走到第一行，仍在草稿里
    let up = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Up,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(up.as_slice(), [Effect::Action(Action::Edit(_))]),
        "{up:?}"
    );
    ui.dispatch(&shell.state, &up);
    assert!(ui.route_info(&shell.state).editing, "草稿里还有上一行可走");

    // 首行继续 ↑：焦点交给列表，从末行进入
    let up = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Up,
            modifiers: Modifiers::NONE,
        },
    );
    ui.dispatch(&shell.state, &up);
    assert!(
        !ui.route_info(&shell.state).editing,
        "首行继续 ↑ 交给最近会话"
    );
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("● s-1"), "从末行进入: {text}");
    assert!(text.contains("○ s-2"), "{text}");
}

/// Tab 在输入卡与最近会话之间来回切：caret 与编辑态跟着走
#[test]
fn tab_switches_the_launchpad_between_input_and_recent_sessions() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Launchpad);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    assert!(ui.route_info(&shell.state).editing, "默认聚焦输入卡");
    assert!(frame.cursor().is_some());

    type_key(&mut ui, &shell, KeyCode::Tab);
    let info = ui.route_info(&shell.state);
    assert!(!info.editing, "Tab 后最近会话收键盘");
    assert!(info.caret.is_none(), "列表焦点不该报输入位");
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(frame.cursor().is_none(), "列表焦点不画 caret");

    type_key(&mut ui, &shell, KeyCode::Tab);
    assert!(ui.route_info(&shell.state).editing, "再按 Tab 回输入卡");
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.cursor().is_some());
}

/// 列表焦点敲字符：焦点立刻回输入卡，字符也落进草稿
#[test]
fn typing_from_the_recent_list_returns_to_the_input() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Launchpad);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Tab);
    assert!(!ui.route_info(&shell.state).editing, "Tab 后列表收键盘");

    type_key(&mut ui, &shell, KeyCode::Char('h'));
    let info = ui.route_info(&shell.state);
    assert!(info.editing, "敲字符先回输入卡");
    assert!(info.overlays.is_empty(), "字母不该弹命令列表");
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(frame.cursor().is_some(), "回输入卡要画 caret");
    assert!(
        !frame.snapshot().text().contains("输入消息…"),
        "字符要落进草稿"
    );
}

/// 没有最近会话时 Tab 不离开输入卡
#[test]
fn tab_stays_on_the_input_when_no_recent_session_is_shown() {
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    render(&mut ui, &shell, 100, 30, 0);

    type_key(&mut ui, &shell, KeyCode::Tab);
    let info = ui.route_info(&shell.state);
    assert!(info.editing, "看不见最近会话就不切焦点");
    assert!(info.caret.is_some());
}

/// 点输入卡把焦点从最近会话切回来：先切焦点再落 caret
#[test]
fn clicking_the_input_card_returns_the_caret_from_the_recent_list() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Launchpad);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Tab);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    assert!(frame.cursor().is_none());

    let draft = frame
        .texts()
        .region("launchpad-draft")
        .expect("launchpad draft region")
        .rect;
    click_at(&mut ui, &shell, &frame, draft.x + 1, draft.y);
    let info = ui.route_info(&shell.state);
    assert!(info.editing, "点输入卡切回输入位");
    assert!(info.caret.is_some());
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.cursor().is_some());
}

/// 列表焦点下 Enter 只进会话，不会把输入卡的草稿发出去
#[test]
fn enter_on_the_recent_list_opens_the_session_instead_of_sending_the_draft() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Launchpad);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("hello")]);
    type_key(&mut ui, &shell, KeyCode::Tab);

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-1")
        ),
        "列表焦点应进入选中会话而不是发送草稿: {actions:?}"
    );
}

/// 落地页草稿与对话草稿共用一套卡内滚动：滚轮落在卡上就滚草稿，不带走光标
#[test]
fn wheeling_over_the_launchpad_card_scrolls_the_draft() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region("launchpad-draft")
        .expect("launchpad draft region")
        .rect;
    let caret = ui.route_info(&shell.state).caret.expect("caret");
    wheel_at(
        &mut ui,
        &shell,
        &frame,
        area.x,
        area.y,
        tui_input::MouseEventKind::ScrollUp,
    );
    let after = render(&mut ui, &shell, 100, 30, 2);
    let text = after.snapshot().text();
    assert!(
        text.contains("line 9"),
        "the card did not scroll up: {text}"
    );
    assert!(
        !text.contains("line 19"),
        "the last row should be gone: {text}"
    );
    assert_eq!(
        ui.route_info(&shell.state).caret,
        Some(caret),
        "the wheel must not move the caret"
    );
}

/// 落地页草稿与对话草稿共用一套贴边拖选：拖出卡顶就逐帧往上滚
#[test]
fn dragging_past_the_launchpad_input_top_scrolls_the_card() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste(&numbered_lines(20))]);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let area = frame
        .texts()
        .region("launchpad-draft")
        .expect("launchpad draft region")
        .rect;
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let now = Instant::now();
    let mut effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            x: area.x + 2,
            y: area.y + 1,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Press { .. }, Effect::Caret { .. }]
        ),
        "{effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Drag(tui_input::MouseButton::Left),
            x: area.x + 2,
            y: area.y.saturating_sub(1),
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Drag {
                edge: Some(tui_input::DragEdge::Up),
                ..
            }]
        ),
        "{effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    assert!(ui.wants_frame(&shell.state, 100, 0), "拖选推进要持续补帧");
    let after = render(&mut ui, &shell, 100, 30, 60);
    assert!(
        !after.snapshot().text().contains("line 19"),
        "the drag edge did not advance the card: {}",
        after.snapshot().text()
    );
}

/// 落地页草稿的普通拖选也走输入层：选区落在草稿文本位上
#[test]
fn dragging_inside_the_launchpad_input_selects_text() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello world")]);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let region = frame
        .texts()
        .region("launchpad-draft")
        .expect("launchpad draft region");
    let from = region.text.find("hello").expect("body offset");
    let cell = |offset: usize| {
        frame
            .texts()
            .cell_for_offset(&tui_render::TextPoint {
                region: "launchpad-draft".to_owned(),
                offset,
            })
            .unwrap_or_else(|| panic!("launchpad draft cell at {offset}"))
    };
    let start = cell(from);
    let end = cell(from + "hello".len());
    drag(&mut ui, &shell, &frame, (start.x, start.y), (end.x, end.y));
    let after = render(&mut ui, &shell, 100, 30, 1);
    let width: u16 = ui
        .selection_spans(&shell.state, &after)
        .iter()
        .map(|span| span.rect.width)
        .sum();
    assert_eq!(width, 5, "the drag must cover `hello`");
}

#[test]
fn the_launchpad_cwd_button_opens_the_directory_picker() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-cwd")
        .expect("底角 cwd 是按钮");
    assert!(hit.enabled);

    let actions = press(&mut ui, &shell, click_once("launch-cwd"));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::OpenCwdPicker { start: None }]
        ),
        "{actions:?}"
    );

    ui.open_file_picker(FilePickMode::Dir, None);
    let text = render(&mut ui, &shell, 80, 24, 1).snapshot().text();
    assert!(text.contains("选择目录"), "{text}");
}

#[test]
fn the_cwd_button_hover_starts_at_the_text_not_the_footer_margin() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 24, 0);
    press(
        &mut ui,
        &shell,
        Effect::Hover(Some("launch-cwd".to_owned())),
    );
    let frame = render(&mut ui, &shell, 80, 24, 1);
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-cwd")
        .expect("底角 cwd 是按钮");
    let bg = |x: u16| {
        frame
            .snapshot()
            .style_at(x, hit.rect.y)
            .and_then(|style| style.bg)
    };
    assert!(hit.rect.x > 0);
    assert_eq!(
        bg(hit.rect.x),
        Some(Theme::default().hover),
        "底色从文案首列开始"
    );
    assert_ne!(
        bg(hit.rect.x - 1),
        Some(Theme::default().hover),
        "行首外边距不铺底"
    );
}

#[test]
fn the_cwd_button_appends_the_repository_branch() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let dir = tempfile::tempdir().unwrap();
    let git = dir.path().join(".git");
    std::fs::create_dir(&git).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/feat/footer\n").unwrap();
    let name = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    ui.set_launchpad_cwd(dir.path().to_path_buf());

    let text = render(&mut ui, &shell, 80, 24, 0).snapshot().text();
    assert!(text.contains(&format!("{name}:feat/footer")), "{text}");
}

#[test]
fn a_picked_cwd_replaces_the_footer_and_is_used_once() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let dir = tempfile::tempdir().unwrap();
    let name = dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    ui.set_launchpad_cwd(dir.path().to_path_buf());

    let text = render(&mut ui, &shell, 80, 24, 0).snapshot().text();
    assert!(text.contains(&format!(" {name}")), "{text}");

    let actions = press(&mut ui, &shell, click_once("launch-cwd"));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::OpenCwdPicker { start: Some(path) }] if path == dir.path()
        ),
        "{actions:?}"
    );

    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::StartPrompt { cwd: Some(path), .. }] if path == dir.path()
        ),
        "{actions:?}"
    );

    ui.dispatch(&shell.state, &[paste("再聊")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::StartPrompt { cwd: None, .. }]
        ),
        "{actions:?}"
    );
}

#[test]
fn hovering_a_recent_session_highlights_it_without_moving_the_selection() {
    let mut shell = shell(full_caps());
    let mut seq = 400;
    for (id, title, updated) in [("s-1", "旧会话", 1), ("s-2", "新会话", 2)] {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(id),
                    title: title.to_owned(),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: updated,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("launch-session:1".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(!text.contains("● s-2"), "未聚焦不画选中高亮: {text}");
    assert!(text.contains("○ s-2"), "选中行仍是普通条目: {text}");
    assert!(text.contains("○ s-1"), "悬停不该改标记: {text}");
    assert_eq!(
        row_fg(&frame, "launch-session:0"),
        Some(Theme::default().text),
        "未聚焦的选中行用正文色"
    );
    assert_eq!(
        row_bg(&frame, "launch-session:0"),
        Some(Theme::default().background),
        "选中项没有悬停时不该铺底"
    );
    assert_eq!(
        row_bg(&frame, "launch-session:1"),
        Some(Theme::default().hover),
        "悬停行铺弱底"
    );
    let hover = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-session:1")
        .expect("hover row must be hittable");
    assert!(hover.rect.width < 100, "底色只盖文字段，不铺满整行");

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("launch-session:0".to_owned()))],
    );
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_bg(&frame, "launch-session:0"),
        Some(Theme::default().hover),
        "悬停选中行也要有反馈"
    );

    // 列表焦点才接 Enter：悬停没改选中，进的是最近一条
    type_key(&mut ui, &shell, KeyCode::Tab);
    let frame = render(&mut ui, &shell, 100, 30, 3);
    let text = frame.snapshot().text();
    assert!(text.contains("● s-2"), "聚焦后选中标记回来: {text}");
    assert_eq!(
        row_fg(&frame, "launch-session:0"),
        Some(Theme::default().accent),
        "聚焦后选中行用强调色"
    );
    assert_eq!(
        row_fg(&frame, "launch-session:1"),
        Some(Theme::default().text),
        "非选中行保持正文色"
    );
    let outcome = ui.dispatch(&shell.state, &[Effect::Action(Action::SendPrompt)]);
    assert!(
        matches!(
            outcome.actions.as_slice(),
            [UiAction::Attach { session, .. }] if session == &SessionId::new("s-2")
        ),
        "{:?}",
        outcome.actions
    );
}

/// 最近会话整块按最长一条居中：三行同宽、左边沿一致，文本贴着块左沿
#[test]
fn the_recent_list_is_centered_as_a_block_with_left_aligned_rows() {
    let mut shell = shell(full_caps());
    let mut seq = 400;
    for (id, title, updated) in [
        ("s-1", "短", 3),
        ("s-2", "一条明显更长的会话标题", 2),
        ("s-3", "中等标题", 1),
    ] {
        apply(
            &mut shell,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new(id),
                    title: title.to_owned(),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: updated,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
    }
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let snapshot = frame.snapshot();

    let rows: Vec<_> = (0..3)
        .map(|index| {
            frame
                .hits()
                .iter()
                .find(|hit| hit.id == format!("launch-session:{index}"))
                .unwrap_or_else(|| panic!("missing launch-session:{index}"))
                .rect
        })
        .collect();
    assert!(
        rows.iter()
            .all(|rect| rect.x == rows[0].x && rect.width == rows[0].width),
        "三行应共用同一块宽与左边沿: {rows:?}"
    );
    let (left, block) = (rows[0].x, rows[0].width);
    assert!(
        (u32::from(left) * 2 + u32::from(block)).abs_diff(u32::from(snapshot.width)) <= 1,
        "整块应在画面居中: left={left} block={block}"
    );

    // 文本从块左沿起画：前导空格数就是左边沿，最长一条的文本宽就是块宽
    let widest = rows
        .iter()
        .map(|rect| {
            let line = snapshot.row(rect.y).expect("session row");
            let lead = line.len() - line.trim_start_matches(' ').len();
            assert_eq!(lead, usize::from(rect.x), "文本应贴着块左沿: {line:?}");
            usize::from(rikka_tui::text::width(line)) - lead
        })
        .max()
        .expect("three rows");
    assert_eq!(
        u16::try_from(widest).expect("width fits u16"),
        block,
        "块宽应取最长一条"
    );
}

#[test]
fn doctor_lists_each_capability_once() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Doctor);
    let text = render(&mut ui, &shell, 100, 80, 0).snapshot().text();
    assert_eq!(text.matches("chat.stream").count(), 1, "{text}");
    assert!(text.contains("✓ chat.stream"), "{text}");
}

#[test]
fn every_screen_survives_the_size_ladder() {
    let sizes = [(120, 32), (80, 24), (40, 16), (20, 10)];
    for (width, height) in sizes {
        let mut chat = shell(full_caps());
        seed_chat(&mut chat);
        let mut ui = chat_ui(&chat);
        let text = render(&mut ui, &chat, width, height, 1_000)
            .snapshot()
            .text();
        assert!(text.contains("❯"), "chat {width}x{height}: {text}");

        let mut pad = shell(full_caps());
        let mut seq = 700;
        apply(
            &mut pad,
            &mut seq,
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: SessionId::new("s-1"),
                    title: "会话".to_owned(),
                    cwd: Some("C:/work/agent-tui".to_owned()),
                    status: SessionStatus::Idle,
                    updated_at_ms: 1,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        );
        let mut ui = chat_ui(&pad);
        let text = render(&mut ui, &pad, width, height, 1_000)
            .snapshot()
            .text();
        assert!(
            text.contains("❯") || text.contains("RIKKA TUI"),
            "launchpad {width}x{height}: {text}"
        );

        let sessions = sessions_shell();
        let mut ui = sessions_ui();
        let text = render(&mut ui, &sessions, width, height, 1_000)
            .snapshot()
            .text();
        assert!(text.contains("会话"), "sessions {width}x{height}: {text}");

        for (screen, title) in [
            (Screen::Settings, "设置"),
            (Screen::Help, "帮助"),
            (Screen::Doctor, "诊断"),
        ] {
            let pages = shell(full_caps());
            let mut ui = Ui::new();
            ui.show(screen.clone());
            let text = render(&mut ui, &pages, width, height, 1_000)
                .snapshot()
                .text();
            assert!(text.contains(title), "{screen:?} {width}x{height}: {text}");
        }
    }
}

#[cfg(feature = "media")]
#[test]
fn settings_reports_the_media_mode_and_protocol() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Settings);
    use_protocol(&mut ui, ImageProtocol::Sixel);
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("自动"), "{text}");
    assert!(text.contains("Sixel"), "{text}");
}

/// 选择器打开时落地页草稿的光标不画：键盘与 caret 都归栈顶
#[test]
fn a_launchpad_picker_hides_the_draft_caret() {
    let mut shell = shell(model_caps());
    shell.state.models = models();
    let mut ui = chat_ui(&shell);
    assert!(render(&mut ui, &shell, 80, 24, 1_000).cursor().is_some());

    ui.open_model(&shell.state, None);
    let frame = render(&mut ui, &shell, 80, 24, 1_000);
    assert!(frame.snapshot().text().contains("模型选择"));
    assert!(frame.cursor().is_none(), "光标不该从选择器后面露出来");
}

#[test]
fn launchpad_effort_row_stages_the_next_session() {
    let mut shell = shell(model_caps().with(caps::MODELS_EFFORT));
    shell.state.models = models();
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 80, 24, 1_000).snapshot().text();
    assert!(text.contains("Mock 1"), "{text}");
    assert!(!text.contains("low"), "没选等级时不该有这一段: {text}");

    ui.open_effort(&shell.state, None);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let frame = render(&mut ui, &shell, 80, 24, 2_000);
    let text = frame.snapshot().text();
    assert!(text.contains("· low"), "{text}");
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-effort")
        .expect("等级段是按钮");
    // 点击语义由命中 id 决定，按钮不再携带领域动作
    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id.clone(),
            action: None,
            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::OpenEffort { query: None }]),
        "{actions:?}"
    );

    // 换到没有档位的模型：暂存的等级要跟着退回默认
    ui.open_model(&shell.state, None);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 80, 24, 3_000).snapshot().text();
    assert!(text.contains("Mock 2"), "{text}");
    assert!(!text.contains("low"), "{text}");

    // 换回有档位的模型再选一次，提交时带上下一次的等级
    ui.open_model(&shell.state, None);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Up,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    ui.open_effort(&shell.state, None);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    ui.dispatch(&shell.state, &[paste("你好")]);
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::StartPrompt { effort: Some(effort), .. }] if effort == "low"),
        "{outcome:?}"
    );
}

#[test]
fn launchpad_agent_row_stages_the_next_session() {
    let mut shell = shell(agent_caps());
    shell.state.agents = agents();
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 80, 24, 1_000);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("Build"), "{text}");
    let row = (0..24u16)
        .find(|y| snapshot.row(*y).is_some_and(|line| line.contains("Build")))
        .expect("the landing page must show the agent row");
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-agent")
        .expect("the agent row must be hittable");
    assert_eq!(hit.rect.y, row);
    // 点击语义由命中 id 决定，按钮不再携带领域动作
    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: hit.id.clone(),
            action: None,
            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::OpenAgents { query: None }]),
        "{actions:?}"
    );

    ui.open_agents(&shell.state, None);
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 80, 24, 1_000).snapshot().text();
    assert!(text.contains("Plan"), "{text}");

    ui.dispatch(&shell.state, &[paste("你好")]);
    let outcome = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(outcome.as_slice(), [UiAction::StartPrompt { agent: Some(agent), .. }] if agent == "mock-plan"),
        "{outcome:?}"
    );

    let plain = self::shell(full_caps());
    let text = render(&mut ui, &plain, 80, 24, 1_000).snapshot().text();
    assert!(!text.contains("Plan"), "{text}");
}

#[test]
fn hovering_a_launchpad_picker_lights_it_up() {
    let mut shell = shell(model_caps().with(caps::AGENTS_LIST));
    shell.state.agents = agents();
    let mut ui = chat_ui(&shell);
    let theme = Theme::default();
    let frame = render(&mut ui, &shell, 80, 24, 1_000);
    let model = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-model")
        .expect("模型行是按钮")
        .rect;
    let agent = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-agent")
        .expect("agent 行是按钮")
        .rect;
    let center = |rect: tui_render::Rect| (rect.x + rect.width / 2, rect.y);
    assert_ne!(
        frame
            .snapshot()
            .style_at(center(model).0, center(model).1)
            .and_then(|cell| cell.bg),
        Some(theme.hover)
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some("launch-model".to_owned()))],
    );
    let hovered = render(&mut ui, &shell, 80, 24, 2_000);
    assert_eq!(
        hovered
            .snapshot()
            .style_at(center(model).0, center(model).1)
            .and_then(|cell| cell.bg),
        Some(theme.hover)
    );
    assert_ne!(
        hovered
            .snapshot()
            .style_at(center(agent).0, center(agent).1)
            .and_then(|cell| cell.bg),
        Some(theme.hover),
        "悬停只亮指针下那一行"
    );
}

/// 模型贴输入卡左沿、Agent 贴右沿，同一行；最近会话前面空一行
#[test]
fn the_pickers_share_one_row_above_a_gap_before_recent_sessions() {
    let mut shell = shell(model_caps().with(caps::AGENTS_LIST));
    shell.state.models = models();
    shell.state.agents = agents();
    let mut seq = 700;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: SessionId::new("s-1"),
                title: "旧会话".to_owned(),
                cwd: Some("C:/work/agent-tui".to_owned()),
                status: SessionStatus::Idle,
                updated_at_ms: 1,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 80, 24, 1_000);
    let rect = |id: &str| {
        frame
            .hits()
            .iter()
            .find(|hit| hit.id == id)
            .unwrap_or_else(|| panic!("{id} 必须是按钮"))
            .rect
    };
    let model = rect("launch-model");
    let agent = rect("launch-agent");
    assert_eq!(model.y, agent.y, "模型与 Agent 同一行");
    assert!(
        model.x + model.width <= agent.x,
        "两端各占一侧，不重叠: {model:?} {agent:?}"
    );
    // 80 列 → 内容区 x=2、宽 76；卡片宽 clamp(76-4, 20, 76) = 72，落在 4..76
    assert_eq!(model.x, 4, "模型贴卡片左沿");
    assert_eq!(agent.x + agent.width, 76, "Agent 贴卡片右沿");

    let snapshot = frame.snapshot();
    let recent = (0..24u16)
        .find(|y| {
            snapshot
                .row(*y)
                .is_some_and(|line| line.contains("最近会话"))
        })
        .expect("落地页要列出最近会话");
    assert!(
        snapshot
            .row(recent - 1)
            .is_some_and(|line| line.trim().is_empty()),
        "最近会话上面隔一行"
    );
}

#[test]
fn shift_tab_stages_the_next_agent_on_the_landing_page() {
    let mut shell = shell(model_caps().with(caps::AGENTS_LIST));
    shell.state.agents = agents();
    let mut ui = chat_ui(&shell);
    // 没有预选时把默认项当作当前项：第一下就该跳到 Plan，而不是先“选中”一次默认项
    let outcome = press(&mut ui, &shell, Effect::Action(Action::CycleAgent));
    assert!(outcome.is_empty(), "{outcome:?}");
    let text = render(&mut ui, &shell, 80, 24, 1_000).snapshot().text();
    assert!(text.contains("Plan"), "{text}");

    press(&mut ui, &shell, Effect::Action(Action::CycleAgent));
    let text = render(&mut ui, &shell, 80, 24, 1_000).snapshot().text();
    assert!(text.contains("Build"), "{text}");
}

#[test]
fn raw_shift_tab_cycles_the_agent_on_the_landing_page() {
    let mut shell = shell(model_caps().with(caps::AGENTS_LIST));
    shell.state.agents = agents();
    let mut ui = chat_ui(&shell);
    // win32 记录把 Shift+Tab 报成 Tab+Shift：输入层要归一成 CycleAgent
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Tab,
            modifiers: Modifiers::shift(),
        },
    );
    assert!(
        matches!(effects.as_slice(), [Effect::Action(Action::CycleAgent)]),
        "{effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 80, 24, 1_000).snapshot().text();
    assert!(text.contains("Plan"), "{text}");
}

#[test]
fn ctrl_c_clears_the_launchpad_draft_before_quitting() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 80, 24, 0);
    ui.dispatch(&shell.state, &[paste("hello")]);
    assert!(
        render(&mut ui, &shell, 80, 24, 1)
            .snapshot()
            .text()
            .contains("hello")
    );

    // 落地页草稿也是输入位：先清空，再退出
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        },
    );
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(outcome.actions.is_empty(), "{:?}", outcome.actions);
    assert!(
        !render(&mut ui, &shell, 80, 24, 1)
            .snapshot()
            .text()
            .contains("hello"),
    );

    let outcome = ui.dispatch(&shell.state, &[Effect::ControlC]);
    assert!(
        matches!(outcome.actions.as_slice(), [UiAction::Quit]),
        "{:?}",
        outcome.actions
    );
}

/// 落地页也弹命令列表：行首 `/` 就开，候选按无会话前提过滤
#[test]
fn typing_a_slash_on_the_launchpad_opens_the_command_list() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("打开帮助"), "{text}");
    assert!(
        !text.contains("压缩当前会话上下文"),
        "没有会话就没有 /compact: {text}"
    );
    assert!(
        frame.hits().iter().any(|hit| hit.id == "completion:0"),
        "列表项要能点"
    );
}

/// 列表贴在输入卡上沿，左边与卡片正文同一条线
#[test]
fn the_launchpad_command_list_sits_on_the_input_card() {
    // 模型与 agent 同占一行，解算必须跟着动
    let caps = full_caps()
        .with(caps::MODELS_LIST)
        .with(caps::AGENTS_LIST)
        .with(caps::MODELS_SWITCH);
    let mut shell = shell(caps);
    shell.state.models = models();
    shell.state.agents = agents();
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "completion-panel")
        .cloned()
        .expect("the list must block clicks on its own rect");
    let draft = frame
        .texts()
        .region("launchpad-draft")
        .expect("the draft region")
        .rect;
    assert_eq!(
        panel.rect.y + panel.rect.height,
        draft.y - 1,
        "列表下边框就是卡片上边框的上一行"
    );
    assert!(
        frame.cursor().is_none(),
        "浮层接管键盘时和对话屏一样藏起 caret"
    );
    // 100 列 → 内容区 x=2、宽 96；卡片宽 clamp(96-4, 20, 76) = 76，居中在 12..88。
    // 列表从卡片左边起，不再跟着居中
    assert_eq!(panel.rect.x, 14, "列表贴输入卡左沿");
    assert!(
        panel.rect.width < 76,
        "列表宽度封顶，不撑满卡片: {}",
        panel.rect.width
    );
}

/// 与对话屏一致：Enter 先补全成完整命令，再按一次才执行
#[test]
fn enter_fills_the_launchpad_command_before_running_it() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "第一次 Enter 只补全: {actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("/help"), "{text}");
    assert!(!text.contains("打开帮助"), "补全完列表收起: {text}");

    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "help");
}

/// Esc 只收列表，不动草稿
#[test]
fn esc_closes_the_launchpad_command_list_without_clearing_the_draft() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("打开帮助"), "列表收起: {text}");
    assert!(text.contains("/"), "草稿还在: {text}");
}

/// /editor 只要一段文本，落地页也能用它
#[test]
fn the_editor_command_works_on_the_launchpad() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/editor")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::ExternalEditor { session: None, text }] if text.is_empty()
        ),
        "{actions:?}"
    );
}

/// Ctrl+C 落在补全浮层：它没有文本位，第一下只收起；草稿留给下一次 Ctrl+C
#[test]
fn ctrl_c_closes_the_launchpad_command_list_first() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let text = frame.snapshot().text();
    assert!(!text.contains("打开帮助"), "补全先收起: {text}");
    assert_eq!(
        frame
            .texts()
            .region("launchpad-draft")
            .expect("draft region")
            .text
            .trim_start_matches("⌘ "),
        "/",
        "浮层没有文本位，草稿不能被它清掉"
    );
}

/// 落地页命令列表开着时，编辑键仍走编辑器：真实路由下退格与左右都要落到草稿
#[test]
fn the_launchpad_command_list_keeps_the_draft_editable_on_the_real_router() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/he".chars() {
        let effects = screen_effects(
            &mut ui,
            &shell,
            KeyEvent {
                code: KeyCode::Char(ch),
                modifiers: Modifiers::NONE,
            },
        );
        ui.dispatch(&shell.state, &effects);
    }
    let back = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Backspace,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(
            back.as_slice(),
            [Effect::Key(KeyEvent {
                code: KeyCode::Backspace,
                ..
            })]
        ),
        "补全开着时退格必须是裸键，不能先被 EDITOR 映成 Action::Edit: {back:?}"
    );
    ui.dispatch(&shell.state, &back);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let draft = frame
        .texts()
        .region("launchpad-draft")
        .expect("draft region")
        .text
        .clone();
    assert_eq!(draft.trim_start_matches("⌘ "), "/h");

    // 左键把光标移到 `/` 前，再敲 h：得到 `h/`；左键失效会得到 `/h`
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/".chars() {
        let effects = screen_effects(
            &mut ui,
            &shell,
            KeyEvent {
                code: KeyCode::Char(ch),
                modifiers: Modifiers::NONE,
            },
        );
        ui.dispatch(&shell.state, &effects);
    }
    let left = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Left,
            modifiers: Modifiers::NONE,
        },
    );
    assert!(
        matches!(
            left.as_slice(),
            [Effect::Key(KeyEvent {
                code: KeyCode::Left,
                ..
            })]
        ),
        "补全开着时左键必须是裸键: {left:?}"
    );
    ui.dispatch(&shell.state, &left);
    let typed = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('h'),
            modifiers: Modifiers::NONE,
        },
    );
    ui.dispatch(&shell.state, &typed);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let draft = frame
        .texts()
        .region("launchpad-draft")
        .expect("draft region")
        .text
        .clone();
    assert_eq!(draft.trim_start_matches("❯ "), "h/");
}

/// 点空白与点最近会话都先落在浮层上：第一次只收起，第二次才落到落地页
#[test]
fn clicks_below_the_launchpad_command_list_are_a_barrier() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.show(Screen::Launchpad);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);

    press(
        &mut ui,
        &shell,
        Effect::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
            x: 5,
            y: 28,
            modifiers: Modifiers::NONE,
        }),
    );
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("打开帮助"), "点空白必须收起列表: {text}");

    type_key(&mut ui, &shell, KeyCode::Char('h'));
    render(&mut ui, &shell, 100, 30, 3);
    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: "launch-session:0".to_owned(),
            action: None,
            count: 1,
        },
    );
    assert!(actions.is_empty(), "第一下只收起浮层: {actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 4).snapshot().text();
    assert!(!text.contains("打开帮助"), "列表必须已经收起: {text}");

    let actions = press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: "launch-session:0".to_owned(),
            action: None,
            count: 1,
        },
    );
    assert!(
        matches!(actions.as_slice(), [UiAction::Attach { .. }]),
        "第二下才进入最近会话: {actions:?}"
    );
}

/// 离开落地页时屏幕级补全跟着收掉，不能跟着会话屏出现
#[test]
fn leaving_the_launchpad_drops_its_command_list() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    render(&mut ui, &shell, 100, 30, 1);
    ui.show(Screen::Sessions);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(!text.contains("打开帮助"), "换屏后补全必须收起: {text}");
}

/// 返回栈逐层回退：设置屏是从会话屏打开的，Esc 先回会话屏再回对话屏
#[test]
fn esc_walks_the_back_stack_one_screen_at_a_time() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.open_chat(&SessionId::new("s-1"), ui.focused_column());

    press(&mut ui, &shell, ctrl_key('s'));
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");
    press(&mut ui, &shell, ctrl_key(','));
    assert_eq!(ui.route_info(&shell.state).screen, "settings");

    // 同屏重复导航不入栈：一次 Esc 就离开设置屏
    press(&mut ui, &shell, ctrl_key(','));
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

/// 帮助屏是对话屏的命令打开的：Esc 回到对话屏，不是落地页
#[test]
fn esc_returns_to_the_screen_a_page_was_opened_from() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.open_chat(&SessionId::new("s-1"), ui.focused_column());
    ui.dispatch(&shell.state, &[paste("/help")]);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(ui.route_info(&shell.state).screen, "help");

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}
