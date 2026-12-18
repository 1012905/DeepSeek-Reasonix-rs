//! 技能目录与触发：`skills.list` 的元数据、`skill.invoke` 的回合语义

use tui_model::{AdapterEvent, PromptDelivery, caps};
use tui_protocol::{
    ResponseError, SkillInvokeParams, SkillInvokeResult, SkillsListParams, SkillsListResult,
    error_code, method,
};

use crate::client::{Client, create};

#[test]
fn skills_list_returns_metadata_only() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    assert!(init.capabilities.contains(caps::SKILLS_INVOKE));
    assert!(init.capabilities.contains(caps::SKILLS_LIST));

    let session = create(&mut client, "create-skills");
    let listed: SkillsListResult = serde_json::from_value(
        client
            .call(
                "skills-1",
                method::SKILLS_LIST,
                &SkillsListParams {
                    session: Some(session.session.clone()),
                    cwd: None,
                },
            )
            .expect("skills.list"),
    )
    .expect("skills result");
    assert_eq!(listed.skills.len(), 2);
    let review = listed
        .skills
        .iter()
        .find(|skill| skill.name == "mock-review")
        .expect("mock-review listed");
    assert_eq!(review.description, "按清单过一遍改动");
    assert_eq!(review.when_to_use.as_deref(), Some("提交前自查"));
    // 不声明 `when_to_use` 的技能必须原样缺席，而不是空串
    let bare = listed
        .skills
        .iter()
        .find(|skill| skill.name == "mock.status")
        .expect("mock.status listed");
    assert_eq!(bare.when_to_use, None);

    client.shutdown();
}

/// 没有会话也能列：落地页按目录取，会话是可选的
#[test]
fn skills_list_works_without_a_session() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();

    let listed: SkillsListResult = serde_json::from_value(
        client
            .call(
                "skills-dir",
                method::SKILLS_LIST,
                &SkillsListParams {
                    session: None,
                    cwd: Some("/repo".to_owned()),
                },
            )
            .expect("skills.list by cwd"),
    )
    .expect("skills result");
    assert_eq!(listed.skills.len(), 2);

    client.shutdown();
}

/// 会话给了但不存在仍然要拒：可选不等于不校验
#[test]
fn skills_list_still_rejects_an_unknown_session() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();

    let error: ResponseError = client
        .call(
            "skills-ghost",
            method::SKILLS_LIST,
            &SkillsListParams {
                session: Some(tui_model::SessionId::new("ghost")),
                cwd: None,
            },
        )
        .expect_err("unknown session");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);

    client.shutdown();
}

#[test]
fn skill_invoke_starts_a_turn_like_a_prompt() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-skill-invoke");

    let invoked: SkillInvokeResult = serde_json::from_value(
        client
            .call(
                "skill-invoke",
                method::SKILL_INVOKE,
                &SkillInvokeParams {
                    session: session.session.clone(),
                    skill: "mock-review".to_owned(),
                    text: "看看这次改动".to_owned(),
                    delivery: Some(PromptDelivery::Steer),
                },
            )
            .expect("skill.invoke"),
    )
    .expect("skill result");

    let user = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::UserMessage { turn, text, .. }
                if turn == &invoked.turn && text == "看看这次改动"
        )
    });
    let AdapterEvent::UserMessage { skills, .. } = &user.event else {
        panic!("user message expected");
    };
    assert_eq!(skills, &["mock-review"]);

    // 回合确实开起来了：脚本正文随后到达同一个回合
    let delta = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::ContentDelta { turn, .. } if turn == &invoked.turn
        )
    });
    assert!(matches!(delta.event, AdapterEvent::ContentDelta { .. }));

    client.shutdown();
}

#[test]
fn skill_invoke_accepts_an_empty_task() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-skill-bare");

    let invoked: SkillInvokeResult = serde_json::from_value(
        client
            .call(
                "skill-bare",
                method::SKILL_INVOKE,
                &SkillInvokeParams {
                    session: session.session.clone(),
                    skill: "mock-review".to_owned(),
                    text: String::new(),
                    delivery: None,
                },
            )
            .expect("skill.invoke without task"),
    )
    .expect("skill result");
    assert!(!invoked.turn.as_str().is_empty());
    let user = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::UserMessage { turn, text, skills, .. }
                if turn == &invoked.turn && text.is_empty() && skills == &["mock-review"]
        )
    });
    assert!(matches!(user.event, AdapterEvent::UserMessage { .. }));

    client.shutdown();
}

#[test]
fn unknown_skill_is_a_business_error() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-skill-missing");

    let error: ResponseError = client
        .call(
            "skill-missing",
            method::SKILL_INVOKE,
            &SkillInvokeParams {
                session: session.session.clone(),
                skill: "no-such-skill".to_owned(),
                text: String::new(),
                delivery: None,
            },
        )
        .expect_err("unknown skill");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);

    client.shutdown();
}
