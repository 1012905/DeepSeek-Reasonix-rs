//! 落地页分支管理：底角两个按钮、分支浮层与发送前确认

use std::path::Path;

use tui_fs::git::{BranchCatalog, BranchRef, RemoteBranch, Worktree, WorktreeChoice};

use super::support::*;

fn repo(branch: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let git = dir.path().join(".git");
    std::fs::create_dir(&git).unwrap();
    std::fs::write(git.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
    dir
}

fn catalog(dir: &Path, current: &str, local: &[&str], remote: &[(&str, &str)]) -> BranchCatalog {
    BranchCatalog {
        current: Some(current.to_owned()),
        local: local.iter().map(|name| (*name).to_owned()).collect(),
        remote: remote
            .iter()
            .map(|(remote, name)| RemoteBranch {
                remote: (*remote).to_owned(),
                name: (*name).to_owned(),
            })
            .collect(),
        worktrees: vec![Worktree {
            path: dir.to_path_buf(),
            branch: Some(current.to_owned()),
            main: true,
        }],
    }
}

/// 打开分支浮层并画一帧
fn open(ui: &mut Ui, shell: &Shell, dir: &Path, catalog: BranchCatalog) {
    assert!(ui.open_branch_manager(&shell.state, dir, catalog));
    render(ui, shell, 100, 30, 0);
}

/// 选 dev（列表第二行）并关窗；返回这次的浮层操作
fn pick_dev(ui: &mut Ui, shell: &Shell) {
    press(ui, shell, click_once("branch-row:1"));
    press(ui, shell, Effect::Action(Action::Escape));
}

#[test]
fn the_branch_button_requests_the_catalog() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let ids: Vec<&str> = frame.hits().iter().map(|hit| hit.id.as_str()).collect();
    assert!(
        frame.hits().iter().any(|hit| hit.id == "launch-branch"),
        "分支名要单独成按钮: {ids:?}\n{}",
        frame.snapshot().text()
    );

    let actions = press(&mut ui, &shell, click_once("launch-branch"));
    assert!(
        matches!(actions.as_slice(), [UiAction::OpenBranches { dir }] if dir.as_path() == repo.path()),
        "{actions:?}"
    );
}

#[test]
fn the_cwd_button_highlight_stops_before_the_branch_colon() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    press(
        &mut ui,
        &shell,
        Effect::Hover(Some("launch-cwd".to_owned())),
    );
    let frame = render(&mut ui, &shell, 100, 30, 1);
    let hit = |id: &str| {
        frame
            .hits()
            .iter()
            .find(|hit| hit.id == id)
            .unwrap_or_else(|| panic!("{id} 按钮"))
            .rect
    };
    let cwd = hit("launch-cwd");
    let branch = hit("launch-branch");
    let colon_x = cwd.x + cwd.width;
    assert_eq!(
        colon_x + 1,
        branch.x,
        "目录与分支之间只隔一列冒号: {cwd:?} {branch:?}"
    );
    let snapshot = frame.snapshot();
    let row = &snapshot.rows[cwd.y as usize];
    assert_eq!(
        row.text.chars().nth(colon_x as usize),
        Some(':'),
        "{}",
        row.text
    );
    let bg = |x: u16| snapshot.style_at(x, cwd.y).and_then(|style| style.bg);
    assert_eq!(
        bg(cwd.x),
        Some(Theme::default().hover),
        "目录名悬停要亮底色"
    );
    assert_ne!(
        bg(colon_x),
        Some(Theme::default().hover),
        "冒号不属于目录按钮的高亮"
    );
}

#[test]
fn the_overlay_shows_branches_targets_and_worktrees() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main", "dev"], &[]),
    );

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    for needle in [
        "分支管理",
        "main",
        "dev",
        "目标",
        "在当前目录切换",
        "新建 worktree",
        "主检出",
    ] {
        assert!(text.contains(needle), "{needle} missing: {text}");
    }
    assert!(
        text.contains("新建 worktree（派生新分支）"),
        "当前分支已检出，新建应派生: {text}"
    );
}

