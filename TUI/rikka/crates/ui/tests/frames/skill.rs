//! 落地页的技能：目录级列举、补全、别名与 `/skill:<name> [任务]`

use std::path::PathBuf;

use super::support::*;

fn dir_caps() -> CapabilitySet {
    full_caps().with(caps::SKILLS_LIST)
}

/// 给目录级技能目录塞一条技能；`cwd` 要与落地页底角一致，否则会被当成过期
fn seed_skills(shell: &mut Shell, cwd: &str) {
    let request = shell
        .refresh_dir_skills(Some(cwd.to_owned()))
        .expect("技能目录请求")
        .expect("首次必发");
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SkillList(vec![tui_model::SkillSpec {
            name: "review".to_owned(),
            description: "按清单过一遍改动".to_owned(),
            ..Default::default()
        }]),
    });
}

/// 技能触发的用户消息：行内 `@skill:<name>` 强调色，空任务也有这条消息
#[test]
fn a_skill_user_message_renders_an_inline_chip() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    let turn = TurnId::new("t-skill");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: String::new(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: vec!["review".to_owned()],
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let snapshot = frame.snapshot();
    let text = snapshot.text();
    assert!(text.contains("@skill:review"), "{text}");
    let y = snapshot
        .rows
        .iter()
        .position(|row| row.text.contains("@skill:review"))
        .expect("chip row") as u16;
    let row = &snapshot.rows[usize::from(y)].text;
    let byte = row.find("@skill:review").expect("chip text");
    let x = row[..byte].width() as u16;
    let theme = Theme::default();
    assert_eq!(
        snapshot.style_at(x, y).and_then(|style| style.fg),
        Some(theme.accent),
        "chip 用强调色"
    );
}

/// 带任务的技能消息：chip 后面跟空格和任务正文，同一行排布
#[test]
fn a_skill_user_message_shows_the_task_after_the_chip() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = next_seq(&shell, &session);
    let turn = TurnId::new("t-skill-task");
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: turn.clone(),
            text: "看看这次改动".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: vec!["review".to_owned()],
        },
    );
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnCompleted {
            session: session.clone(),
            turn,
            usage: None,
            ended_at_ms: None,
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(
        text.lines()
            .any(|line| line.contains("@skill:review 看看这次改动")),
        "{text}"
    );
}

/// `/skill:<name> 任务` 在落地页先建会话再触发：动作带着技能名与任务原文
#[test]
fn a_skill_call_on_the_launchpad_starts_a_session() {
    let shell = shell(dir_caps());
    let mut ui = chat_ui(&shell);
    ui.set_launchpad_cwd(PathBuf::from("/tmp/skill-project"));
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/skill:review 看看这次改动")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [
        UiAction::StartSkill {
            skill,
            text,
            cwd: Some(cwd),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("{actions:?}");
    };
    assert_eq!(skill, "review");
    assert_eq!(text, "看看这次改动");
    assert!(cwd.ends_with("skill-project"), "{cwd:?}");
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("看看这次改动"), "草稿应清空: {text}");
}

/// 裸 `/skill`：没有会话，列举用目录级目录，进入时重取一次
#[test]
fn a_bare_skill_lists_the_dir_catalog_on_the_launchpad() {
    let mut shell = shell(dir_caps());
    seed_skills(&mut shell, "/repo");
    let mut ui = chat_ui(&shell);
    ui.set_launchpad_cwd(PathBuf::from("/repo"));
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/skill")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::RefreshDirSkills { cwd: Some(cwd) }] if cwd == "/repo"
        ),
        "{actions:?}"
    );
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("按清单过一遍改动"), "{text}");
}

/// 敲出查询就能看到 `/skill:` 入口；`:re` 之后按目录里的技能过滤
#[test]
fn the_launchpad_completion_reaches_dir_skills() {
    let mut shell = shell(dir_caps());
    seed_skills(&mut shell, "/repo");
    let mut ui = chat_ui(&shell);
    ui.set_launchpad_cwd(PathBuf::from("/repo"));
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/skill".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(text.contains("/skill:"), "{text}");

    for ch in ":re".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(text.contains("/skill:review"), "{text}");
}

/// 命中的正是命名空间那行：回车即可发送，不再白吃一次
#[test]
fn enter_on_the_namespace_row_submits_on_the_launchpad() {
    let mut shell = shell(dir_caps());
    seed_skills(&mut shell, "/repo");
    let mut ui = chat_ui(&shell);
    ui.set_launchpad_cwd(PathBuf::from("/repo"));
    render(&mut ui, &shell, 100, 30, 0);
    for ch in "/skill".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let actions = press(
        &mut ui,
        &shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Modifiers::NONE,
        }),
    );
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::RefreshDirSkills { cwd: Some(cwd) }] if cwd == "/repo"
        ),
        "{actions:?}"
    );
}

/// 目录里认得到别名：`/review 任务` 与 `/skill:review 任务` 同路
#[test]
fn a_dir_alias_reaches_its_skill_from_the_launchpad() {
    let mut shell = shell(dir_caps());
    seed_skills(&mut shell, "/repo");
    let mut ui = chat_ui(&shell);
    ui.set_launchpad_cwd(PathBuf::from("/repo"));
    render(&mut ui, &shell, 100, 30, 0);
    ui.dispatch(&shell.state, &[paste("/review 看看")]);
    let actions = press(&mut ui, &shell, Effect::Action(Action::SendPrompt));
    let [UiAction::StartSkill { skill, text, .. }] = actions.as_slice() else {
        panic!("{actions:?}");
    };
    assert_eq!(skill, "review");
    assert_eq!(text, "看看");
}
