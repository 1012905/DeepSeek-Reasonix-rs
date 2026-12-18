//! 文件选择器：目录/文件两模式、键鼠导航与结果回传

use tui_ui::FilePickMode;

use crate::support::*;

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("alpha")).unwrap();
    std::fs::create_dir(dir.path().join("alpha").join("nested")).unwrap();
    std::fs::create_dir(dir.path().join("beta")).unwrap();
    std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
    dir
}

fn open(ui: &mut Ui, mode: FilePickMode, dir: &tempfile::TempDir) {
    ui.open_file_picker(mode, Some(dir.path().to_path_buf()));
}

fn panel_open(ui: &mut Ui, shell: &Shell) -> bool {
    render(ui, shell, 100, 30, 1)
        .hits()
        .iter()
        .any(|hit| hit.id == "file-picker-panel")
}

/// 走真实的鼠标状态机：同一次手势内按 `clicks` 数连点同一行
fn click_row(ui: &mut Ui, shell: &Shell, frame: &Frame, id: &str, clicks: usize) {
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .unwrap_or_else(|| panic!("missing row hit {id}"));
    let (x, y) = (hit.rect.x + 2, hit.rect.y);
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
    for _ in 0..clicks {
        for kind in [
            tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
        ] {
            let effects = router.handle(
                &InputEvent::Mouse(tui_input::MouseEvent {
                    kind,
                    x,
                    y,
                    modifiers: Modifiers::NONE,
                }),
                frame,
                &context,
                now,
            );
            ui.dispatch(&shell.state, &effects);
        }
    }
}

#[test]
fn the_picker_renders_the_current_directory() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);

    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("选择目录"), "{text}");
    assert!(text.contains("快捷访问"), "{text}");
    assert!(text.contains("磁盘"), "{text}");
    assert!(text.contains("名称"), "{text}");
    assert!(text.contains("修改日期"), "{text}");
    assert!(!text.contains("大小"), "默认不显示大小列: {text}");
    assert!(text.contains("alpha/"), "{text}");
    assert!(text.contains("beta/"), "{text}");
    assert!(!text.contains("notes.txt"), "目录模式不列文件: {text}");
    let rows = row_hits(&frame, "file:");
    assert_eq!(rows.len(), 3, "父目录 + 两个子目录: {rows:?}");
}

#[test]
fn the_sidebar_lists_quick_access_and_navigates_on_click() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let nav = row_hits(&frame, "file-picker:nav:");
    assert!(!nav.is_empty(), "侧栏要有快捷入口或磁盘");
    assert!(panel_open(&mut ui, &shell));

    press(&mut ui, &shell, click_once("file-picker:nav:0"));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "file-picker:nav:0")
        .expect("侧栏第一项仍在");
    assert_eq!(
        frame
            .snapshot()
            .style_at(hit.rect.x + 1, hit.rect.y)
            .and_then(|style| style.bg),
        Some(Theme::default().accent_soft),
        "当前目录命中的侧栏项要高亮"
    );
}

#[test]
fn the_sidebar_system_picker_button_requests_the_native_dialog() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(text.contains("系统文件选择器"), "{text}");
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "file-picker:system-picker")
        .expect("侧栏底部要有系统文件选择器按钮");
    let nav_bottom = frame
        .hits()
        .iter()
        .filter(|hit| hit.id.starts_with("file-picker:nav:"))
        .map(|hit| hit.rect.y + hit.rect.height)
        .max()
        .expect("侧栏要有快捷入口");
    assert!(hit.rect.y >= nav_bottom, "按钮钉在侧栏最下面");

    let actions = press(&mut ui, &shell, click_once("file-picker:system-picker"));
    let request = match actions.as_slice() {
        [
            UiAction::OpenSystemPicker {
                request,
                mode,
                start,
                title,
            },
        ] => {
            assert_eq!(*mode, FilePickMode::Dir);
            assert_eq!(start.as_deref(), Some(dir.path()));
            assert_eq!(title, "选择目录");
            *request
        }
        other => panic!("点击应发起系统选择器请求: {other:?}"),
    };
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("选择中"), "等待时按钮显示进行态: {text}");
    let actions = press(&mut ui, &shell, click_once("file-picker:system-picker"));
    assert!(actions.is_empty(), "等待中不重复起进程: {actions:?}");

    assert!(ui.system_pick_done(request, Ok(None)));
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("系统文件选择器"), "取消后按钮恢复: {text}");
    assert!(ui.take_file_pick().is_none());
    assert!(panel_open(&mut ui, &shell), "取消不关选择器");
}

