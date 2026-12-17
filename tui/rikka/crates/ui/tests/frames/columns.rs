//! 列容器：分列、分隔线、点击聚焦与拒绝

use unicode_width::UnicodeWidthChar;

use crate::support::*;
use crate::transcript::seed_long_chat;

fn seeded() -> (Shell, Ui) {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let ui = chat_ui(&shell);
    (shell, ui)
}

/// 120 列两列：对话 60 + 分隔 1 + 落地页 59
const RULE_X: u16 = 60;

/// 草稿文字区距列左边：页边距 2 + 卡边框 1 + 内边距 1；输入卡图标压在那格边框上，不占列
const DRAFT_INSET: u16 = 4;

#[test]
fn two_columns_split_the_frame_with_a_rule_between_them() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let snapshot = frame.snapshot();
    let border = ui.theme().border;

    // 分隔列是一列 `│`，每行都画，颜色是 rule（现状色板里就是 border）
    for y in 0..30 {
        assert_eq!(
            snapshot.style_at(RULE_X, y).and_then(|style| style.fg),
            Some(border),
            "第 {y} 行的分隔线"
        );
    }

    // 两列各排各的：对话占左边，落地页占右边，谁都没被挤到页边距外
    // 草稿文字区 = 列宽 − 页边距 4 − 卡边框与内边距 2
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    assert_eq!(draft.x, DRAFT_INSET);
    assert_eq!(draft.right(), RULE_X - 4, "对话排在自己的列里");
    let pad = frame
        .texts()
        .region("launchpad-draft")
        .expect("落地页草稿")
        .rect;
    assert!(pad.x > RULE_X, "落地页在分隔列右侧");
    assert!(pad.right() < 120, "落地页不越出整帧");
}

#[test]
fn a_new_column_takes_the_focus_and_alt_arrows_move_it() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");

    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "launchpad",
        "新列拿到焦点"
    );
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    // 已经在最左列：再往左不动，也不越界
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    press(&mut ui, &shell, alt_key(KeyCode::Right));
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");
}

#[test]
fn entering_a_recent_session_from_the_launchpad_pushes_the_launchpad() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = Ui::new();
    render(&mut ui, &shell, 120, 30, 0);

    // 最近会话要先 Tab 过去，Enter 才归列表
    type_key(&mut ui, &shell, KeyCode::Tab);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::Attach {
            session: attached,
            target: tui_ui::AttachTarget::PushColumn(column),
        },
    ] = actions.as_slice()
    else {
        panic!("落地页最近会话应原地进入并压栈：{actions:?}");
    };
    assert_eq!(attached, &session);

    ui.attach(&session, tui_ui::AttachTarget::PushColumn(*column));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");

    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { session: detached }] if detached == &session
        ),
        "Esc 从对话回到落地页，并把会话交回宿主：{actions:?}"
    );
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");
}

#[test]
fn clicking_a_column_focuses_it_before_dispatching() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let frame = render(&mut ui, &shell, 120, 30, 100);
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");

    // 点左列的正文：这一下先换焦点，事件随后落在对话屏
    click_at(&mut ui, &shell, &frame, 10, 4);
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn alt_w_closes_the_focused_column() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    render(&mut ui, &shell, 120, 30, 100);

    press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    let frame = render(&mut ui, &shell, 120, 30, 200);
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    assert_eq!(draft.right(), 120 - 4, "兄弟列吃满整帧");
    assert_eq!(ui.route_info(&shell.state).screen, "chat", "焦点回到兄弟列");
}

#[test]
fn a_wheel_over_another_column_scrolls_it_without_moving_the_focus() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 20);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let before = render(&mut ui, &shell, 120, 30, 100);
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");

    // 指针在左列正文上滚：滚的是对话，焦点仍留在落地页
    wheel_at(
        &mut ui,
        &shell,
        &before,
        10,
        6,
        tui_input::MouseEventKind::ScrollUp,
    );
    let after = render(&mut ui, &shell, 120, 30, 200);
    assert_ne!(
        before.snapshot().text(),
        after.snapshot().text(),
        "对话滚起来了"
    );
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "launchpad",
        "滚动不改焦点"
    );
}

#[test]
fn resizing_moves_the_rule() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    render(&mut ui, &shell, 120, 30, 100);

    // 焦点在落地页（右列），放宽它：分隔列左移
    press(&mut ui, &shell, alt_key(KeyCode::Char('.')));
    let frame = render(&mut ui, &shell, 120, 30, 200);
    // 首行只有分隔线，字符位置就是列位置
    let rule = frame
        .snapshot()
        .row(0)
        .and_then(|row| row.chars().position(|ch| ch == '│'))
        .expect("分隔列") as u16;
    assert!(rule < RULE_X, "右列变宽，分隔列左移到 {rule}");
}

