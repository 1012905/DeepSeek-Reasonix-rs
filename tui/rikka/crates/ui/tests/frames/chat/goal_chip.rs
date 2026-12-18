//! 目标芯片、四阶段与详情窗

use crate::support::*;

/// 推一条目标快照；阶段与进度由用例给
fn push_goal(
    shell: &mut Shell,
    seq: &mut u64,
    phase: GoalPhase,
    reason: Option<&str>,
    progress: GoalProgress,
) {
    apply(
        shell,
        seq,
        AdapterEvent::Goal {
            session: SessionId::new("s-1"),
            goal: Some(GoalState {
                id: "g-1".to_owned(),
                objective: "把 goal 契约从我这边收掉".to_owned(),
                phase,
                label: None,
                reason: reason.map(str::to_owned),
                progress: Some(progress),
            }),
        },
    );
}

fn rounds(started: u32, max: u32) -> GoalProgress {
    GoalProgress::Rounds {
        started,
        max: Some(max),
    }
}

#[test]
fn the_goal_chip_sits_on_the_status_row_left_of_the_adapter() {
    let mut shell = shell(goal_caps());
    seed_chat(&mut shell);
    let mut seq = 40;
    push_goal(&mut shell, &mut seq, GoalPhase::Active, None, rounds(3, 50));

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("◎ goal 进行中"), "目标芯片缺失: {text}");

    let card_bottom = snapshot
        .rows
        .iter()
        .rposition(|row| row.text.contains('╰'))
        .expect("输入卡下边框");
    let chip = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("◎ goal"))
        .expect("目标芯片行");
    assert_eq!(
        chip,
        card_bottom + 1,
        "芯片要落在输入卡下方的状态行: {text}"
    );
    let row = &snapshot.rows[chip].text;
    let adapter = row.find("Mock 0.1.0").expect("适配器名和版本");
    assert!(
        row.find("◎ goal").expect("芯片") < adapter,
        "芯片要在适配器左边: {row}"
    );
    assert!(
        frame.hits().iter().any(|hit| hit.id == s1("chat-goal")),
        "芯片要能点开详情窗"
    );
}

/// 运行中的提示行只放运行指示，芯片仍留在输入卡下方的状态行里
#[test]
fn the_goal_chip_stays_on_the_status_row_while_working() {
    let mut shell = shell(goal_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut seq = 40;
    push_goal(&mut shell, &mut seq, GoalPhase::Active, None, rounds(3, 50));

    let mut ui = chat_ui(&shell);
    let snapshot = render(&mut ui, &shell, 100, 30, 0).snapshot();
    let working_row = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("0s"))
        .expect("运行指示行");
    let chip_row = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("◎ goal"))
        .expect("目标芯片行");
    assert!(
        working_row < chip_row,
        "指示在上、芯片在下: {}",
        snapshot.text()
    );
    assert!(
        snapshot.rows[chip_row].text.contains("Mock 0.1.0"),
        "芯片所在行要有适配器: {}",
        snapshot.rows[chip_row].text
    );
}

/// 点芯片弹详情窗：阶段、进度、目标与附注都在；Esc 收起
#[test]
fn clicking_the_goal_chip_opens_a_detail_dialog() {
    let mut shell = shell(goal_caps());
    seed_chat(&mut shell);
    let mut seq = 40;
    push_goal(
        &mut shell,
        &mut seq,
        GoalPhase::Complete,
        Some("运行 node 输出 2，目标已完成"),
        rounds(0, 20),
    );

    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 40, 0);
    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: s1("chat-goal"),
            action: None,
            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 40, 100).snapshot().text();
    for needle in [
        "阶段",
        "已完成",
        "进度",
        "r0/20",
        "目标",
        "把 goal 契约从我这边收掉",
        "原因",
        "运行 node 输出 2，目标已完成",
    ] {
        assert!(text.contains(needle), "详情弹窗缺 {needle}: {text}");
    }
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let text = render(&mut ui, &shell, 100, 40, 200).snapshot().text();
    assert!(!text.contains("运行 node 输出 2"), "Esc 要收起弹窗: {text}");
}

#[test]
fn a_goal_snapshot_without_the_capability_is_dropped() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut seq = 40;
    push_goal(&mut shell, &mut seq, GoalPhase::Active, None, rounds(3, 50));
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("◎ goal"), "缺能力就不该有芯片: {text}");
}

/// 目标续跑的提示词是适配器注入的：正文只留一行上下文入口，不算用户发言
#[test]
fn a_goal_continuation_is_an_injected_context_row() {
    let mut shell = shell(goal_caps().with(caps::CONTEXT_INJECT));
    seed_chat(&mut shell);
    let mut seq = 40;
    push_goal(&mut shell, &mut seq, GoalPhase::Active, None, rounds(2, 50));

    let turn = TurnId::new("t-9");
    let prompt = "请继续完成目标：收掉契约。".to_owned() + &"细节要求。".repeat(40);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: SessionId::new("s-1"),
            turn: turn.clone(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: SessionId::new("s-1"),
            turn,
            seq: next,
            block: ContentBlock::Context {
                source: SOURCE_GOAL.to_owned(),
                text: prompt,
            },
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("↳ 目标续跑"), "注入入口行缺失: {text}");
    assert!(
        !text.contains("细节要求"),
        "正文不该铺开注入的提示词: {text}"
    );
}
