//! 文件树屏：两列版面、展开、插入 `@` 与关列

use crate::support::*;

/// 行命中各自的格子内容：整帧文本混着右侧信息栏的「Memory」「CPU」，
/// 在里面找一个字母永远是真，标记画没画必须只看树那一列
fn row_cells(frame: &Frame) -> Vec<String> {
    let snapshot = frame.snapshot();
    frame
        .hits()
        .iter()
        .filter(|hit| hit.id.starts_with("files:1:row:"))
        .filter_map(|hit| {
            let line = snapshot.row(hit.rect.y)?;
            Some(
                line.chars()
                    .skip(usize::from(hit.rect.x))
                    .take(usize::from(hit.rect.width))
                    .collect::<String>(),
            )
        })
        .collect()
}

fn tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src").join("main.rs"), b"fn main() {}\n").unwrap();
    std::fs::write(dir.path().join("a.txt"), b"a\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), b"b\n").unwrap();
    std::fs::write(dir.path().join(".hidden"), b"h\n").unwrap();
    dir
}

fn files_ui(root: &std::path::Path) -> (Shell, Ui) {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    // 先画一帧：列宽解算读的是上一帧的整帧宽度
    render(&mut ui, &shell, 120, 30, 0);
    ui.open_files(Some(root.to_path_buf()));
    (shell, ui)
}

/// 会话 cwd 指向临时目录：Ctrl+B 才能从对话唤起真实的树
fn chat_in(root: &std::path::Path) -> (Shell, Ui) {
    let mut shell = shell(full_caps());
    let session = SessionId::new("s-1");
    shell.apply_event(EventNotification::session(
        Seq(1),
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: "文件树绑定".to_owned(),
                cwd: Some(root.to_string_lossy().into_owned()),
                status: SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    ));
    shell.attach(&session).expect("attach");
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);
    (shell, ui)
}

#[test]
fn files_open_left_of_the_chat_and_keep_it_alive() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);

    assert_eq!(ui.route_info(&shell.state).screen, "files");
    // 对话草稿仍在：树没有把它顶掉，而且树在左、对话在右
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    let tree_x = frame
        .hits()
        .iter()
        .find(|hit| hit.id.starts_with("files:1:row:"))
        .expect("文件树行命中")
        .rect
        .x;
    assert!(
        tree_x < draft.x,
        "树应在对话左侧：tree={tree_x} draft={}",
        draft.x
    );

    let text = frame.snapshot().text();
    for needle in ["src", "a.txt", "b.txt", "插入"] {
        assert!(text.contains(needle), "缺 {needle}:\n{text}");
    }
}

#[test]
fn right_expands_a_directory_and_enter_inserts_a_relative_mention() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    // 目录在前：第一行是 src
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Right,
            modifiers: Modifiers::NONE,
        }),
    );
    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert!(
        frame.snapshot().text().contains("main.rs"),
        "展开后能看到子项"
    );
    assert!(
        frame.snapshot().text().contains("∨ 📂 src"),
        "展开后箭头向下、图标换打开的文件夹"
    );

    // 收起再往下走到 a.txt，Enter 插入相对路径
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Left,
            modifiers: Modifiers::NONE,
        }),
    );
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Down,
            modifiers: Modifiers::NONE,
        }),
    );
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert_eq!(
        ui.draft_text(&SessionId::new("s-1")),
        Some("@a.txt "),
        "树根相对路径，带尾空格"
    );
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "files",
        "插入引用不切焦点"
    );
}

#[test]
fn hidden_entries_are_off_until_ctrl_h_and_esc_closes_the_column() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);
    assert!(
        !frame.snapshot().text().contains(".hidden"),
        "默认不画隐藏项"
    );

    press(&mut ui, &shell, Effect::Action(Action::FilesToggleHidden));
    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert!(
        frame.snapshot().text().contains(".hidden"),
        "Ctrl+H 显示隐藏文件"
    );

    press(&mut ui, &shell, Effect::Action(Action::Escape));
    render(&mut ui, &shell, 120, 30, 300);
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "chat",
        "栈空时 Esc 关列"
    );
}

