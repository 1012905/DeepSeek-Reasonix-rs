use super::*;

    #[test]
    fn only_an_unfinished_turn_counts_as_running() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply_at(&mut projection, &started(&session, &turn), Some(1_000));
        assert!(projection.is_running());

        apply_at(
            &mut projection,
            &AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn: turn.clone(),
                usage: None,
                ended_at_ms: None,
            },
            Some(2_000),
        );
        assert!(!projection.is_running());
    }

    #[test]
    fn stamps_line_up_with_items_and_survive_appends() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply_at(&mut projection, &started(&session, &turn), Some(1_000));
        apply_at(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hi".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
            Some(1_000),
        );
        apply_at(
            &mut projection,
            &delta(
                &session,
                &turn,
                1,
                ContentBlock::Text {
                    text: "a".to_owned(),
                },
            ),
            Some(2_000),
        );
        apply_at(
            &mut projection,
            &delta(
                &session,
                &turn,
                2,
                ContentBlock::Text {
                    text: "b".to_owned(),
                },
            ),
            Some(3_000),
        );
        let entry = &projection.turns[0];
        assert_eq!(entry.started_at_ms, Some(1_000));
        assert_eq!(entry.stamps.len(), entry.items.len(), "下标必须一一对齐");
        assert_eq!(entry.stamp(1).at_ms, Some(2_000), "文本追加保留首次时刻");
    }

    #[test]
    fn tool_results_and_request_answers_close_the_span() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply_at(&mut projection, &started(&session, &turn), Some(0));
        apply_at(
            &mut projection,
            &delta(
                &session,
                &turn,
                1,
                ContentBlock::ToolCall {
                    call_id: "c-1".to_owned(),
                    name: "run".to_owned(),
                    arguments: "{}".to_owned(),
                    key_field: None,
                },
            ),
            Some(1_000),
        );
        apply_at(
            &mut projection,
            &delta(
                &session,
                &turn,
                2,
                ContentBlock::ToolResult {
                    call_id: "c-1".to_owned(),
                    output: "ok".to_owned(),
                    is_error: false,
                },
            ),
            Some(4_000),
        );
        let entry = &projection.turns[0];
        assert_eq!(entry.stamp(0).at_ms, Some(1_000));
        assert_eq!(entry.stamp(0).end_ms, Some(4_000), "结果到达即结算");

        let request = tui_model::UiRequest {
            id: tui_model::RequestId::new("r-1"),
            kind: tui_model::RequestKind::Confirm,
            title: "继续？".to_owned(),
            body: String::new(),
            options: Vec::new(),
            custom: false,
            fields: Vec::new(),
            expires_at_ms: None,
        };
        apply_at(
            &mut projection,
            &AdapterEvent::Request {
                session: session.clone(),
                request: request.clone(),
            },
            Some(5_000),
        );
        apply_at(
            &mut projection,
            &AdapterEvent::RequestResolved {
                session: session.clone(),
                request: request.id.clone(),
                value: serde_json::Value::Bool(true),
            },
            Some(7_000),
        );
        let entry = &projection.turns[0];
        let index = entry.items.len() - 1;
        assert_eq!(entry.stamp(index).at_ms, Some(5_000));
        assert_eq!(entry.stamp(index).end_ms, Some(7_000), "应答即结算");
    }

    #[test]
    fn the_turn_starts_at_the_earliest_known_moment() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        // 用户消息先到，`turn_started` 后到且更晚：以更早者为准
        apply_at(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hi".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
            Some(1_000),
        );
        apply_at(&mut projection, &started(&session, &turn), Some(2_000));
        assert_eq!(projection.turns[0].started_at_ms, Some(1_000));
    }

    #[test]
    fn user_message_then_text_merge() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hello".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        );
        apply(
            &mut projection,
            &delta(
                &session,
                &turn,
                1,
                ContentBlock::Text {
                    text: "a".to_owned(),
                },
            ),
        );
        apply(
            &mut projection,
            &delta(
                &session,
                &turn,
                2,
                ContentBlock::Text {
                    text: "b".to_owned(),
                },
            ),
        );
        let items = &projection.turns[0].items;
        assert_eq!(items.len(), 2);
        assert!(matches!(&items[1], TranscriptItem::Text { text } if text == "ab"));
    }

    #[test]
    fn a_tool_call_keeps_the_adapter_key_field() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &delta(
                &session,
                &turn,
                1,
                ContentBlock::ToolCall {
                    call_id: "c-1".to_owned(),
                    name: "edit".to_owned(),
                    arguments: "{\"path\":\"src/main.rs\"}".to_owned(),
                    key_field: Some("path".to_owned()),
                },
            ),
        );
        assert!(matches!(
            &projection.turns[0].items[0],
            TranscriptItem::ToolCall { key_field: Some(field), .. } if field == "path"
        ));
    }

    #[test]
    fn tool_result_settles_the_matching_call() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        for block in [
            ContentBlock::ToolCall {
                call_id: "c-1".to_owned(),
                name: "run".to_owned(),
                arguments: "{}".to_owned(),
                key_field: None,
            },
            ContentBlock::ToolResult {
                call_id: "c-1".to_owned(),
                output: "ok".to_owned(),
                is_error: false,
            },
        ] {
            apply(&mut projection, &delta(&session, &turn, 1, block));
        }
        assert!(matches!(
            &projection.turns[0].items[0],
            TranscriptItem::ToolCall { result: Some(ToolOutcome { output, .. }), .. } if output == "ok"
        ));
    }

    #[test]
    fn user_message_attachments_survive_live_and_replay() {
        let blob = BlobRef {
            id: "up-0123456789abcdef".to_owned(),
            mime: "image/png".to_owned(),
            size: 3,
            sha256: "a".repeat(64),
            name: None,
        };
        let event = AdapterEvent::UserMessage {
            session: session(),
            turn: TurnId::new("t-1"),
            text: "[图片 #1]".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: vec![blob.clone()],
        };
        for replayed in [false, true] {
            let mut projection = SessionProjection::default();
            if replayed {
                projection.apply_replayed_event(&event, None);
            } else {
                apply(&mut projection, &event);
            }
            let item = projection.turns[0]
                .items
                .iter()
                .find(|item| matches!(item, TranscriptItem::User { .. }))
                .expect("user item");
            let TranscriptItem::User { attachments, .. } = item else {
                unreachable!("checked above");
            };
            assert_eq!(attachments, &vec![blob.clone()], "replayed={replayed}");
        }
    }