#[test]
fn a_narrow_terminal_refuses_the_second_column() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 80, 24, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let frame = render(&mut ui, &shell, 80, 24, 100);

    // 两列对话要 44 + 1 + 44 = 89 列
    assert!(
        frame.snapshot().text().contains("还差 9 列"),
        "{}",
        frame.snapshot().text()
    );
    assert!(
        frame.texts().region("launchpad-draft").is_none(),
        "拒绝时不开列"
    );
    assert_eq!(ui.route_info(&shell.state).screen, "chat", "拒绝不动焦点");
}

#[test]
fn a_single_column_still_fills_the_frame() {
    let (shell, mut ui) = seeded();
    let frame = render(&mut ui, &shell, 80, 24, 0);
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    assert_eq!(draft.x, DRAFT_INSET);
    assert_eq!(draft.right(), 80 - 4, "单列吃满整帧，没有分隔列占位");
}

#[test]
fn alt_w_on_a_chat_column_detaches_its_session() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");

    let actions = press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    assert!(
        matches!(actions.as_slice(), [UiAction::Detach { session }] if session.as_str() == "s-1"),
        "关对话列要解绑：{actions:?}"
    );
    let frame = render(&mut ui, &shell, 120, 30, 100);
    assert_eq!(
        ui.route_info(&shell.state).screen,
        "launchpad",
        "兄弟列是落地页，焦点落到它上面"
    );
    assert!(
        frame.texts().region("launchpad-draft").is_some(),
        "{}",
        frame.snapshot().text()
    );
}

#[test]
fn ctrl_c_closes_only_the_focused_column_when_two_are_open() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, UiAction::Quit)),
        "两列时只关焦点列: {actions:?}"
    );
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

#[test]
fn alt_w_on_the_last_column_detaches_and_quits() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, ctrl_key('s'));
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");

    let actions = press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { session }, UiAction::Quit] if session.as_str() == "s-1"
        ),
        "最后一列关列：先解绑会话，再退出：{actions:?}"
    );
}

#[test]
fn a_minimum_width_chat_column_keeps_its_input_card() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 89, 24, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let frame = render(&mut ui, &shell, 89, 24, 100);

    // 89 列刚好两列对话的最小宽：44 + 1 + 44
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    assert_eq!(draft.x, DRAFT_INSET);
    assert_eq!(draft.right(), 44 - 4, "对话列恰好 44 列宽");
    let rule = frame
        .snapshot()
        .row(0)
        .and_then(|row| row.chars().position(|ch| ch == '│'))
        .expect("分隔列");
    assert_eq!(rule, 44);

    // 44 列是最小宽，状态行仍要留在对话列里
    assert!(
        frame.snapshot().text().contains("model mock-1"),
        "{}",
        frame.snapshot().text()
    );
}

/// 第二个会话：一条用户消息与一段回复，内容与 s-1 区分开
fn seed_other_chat(shell: &mut Shell, id: &str, prompt: &str) -> SessionId {
    let session = SessionId::new(id);
    let mut seq = 0u64;
    apply(
        shell,
        &mut seq,
        AdapterEvent::SessionCreated {
            meta: SessionMeta {
                id: session.clone(),
                title: id.to_owned(),
                cwd: None,
                status: SessionStatus::Idle,
                updated_at_ms: 1,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    );
    shell.attach(&session).expect("attach");
    let turn = TurnId::new(format!("{id}-t"));
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: prompt.to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: turn.clone(),
            seq: next,
            block: ContentBlock::Text {
                text: format!("{prompt} 的回复"),
            },
        },
    );
    apply(
        shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            ended_at_ms: None,
            session: session.clone(),
            turn,
            usage: None,
        },
    );
    session
}

/// 两列对话：左列 s-1，右列 s-2。右列照「Alt+\ 开落地页 → 首句从这列发出」的路子进来
fn two_chat_columns() -> (Shell, Ui, SessionId, SessionId) {
    let mut shell = shell(
        full_caps()
            .with(caps::SESSIONS_PARK)
            .with(caps::SESSIONS_SWITCH_RUNNING)
            .with(caps::INTERACTION_APPROVALS),
    );
    let first = seed_chat(&mut shell);
    let second = seed_other_chat(&mut shell, "s-2", "第二列");
    let mut ui = chat_ui(&shell);
    // 先画一帧：开列的宽度判定问的是整帧宽
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let column = ui.focused_column();
    assert_eq!(ui.open_chat(&second, column), None, "落地页列直接变对话");
    (shell, ui, first, second)
}

/// 一侧的文本区域（用于比对两列互不干扰）
fn regions_before(frame: &Frame, rule: u16, left: bool) -> Vec<(String, String)> {
    frame
        .texts()
        .regions()
        .iter()
        .filter(|region| (region.rect.x < rule) == left)
        .map(|region| (region.id.clone(), region.text.to_string()))
        .collect()
}