#[test]
fn ctrl_c_closes_the_tree_without_quitting() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn ctrl_b_opens_and_closes_the_tree() {
    let dir = tree();
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);

    // 没有显式路径时取会话 cwd；测试里的 cwd 不存在，这里直接用显式根验证开关
    ui.open_files(Some(dir.path().to_path_buf()));
    render(&mut ui, &shell, 120, 30, 100);
    assert_eq!(ui.route_info(&shell.state).screen, "files");

    press(&mut ui, &shell, Effect::Action(Action::ToggleSidePanel));
    render(&mut ui, &shell, 120, 30, 200);
    assert_eq!(ui.route_info(&shell.state).screen, "chat", "Ctrl+B 收起");
}

#[test]
fn ctrl_b_opens_the_tree_at_thirty_percent_of_the_chat() {
    let dir = tree();
    let (shell, mut ui) = chat_in(dir.path());
    press(&mut ui, &shell, Effect::Action(Action::ToggleSidePanel));
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let divider = frame
        .hits()
        .iter()
        .find(|hit| hit.id.starts_with("pane:divider:"))
        .expect("两列之间有一条分隔线");
    assert_eq!(divider.rect.x, 37, "120 列的对话让出 30% 给树");
}

#[test]
fn files_open_at_thirty_percent_of_the_source_column() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let divider = frame
        .hits()
        .iter()
        .find(|hit| hit.id.starts_with("pane:divider:"))
        .expect("两列之间有一条分隔线");
    assert_eq!(divider.rect.x, 37, "/files 与 Ctrl+B 同一口径");
}

#[test]
fn the_tree_follows_the_chat_it_was_opened_from() {
    let dir = tree();
    let (shell, mut ui) = chat_in(dir.path());
    press(&mut ui, &shell, Effect::Action(Action::ToggleSidePanel));
    render(&mut ui, &shell, 120, 30, 100);
    assert_eq!(ui.route_info(&shell.state).screen, "files");

    // 焦点换到对话列，再关掉整列
    press(&mut ui, &shell, alt_key(KeyCode::Right));
    let actions = press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "launchpad",
        "对话销毁后树一起关闭"
    );
    assert!(
        frame.hits().iter().all(|hit| !hit.id.starts_with("files:")),
        "树不再绘制"
    );
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, UiAction::Detach { .. })),
        "关对话列要交回会话：{actions:?}"
    );
}

#[test]
fn covering_the_chat_keeps_the_tree() {
    let dir = tree();
    let (shell, mut ui) = chat_in(dir.path());
    press(&mut ui, &shell, Effect::Action(Action::ToggleSidePanel));
    render(&mut ui, &shell, 120, 30, 100);

    // 对话列被会话屏盖住：屏退到返回栈但没销毁，树留着
    press(&mut ui, &shell, alt_key(KeyCode::Right));
    press(&mut ui, &shell, ctrl_key('s'));
    render(&mut ui, &shell, 120, 30, 200);
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");

    press(&mut ui, &shell, alt_key(KeyCode::Left));
    let frame = render(&mut ui, &shell, 120, 30, 300);
    assert_eq!(ui.route_info(&shell.state).screen, "files");
    assert!(
        frame.hits().iter().any(|hit| hit.id.starts_with("files:")),
        "对话只是被盖住，树应该还在"
    );
}

fn git(dir: &std::path::Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .is_ok_and(|output| output.status.success())
}

