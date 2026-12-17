//! L5 管理面：命令、补全、待办、子代理、状态字段与会话管理

use serde_json::json;
use tui_model::{
    AdapterEvent, PromptDelivery, RequestKind, SubagentStatus, TodoStatus, UiFieldKind, caps,
};
use tui_protocol::{
    CommandInvokeParams, CommandInvokeResult, CommandsListParams, CommandsListResult,
    FilesCompleteParams, FilesCompleteResult, PromptParams, PromptResult, SessionDeleteParams,
    SessionListParams, SessionListResult, SessionRenameParams, UiResponseParams, error_code,
    method,
};

use crate::client::{Client, create};

#[test]
fn reserved_commands_are_rejected() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-cmd");
    let error = client
        .call(
            "reserved",
            method::COMMAND_INVOKE,
            &CommandInvokeParams {
                session: session.session.clone(),
                command: "/help".to_owned(),
                args: Vec::new(),
            },
        )
        .expect_err("reserved command");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);
    let result: CommandInvokeResult = serde_json::from_value(
        client
            .call(
                "echo",
                method::COMMAND_INVOKE,
                &CommandInvokeParams {
                    session: session.session,
                    command: "mock.echo".to_owned(),
                    args: vec!["a".to_owned()],
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(result.output.as_deref(), Some("mock:mock.echo"));
    client.shutdown();
}

#[test]
fn l5_commands_files_todos_subagents_status_and_session_admin() {
    let mut client = Client::spawn("full", &[]);
    let init = client.initialize();
    for capability in [
        caps::COMMANDS_LIST,
        caps::FILES_COMPLETE,
        caps::TASKS_TODOS,
        caps::TASKS_SUBAGENTS,
        caps::STATUS_FIELDS,
        caps::SESSIONS_TITLE,
        caps::SESSIONS_DELETE,
    ] {
        assert!(init.capabilities.contains(capability));
    }

    let session = create(&mut client, "create-l5");
    let status =
        client.wait_for_event(|event| matches!(event.event, AdapterEvent::StatusFields { .. }));
    let AdapterEvent::StatusFields { fields, .. } = status.event else {
        panic!("expected status fields");
    };
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0].id, "effort");

    let commands: CommandsListResult = serde_json::from_value(
        client
            .call(
                "commands-1",
                method::COMMANDS_LIST,
                &CommandsListParams {
                    session: session.session.clone(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert!(
        commands
            .commands
            .iter()
            .any(|command| command.name == "mock.status")
    );

    let files: FilesCompleteResult = serde_json::from_value(
        client
            .call(
                "files-1",
                method::FILES_COMPLETE,
                &FilesCompleteParams {
                    session: session.session.clone(),
                    query: "src".to_owned(),
                    limit: Some(5),
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(files.items.len(), 2);
    assert!(
        files
            .items
            .iter()
            .all(|item| item.value.starts_with("src/"))
    );

    client
        .call(
            "rename-1",
            method::SESSION_RENAME,
            &SessionRenameParams {
                session: session.session.clone(),
                title: "renamed".to_owned(),
            },
        )
        .unwrap();
    let renamed = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::SessionUpdated { meta } if meta.title == "renamed"
        )
    });
    assert!(matches!(renamed.event, AdapterEvent::SessionUpdated { .. }));

    let todo_prompt: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-todo",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "todo".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let pending = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::Todos { todos, .. }
                if todos.iter().any(|todo| todo.status == TodoStatus::InProgress)
        )
    });
    assert!(matches!(pending.event, AdapterEvent::Todos { .. }));
    let completed = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::Todos { todos, .. }
                if todos.iter().all(|todo| todo.status == TodoStatus::Completed)
        )
    });
    assert!(matches!(completed.event, AdapterEvent::Todos { .. }));
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnCompleted { turn, .. } if turn == &todo_prompt.turn)
    });

    let subagent_prompt: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-subagent",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "subagent".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let running = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::Subagents { subagents, .. }
                if subagents.iter().any(|agent| agent.status == SubagentStatus::Running)
        )
    });
    assert!(matches!(running.event, AdapterEvent::Subagents { .. }));
    client.wait_for_event(|event| {
        matches!(&event.event, AdapterEvent::TurnCompleted { turn, .. } if turn == &subagent_prompt.turn)
    });

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-form",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "form".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let form = client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::Request { request, .. }
                if request.kind == RequestKind::Form && request.fields.len() == 6
        )
    });
    let AdapterEvent::Request { request, .. } = form.event else {
        panic!("expected form request");
    };
    assert_eq!(request.fields[0].kind, UiFieldKind::Text);
    assert_eq!(request.fields[2].kind, UiFieldKind::Select);
    assert_eq!(request.fields[2].default, Some(json!("safe")));
    assert_eq!(request.fields[3].default, Some(json!(false)));
    let topics = &request.fields[4];
    assert!(topics.multiple, "多选字段的值是一组 id");
    assert!(topics.custom, "多选也接受自定义项");
    assert_eq!(
        topics.description.as_deref(),
        Some("可多选，也可以直接写自己的")
    );
    assert!(request.fields[5].custom, "单选允许自定义回答");
    client
        .call(
            "form-response",
            method::UI_RESPONSE,
            &UiResponseParams {
                session: session.session.clone(),
                request: request.id.clone(),
                value: json!({ "name": "demo", "mode": "safe", "confirm": true }),
            },
        )
        .unwrap();
    client.wait_for_event(|event| {
        matches!(
            &event.event,
            AdapterEvent::RequestResolved { request: resolved, .. } if resolved == &request.id
        )
    });

    client
        .call(
            "delete-1",
            method::SESSION_DELETE,
            &SessionDeleteParams {
                session: session.session.clone(),
            },
        )
        .unwrap();
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::SessionRemoved { .. }));
    let list: SessionListResult = serde_json::from_value(
        client
            .call(
                "list-after-delete",
                method::SESSION_LIST,
                &SessionListParams {},
            )
            .unwrap(),
    )
    .unwrap();
    assert!(list.sessions.is_empty());
    client.shutdown();
}
