//! 宿主调用卡：标记擦除、关键字段、未送达与回放

use tui_rcip::{CallResult, Status, result_message};

use crate::support::*;

#[test]
fn a_host_call_renders_without_raw_markers() {
    let mut shell = shell(full_caps());
    seed_host_call_chat(&mut shell, true);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("● echo"), "宿主调用要单独成行: {text}");
    assert!(text.contains("● echo(hi)"), "摘要要进标题: {text}");
    assert!(!text.contains("rcip_start"), "标记不能漏进正文: {text}");
    assert!(
        !text.contains("<｜echo_start｜>"),
        "标记不能漏进正文: {text}"
    );
    assert!(text.contains("画好了"), "{text}");
}

/// 宿主工具声明关键字段后，卡片只显示字段值，原始 JSON 不再上卡
#[test]
fn a_host_key_field_replaces_the_raw_json_in_the_card() {
    let mut shell = shell(full_caps());
    seed_host_call_with_tool(&mut shell, "edit_host", "{\"path\":\"src/main.rs\"}", true);
    let mut ui = chat_ui(&shell);
    ui.set_host_tools([(
        "edit_host",
        HostTool {
            kind: "text",
            key_field: Some("path"),
        },
    )]);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("\"src/main.rs\""), "{text}");
}

/// 回合失败时调用没有送到宿主，卡片不能停在「运行中」
#[test]
fn a_host_call_whose_turn_failed_shows_undelivered() {
    let mut shell = shell(full_caps());
    seed_host_call_chat(&mut shell, false);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("● echo(hi) · 未送达"), "{text}");
}

/// 回放只重建条目；没有结果信封可补时，卡片不声称执行状态
#[test]
fn a_replayed_host_call_shows_no_status() {
    let mut shell = shell(replay_caps());
    seed_replayed_host_call_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("● echo"), "{text}");
    assert!(!text.contains("未送达"), "回放卡不能标未送达: {text}");
}

/// 结局回填到非最后回合时，复用的旧行必须重建
#[test]
fn settling_an_earlier_turns_host_call_repaints_it() {
    let mut shell = shell(full_caps());
    let session = seed_host_call_chat(&mut shell, true);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 0);

    let mut seq = 100;
    let turn = TurnId::new("t-2");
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
            turn,
            text: "再来一次".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );
    render(&mut ui, &shell, 100, 30, 0);

    assert!(shell.settle_host_calls(
        &session,
        &[HostCallResult {
            id: "t-1:0".to_owned(),
            result: CallResult {
                tool: "echo".to_owned(),
                status: Status::Ok,
                text: "hi".to_owned(),
            },
        }],
        None,
    ));
    // 越过流式重建节流，这一帧才会真正走行复用
    let text = render(&mut ui, &shell, 100, 30, 200).snapshot().text();
    assert!(text.contains("● echo"), "{text}");
}

/// 折叠态只留正文首行，结果另起一行；展开后能看到第 12 行
///
/// 载荷从空行开始：模型常在工具名后留白，预览要跳过它
#[test]
fn a_host_call_card_folds_a_long_body_to_one_line() {
    let mut shell = shell(full_caps());
    let mut body = String::from("\n");
    body.push_str(
        &(1..=12)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let session = seed_host_call_with_body(&mut shell, &body, true);
    assert!(shell.settle_host_calls(
        &session,
        &[HostCallResult {
            id: "t-1:0".to_owned(),
            result: CallResult {
                tool: "echo".to_owned(),
                status: Status::Ok,
                text: "收到，共 12 行".to_owned(),
            },
        }],
        None,
    ));

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("● echo"), "{text}");
    assert!(text.contains("line 1"), "折叠态要留首行: {text}");
    assert!(!text.contains("line 12"), "折叠态不该摊开正文: {text}");
    assert!(text.contains("└ 收到，共 12 行"), "结果另起一行: {text}");
}