/// 一个已提交过的小仓库；git 不可用时返回 `None`，测试跳过
fn repo() -> Option<tempfile::TempDir> {
    let dir = tempfile::tempdir().ok()?;
    if !git(dir.path(), &["init", "-q"]) {
        return None;
    }
    git(dir.path(), &["config", "user.email", "test@example.com"]);
    git(dir.path(), &["config", "user.name", "Test"]);
    std::fs::write(dir.path().join("a.txt"), b"a\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), b"b\n").unwrap();
    if !git(dir.path(), &["add", "-A"]) || !git(dir.path(), &["commit", "-qm", "init"]) {
        return None;
    }
    // 分支名固定：头部「根名:分支」的断言不看本机 init.defaultBranch
    git(dir.path(), &["branch", "-M", "feat/header"]);
    std::fs::write(dir.path().join("a.txt"), b"changed\n").unwrap();
    std::fs::write(dir.path().join("c.txt"), b"new\n").unwrap();
    Some(dir)
}

#[test]
fn git_marks_are_painted_and_ctrl_z_shows_only_changes() {
    let Some(dir) = repo() else {
        return;
    };
    let (shell, mut ui) = files_ui(dir.path());
    // 200 列：树按来源列 30% 开列，这里要放下三条底栏提示
    render(&mut ui, &shell, 200, 30, 100);

    let (root, request) = ui.take_files_git().pop().expect("打开文件树就会请求 git");
    let status =
        tui_fs::git::status(dir.path(), std::time::Duration::from_secs(3), 200).expect("仓库状态");
    assert!(ui.files_git_ready(&root, request, Ok(status)));
    let frame = render(&mut ui, &shell, 200, 30, 200);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    let cells = row_cells(&frame);
    let cell_with = |needle: &str| cells.iter().find(|cell| cell.contains(needle));
    assert!(
        cell_with("a.txt").is_some_and(|cell| cell.contains('M')),
        "已跟踪文件标 M:\n{cells:?}"
    );
    assert!(
        cell_with("c.txt").is_some_and(|cell| cell.contains('U')),
        "未跟踪文件标 U:\n{cells:?}"
    );
    let root_name = dir
        .path()
        .file_name()
        .expect("临时目录有名字")
        .to_string_lossy()
        .into_owned();
    // 头部在首个树行的上一行：改动数贴这一列内容区的右沿，不挂「·」
    let tree = frame
        .hits()
        .iter()
        .find(|hit| hit.id.starts_with("files:1:row:"))
        .expect("文件树行命中")
        .rect;
    let header: String = snapshot
        .row(tree.y.saturating_sub(1))
        .expect("头部行")
        .chars()
        .skip(usize::from(tree.x))
        .take(usize::from(tree.width))
        .collect();
    assert!(header.trim_end().ends_with('2'), "改动数贴右沿:\n{header}");
    assert!(
        header.starts_with(&root_name),
        "头部左边是根名:分支:\n{header}"
    );
    assert!(text.contains("Ctrl+Z 改动"), "仓库里才挂 Ctrl+Z:\n{text}");

    press(&mut ui, &shell, Effect::Action(Action::FilesToggleChanged));
    let frame = render(&mut ui, &shell, 200, 30, 300);
    let text = frame.snapshot().text();
    let cells = row_cells(&frame);
    assert!(
        cells.iter().any(|cell| cell.contains("a.txt"))
            && cells.iter().any(|cell| cell.contains("c.txt")),
        "只看改动画两条改动:\n{cells:?}"
    );
    assert!(
        !cells.iter().any(|cell| cell.contains("b.txt")),
        "只看改动不画未改动文件:\n{cells:?}"
    );
    assert!(text.contains("只看改动"));
}

#[test]
fn a_non_repo_tree_drops_the_ctrl_z_hint() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);
    let (root, request) = ui.take_files_git().pop().expect("打开文件树就会请求 git");
    assert!(ui.files_git_ready(&root, request, Err(tui_fs::git::GitError::NotRepo)));

    let frame = render(&mut ui, &shell, 120, 30, 200);
    let text = frame.snapshot().text();
    assert!(
        !text.contains("Ctrl+Z"),
        "不是仓库就没有可切的视图:\n{text}"
    );
    assert!(
        !row_hits(&frame, "files:1:hint:")
            .iter()
            .any(|id| id.ends_with("changed")),
        "不是仓库时「只看改动」按钮也不挂"
    );
    assert!(text.contains("Ctrl+H"), "其余提示照旧:\n{text}");
}

