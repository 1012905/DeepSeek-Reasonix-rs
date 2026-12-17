//! 发送档位：前端按会话状态归一

use tui_model::{AdapterCommand, AdapterEvent, PromptDelivery, SessionId, SessionStatus};
use tui_shell::Shell;

use crate::support::{adapter, caps, meta, session_event};

fn started() -> (Shell, SessionId) {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    (shell, session)
}

fn set_status(shell: &mut Shell, status: SessionStatus) {
    let mut meta = meta("s-1");
    meta.status = status;
    shell.apply_event(session_event(2, AdapterEvent::SessionUpdated { meta }));
}

fn delivery(request: tui_model::AdapterRequest) -> PromptDelivery {
    match request.command {
        AdapterCommand::Prompt { delivery, .. } => delivery,
        other => panic!("{other:?}"),
    }
}

#[test]
fn idle_prompt_folds_queue_and_interrupt_to_direct_send() {
    for requested in [
        PromptDelivery::Steer,
        PromptDelivery::FollowUp,
        PromptDelivery::Interrupt,
    ] {
        let (mut shell, session) = started();
        let request = shell
            .prompt(&session, "hi".to_owned(), requested, Vec::new())
            .unwrap();
        assert_eq!(delivery(request), PromptDelivery::Steer, "{requested:?}");
    }
}

#[test]
fn running_prompt_keeps_the_requested_delivery() {
    for status in [SessionStatus::Working, SessionStatus::Waiting] {
        for requested in [
            PromptDelivery::Steer,
            PromptDelivery::FollowUp,
            PromptDelivery::Interrupt,
        ] {
            let (mut shell, session) = started();
            set_status(&mut shell, status);
            let request = shell
                .prompt(&session, "hi".to_owned(), requested, Vec::new())
                .unwrap();
            assert_eq!(delivery(request), requested, "{status:?} {requested:?}");
        }
    }
}

fn skill_capabilities() -> tui_model::CapabilitySet {
    caps().with(tui_model::caps::SKILLS_INVOKE).with_hard_deps()
}

fn skill_delivery(request: tui_model::AdapterRequest) -> PromptDelivery {
    match request.command {
        AdapterCommand::InvokeSkill { delivery, .. } => delivery.expect("技能触发要带档位"),
        other => panic!("{other:?}"),
    }
}

/// 技能开的是回合，投递折算与提示词同一套
#[test]
fn idle_skill_invoke_folds_queue_and_interrupt_to_direct_send() {
    for requested in [
        PromptDelivery::Steer,
        PromptDelivery::FollowUp,
        PromptDelivery::Interrupt,
    ] {
        let mut shell = Shell::new(adapter(), skill_capabilities());
        let session = SessionId::new("s-1");
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta("s-1") },
        ));
        let request = shell
            .skill_invoke(&session, "review".to_owned(), "看看".to_owned(), requested)
            .unwrap();
        assert_eq!(
            skill_delivery(request),
            PromptDelivery::Steer,
            "{requested:?}"
        );
    }
}

#[test]
fn running_skill_invoke_keeps_the_requested_delivery() {
    for requested in [PromptDelivery::Steer, PromptDelivery::FollowUp] {
        let mut shell = Shell::new(adapter(), skill_capabilities());
        let session = SessionId::new("s-1");
        shell.apply_event(session_event(
            1,
            AdapterEvent::SessionCreated { meta: meta("s-1") },
        ));
        set_status(&mut shell, SessionStatus::Working);
        let request = shell
            .skill_invoke(&session, "review".to_owned(), String::new(), requested)
            .unwrap();
        assert_eq!(skill_delivery(request), requested);
    }
}

/// 技能被适配器拒绝：回执要前端把正文放回草稿，并补一次技能目录刷新
#[test]
fn a_rejected_skill_returns_the_text_and_refreshes_the_catalog() {
    let mut shell = Shell::new(
        adapter(),
        caps()
            .with(tui_model::caps::SKILLS_INVOKE)
            .with(tui_model::caps::SKILLS_LIST)
            .with_hard_deps(),
    );
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .skill_invoke(
            &session,
            "review".to_owned(),
            "看看".to_owned(),
            PromptDelivery::Steer,
        )
        .unwrap();
    let change = shell.apply_reply(tui_model::AdapterReplyEnvelope {
        id: request.id,
        reply: tui_model::AdapterReply::Failed(tui_model::AdapterError {
            code: tui_model::ErrorCode::Internal,
            message: "unknown skill `review`".to_owned(),
            retryable: false,
            session: Some(session.clone()),
            turn: None,
        }),
    });
    assert_eq!(change.skill_rejected.as_ref(), Some(&session));
    assert!(
        change
            .commands
            .iter()
            .any(|request| matches!(&request.command, AdapterCommand::ListSkills { .. })),
        "拒绝后要重拉技能表"
    );
}