fn column_text(frame: &Frame, rule: u16, left: bool) -> String {
    regions_before(frame, rule, left)
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn two_chat_columns_keep_their_own_draft() {
    let (shell, mut ui, first, second) = two_chat_columns();
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    press(&mut ui, &shell, paste("右列的草稿"));
    let frame = render(&mut ui, &shell, 120, 30, 1_000);

    let left = frame
        .texts()
        .region(&chat_id(&first, "draft"))
        .expect("左列草稿");
    let right = frame
        .texts()
        .region(&chat_id(&second, "draft"))
        .expect("右列草稿");
    assert!(
        left.rect.x < RULE_X && right.rect.x > RULE_X,
        "各在自己的列里"
    );
    assert_eq!(ui.draft_text(&second), Some("右列的草稿"));
    assert_eq!(ui.draft_text(&first), Some(""), "另一列的草稿不动");

    // 点回左列再打字：草稿落在左列，右列那份留着
    click_at(&mut ui, &shell, &frame, 10, 4);
    press(&mut ui, &shell, paste("左列"));
    assert_eq!(ui.draft_text(&first), Some("左列"));
    assert_eq!(ui.draft_text(&second), Some("右列的草稿"));
}

#[test]
fn a_stream_in_one_chat_column_keeps_the_other_column_untouched() {
    let (mut shell, mut ui, _first, second) = two_chat_columns();
    let before = render(&mut ui, &shell, 120, 30, 1_000);
    let left_before = column_text(&before, RULE_X, true);

    let mut seq = 500;
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: second.clone(),
            turn: TurnId::new("s-2-t"),
            seq: next,
            block: ContentBlock::Text {
                text: "右列追加的一句".to_owned(),
            },
        },
    );
    let after = render(&mut ui, &shell, 120, 30, 2_000);
    assert_eq!(
        left_before,
        column_text(&after, RULE_X, true),
        "左列一字不动"
    );
    assert!(
        column_text(&after, RULE_X, false).contains("右列追加的一句"),
        "右列收到新内容"
    );
}

#[test]
fn wheeling_over_one_chat_column_keeps_the_other_still() {
    let mut shell = shell(
        full_caps()
            .with(caps::SESSIONS_PARK)
            .with(caps::SESSIONS_SWITCH_RUNNING),
    );
    let first = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &first, 20);
    let second = seed_other_chat(&mut shell, "s-2", "第二列");
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let column = ui.focused_column();
    ui.open_chat(&second, column);
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    let right_before = column_text(&frame, RULE_X, false);

    wheel_at(
        &mut ui,
        &shell,
        &frame,
        10,
        6,
        tui_input::MouseEventKind::ScrollUp,
    );
    let after = render(&mut ui, &shell, 120, 30, 2_000);
    assert_ne!(
        column_text(&after, RULE_X, true),
        column_text(&frame, RULE_X, true),
        "左列滚起来了"
    );
    assert_eq!(right_before, column_text(&after, RULE_X, false), "右列不动");
    assert_eq!(ui.route_info(&shell.state).screen, "chat", "滚轮不改焦点");
}

#[test]
fn closing_one_chat_column_leaves_the_other_alone() {
    let (shell, mut ui, first, second) = two_chat_columns();
    // 焦点在右列：先给两边各写一句
    press(&mut ui, &shell, paste("右列的草稿"));
    let frame = render(&mut ui, &shell, 120, 30, 0);
    click_at(&mut ui, &shell, &frame, 10, 4);
    press(&mut ui, &shell, paste("左列的草稿"));
    assert_eq!(ui.draft_text(&first), Some("左列的草稿"));
    assert_eq!(ui.draft_text(&second), Some("右列的草稿"));

    // 焦点回右列，关掉它
    let frame = render(&mut ui, &shell, 120, 30, 0);
    click_at(&mut ui, &shell, &frame, 100, 4);
    let actions = press(&mut ui, &shell, alt_key(KeyCode::Char('w')));
    assert!(
        matches!(actions.as_slice(), [UiAction::Detach { session }] if session == &second),
        "关列即解绑：{actions:?}"
    );
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    let draft = frame
        .texts()
        .region(&chat_id(&first, "draft"))
        .expect("左列还在");
    assert_eq!(draft.rect.right(), 120 - 4, "兄弟列吃满整帧");
    assert_eq!(ui.draft_text(&first), Some("左列的草稿"), "另一列草稿不动");
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
}

/// 两列对话之后 `Alt+\` 再开一列落地页，从落地页进会话屏：会话屏成为第三列
fn three_columns() -> (Shell, Ui, SessionId, SessionId) {
    let (shell, mut ui, first, second) = two_chat_columns();
    // 落地页要 44 列，120 放不下三列；先按宽终端的宽度开列，后面的渲染再收窄
    ui.set_viewport(160);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    ui.show(Screen::Sessions);
    (shell, ui, first, second)
}