#[test]
fn a_stale_git_result_is_dropped() {
    let Some(dir) = repo() else {
        return;
    };
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);
    let (root, request) = ui.take_files_git().pop().expect("请求");
    let status =
        tui_fs::git::status(dir.path(), std::time::Duration::from_secs(3), 200).expect("仓库状态");
    assert!(
        !ui.files_git_ready(&root, request + 1, Ok(status)),
        "过期编号"
    );
    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert!(
        !frame.snapshot().text().contains("· 2"),
        "旧结果不能写进快照"
    );
}

#[test]
fn dragging_a_row_onto_the_input_card_inserts_the_mention() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id.ends_with(":row:1"))
        .expect("a.txt 行")
        .rect;
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    let start = tui_input::Point {
        x: row.x + 2,
        y: row.y,
    };
    let over = tui_input::Point {
        x: draft.x + 2,
        y: draft.y,
    };
    ui.dispatch(
        &shell.state,
        &[Effect::Press {
            point: start,
            hit: Some(
                frame
                    .hits()
                    .iter()
                    .find(|hit| hit.id.ends_with(":row:1"))
                    .unwrap()
                    .id
                    .clone(),
            ),
        }],
    );
    ui.dispatch(&shell.state, &[Effect::DragOver { point: over }]);
    // 高亮层要能画出来：输入卡边框换成双线
    let hovered = render(&mut ui, &shell, 120, 30, 150);
    assert!(
        hovered.snapshot().text().contains("╔"),
        "指针进入输入卡后应出现拖放高亮"
    );
    ui.dispatch(&shell.state, &[Effect::Drop { point: over }]);
    assert_eq!(
        ui.draft_text(&SessionId::new("s-1")),
        Some("@a.txt "),
        "拖放与 Enter 走同一条插入路径"
    );
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "chat",
        "松手后焦点移到落点列"
    );
}

#[test]
fn dropping_outside_the_input_card_does_not_insert() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let row = frame
        .hits()
        .iter()
        .find(|hit| hit.id.ends_with(":row:1"))
        .expect("a.txt 行")
        .rect;
    let blank = tui_input::Point { x: 1, y: 1 };
    ui.dispatch(
        &shell.state,
        &[Effect::Press {
            point: tui_input::Point {
                x: row.x + 2,
                y: row.y,
            },
            hit: Some(
                frame
                    .hits()
                    .iter()
                    .find(|hit| hit.id.ends_with(":row:1"))
                    .unwrap()
                    .id
                    .clone(),
            ),
        }],
    );
    ui.dispatch(&shell.state, &[Effect::Drop { point: blank }]);
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some(""));
}

#[test]
fn the_expand_marker_is_a_button() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let toggles = row_hits(&frame, "files:1:toggle:");
    assert_eq!(toggles.len(), 1, "只有目录行带折叠按钮: {toggles:?}");
    let id = toggles[0].clone();
    let toggle = frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .expect("折叠按钮命中区");
    assert_eq!(toggle.rect.width, 1, "箭头按钮只占一格");
    // 箭头压在整行命中区上：后登记的同 z 命中赢，指针落在箭头上拿的是按钮
    assert_eq!(
        frame
            .hits()
            .hit_test(toggle.rect.x, toggle.rect.y)
            .map(|hit| hit.id.as_str()),
        Some(id.as_str())
    );
    assert_eq!(
        frame
            .hits()
            .hit_test(toggle.rect.x + 5, toggle.rect.y)
            .map(|hit| hit.id.as_str()),
        Some("files:1:row:0"),
        "箭头之外仍是行命中"
    );

    // 单击箭头：选中该行并展开，不进草稿
    press(&mut ui, &shell, click_once(&id));
    let frame = render(&mut ui, &shell, 120, 30, 150);
    assert!(frame.snapshot().text().contains("main.rs"), "箭头展开目录");
    assert!(
        frame.snapshot().text().contains("∨ 📂 src"),
        "展开后箭头向下"
    );
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some(""));

    press(&mut ui, &shell, click_once(&id));
    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert!(!frame.snapshot().text().contains("main.rs"), "再点箭头收起");
}