#[test]
fn clicking_a_branch_records_it_and_marks_the_footer() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main", "dev"], &[]),
    );

    pick_dev(&mut ui, &shell);

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("dev*"), "待选目标要带星: {text}");
    let frame = render(&mut ui, &shell, 100, 30, 2);
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == "launch-branch")
        .expect("分支按钮");
    assert!(hit.enabled);
}

#[test]
fn a_branch_switch_asks_and_approval_emits_the_target() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main", "dev"], &[]),
    );
    pick_dev(&mut ui, &shell);

    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "确认前不应发动作: {actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("确认"), "{text}");
    assert!(text.contains("发送前将切换到 dev"), "{text}");

    let actions = type_key(&mut ui, &shell, KeyCode::Char('y'));
    let [
        UiAction::StartPrompt {
            branch: Some(target),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(target.branch, BranchRef::Local("dev".to_owned()));
    assert_eq!(target.target, WorktreeChoice::Current);
}

#[test]
fn a_confirmed_switch_keeps_the_dir_from_the_confirm() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let dir = repo("main");
    ui.set_launchpad_cwd(dir.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        dir.path(),
        catalog(dir.path(), "main", &["main", "dev"], &[]),
    );
    pick_dev(&mut ui, &shell);

    ui.dispatch(&shell.state, &[paste("你好")]);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    render(&mut ui, &shell, 100, 30, 1);

    // 确认框还开着，后台另一次分支落地先换了目录
    let other = repo("other");
    ui.set_launchpad_cwd(other.path().to_path_buf());

    let actions = type_key(&mut ui, &shell, KeyCode::Char('y'));
    let [
        UiAction::StartPrompt {
            cwd,
            branch: Some(_),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(cwd.as_deref(), Some(dir.path()), "确认的是原目录");
}

#[test]
fn rejecting_the_switch_keeps_the_draft_and_the_choice() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main", "dev"], &[]),
    );
    pick_dev(&mut ui, &shell);

    ui.dispatch(&shell.state, &[paste("你好")]);
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let actions = type_key(&mut ui, &shell, KeyCode::Char('n'));
    assert!(actions.is_empty(), "{actions:?}");

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("你好"), "取消后草稿要留着: {text}");
    assert!(text.contains("dev*"), "待选要留着: {text}");
}

#[test]
fn a_worktree_target_is_sent_without_a_confirm() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main", "dev"], &[]),
    );
    press(&mut ui, &shell, click_once("branch-row:1"));
    // dev 没有 worktree：目标是「当前目录」与「新建 worktree」
    type_key(&mut ui, &shell, KeyCode::Tab);
    type_key(&mut ui, &shell, KeyCode::Down);
    type_key(&mut ui, &shell, KeyCode::Enter);

    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::StartPrompt {
            branch: Some(target),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(target.branch, BranchRef::Local("dev".to_owned()));
    assert_eq!(target.target, WorktreeChoice::New);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(
        !text.contains("发送前将切换到"),
        "worktree 目标不该确认: {text}"
    );
}

#[test]
fn an_existing_worktree_target_is_sent_as_reuse() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    let side = tempfile::tempdir().unwrap();
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    let mut catalog = catalog(repo.path(), "main", &["main", "dev"], &[]);
    catalog.worktrees.push(Worktree {
        path: side.path().to_path_buf(),
        branch: Some("dev".to_owned()),
        main: false,
    });
    open(&mut ui, &shell, repo.path(), catalog);

    press(&mut ui, &shell, click_once("branch-row:1"));
    type_key(&mut ui, &shell, KeyCode::Tab);
    // 目标段：被占用的当前目录切换（禁用）、已有 worktree、新建
    type_key(&mut ui, &shell, KeyCode::Down);
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("已在其他 worktree 检出"), "{text}");
    type_key(&mut ui, &shell, KeyCode::Enter);

    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::StartPrompt {
            branch: Some(target),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(target.branch, BranchRef::Local("dev".to_owned()));
    assert_eq!(
        target.target,
        WorktreeChoice::Existing(side.path().to_path_buf())
    );
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        !text.contains("发送前将切换到"),
        "复用 worktree 不该确认: {text}"
    );
}