/// 第 `index` 条分隔线的列位置
fn rule_at(frame: &Frame, index: usize) -> u16 {
    let snapshot = frame.snapshot();
    let row = snapshot.row(0).expect("首行");
    row.chars()
        .enumerate()
        .filter(|(_, ch)| *ch == '│')
        .nth(index)
        .map_or_else(|| panic!("缺少第 {index} 条分隔线"), |(x, _)| x as u16)
}

#[test]
fn three_columns_split_the_frame_into_chat_chat_sessions() {
    let (shell, mut ui, first, second) = three_columns();
    let frame = render(&mut ui, &shell, 120, 30, 1_000);

    // 两列对话各 44 打底、留白按权重分给会话屏：44 + 44 + 30
    assert_eq!(rule_at(&frame, 0), 44);
    assert_eq!(rule_at(&frame, 1), 89);
    let left = frame
        .texts()
        .region(&chat_id(&first, "draft"))
        .expect("左列草稿")
        .rect;
    let right = frame
        .texts()
        .region(&chat_id(&second, "draft"))
        .expect("右列草稿")
        .rect;
    assert_eq!(
        (left.x, left.right()),
        (DRAFT_INSET, 44 - 4),
        "第一列排在自己的列里"
    );
    assert_eq!(
        (right.x, right.right()),
        (44 + 1 + DRAFT_INSET, 89 - 4),
        "第二列排在自己的列里"
    );

    // 第三列是会话屏：标题落在分隔线右侧
    let text = frame.snapshot().text();
    let title = text
        .lines()
        .find(|line| line.contains("会话") && !line.contains("新建会话"))
        .unwrap_or_else(|| panic!("会话屏标题: {text}"));
    // 名片首行也带中文字，位置要按显示宽度算，不能数字符
    let x: u16 = title
        .chars()
        .take_while(|ch| *ch != '会')
        .map(|ch| UnicodeWidthChar::width(ch).unwrap_or(0) as u16)
        .sum();
    assert!(x > 89, "会话屏越出第三列: {x}");
    assert_eq!(ui.route_info(&shell.state).screen, "sessions", "新列拿焦点");
}

#[test]
fn the_sessions_screen_enters_the_selected_session_in_its_own_column() {
    // 一列对话 + 一列会话屏；会话屏里排头的 s-2 还没有列
    let mut shell = shell(full_caps().with(caps::SESSIONS_PARK));
    let chat = seed_chat(&mut shell);
    let picked = seed_other_chat(&mut shell, "s-2", "第二个");
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);
    // `Alt+\` 另开一列落地页，会话屏落在那一列：左边对话不参与
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    press(&mut ui, &shell, paste("/sessions"));
    press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");
    let sessions = ui.focused_column();

    // 会话屏的 Enter 原地进入：本列换成对话，列表压进返回栈，左边那条对话列不动
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::Attach { session, target }] = actions.as_slice() else {
        panic!("选中项没有附着：{actions:?}");
    };
    assert_eq!(session, &picked);
    let tui_ui::AttachTarget::Column(column) = *target else {
        panic!("会话屏应原地进入：{actions:?}");
    };
    assert_eq!(column, sessions);
    assert_eq!(ui.attach(session, *target), None, "不顶替左边那条对话");

    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    let draft = frame
        .texts()
        .region(&chat_id(&picked, "draft"))
        .expect("进入后的草稿");
    assert_eq!(
        draft.rect.x,
        rule_at(&frame, 0) + 1 + DRAFT_INSET,
        "落在会话屏那一列"
    );
    assert!(
        !frame.snapshot().text().contains("+ 新建会话"),
        "列表已被换掉"
    );
    assert!(
        frame.texts().region(&chat_id(&chat, "draft")).is_some(),
        "左边那条对话列还在"
    );

    // 有草稿时 Esc 先清稿；草稿空了才回列表，并把会话交回宿主
    press(&mut ui, &shell, paste("还没发"));
    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(actions.is_empty(), "{actions:?}");
    assert_eq!(ui.draft_text(&picked), Some(""));
    let actions = press(&mut ui, &shell, Effect::Action(Action::Escape));
    assert!(
        matches!(actions.as_slice(), [UiAction::Detach { session }] if session == &picked),
        "{actions:?}"
    );
    let frame = render(&mut ui, &shell, 120, 30, 2_000);
    assert!(frame.snapshot().text().contains("+ 新建会话"), "回到列表");
}

#[test]
fn a_request_panel_lands_in_its_host_column_and_pulls_the_focus() {
    let (mut shell, mut ui, first, second) = two_chat_columns();
    let right = ui.focused_column();
    // 焦点先给左列，请求再落到右列
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    click_at(&mut ui, &shell, &frame, 10, 4);
    assert_ne!(ui.focused_column(), right);

    open_request(&mut shell, &second, approval_request());
    let frame = render(&mut ui, &shell, 120, 30, 2_000);

    assert_eq!(ui.focused_column(), right, "请求一到把焦点拉回宿主列");
    let title = frame
        .snapshot()
        .text()
        .lines()
        .find(|line| line.contains("运行 cargo test"))
        .map(str::to_owned)
        .expect("请求面板");
    let x = title.chars().position(|ch| ch == '运').expect("标题首字") as u16;
    assert!(x > RULE_X, "面板画在宿主列里: {x}\n{title}");
    // 另一列照常画自己的对话
    let left = frame
        .texts()
        .region(&chat_id(&first, "draft"))
        .expect("左列草稿")
        .rect;
    assert_eq!(left.right(), RULE_X - 4);
}

