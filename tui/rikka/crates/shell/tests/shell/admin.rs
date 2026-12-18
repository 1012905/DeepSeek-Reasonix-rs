use tui_model::{
    AdapterCommand, AdapterEvent, AdapterReply, AdapterReplyEnvelope, CapabilitySet, CommandSpec,
    CompletionItem, CompletionKind, SessionId, StatusField, StatusTone, SubagentState,
    SubagentStatus, TodoItem, TodoStatus, caps,
};
use tui_shell::{
    COMMAND_ALIASES, RESERVED_COMMANDS, Shell, ShellError, aliases_of, canonical_command,
};

use crate::support::{adapter, caps, meta, session_event};

fn completion(value: &str) -> CompletionItem {
    CompletionItem {
        value: value.to_owned(),
        label: value.to_owned(),
        detail: None,
        kind: CompletionKind::File,
    }
}

#[test]
fn l5_events_fill_session_state_and_admin_commands_round_trip() {
    let capabilities = caps()
        .with(caps::COMMANDS_LIST)
        .with(caps::FILES_COMPLETE)
        .with(caps::TASKS_TODOS)
        .with(caps::TASKS_SUBAGENTS)
        .with(caps::STATUS_FIELDS)
        .with(caps::SESSIONS_TITLE)
        .with(caps::SESSIONS_DELETE);
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");

    let create = shell.create_session(None, None, None, None).unwrap();
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: create.id,
        reply: AdapterReply::SessionCreated(meta("s-1")),
    });
    assert_eq!(change.created.as_ref(), Some(&session));

    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    shell.attach(&session).unwrap();

    shell.apply_event(session_event(
        2,
        AdapterEvent::StatusFields {
            session: session.clone(),
            fields: vec![StatusField {
                id: "model".to_owned(),
                label: "model".to_owned(),
                value: "mock-1".to_owned(),
                tone: StatusTone::Accent,
                priority: 4,
            }],
        },
    ));
    shell.apply_event(session_event(
        3,
        AdapterEvent::Todos {
            session: session.clone(),
            todos: vec![TodoItem {
                id: "t-1".to_owned(),
                content: "draw".to_owned(),
                status: TodoStatus::InProgress,
                active_form: None,
            }],
        },
    ));
    shell.apply_event(session_event(
        4,
        AdapterEvent::Subagents {
            session: session.clone(),
            subagents: vec![SubagentState {
                id: "sub-1".to_owned(),
                parent_call_id: None,
                title: "research".to_owned(),
                status: SubagentStatus::Running,
                summary: None,
            }],
        },
    ));

    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.status_fields[0].value, "mock-1");
    assert_eq!(entry.todos[0].status, TodoStatus::InProgress);
    assert_eq!(entry.subagents[0].status, SubagentStatus::Running);

    let list = shell
        .ensure_commands(&session)
        .unwrap()
        .expect("commands catalog request");
    assert!(matches!(list.command, AdapterCommand::ListCommands { .. }));
    shell.apply_reply(AdapterReplyEnvelope {
        id: list.id,
        reply: AdapterReply::CommandList(vec![CommandSpec {
            name: "mock.status".to_owned(),
            description: "refresh".to_owned(),
            args_hint: None,
        }]),
    });
    assert_eq!(
        shell.state.sessions.get(&session).unwrap().commands[0].name,
        "mock.status"
    );

    let complete = shell
        .complete_files(&session, "src".to_owned(), Some(5))
        .unwrap();
    assert!(matches!(
        complete.command,
        AdapterCommand::CompleteFiles { .. }
    ));
    shell.apply_reply(AdapterReplyEnvelope {
        id: complete.id,
        reply: AdapterReply::FileCompletions(vec![completion("src/main.rs")]),
    });
    assert_eq!(
        shell.state.sessions.get(&session).unwrap().completions[0].value,
        "src/main.rs"
    );

    let rename = shell.rename(&session, "renamed".to_owned()).unwrap();
    assert!(matches!(
        rename.command,
        AdapterCommand::RenameSession { .. }
    ));
    let delete = shell.delete(&session).unwrap();
    assert!(matches!(
        delete.command,
        AdapterCommand::DeleteSession { .. }
    ));

    shell.apply_event(session_event(
        5,
        AdapterEvent::SessionRemoved {
            session: session.clone(),
        },
    ));
    assert!(shell.state.sessions.get(&session).is_none());
}