#[test]
fn a_native_pick_closes_the_picker_with_the_chosen_path() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    let actions = press(&mut ui, &shell, click_once("file-picker:system-picker"));
    let request = match actions.first() {
        Some(UiAction::OpenSystemPicker { request, .. }) => *request,
        other => panic!("点击应发起系统选择器请求: {other:?}"),
    };

    assert!(
        !ui.system_pick_done(
            request.wrapping_add(999),
            Ok(Some(dir.path().join("alpha")))
        ),
        "别的请求编号不能落进来"
    );
    assert!(panel_open(&mut ui, &shell));

    let chosen = dir.path().join("alpha");
    assert!(ui.system_pick_done(request, Ok(Some(chosen.clone()))));
    let pick = ui.take_file_pick().expect("选中目录后回传结果");
    assert_eq!(pick.mode, FilePickMode::Dir);
    assert_eq!(pick.path, chosen);
    assert!(!panel_open(&mut ui, &shell), "落定后窗口关闭");
}

#[test]
fn a_native_picker_failure_stays_in_the_picker() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::File, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    let actions = press(&mut ui, &shell, click_once("file-picker:system-picker"));
    let request = match actions.first() {
        Some(UiAction::OpenSystemPicker { request, title, .. }) => {
            assert_eq!(title, "选择文件");
            *request
        }
        other => panic!("点击应发起系统选择器请求: {other:?}"),
    };

    assert!(ui.system_pick_done(request, Err("no dialog tool".into())));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        text.contains("⚠ 系统文件选择器不可用：no dialog tool"),
        "失败原因走右上角 toast: {text}"
    );
    assert!(ui.take_file_pick().is_none());
    assert!(panel_open(&mut ui, &shell), "失败后选择器仍开着");
}

#[test]
fn the_size_column_is_opt_in_and_sorting_toggles_direction() {
    let dir = tree();
    std::fs::write(dir.path().join("aaa.txt"), b"x").unwrap();
    std::fs::write(dir.path().join("zzz.txt"), vec![b'x'; 4096]).unwrap();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    ui.set_file_picker_size_column(true);
    open(&mut ui, FilePickMode::File, &dir);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("大小"), "{text}");

    // 默认按名称升序；点同一列两下切成按大小降序
    press(&mut ui, &shell, click_once("file-picker:col:size"));
    press(&mut ui, &shell, click_once("file-picker:col:size"));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    let large = text.find("zzz.txt").expect("zzz.txt 在列表里");
    let small = text.find("aaa.txt").expect("aaa.txt 在列表里");
    assert!(large < small, "按大小降序时大文件在前: {text}");
}

#[test]
fn keyboard_enters_a_directory_and_backspace_goes_up() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    type_key(&mut ui, &shell, KeyCode::Down);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("alpha"), "{text}");
    assert!(
        text.contains("nested/"),
        "进入 alpha 后应列出 nested: {text}"
    );

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Backspace,
            modifiers: Modifiers::NONE,
        }),
    );
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("beta/"), "Backspace 回到上级: {text}");
}

#[test]
fn home_end_and_arrows_move_the_selection_and_enter_directories() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    let accent = Theme::default().accent_soft;

    type_key(&mut ui, &shell, KeyCode::End);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(row_bg(&frame, "file:2"), Some(accent), "End 选中末项 beta");

    type_key(&mut ui, &shell, KeyCode::Home);
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(row_bg(&frame, "file:0"), Some(accent), "Home 选中首项");

    type_key(&mut ui, &shell, KeyCode::End);
    type_key(&mut ui, &shell, KeyCode::Right);
    let frame = render(&mut ui, &shell, 100, 30, 4);
    assert_eq!(
        row_hits(&frame, "file:"),
        vec!["file:0".to_owned()],
        "→ 进入 beta，空目录只剩上级行"
    );

    type_key(&mut ui, &shell, KeyCode::Left);
    let text = render(&mut ui, &shell, 100, 30, 5).snapshot().text();
    assert!(
        text.contains("alpha/") && text.contains("beta/"),
        "← 回到根: {text}"
    );
}