#[test]
fn the_hint_bar_is_buttons_that_run_the_same_actions() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    // 200 列：树按来源列 30% 开列，三条底栏提示都要放得下
    render(&mut ui, &shell, 200, 30, 100);
    // 底栏挂「只看改动」要有 git 快照；给一份空状态，不掺标记
    let (root, request) = ui.take_files_git().pop().expect("打开文件树就会请求 git");
    assert!(ui.files_git_ready(
        &root,
        request,
        Ok(tui_fs::git::GitStatus {
            branch: None,
            entries: Vec::new(),
        })
    ));
    let frame = render(&mut ui, &shell, 200, 30, 100);
    let hints = row_hits(&frame, "files:1:hint:");
    for name in ["insert", "changed", "hidden"] {
        assert!(
            hints.iter().any(|id| id.ends_with(name)),
            "缺 {name} 按钮: {hints:?}"
        );
    }
    assert!(
        hints.iter().all(|id| id.starts_with("files:1:hint:")),
        "按钮 id 带列身份: {hints:?}"
    );

    // 悬停铺底色：按钮与行命中各自判定
    press(
        &mut ui,
        &shell,
        Effect::Hover(Some("files:1:hint:changed".into())),
    );
    let hovered = render(&mut ui, &shell, 200, 30, 150);
    assert!(
        row_bg(&hovered, "files:1:hint:changed").is_some(),
        "悬停按钮应铺底色"
    );

    // Enter 按钮插入选中文件：往下走到 a.txt
    type_key(&mut ui, &shell, KeyCode::Down);
    press(&mut ui, &shell, click_once("files:1:hint:insert"));
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some("@a.txt "));
}

#[test]
fn rows_are_click_targets_with_the_column_in_the_id() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let ids = row_hits(&frame, "files:");
    assert!(ids.iter().any(|id| id.ends_with(":row:0")), "{ids:?}");
    assert!(
        ids.iter().all(|id| id.starts_with("files:1:")),
        "命中 id 带列身份：{ids:?}"
    );
    // 行命中覆盖整行，单击只选中，不插入草稿
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id.ends_with(":row:1"))
        .expect("第二行");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id.clone(),
            action: None,
            count: 1,
        }],
    );
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some(""));
}

#[test]
fn ctrl_h_arriving_as_backspace_still_toggles_hidden() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    // win32 输入记录把 Ctrl+H 折成 0x08，修饰位仍是 ctrl
    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Backspace,
            modifiers: Modifiers::ctrl(),
        }),
    );
    let frame = render(&mut ui, &shell, 120, 30, 150);
    assert!(frame.snapshot().text().contains(".hidden"));
}

#[test]
fn double_click_expands_a_directory_and_inserts_for_a_file() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    // 双击目录仍是展开，不插草稿
    press(&mut ui, &shell, click_twice("files:1:row:0"));
    let frame = render(&mut ui, &shell, 120, 30, 150);
    assert!(
        frame.snapshot().text().contains("main.rs"),
        "双击目录要展开"
    );
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some(""));

    // 展开后 main.rs 是第二行：双击文件插引用
    press(&mut ui, &shell, click_twice("files:1:row:1"));
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some("@src/main.rs "));
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "files",
        "插入引用不切焦点"
    );
}

#[test]
fn enter_on_a_directory_inserts_the_mention_instead_of_expanding() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    // 目录排在前面：第一行是 src
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(
        ui.draft_text(&SessionId::new("s-1")),
        Some("@src/ "),
        "目录也能插引用"
    );
}

#[test]
fn a_letter_jumps_to_the_next_sibling_with_that_prefix() {
    let dir = tree();
    std::fs::create_dir(dir.path().join("bdir")).unwrap();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    // 选中的是 bdir；同目录下一个 b 开头的是 b.txt
    type_key(&mut ui, &shell, KeyCode::Char('b'));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some("@b.txt "));
}

#[test]
fn a_letter_jump_wraps_past_the_last_row_and_ignores_case() {
    let dir = tree();
    std::fs::write(dir.path().join("Zeta.txt"), b"z\n").unwrap();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    // 末行是 Zeta.txt，按 a 绕回顶部的 a.txt
    type_key(&mut ui, &shell, KeyCode::End);
    type_key(&mut ui, &shell, KeyCode::Char('a'));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some("@a.txt "));

    // 大小写不敏感：z 能找到 Zeta.txt
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);
    type_key(&mut ui, &shell, KeyCode::Char('z'));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some("@Zeta.txt "));
}