#[test]
fn a_request_panel_stays_in_its_host_column_after_the_focus_leaves() {
    let (mut shell, mut ui, _first, second) = two_chat_columns();
    let right = ui.focused_column();
    // 焦点先给左列，再让右列来请求：sync 把焦点拉回宿主列
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    click_at(&mut ui, &shell, &frame, 10, 4);
    open_request(&mut shell, &second, approval_request());
    let frame = render(&mut ui, &shell, 120, 30, 2_000);
    assert_eq!(ui.focused_column(), right);

    // 焦点再回左列：面板画在非焦点列，仍按宿主列几何摆
    click_at(&mut ui, &shell, &frame, 10, 4);
    assert_ne!(ui.focused_column(), right, "焦点已离开宿主列");
    let frame = render(&mut ui, &shell, 120, 30, 3_000);
    let title = frame
        .snapshot()
        .text()
        .lines()
        .find(|line| line.contains("运行 cargo test"))
        .map(str::to_owned)
        .expect("非焦点列的请求面板");
    let x = title.chars().position(|ch| ch == '运').expect("标题首字") as u16;
    assert!(x > RULE_X, "面板仍在宿主列里: {x}\n{title}");
}

#[test]
fn esc_takes_a_navigation_column_back_to_the_launchpad() {
    let (shell, mut ui, _first, _second) = three_columns();
    render(&mut ui, &shell, 120, 30, 0);
    assert_eq!(ui.route_info(&shell.state).screen, "sessions");

    // 这一列是从落地页进来的：Esc 退回落地页，列留着
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(!text.contains("+ 新建会话"), "退回落地页: {text}");
    assert_eq!(ui.route_info(&shell.state).screen, "launchpad");
    assert!(
        frame.texts().region("launchpad-draft").is_some(),
        "第三列还在"
    );
}

#[test]
fn a_singleton_screen_already_open_only_takes_the_focus() {
    let (shell, mut ui, _first, _second) = three_columns();
    // 焦点挪回左列，再用 Ctrl+S 打开会话屏：只聚焦，不开第二张
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    assert_eq!(ui.route_info(&shell.state).screen, "chat");
    press(&mut ui, &shell, ctrl_key('s'));

    assert_eq!(ui.route_info(&shell.state).screen, "sessions");
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    assert_eq!(rule_at(&frame, 0), 44);
    assert_eq!(rule_at(&frame, 1), 89, "还是三列，没有第四列");
}

#[test]
fn a_column_without_focus_fades_its_status_line_and_hides_its_rail() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    // 160 列：两列各 80/79，正文宽过 gutter 门槛
    let frame = render(&mut ui, &shell, 160, 30, 2_000);
    let theme = ui.theme();
    let rule = rule_at(&frame, 0);

    // 焦点在右列：左列状态行整行退一档，右列正常
    let left = frame.snapshot().style_at(2, 28).expect("左列状态行");
    let right = frame.snapshot().style_at(rule + 3, 28).expect("右列状态行");
    assert!(left.dim, "非焦点列状态行 faint");
    assert_eq!(left.fg, Some(theme.muted));
    assert!(!right.dim, "焦点列状态行不降档");
    assert_eq!(right.fg, Some(theme.muted));

    // 非焦点列不画滚动轨：左列 gutter 两列（正文右侧）没有任何字形
    for y in 1..24 {
        for x in [rule - 4, rule - 3] {
            assert!(
                frame
                    .snapshot()
                    .style_at(x, y)
                    .is_none_or(|style| style.fg.is_none()),
                "非焦点列 gutter 不应有字: ({x},{y})"
            );
        }
    }
    // 焦点列照画：右列 gutter 出现轨道色
    let drawn = (1..24).any(|y| {
        matches!(
            frame.snapshot().style_at(160 - 4, y).and_then(|s| s.fg),
            Some(color) if color == theme.border || color == theme.accent
        )
    });
    assert!(drawn, "焦点列仍画滚动轨");
}