#[test]
fn a_checkout_blocked_by_another_worktree_cannot_be_chosen() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    let side = tempfile::tempdir().unwrap();
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    let mut catalog = catalog(repo.path(), "main", &["main", "dev"], &[]);
    catalog.worktrees.push(Worktree {
        path: side.path().to_path_buf(),
        branch: Some("dev".to_owned()),
        main: false,
    });
    open(&mut ui, &shell, repo.path(), catalog);

    press(&mut ui, &shell, click_once("branch-row:1"));
    // 分支列表上的回车也是「在当前目录切换」：被别的 worktree 占用时不能落地
    let actions = type_key(&mut ui, &shell, KeyCode::Enter);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("分支管理"), "浮层不能关掉: {text}");

    // 目标段第一行同样禁用
    type_key(&mut ui, &shell, KeyCode::Tab);
    let actions = type_key(&mut ui, &shell, KeyCode::Enter);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("分支管理"), "{text}");

    // 改选已有 worktree 行才写回待选
    type_key(&mut ui, &shell, KeyCode::Down);
    type_key(&mut ui, &shell, KeyCode::Enter);
    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::StartPrompt {
            branch: Some(target),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(
        target.target,
        WorktreeChoice::Existing(side.path().to_path_buf())
    );
}

#[test]
fn a_remote_target_switches_and_notes_the_tracking_branch() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main"], &[("origin", "feat/y")]),
    );

    press(&mut ui, &shell, click_once("branch-row:1"));
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("创建本地跟踪分支"), "{text}");

    type_key(&mut ui, &shell, KeyCode::Enter);
    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(actions.is_empty(), "换分支要先确认: {actions:?}");
    let actions = type_key(&mut ui, &shell, KeyCode::Char('y'));
    let [
        UiAction::StartPrompt {
            branch: Some(target),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(
        target.branch,
        BranchRef::Remote {
            remote: "origin".to_owned(),
            name: "feat/y".to_owned()
        }
    );
    assert_eq!(target.target, WorktreeChoice::Current);
}

#[test]
fn a_failed_launch_restores_the_draft() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(repo.path(), "main", &["main", "dev"], &[]),
    );
    press(&mut ui, &shell, click_once("branch-row:1"));
    type_key(&mut ui, &shell, KeyCode::Tab);
    type_key(&mut ui, &shell, KeyCode::Down);
    type_key(&mut ui, &shell, KeyCode::Enter);

    ui.dispatch(&shell.state, &[paste("你好")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(!actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(!text.contains("你好"), "发出后草稿该收起: {text}");

    ui.branch_start_failed("git failed: cannot switch branch");
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("你好"), "失败后草稿要回来: {text}");
    assert!(text.contains("cannot switch branch"), "错误要提示: {text}");
}

#[test]
fn remote_branches_are_marked_and_hidden_when_a_local_copy_exists() {
    let shell = shell(full_caps());
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());
    render(&mut ui, &shell, 100, 30, 0);
    open(
        &mut ui,
        &shell,
        repo.path(),
        catalog(
            repo.path(),
            "main",
            &["main", "dev"],
            &[("origin", "dev"), ("origin", "feat/y")],
        ),
    );

    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("origin/feat/y"), "{text}");
    assert!(text.contains("远程"), "{text}");
    assert!(!text.contains("origin/dev"), "同名远程应隐藏: {text}");
}

#[test]
fn the_branch_button_is_hidden_when_sessions_cannot_be_created() {
    let caps = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND);
    let shell = shell(caps);
    let mut ui = chat_ui(&shell);
    let repo = repo("main");
    ui.set_launchpad_cwd(repo.path().to_path_buf());

    let frame = render(&mut ui, &shell, 100, 30, 0);
    assert!(
        !frame.hits().iter().any(|hit| hit.id == "launch-branch"),
        "不能建会话就没有分支按钮"
    );
    assert!(
        frame.snapshot().text().contains(":main"),
        "退化成单按钮: {}",
        frame.snapshot().text()
    );
}