#[test]
fn ctrl_r_refreshes_the_directory() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    std::fs::create_dir(dir.path().join("gamma")).unwrap();
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('r'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Action(Action::FilesRefresh))),
        "Ctrl+R 在浮层里应解析成刷新: {effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("gamma/"), "刷新后列出新目录: {text}");
}

#[test]
fn ctrl_h_toggles_hidden_entries() {
    let dir = tree();
    std::fs::create_dir(dir.path().join(".secret")).unwrap();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains(".secret"), "默认不列隐藏项: {text}");
    assert!(
        text.contains("Ctrl+H 显示隐藏文件"),
        "底栏给出显示入口: {text}"
    );

    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('h'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Action(Action::FilesToggleHidden))),
        "Ctrl+H 在浮层里应解析成隐藏项开关: {effects:?}"
    );
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains(".secret"), "打开后列出隐藏项: {text}");
    assert!(text.contains("Ctrl+H 隐藏"), "底栏换成隐藏入口: {text}");

    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Backspace,
            modifiers: Modifiers::ctrl(),
        },
    );
    ui.dispatch(&shell.state, &effects);
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(
        !text.contains(".secret"),
        "win32 折叠的 Ctrl+H 也要接住: {text}"
    );
}

#[cfg(windows)]
#[test]
fn ctrl_e_reveals_the_highlighted_entry() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    type_key(&mut ui, &shell, KeyCode::Down);

    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('e'),
            modifiers: Modifiers::ctrl(),
        },
    );
    let actions = ui.dispatch(&shell.state, &effects).actions;
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::RevealPath { path } if path == &dir.path().join("alpha")
        )),
        "Ctrl+E 把高亮目录交给宿主: {actions:?}"
    );
}

#[test]
fn the_shortcut_sheet_lists_the_picker_keys() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 100, 40, 2).snapshot().text();
    for needle in ["Ctrl+R", "Ctrl+H", "Home", "End", "Left", "Right"] {
        assert!(text.contains(needle), "{needle} missing: {text}");
    }
    assert!(
        text.lines()
            .any(|line| line.contains('/') && line.contains("搜索")),
        "速查要列出 / 搜索: {text}"
    );
    #[cfg(windows)]
    assert!(text.contains("Ctrl+E"), "{text}");
}

#[test]
fn the_shortcut_sheet_drops_the_search_key_when_the_row_does_not_fit() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 60, 30, 1);

    press(&mut ui, &shell, Effect::Action(Action::OpenShortcuts));
    let text = render(&mut ui, &shell, 60, 40, 2).snapshot().text();
    assert!(!text.contains("搜索"), "搜索行画不下时不给假键位: {text}");
}

#[test]
fn dir_mode_confirms_the_current_directory() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::ctrl(),
        }),
    );
    let pick = ui.take_file_pick().expect("目录模式应回传当前目录");
    assert_eq!(pick.mode, FilePickMode::Dir);
    assert_eq!(pick.path, dir.path());
    assert!(!panel_open(&mut ui, &shell), "确认后窗口关闭");
}

#[test]
fn file_mode_picks_the_highlighted_file() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::File, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    for _ in 0..3 {
        type_key(&mut ui, &shell, KeyCode::Down);
    }
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let pick = ui.take_file_pick().expect("文件模式应回传高亮文件");
    assert_eq!(pick.mode, FilePickMode::File);
    assert_eq!(pick.path, dir.path().join("notes.txt"));
}

#[test]
fn a_single_click_selects_and_a_double_click_enters() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let theme = Theme::default();

    render(&mut ui, &shell, 100, 30, 1);
    press(&mut ui, &shell, Effect::Hover(Some("file:1".to_owned())));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(row_bg(&frame, "file:1"), Some(theme.hover), "悬停只铺弱底");

    press(&mut ui, &shell, click_once("file:1"));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(theme.accent_soft),
        "单击只移动选中"
    );
    assert!(frame.snapshot().text().contains("alpha/"));

    press(&mut ui, &shell, click_twice("file:1"));
    let text = render(&mut ui, &shell, 100, 30, 4).snapshot().text();
    assert!(text.contains("nested/"), "双击进入目录: {text}");
}