#[test]
fn expanding_a_host_call_card_reveals_the_whole_body() {
    let mut shell = shell(full_caps());
    let body = (1..=12)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    seed_host_call_with_body(&mut shell, &body, true);

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 40, 0);
    let hit = frame
        .hits()
        .iter()
        .filter(|hit| hit.id == s1("host:t-1:0"))
        .last()
        .cloned()
        .expect("host card row");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 100, 40, 200).snapshot().text();
    assert!(text.contains("line 12"), "展开后正文要完整: {text}");
}

#[test]
fn a_result_envelope_extends_the_host_card_on_expand() {
    let mut shell = shell(full_caps());
    let session = seed_host_call_with_body(&mut shell, "hi", true);
    let result = CallResult {
        tool: "echo".to_owned(),
        status: Status::Ok,
        text: "第一行\n第二行".to_owned(),
    };
    assert!(shell.settle_host_calls(
        &session,
        &[HostCallResult {
            id: "t-1:0".to_owned(),
            result: result.clone(),
        }],
        None,
    ));
    let envelope = result_message([("t-1:0", &result)]);
    let mut seq = next_seq(&shell, &session);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: TurnId::new("t-2"),
            text: envelope,
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("└ 第一行"), "{text}");
    assert!(!text.contains("第二行"), "折叠态只放首行: {text}");

    let frame = render(&mut ui, &shell, 100, 40, 0);
    let hit = frame
        .hits()
        .iter()
        .filter(|hit| hit.id == s1("host:t-1:0"))
        .last()
        .cloned()
        .expect("host card row");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 100, 40, 200).snapshot().text();
    assert!(text.contains("第二行"), "展开要铺结果全文: {text}");
}

#[test]
fn an_expanded_error_card_shows_the_reason() {
    let mut shell = shell(full_caps());
    let session = seed_host_call_with_body(&mut shell, "hi", true);
    let result = CallResult {
        tool: "echo".to_owned(),
        status: Status::Error("boom"),
        text: "命中 image".to_owned(),
    };
    assert!(shell.settle_host_calls(
        &session,
        &[HostCallResult {
            id: "t-1:0".to_owned(),
            result: result.clone(),
        }],
        None,
    ));
    let envelope = result_message([("t-1:0", &result)]);
    let mut seq = next_seq(&shell, &session);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: TurnId::new("t-2"),
            text: envelope,
            delivery: PromptDelivery::FollowUp,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    );

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 0).snapshot().text();
    assert!(text.contains("└ boom"), "{text}");
    assert!(!text.contains("命中 image"), "折叠只放失败码: {text}");

    let frame = render(&mut ui, &shell, 100, 40, 0);
    let hit = frame
        .hits()
        .iter()
        .filter(|hit| hit.id == s1("host:t-1:0"))
        .last()
        .cloned()
        .expect("host card row");
    ui.dispatch(
        &shell.state,
        &[Effect::Hit {
            id: hit.id,
            action: None,
            count: 1,
        }],
    );
    let text = render(&mut ui, &shell, 100, 40, 200).snapshot().text();
    assert!(text.contains("命中 image"), "展开要给出失败原因: {text}");
}

#[test]
fn a_failed_host_call_shows_its_code_in_the_result_line() {
    let mut shell = shell(full_caps());
    let session = seed_host_call_with_body(&mut shell, "hi", true);
    assert!(shell.settle_host_calls(
        &session,
        &[HostCallResult {
            id: "t-1:0".to_owned(),
            result: CallResult {
                tool: "echo".to_owned(),
                status: Status::Error("unknown_tool"),
                text: String::new(),
            },
        }],
        None,
    ));

    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("● echo"), "{text}");
    assert!(text.contains("└ unknown_tool"), "{text}");
}

/// 被输出上限截断的包裹：正文一个字都不进转录，只留一条提示
#[test]
fn an_unclosed_host_call_leaves_only_a_notice() {
    let mut shell = shell(full_caps());
    seed_host_text(
        &mut shell,
        "画好了\n<｜rcip_start｜>\n<｜echo_start｜>\nsecret payload\n",
        true,
    );
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(text.contains("RCIP 调用未闭合，已丢弃"), "{text}");
    assert!(!text.contains("secret payload"), "正文不能外泄: {text}");
}