#[test]
fn l5_commands_require_their_capabilities() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        shell.rename(&session, "x".to_owned()),
        Err(ShellError::CapabilityUnavailable(caps::SESSIONS_TITLE))
    ));
    assert!(matches!(
        shell.delete(&session),
        Err(ShellError::CapabilityUnavailable(caps::SESSIONS_DELETE))
    ));
    assert!(matches!(
        shell.ensure_commands(&session),
        Err(ShellError::CapabilityUnavailable(caps::COMMANDS_LIST))
    ));
    assert!(matches!(
        shell.ensure_skills(&session),
        Err(ShellError::CapabilityUnavailable(caps::SKILLS_LIST))
    ));
    assert!(matches!(
        shell.complete_files(&session, "x".to_owned(), None),
        Err(ShellError::CapabilityUnavailable(caps::FILES_COMPLETE))
    ));
}

#[test]
fn stale_file_completion_reply_is_ignored() {
    let mut shell = Shell::new(adapter(), CapabilitySet::new().with(caps::FILES_COMPLETE));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    let first = shell
        .complete_files(&session, "sr".to_owned(), Some(1))
        .unwrap();
    let second = shell
        .complete_files(&session, "sr".to_owned(), Some(5))
        .unwrap();
    shell.apply_reply(AdapterReplyEnvelope {
        id: second.id,
        reply: AdapterReply::FileCompletions(vec![completion("src/main.rs")]),
    });
    shell.apply_reply(AdapterReplyEnvelope {
        id: first.id,
        reply: AdapterReply::FileCompletions(vec![completion("stale")]),
    });

    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.completion_query.as_deref(), Some("sr"));
    assert_eq!(entry.completions, vec![completion("src/main.rs")]);

    let third = shell
        .complete_files(&session, "src".to_owned(), None)
        .unwrap();
    shell.apply_reply(AdapterReplyEnvelope {
        id: third.id,
        reply: AdapterReply::FileCompletions(vec![completion("src/lib.rs")]),
    });
    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.completion_query.as_deref(), Some("src"));
    assert_eq!(entry.completions, vec![completion("src/lib.rs")]);
}

/// 会话目录每会话只拉一次：回包填表并置标记，第二次不再发请求
#[test]
fn session_catalogs_load_once_and_fill_the_entry() {
    let capabilities = caps()
        .with(caps::COMMANDS_LIST)
        .with(caps::SKILLS_LIST)
        .with_hard_deps();
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    let commands = shell.ensure_commands(&session).unwrap().expect("commands");
    assert!(matches!(
        commands.command,
        AdapterCommand::ListCommands { .. }
    ));
    shell.apply_reply(AdapterReplyEnvelope {
        id: commands.id,
        reply: AdapterReply::CommandList(vec![CommandSpec {
            name: "mock.todo".to_owned(),
            description: "刷新待办".to_owned(),
            args_hint: None,
        }]),
    });
    assert!(
        shell.ensure_commands(&session).unwrap().is_none(),
        "命令目录拉过就不再请求"
    );

    let skills = shell.ensure_skills(&session).unwrap().expect("skills");
    assert!(matches!(skills.command, AdapterCommand::ListSkills { .. }));
    shell.apply_reply(AdapterReplyEnvelope {
        id: skills.id,
        reply: AdapterReply::SkillList(vec![tui_model::SkillSpec {
            name: "review".to_owned(),
            description: "按清单过一遍改动".to_owned(),
            ..Default::default()
        }]),
    });
    assert!(
        shell.ensure_skills(&session).unwrap().is_none(),
        "技能目录拉过就不再请求"
    );

    let entry = shell.state.sessions.get(&session).unwrap();
    assert_eq!(entry.commands[0].name, "mock.todo");
    assert_eq!(entry.skills[0].name, "review");
}