#[test]
fn the_wheel_scrolls_the_window_and_keeps_the_selection() {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..60 {
        std::fs::create_dir(dir.path().join(format!("d{index:02}"))).unwrap();
    }
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    press(&mut ui, &shell, click_once("file:1"));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    wheel(
        &mut ui,
        &shell,
        &frame,
        "file-picker-panel",
        tui_input::MouseEventKind::ScrollDown,
    );
    let frame = render(&mut ui, &shell, 100, 30, 3);
    let rows = row_hits(&frame, "file:");
    assert!(!rows.contains(&"file:0".to_owned()), "{rows:?}");
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(Theme::default().accent_soft),
        "滚轮不移动选中项"
    );

    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let frame = render(&mut ui, &shell, 100, 30, 4);
    let text = frame.snapshot().text();
    assert!(text.contains("d00"), "Enter 仍进入选中的 d00: {text}");
    assert!(
        row_hits(&frame, "file:") == vec!["file:0".to_owned()],
        "空目录只剩上级行: {text}"
    );
}

#[test]
fn clicking_a_row_after_scrolling_leaves_it_under_the_pointer() {
    let dir = tempfile::tempdir().unwrap();
    for index in 0..60 {
        std::fs::create_dir(dir.path().join(format!("d{index:02}"))).unwrap();
    }
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    for _ in 0..5 {
        wheel(
            &mut ui,
            &shell,
            &frame,
            "file-picker-panel",
            tui_input::MouseEventKind::ScrollDown,
        );
    }
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let y = |frame: &Frame, id: &str| {
        frame
            .hits()
            .iter()
            .find(|hit| hit.id == id)
            .map(|hit| hit.rect.y)
    };
    let before = y(&frame, "file:10").expect("滚轮后 file:10 仍在窗口里");

    press(&mut ui, &shell, click_once("file:10"));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(
        y(&frame, "file:10"),
        Some(before),
        "点击不能让行从指针下跳走"
    );
    assert_eq!(
        row_bg(&frame, "file:10"),
        Some(Theme::default().accent_soft),
        "单击只移动选中"
    );
}

#[test]
fn ctrl_l_edits_the_path_and_esc_leaves_edit_mode_first() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    press(&mut ui, &shell, ctrl_key('l'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(
        frame.texts().region("file-picker-path").is_some(),
        "路径行应是输入位"
    );
    assert!(ui.route_info(&shell.state).caret.is_some());

    press(
        &mut ui,
        &shell,
        Effect::Action(Action::Edit(EditCommand::SelectAll)),
    );
    press(
        &mut ui,
        &shell,
        paste(&dir.path().join("alpha").display().to_string()),
    );
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("nested/"), "路径跳转进入 alpha: {text}");

    press(&mut ui, &shell, ctrl_key('l'));
    render(&mut ui, &shell, 100, 30, 4);
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(panel_open(&mut ui, &shell), "Esc 先退出路径编辑");
    assert!(ui.route_info(&shell.state).caret.is_none());
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(!panel_open(&mut ui, &shell), "再按 Esc 关闭窗口");
}

#[test]
fn typing_letters_jumps_and_slash_starts_the_search() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    // 普通字符只定位：跳到 beta，列表仍是全量
    type_key(&mut ui, &shell, KeyCode::Char('b'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_bg(&frame, "file:2"),
        Some(Theme::default().accent_soft),
        "输入 b 跳到 beta"
    );
    assert_eq!(row_hits(&frame, "file:").len(), 3, "跳转不过滤");
    assert!(
        frame.snapshot().text().contains("按 / 搜索"),
        "{}",
        frame.snapshot().text()
    );

    // 父目录行不参与跳转：`.` 不该跳到 `..`
    type_key(&mut ui, &shell, KeyCode::Char('.'));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(
        row_bg(&frame, "file:2"),
        Some(Theme::default().accent_soft),
        "`.` 跳过父目录，选中留在 beta"
    );

    // `/` 进搜索：字符进过滤词，列表收窄，选中落到第一个匹配项
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    type_key(&mut ui, &shell, KeyCode::Char('l'));
    let frame = render(&mut ui, &shell, 100, 30, 4);
    let rows = row_hits(&frame, "file:");
    assert_eq!(rows.len(), 2, "父目录 + alpha: {rows:?}");
    assert!(frame.snapshot().text().contains("⌕ al"));
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(Theme::default().accent_soft),
        "过滤后选中第一个匹配项"
    );

    // 搜索态 Enter 打开选中的 alpha
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let text = render(&mut ui, &shell, 100, 30, 5).snapshot().text();
    assert!(text.contains("nested/"), "搜索态 Enter 进入 alpha: {text}");
}