#[test]
fn a_terminal_too_narrow_folds_a_column_and_marks_the_side() {
    let (shell, mut ui, first, second) = two_chat_columns();
    // 70 列放不下两条 36 的硬下限：焦点在右列，折的是左列，标记落在左上角
    let frame = render(&mut ui, &shell, 70, 30, 2_000);
    let snapshot = frame.snapshot();
    let mark = snapshot.row(0).expect("顶行");
    assert!(mark.starts_with('«'), "左侧折叠的标记在最左上角: {mark:?}");
    assert_eq!(mark, "«", "顶行只有左标记，其余是页边距");
    assert!(!mark.contains('»'), "右侧没有折叠");
    assert!(
        frame.texts().region(&chat_id(&first, "draft")).is_none(),
        "折叠列不画"
    );
    assert!(
        frame.texts().region(&chat_id(&second, "draft")).is_some(),
        "焦点列照画"
    );

    // 焦点搬到左列：折的换成右列，标记跟着到右上角
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    let frame = render(&mut ui, &shell, 70, 30, 2_500);
    let snapshot = frame.snapshot();
    let mark = snapshot.row(0).expect("顶行");
    assert!(mark.ends_with('»'), "右侧折叠的标记在最右上角: {mark:?}");
    assert!(!mark.contains('«'), "左侧没有折叠");
    assert!(
        frame.texts().region(&chat_id(&first, "draft")).is_some(),
        "焦点列照画"
    );
    assert!(
        frame.texts().region(&chat_id(&second, "draft")).is_none(),
        "折叠列不画"
    );

    // 宽回来就恢复：列还在，草稿与滚动都没丢
    let frame = render(&mut ui, &shell, 120, 30, 3_000);
    let text = frame.snapshot().text();
    assert!(
        !text.contains('«') && !text.contains('»'),
        "宽度回来不再有折叠标记"
    );
    assert!(
        frame.texts().region(&chat_id(&first, "draft")).is_some(),
        "折叠列恢复"
    );
}

#[test]
fn the_fold_mark_is_not_a_column_click_target() {
    let (shell, mut ui, _first, _second) = three_columns();
    // 70 列：第二列折叠，标记在左上角，压在第一列顶行
    let frame = render(&mut ui, &shell, 70, 30, 4_000);
    let snapshot = frame.snapshot();
    let mark = snapshot.row(0).expect("顶行");
    assert!(mark.starts_with('«'), "左侧折叠的标记在最左上角: {mark:?}");

    let focused = ui.focused_column();
    click_at(&mut ui, &shell, &frame, 0, 0);
    assert_eq!(
        ui.focused_column(),
        focused,
        "折叠标记不归任何列，点它不换焦点"
    );

    // 同一列里的正文仍然归列：点下去先换焦点
    let frame = render(&mut ui, &shell, 70, 30, 4_100);
    click_at(&mut ui, &shell, &frame, 2, 4);
    assert_ne!(ui.focused_column(), focused, "标记下的正文照常归列");
}

#[test]
fn the_right_fold_mark_is_not_a_column_click_target() {
    let (shell, mut ui, _first, _second) = three_columns();
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    // 90 列：第三列折叠，右标记落在第二列顶行
    let frame = render(&mut ui, &shell, 90, 30, 7_000);
    let snapshot = frame.snapshot();
    let mark = snapshot.row(0).expect("顶行");
    assert!(mark.ends_with('»'), "右侧折叠的标记在最右上角: {mark:?}");
    let focused = ui.focused_column();
    click_at(&mut ui, &shell, &frame, 89, 0);
    assert_eq!(ui.focused_column(), focused, "折叠标记不归任何列");
}

#[test]
fn widening_unfolds_a_column_before_the_request_reconcile() {
    let (mut shell, mut ui, first, _second) = two_chat_columns();
    // 70 列：左列折叠；它来一个请求，宽回来时 sync 不能还把它当折叠列
    render(&mut ui, &shell, 70, 30, 6_000);
    open_request(&mut shell, &first, approval_request());
    ui.set_viewport(120);
    assert!(ui.sync(&shell.state), "宽回来应先展开再开窗");
}

#[test]
fn both_sides_mark_when_both_are_folded() {
    let (shell, mut ui, _first, _second) = three_columns();
    // 焦点挪到中间那列：70 列下左右两侧都放不下，两个标记各占一角
    press(&mut ui, &shell, alt_key(KeyCode::Left));
    let frame = render(&mut ui, &shell, 70, 30, 5_000);
    let snapshot = frame.snapshot();
    let mark = snapshot.row(0).expect("顶行");
    assert!(mark.starts_with('«'), "左侧折叠的标记在最左上角: {mark:?}");
    assert!(mark.ends_with('»'), "右侧折叠的标记在最右上角: {mark:?}");
}

#[test]
fn the_window_title_follows_the_focused_column() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    let name = tui_ui::t("app.name");
    assert_eq!(ui.window_title(&shell.state), format!("s-2 · {name}"));

    press(&mut ui, &shell, alt_key(KeyCode::Left));
    assert_eq!(
        ui.window_title(&shell.state),
        format!("布局对话 · {name}"),
        "焦点搬回左列，标题跟着换"
    );
}