/// 技能触发要自己的能力位，前置是回合那两个；正文可以空，技能名不能
#[test]
fn skill_invoke_needs_its_capability_and_carries_the_task_verbatim() {
    let mut bare = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    bare.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        bare.skill_invoke(
            &session,
            "review".to_owned(),
            String::new(),
            tui_model::PromptDelivery::Steer
        ),
        Err(ShellError::CapabilityUnavailable(caps::SKILLS_INVOKE))
    ));

    let mut shell = Shell::new(adapter(), caps().with(caps::SKILLS_INVOKE).with_hard_deps());
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .skill_invoke(
            &session,
            "review".to_owned(),
            "  保留原样\n第二行".to_owned(),
            tui_model::PromptDelivery::Steer,
        )
        .unwrap();
    assert!(matches!(
        &request.command,
        AdapterCommand::InvokeSkill { session: target, skill, text, .. }
            if target == &session && skill == "review" && text == "  保留原样\n第二行"
    ));
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::SkillInvoked(tui_model::TurnId::new("t-9")),
    });
    assert!(change.last_error.is_none(), "{:?}", change.last_error);
}

/// 裸 `/skill` 会重取一次技能目录：拉过也再发，但在途不重复发
#[test]
fn refresh_skills_reissues_but_never_twice_in_flight() {
    let capabilities = caps().with(caps::SKILLS_LIST).with_hard_deps();
    let mut shell = Shell::new(adapter(), capabilities);
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    let first = shell.ensure_skills(&session).unwrap().expect("first load");
    shell.apply_reply(AdapterReplyEnvelope {
        id: first.id,
        reply: AdapterReply::SkillList(vec![tui_model::SkillSpec {
            name: "review".to_owned(),
            description: String::new(),
            ..Default::default()
        }]),
    });
    assert!(shell.ensure_skills(&session).unwrap().is_none(), "已拉过");

    let refresh = shell.refresh_skills(&session).unwrap().expect("列举时重取");
    assert!(matches!(refresh.command, AdapterCommand::ListSkills { .. }));
    assert!(
        shell.refresh_skills(&session).unwrap().is_none(),
        "在途不重复发"
    );
}

/// 目录级技能目录：落地页没有会话，按 cwd 取；换目录才重发，旧目录的列表立刻
/// 让位，迟到的旧回包不能落进新目录，迟到的失败也不能清掉新的在途标记
#[test]
fn dir_skills_follow_the_cwd_and_drop_stale_replies() {
    let capabilities = caps().with(caps::SKILLS_LIST).with_hard_deps();
    let mut shell = Shell::new(adapter(), capabilities);

    let first = shell
        .ensure_dir_skills(Some("/repo/a".to_owned()))
        .unwrap()
        .expect("首次按目录取");
    assert!(matches!(
        &first.command,
        AdapterCommand::ListSkills {
            session: None,
            cwd: Some(cwd),
        } if cwd == "/repo/a"
    ));
    assert!(
        shell
            .ensure_dir_skills(Some("/repo/a".to_owned()))
            .unwrap()
            .is_none(),
        "同一目录在途不重复发"
    );

    let second = shell
        .ensure_dir_skills(Some("/repo/b".to_owned()))
        .unwrap()
        .expect("换目录要重取");
    // 旧目录迟到的成功：按命令 id 丢弃
    shell.apply_reply(AdapterReplyEnvelope {
        id: first.id,
        reply: AdapterReply::SkillList(vec![tui_model::SkillSpec {
            name: "stale".to_owned(),
            description: String::new(),
            ..Default::default()
        }]),
    });
    assert!(
        shell.state.dir_skills.skills.is_empty(),
        "旧目录的回包不能落进新目录"
    );
    shell.apply_reply(AdapterReplyEnvelope {
        id: second.id,
        reply: AdapterReply::SkillList(vec![tui_model::SkillSpec {
            name: "review".to_owned(),
            description: "按清单过一遍改动".to_owned(),
            ..Default::default()
        }]),
    });
    assert_eq!(shell.state.dir_skills.skills[0].name, "review");

    let third = shell
        .ensure_dir_skills(Some("/repo/c".to_owned()))
        .unwrap()
        .expect("再换目录再取");
    assert!(
        shell.state.dir_skills.skills.is_empty(),
        "换目录先清掉旧目录的列表"
    );
    // 两个目录的请求同时在途：先发的那个迟到的失败不能清掉新请求的标记
    let fourth = shell
        .ensure_dir_skills(Some("/repo/d".to_owned()))
        .unwrap()
        .expect("切走再取");
    shell.apply_reply(AdapterReplyEnvelope {
        id: third.id,
        reply: AdapterReply::Failed(tui_model::AdapterError {
            code: tui_model::ErrorCode::Internal,
            message: "late failure".to_owned(),
            retryable: false,
            session: None,
            turn: None,
        }),
    });
    shell.apply_reply(AdapterReplyEnvelope {
        id: fourth.id,
        reply: AdapterReply::SkillList(vec![tui_model::SkillSpec {
            name: "plan".to_owned(),
            description: String::new(),
            ..Default::default()
        }]),
    });
    assert_eq!(shell.state.dir_skills.skills[0].name, "plan");
    assert!(
        shell
            .ensure_dir_skills(Some("/repo/d".to_owned()))
            .unwrap()
            .is_none(),
        "拉过就不再请求"
    );
    assert!(
        shell
            .refresh_dir_skills(Some("/repo/d".to_owned()))
            .unwrap()
            .is_some(),
        "强制刷新照发"
    );
}