#[test]
fn esc_clears_the_search_and_returns_to_the_list() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    type_key(&mut ui, &shell, KeyCode::Char('l'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_hits(&frame, "file:").len(),
        2,
        "过滤后只剩父目录 + alpha"
    );
    assert!(ui.route_info(&shell.state).caret.is_some(), "搜索行收键盘");

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert!(
        ui.route_info(&shell.state).caret.is_none(),
        "Esc 退出搜索编辑"
    );
    assert_eq!(row_hits(&frame, "file:").len(), 3, "清词后恢复全量");
    assert!(panel_open(&mut ui, &shell), "第一次 Esc 不关窗口");

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(!panel_open(&mut ui, &shell), "再按 Esc 关闭窗口");
}

#[test]
fn backspace_clears_a_lingering_search_before_going_up() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    type_key(&mut ui, &shell, KeyCode::Char('l'));
    render(&mut ui, &shell, 100, 30, 2);
    // 单击列表行只交还键盘，过滤词留着
    press(&mut ui, &shell, click_once("file:1"));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(row_hits(&frame, "file:").len(), 2, "过滤词还在生效");
    assert!(
        ui.route_info(&shell.state).caret.is_none(),
        "点列表行退出搜索编辑"
    );

    type_key(&mut ui, &shell, KeyCode::Backspace);
    let frame = render(&mut ui, &shell, 100, 30, 4);
    assert_eq!(
        row_hits(&frame, "file:").len(),
        3,
        "Backspace 先清残留过滤词，不回上级"
    );
}

#[test]
fn a_filter_without_matches_keeps_the_parent_row_and_draws_the_notice_below_it() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    type_key(&mut ui, &shell, KeyCode::Char('/'));
    for ch in "zzz".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let rows = row_hits(&frame, "file:");
    assert_eq!(rows, vec!["file:0".to_owned()], "父目录仍可见: {rows:?}");

    let text = frame.snapshot().text();
    let line = text
        .lines()
        .find(|line| line.contains("无匹配项"))
        .expect("无匹配项提示");
    assert!(!line.contains(".."), "提示不能盖住上级行: {line}");
}

#[test]
fn breadcrumb_segments_jump_and_the_path_shortcut_is_visible() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    ui.open_file_picker(FilePickMode::Dir, Some(dir.path().join("alpha")));
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let text = frame.snapshot().text();
    assert!(
        text.contains("Ctrl+L"),
        "提示行要标出编辑路径的快捷键: {text}"
    );

    let mut crumbs: Vec<_> = frame
        .hits()
        .iter()
        .filter(|hit| hit.id.starts_with("file-picker:crumb:"))
        .collect();
    crumbs.sort_by_key(|hit| hit.rect.x);
    assert!(
        crumbs.len() >= 2,
        "{:?}",
        crumbs.iter().map(|hit| hit.id.clone()).collect::<Vec<_>>()
    );
    let parent = crumbs[crumbs.len() - 2].id.clone();
    press(&mut ui, &shell, click_once(&parent));
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("beta/"), "点面包屑跳回上一级: {text}");
}

#[test]
fn the_hint_buttons_navigate_select_and_close() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    press(&mut ui, &shell, click_once("file-picker:path"));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.texts().region("file-picker-path").is_some());
    press(&mut ui, &shell, Effect::Action(Action::Escape));

    press(&mut ui, &shell, click_twice("file:1"));
    render(&mut ui, &shell, 100, 30, 3);
    press(&mut ui, &shell, click_once("file-picker:parent"));
    let text = render(&mut ui, &shell, 100, 30, 4).snapshot().text();
    assert!(text.contains("beta/"), "上级按钮回到根: {text}");

    press(&mut ui, &shell, click_once("file-picker:select"));
    let pick = ui.take_file_pick().expect("选择按钮回传当前目录");
    assert_eq!(pick.path, dir.path());
}