#[test]
fn the_divider_is_a_drag_target_and_moves_both_sides() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let frame = render(&mut ui, &shell, 120, 30, 100);
    assert!(
        frame.hits().iter().any(|hit| hit.id == "pane:divider:0"),
        "分隔线整列登记成命中区"
    );
    let focused = ui.focused_column();

    drag(&mut ui, &shell, &frame, (RULE_X, 2), (70, 2));
    assert_eq!(ui.focused_column(), focused, "拖分隔线不换焦点");

    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert_eq!(rule_at(&frame, 0), 70, "分隔线跟着指针右移");
    let draft = frame.texts().region(&s1("draft")).expect("对话草稿").rect;
    assert_eq!(draft.right(), 70 - 4, "左列变宽");
    let pad = frame
        .texts()
        .region("launchpad-draft")
        .expect("落地页草稿")
        .rect;
    assert!(pad.x > 70, "右列让位但仍在自己的列里");
}

#[test]
fn a_click_on_the_divider_only_starts_nothing() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    let frame = render(&mut ui, &shell, 120, 30, 100);
    let focused = ui.focused_column();

    click_at(&mut ui, &shell, &frame, RULE_X, 2);
    assert_eq!(ui.focused_column(), focused, "点分隔线不换焦点");
    let frame = render(&mut ui, &shell, 120, 30, 200);
    assert_eq!(rule_at(&frame, 0), RULE_X, "没有拖动就不改宽度");
}

#[test]
fn dragging_one_divider_leaves_the_third_column_put() {
    let (shell, mut ui, _first, _second) = three_columns();
    let frame = render(&mut ui, &shell, 160, 30, 1_000);
    assert_eq!(rule_at(&frame, 0), 53);
    assert_eq!(rule_at(&frame, 1), 107);

    // 拖到 70：中列被 44 的最小宽拦住，左列停在 62
    drag(&mut ui, &shell, &frame, (53, 2), (70, 2));
    let frame = render(&mut ui, &shell, 160, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 62);
    assert_eq!(rule_at(&frame, 1), 107, "第三列原宽不动");
    assert!(
        frame.texts().region("launchpad-draft").is_none(),
        "会话屏不是落地页"
    );
}

#[test]
fn dragging_the_second_divider_leaves_the_first_column_put() {
    let (shell, mut ui, _first, _second) = three_columns();
    let frame = render(&mut ui, &shell, 160, 30, 1_000);
    assert_eq!(rule_at(&frame, 0), 53);
    assert_eq!(rule_at(&frame, 1), 107);

    // 拖第二道：中列与第三列互换宽度，第一列原宽不动
    drag(&mut ui, &shell, &frame, (107, 2), (100, 2));
    let frame = render(&mut ui, &shell, 160, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 53, "第一列原宽不动");
    assert_eq!(rule_at(&frame, 1), 100, "第二道跟着指针左移");
}

#[test]
fn a_drag_stops_at_the_minimum_width_and_turns_back() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    let frame = render(&mut ui, &shell, 120, 30, 1_000);
    assert_eq!(rule_at(&frame, 0), 60);

    drag(&mut ui, &shell, &frame, (60, 2), (0, 2));
    let frame = render(&mut ui, &shell, 120, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 44, "左列停在最小宽");

    drag(&mut ui, &shell, &frame, (44, 2), (120, 2));
    let frame = render(&mut ui, &shell, 120, 30, 1_200);
    assert_eq!(rule_at(&frame, 0), 75, "右列停在最小宽");
}

#[test]
fn a_compressed_frame_drags_against_the_hard_floor() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    let frame = render(&mut ui, &shell, 80, 30, 1_000);
    assert_eq!(rule_at(&frame, 0), 40);
    drag(&mut ui, &shell, &frame, (40, 2), (20, 2));
    let frame = render(&mut ui, &shell, 80, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 36, "压缩档按硬下限停住");
    assert!(frame.texts().region(&s1("draft")).is_some(), "两列都还在");
}

#[test]
fn a_width_change_cancels_the_divider_drag() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    render(&mut ui, &shell, 120, 30, 1_000);
    press(
        &mut ui,
        &shell,
        Effect::Press {
            point: Point { x: 60, y: 2 },
            hit: Some("pane:divider:0".to_owned()),
        },
    );
    // 终端改宽：旧帧的指针几何作废，这次拖动不再接后续 DragOver
    ui.set_viewport(100);
    press(
        &mut ui,
        &shell,
        Effect::DragOver {
            point: Point { x: 20, y: 2 },
        },
    );
    let frame = render(&mut ui, &shell, 100, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 50, "按新帧宽重新平分，不按旧指针");
}

#[test]
fn the_drop_point_is_the_last_width() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    render(&mut ui, &shell, 120, 30, 1_000);
    press(
        &mut ui,
        &shell,
        Effect::Press {
            point: Point { x: 60, y: 2 },
            hit: Some("pane:divider:0".to_owned()),
        },
    );
    press(
        &mut ui,
        &shell,
        Effect::DragOver {
            point: Point { x: 70, y: 2 },
        },
    );
    // 末尾没有等落点的 DragOver：Drop 自己把落点结算进去
    press(
        &mut ui,
        &shell,
        Effect::Drop {
            point: Point { x: 80, y: 2 },
        },
    );
    let frame = render(&mut ui, &shell, 120, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 75, "落点按右列最小宽夹住");
}