/// 目录级目录请求失败：清掉在途标记，但不再自动重试，只有强制刷新能再试
#[test]
fn a_failed_dir_skills_reply_is_not_retried_automatically() {
    let capabilities = caps().with(caps::SKILLS_LIST).with_hard_deps();
    let mut shell = Shell::new(adapter(), capabilities);

    let request = shell.refresh_dir_skills(None).unwrap().expect("目录请求");
    shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Failed(tui_model::AdapterError {
            code: tui_model::ErrorCode::Internal,
            message: "boom".to_owned(),
            retryable: false,
            session: None,
            turn: None,
        }),
    });
    assert!(
        shell.ensure_dir_skills(None).unwrap().is_none(),
        "失败后不自动重试"
    );
    assert!(
        shell.refresh_dir_skills(None).unwrap().is_some(),
        "强制刷新还能再试"
    );
}

#[test]
fn reserved_commands_and_capability_gates_are_explicit() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(shell.create_session(None, None, None, None).is_ok());
    assert!(matches!(
        shell.invoke(&session, "/help".to_owned(), Vec::new()),
        Err(ShellError::ReservedCommand(_))
    ));
    let mut no_replay = Shell::new(adapter(), CapabilitySet::new());
    assert!(matches!(
        no_replay.create_session(None, None, None, None),
        Err(ShellError::CapabilityUnavailable(_))
    ));
}

/// 别名与主名一样占名：适配器不能叫 `/exit`，补全也能从主名反查别名
#[test]
fn command_aliases_are_reserved_and_map_to_a_canonical_name() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(shell.create_session(None, None, None, None).is_ok());

    for (alias, canonical) in COMMAND_ALIASES {
        assert!(
            RESERVED_COMMANDS.contains(canonical),
            "{alias} 指向的主名 {canonical} 不在保留命令里"
        );
        assert_eq!(canonical_command(alias), *canonical);
        assert_eq!(canonical_command(canonical), *canonical, "主名不该再被映射");
        assert!(
            aliases_of(canonical).any(|item| item == *alias),
            "{canonical} 查不到别名 {alias}"
        );
        assert!(
            matches!(
                shell.invoke(&session, (*alias).to_owned(), Vec::new()),
                Err(ShellError::ReservedCommand(_))
            ),
            "{alias} 没有被前端挡住"
        );
    }
}

#[test]
fn typed_commands_reject_a_null_reply() {
    let mut shell = Shell::new(
        adapter(),
        CapabilitySet::new()
            .with(caps::COMMANDS_LIST)
            .with_hard_deps(),
    );
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .ensure_commands(&session)
        .expect("list commands")
        .expect("catalog request");
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::Done,
    });

    assert!(matches!(change.last_error, Some(ShellError::ReplyMismatch)));
    assert!(
        shell
            .state
            .sessions
            .get(&session)
            .unwrap()
            .commands
            .is_empty()
    );
}