#[test]
fn the_path_editor_owns_the_keyboard_and_clicking_the_list_returns_it() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    press(&mut ui, &shell, ctrl_key('l'));
    render(&mut ui, &shell, 100, 30, 2);
    assert!(ui.route_info(&shell.state).caret.is_some(), "路径行收键盘");

    // 编辑态不收列表悬停：指针压在行上也不铺弱底
    press(&mut ui, &shell, Effect::Hover(Some("file:1".to_owned())));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_ne!(
        row_bg(&frame, "file:1"),
        Some(Theme::default().hover),
        "路径编辑时悬停不落到列表"
    );

    // 点回列表：键盘交给列表，选中跟着指针走
    press(&mut ui, &shell, click_once("file:1"));
    let frame = render(&mut ui, &shell, 100, 30, 4);
    assert!(
        ui.route_info(&shell.state).caret.is_none(),
        "点列表退出路径编辑"
    );
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(Theme::default().accent_soft),
        "单击只选中"
    );
}

#[test]
fn the_real_mouse_flow_selects_on_one_click_and_enters_on_two() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let theme = Theme::default();

    let frame = render(&mut ui, &shell, 100, 30, 1);
    click_row(&mut ui, &shell, &frame, "file:1", 1);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(theme.accent_soft),
        "单击只选中"
    );
    assert!(frame.snapshot().text().contains("alpha/"));

    click_row(&mut ui, &shell, &frame, "file:1", 2);
    let text = render(&mut ui, &shell, 100, 30, 3).snapshot().text();
    assert!(text.contains("nested/"), "鼠标双击进入目录: {text}");
}

#[test]
fn an_outside_click_closes_the_file_picker() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    assert!(panel_open(&mut ui, &shell));

    press(
        &mut ui,
        &shell,
        Effect::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
            x: 0,
            y: 0,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(!panel_open(&mut ui, &shell), "点窗口外面关闭");
}

#[test]
fn ctrl_c_closes_the_file_picker_without_quitting() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, UiAction::Quit)),
        "选择器握着键盘时 Ctrl+C 不应退出: {actions:?}"
    );
    assert!(!panel_open(&mut ui, &shell), "Ctrl+C 该收起选择器");
}

#[test]
fn clicking_the_search_row_focuses_it_and_lands_the_caret() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);

    let frame = render(&mut ui, &shell, 100, 30, 1);
    let search = frame
        .texts()
        .region("file-picker-search")
        .expect("搜索行")
        .rect;
    // 图标位是框内第二格：点图标也能聚焦，并落进正文起点
    click_at(&mut ui, &shell, &frame, search.x + 1, search.y);

    let info = ui.route_info(&shell.state);
    assert!(info.editing, "点搜索行要拿到键盘");
    assert_eq!(
        info.caret.as_ref().map(|point| point.region.as_str()),
        Some("file-picker-search")
    );

    type_key(&mut ui, &shell, KeyCode::Char('a'));
    type_key(&mut ui, &shell, KeyCode::Char('l'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(frame.cursor().is_some(), "搜索行要拿到光标");
    assert!(frame.snapshot().text().contains("⌕ al"));
    assert_eq!(row_hits(&frame, "file:").len(), 2, "点进来的搜索照样过滤");
}

#[test]
fn a_click_on_the_panel_padding_keeps_the_window() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);

    let frame = render(&mut ui, &shell, 100, 30, 1);
    let panel = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "file-picker-panel")
        .expect("面板遮罩")
        .rect;
    // 上边框角落是面板留白：既不该聚焦搜索，也不该被当成点外面
    click_at(&mut ui, &shell, &frame, panel.x, panel.y);

    assert!(panel_open(&mut ui, &shell), "留白仍归面板");
    assert!(!ui.route_info(&shell.state).editing, "留白不抢键盘");
}

#[test]
fn a_narrow_panel_does_not_take_the_search() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let frame = render(&mut ui, &shell, 60, 30, 1);
    assert!(
        frame.texts().region("file-picker-search").is_none(),
        "窄面板不画搜索行"
    );

    type_key(&mut ui, &shell, KeyCode::Char('/'));
    assert!(!ui.route_info(&shell.state).editing, "画不下就别进搜索");
    type_key(&mut ui, &shell, KeyCode::Char('a'));
}

#[test]
fn shrinking_past_the_search_row_drops_the_filter() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    type_key(&mut ui, &shell, KeyCode::Char('l'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(row_hits(&frame, "file:").len(), 2);

    let frame = render(&mut ui, &shell, 60, 30, 3);
    assert!(!frame.snapshot().text().contains("搜索"));
    assert_eq!(row_hits(&frame, "file:").len(), 3, "过滤词随搜索行一起消失");
    assert!(!ui.route_info(&shell.state).editing);
}

#[test]
fn a_click_on_the_panel_padding_ends_the_search() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    render(&mut ui, &shell, 100, 30, 2);
    assert!(ui.route_info(&shell.state).editing, "先进入搜索");

    // 点面板留白：一个字都没改也要交还键盘
    ui.dispatch(&shell.state, &[click_once("file-picker-panel")]);
    assert!(!ui.route_info(&shell.state).editing, "点留白要退出搜索");
}