#[test]
fn dragging_back_to_the_start_restores_the_width() {
    let (shell, mut ui, _first, _second) = two_chat_columns();
    render(&mut ui, &shell, 120, 30, 1_000);
    press(
        &mut ui,
        &shell,
        Effect::Press {
            point: Point { x: 60, y: 2 },
            hit: Some("pane:divider:0".to_owned()),
        },
    );
    // 连续两次移动都按按下点绝对结算：回按到起点应回到 60
    press(
        &mut ui,
        &shell,
        Effect::DragOver {
            point: Point { x: 70, y: 2 },
        },
    );
    press(
        &mut ui,
        &shell,
        Effect::DragOver {
            point: Point { x: 60, y: 2 },
        },
    );
    press(
        &mut ui,
        &shell,
        Effect::Drop {
            point: Point { x: 60, y: 2 },
        },
    );
    let frame = render(&mut ui, &shell, 120, 30, 1_100);
    assert_eq!(rule_at(&frame, 0), 60);
}

#[test]
fn the_divider_carries_the_hover_and_drag_highlights() {
    let (shell, mut ui) = seeded();
    render(&mut ui, &shell, 120, 30, 0);
    press(&mut ui, &shell, alt_key(KeyCode::Char('\\')));
    render(&mut ui, &shell, 120, 30, 100);

    press(
        &mut ui,
        &shell,
        Effect::Hover(Some("pane:divider:0".to_owned())),
    );
    let frame = render(&mut ui, &shell, 120, 30, 200);
    let style = frame.snapshot().style_at(RULE_X, 10).expect("分隔线");
    assert_eq!(style.fg, Some(ui.theme().accent), "悬停换 accent");
    assert_eq!(style.bg, Some(ui.theme().hover), "悬停铺底色");

    // 按住后换 `┃`，松手（DragCancel）复原
    press(
        &mut ui,
        &shell,
        Effect::Press {
            point: Point { x: RULE_X, y: 10 },
            hit: Some("pane:divider:0".to_owned()),
        },
    );
    let frame = render(&mut ui, &shell, 120, 30, 250);
    assert!(
        frame
            .snapshot()
            .row(10)
            .is_some_and(|row| row.contains('┃')),
        "拖动中换成重竖线"
    );

    press(&mut ui, &shell, Effect::DragCancel);
    let frame = render(&mut ui, &shell, 120, 30, 300);
    assert!(
        frame
            .snapshot()
            .row(10)
            .is_some_and(|row| !row.contains('┃')),
        "取消后恢复竖线"
    );
}

#[test]
fn a_sessions_column_paints_its_rail_and_list_inside_its_own_column() {
    fn hit_rect(frame: &Frame, id: &str) -> tui_render::Rect {
        frame
            .hits()
            .iter()
            .find(|hit| hit.id == id)
            .unwrap_or_else(|| panic!("{id} 不在这一帧里"))
            .rect
    }
    fn divider_rect(frame: &Frame) -> tui_render::Rect {
        frame
            .hits()
            .iter()
            .find(|hit| hit.id.starts_with("pane:divider:"))
            .expect("列分隔线")
            .rect
    }

    let shell = crate::sessions::many_sessions();
    let mut ui = sessions_ui();
    let dir = tempfile::tempdir().expect("temp dir");
    render(&mut ui, &shell, 200, 30, 0);
    ui.open_files(Some(dir.path().to_path_buf()));

    // 200 列：会话列宽 ≥84，工作区栏要占自己的一块，列表紧贴栏后
    let frame = render(&mut ui, &shell, 200, 30, 1);
    let divider = divider_rect(&frame);
    let rail = hit_rect(&frame, "sessions-rail");
    let list = hit_rect(&frame, "sessions-list");
    let row = hit_rect(&frame, "sessions-row:0");
    assert!(rail.x > divider.x, "工作区栏落在会话列里");
    assert_eq!(
        list.x,
        rail.x + rail.width + 1,
        "列表要从工作区栏和分隔列之后起笔"
    );
    assert_eq!(row.x, list.x, "会话行与列表同一起点");
    assert!(
        list.right() <= 200 && rail.right() <= 200,
        "栏与列表都要收在会话列内"
    );

    // 160 列：会话列窄到没有工作区栏，列表仍从本列左沿起笔，不能跑进文件树
    let frame = render(&mut ui, &shell, 160, 30, 2);
    let divider = divider_rect(&frame);
    let list = hit_rect(&frame, "sessions-list");
    assert!(
        list.x > divider.x,
        "窄列没有工作区栏时，列表也不能压到左列: list={list:?} divider={divider:?}"
    );
}