#[test]
fn ctrl_r_requeues_the_git_snapshot() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);
    ui.take_files_git();

    press(&mut ui, &shell, Effect::Action(Action::FilesRefresh));
    assert_eq!(ui.take_files_git().len(), 1, "刷新要重新排队 git");
}

#[test]
fn ctrl_e_queues_a_reveal_for_the_host() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    press(&mut ui, &shell, Effect::Action(Action::FilesReveal));
    assert_eq!(ui.take_files_reveal(), vec![dir.path().join("src")]);
}

#[test]
fn ctrl_enter_reports_the_open_placeholder_without_touching_the_draft() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);

    press(&mut ui, &shell, Effect::Action(Action::FilesOpen));
    assert_eq!(ui.draft_text(&SessionId::new("s-1")), Some(""));
    assert_eq!(ui.route_info(&shell.state).screen, "files", "占位不关列");
}

fn deep_tree() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    let deep = dir.path().join("a").join("b").join("c");
    std::fs::create_dir_all(&deep).unwrap();
    for index in 0..40 {
        std::fs::write(deep.join(format!("f{index:02}.rs")), b"").unwrap();
    }
    dir
}

#[test]
fn sticky_parents_underline_the_top_rows_and_collapse_from_their_arrow() {
    let dir = deep_tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 0);

    // a → b → c 全部展开
    for code in [
        KeyCode::Right,
        KeyCode::Down,
        KeyCode::Right,
        KeyCode::Down,
        KeyCode::Right,
    ] {
        type_key(&mut ui, &shell, code);
    }
    // 选一个深处的文件：窗口跟着选中项，三层父目录被推出视口
    press(&mut ui, &shell, click_once("files:1:row:30"));
    let frame = render(&mut ui, &shell, 120, 30, 100);

    let text = frame.snapshot().text();
    for needle in ["∨ 📂 a", "∨ 📂 b", "∨ 📂 c"] {
        assert!(text.contains(needle), "贴顶行缺 {needle}:\n{text}");
    }

    // 正文最上面三行是贴顶行：每行从内容左沿到右沿整行带下划线
    let first = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "files:1:row:8")
        .expect("第一条真实行");
    let x = first.rect.x;
    let right = first.rect.x + first.rect.width - 1;
    assert_eq!(first.rect.y, 5, "贴顶行占掉正文前三行");
    for y in 2..5 {
        for at in [x, x + 2, right] {
            assert!(
                frame.snapshot().style_at(at, y).expect("格").underline,
                "贴顶行 y={y} x={at} 没有下划线"
            );
        }
    }
    assert!(
        !frame.snapshot().style_at(x, 5).expect("格").underline,
        "真实行不画下划线"
    );

    // 点贴顶 a 的折叠箭头：收起 a，整棵树回到顶层
    press(&mut ui, &shell, click_once("files:1:toggle:0"));
    let frame = render(&mut ui, &shell, 120, 30, 200);
    let text = frame.snapshot().text();
    assert!(text.contains("> 📁 a"), "点箭头要收起父目录:\n{text}");
    assert!(!text.contains("f00.rs"), "收起后子树不再显示");
}

#[test]
fn a_failed_directory_expand_toasts_and_stays_collapsed() {
    let dir = tree();
    let (shell, mut ui) = files_ui(dir.path());
    render(&mut ui, &shell, 120, 30, 100);
    std::fs::remove_dir_all(dir.path().join("src")).unwrap();

    press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Right,
            modifiers: Modifiers::NONE,
        }),
    );
    let frame = render(&mut ui, &shell, 120, 30, 200);
    let text = frame.snapshot().text();
    assert!(text.contains("⚠ 无法读取："), "失败原因走 toast:\n{text}");
    assert!(text.contains("> 📁 src"), "读失败的目录不展开:\n{text}");
    assert!(!text.contains("main.rs"), "树里不插说明行:\n{text}");
}