#[test]
fn a_click_on_the_panel_padding_ends_the_path_edit() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);
    press(&mut ui, &shell, ctrl_key('l'));
    render(&mut ui, &shell, 100, 30, 2);
    assert!(ui.route_info(&shell.state).editing, "先进入路径编辑");

    ui.dispatch(&shell.state, &[click_once("file-picker-panel")]);
    assert!(!ui.route_info(&shell.state).editing, "点留白要退出路径编辑");
}

#[test]
fn the_search_box_uses_the_shared_icon_and_muted_fill() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let theme = Theme::default();
    let search = frame
        .texts()
        .region("file-picker-search")
        .expect("搜索框")
        .rect;
    assert_eq!(
        frame
            .snapshot()
            .style_at(search.x, search.y)
            .and_then(|style| style.bg),
        Some(theme.surface_muted),
        "搜索框铺浅底"
    );
    let text = frame.snapshot().text();
    assert!(text.contains('⌕'), "搜索框带放大镜符号: {text}");
    assert!(text.contains("按 / 搜索"), "占位沿用同一份文案: {text}");
}

#[test]
fn tab_switches_between_the_list_and_the_search_box() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    type_key(&mut ui, &shell, KeyCode::Tab);
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert!(ui.route_info(&shell.state).editing, "Tab 把键盘交给搜索框");
    assert!(frame.cursor().is_some(), "搜索框拿到光标");

    type_key(&mut ui, &shell, KeyCode::Char('a'));
    type_key(&mut ui, &shell, KeyCode::Char('l'));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_eq!(row_hits(&frame, "file:").len(), 2, "进搜索框就能过滤");

    type_key(&mut ui, &shell, KeyCode::Tab);
    let frame = render(&mut ui, &shell, 100, 30, 4);
    assert!(!ui.route_info(&shell.state).editing, "Tab 把键盘交还列表");
    assert!(ui.route_info(&shell.state).caret.is_none());
    assert_eq!(row_hits(&frame, "file:").len(), 2, "Tab 离开保留过滤词");

    type_key(&mut ui, &shell, KeyCode::Tab);
    render(&mut ui, &shell, 100, 30, 5);
    assert!(ui.route_info(&shell.state).editing, "Tab 再切回搜索框");
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let frame = render(&mut ui, &shell, 100, 30, 6);
    assert!(!ui.route_info(&shell.state).editing, "Esc 清词回列表");
    assert_eq!(row_hits(&frame, "file:").len(), 3, "清词后恢复全量");
    assert!(panel_open(&mut ui, &shell), "第一次 Esc 不关窗口");
}

#[test]
fn search_disables_hover_and_vertical_moves() {
    let dir = tree();
    let shell = shell(full_caps());
    let mut ui = Ui::new();
    open(&mut ui, FilePickMode::Dir, &dir);
    render(&mut ui, &shell, 100, 30, 1);

    type_key(&mut ui, &shell, KeyCode::Char('/'));
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    let frame = render(&mut ui, &shell, 100, 30, 2);
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(Theme::default().accent_soft),
        "过滤后选中第一条匹配项"
    );
    press(&mut ui, &shell, Effect::Hover(Some("file:2".to_owned())));
    let frame = render(&mut ui, &shell, 100, 30, 3);
    assert_ne!(
        row_bg(&frame, "file:2"),
        Some(Theme::default().hover),
        "搜索聚焦时不再叠悬停底色"
    );

    type_key(&mut ui, &shell, KeyCode::Down);
    press(&mut ui, &shell, Effect::Action(Action::PageDown));
    let frame = render(&mut ui, &shell, 100, 30, 4);
    assert_eq!(
        row_bg(&frame, "file:1"),
        Some(Theme::default().accent_soft),
        "搜索聚焦时 ↓/PageDown 不移动列表"
    );
    assert_ne!(
        row_bg(&frame, "file:2"),
        Some(Theme::default().accent_soft),
        "选中项停在原处"
    );
}
