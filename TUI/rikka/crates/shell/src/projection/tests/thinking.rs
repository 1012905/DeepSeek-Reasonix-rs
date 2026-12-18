use super::*;

    #[test]
    fn thinking_deltas_merge_by_segment_and_close_with_timing() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        for (seq, text) in [(1, "a"), (2, "b")] {
            apply(
                &mut projection,
                &delta(&session, &turn, seq, thinking("seg-1", text, None)),
            );
        }
        assert!(matches!(
            &projection.turns[0].items[0],
            TranscriptItem::Thinking { text, segment, elapsed_ms: None }
                if text == "ab" && segment == "seg-1"
        ));

        apply(
            &mut projection,
            &delta(&session, &turn, 3, thinking("seg-1", "", Some(5_000))),
        );
        assert_eq!(projection.turns[0].items.len(), 1, "收尾帧并进同一段");
        assert!(matches!(
            &projection.turns[0].items[0],
            TranscriptItem::Thinking { text, elapsed_ms: Some(5_000), .. } if text == "ab"
        ));

        apply(
            &mut projection,
            &delta(&session, &turn, 4, thinking("seg-1", "", Some(9_000))),
        );
        assert_eq!(projection.turns[0].items.len(), 1, "重复收尾帧幂等");
        assert!(matches!(
            &projection.turns[0].items[0],
            TranscriptItem::Thinking {
                elapsed_ms: Some(5_000),
                ..
            }
        ));
    }

    #[test]
    fn a_new_segment_starts_a_new_block() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &delta(&session, &turn, 1, thinking("seg-1", "a", None)),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 2, thinking("seg-1", "", Some(5_000))),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 3, thinking("seg-2", "c", None)),
        );
        let items = &projection.turns[0].items;
        assert_eq!(items.len(), 2);
        assert!(matches!(
            &items[1],
            TranscriptItem::Thinking { text, segment, elapsed_ms: None }
                if text == "c" && segment == "seg-2"
        ));
    }

    #[test]
    fn empty_thinking_frame_without_timing_is_dropped() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &delta(&session, &turn, 1, thinking("seg-1", "", None)),
        );
        assert!(projection.turns.is_empty());
    }

    /// 截图里的双思考块：正文夹在 delta 与收尾帧之间，耗时仍要回到原块
    #[test]
    fn closing_frame_after_reply_settles_the_open_thinking_block() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &delta(&session, &turn, 1, thinking("seg-1", "a", None)),
        );
        apply(
            &mut projection,
            &delta(
                &session,
                &turn,
                2,
                ContentBlock::Text {
                    text: "reply".to_owned(),
                },
            ),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 3, thinking("seg-1", "", Some(8_000))),
        );
        let items = &projection.turns[0].items;
        assert_eq!(items.len(), 2, "收尾帧不该另起一个思考块: {items:#?}");
        assert!(matches!(
            &items[0],
            TranscriptItem::Thinking { text, segment, elapsed_ms: Some(8_000) }
                if text == "a" && segment == "seg-1"
        ));
    }

    /// 中途附着时推理可能只在 `message` 里到：正文已经画出来，思考仍要落在它前面
    #[test]
    fn thinking_that_arrives_after_the_reply_still_starts_the_response() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(&mut projection, &started(&session, &turn));
        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hi".to_owned(),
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
                    text: "reply".to_owned(),
                },
            ),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 2, thinking("seg-1", "think", Some(1_100))),
        );
        let entry = &projection.turns[0];
        assert_eq!(entry.items.len(), 3);
        assert!(matches!(&entry.items[0], TranscriptItem::User { .. }));
        assert!(matches!(
            &entry.items[1],
            TranscriptItem::Thinking { text, segment, elapsed_ms: Some(1_100) }
                if text == "think" && segment == "seg-1"
        ));
        assert!(matches!(&entry.items[2], TranscriptItem::Text { text } if text == "reply"));
        assert_eq!(
            entry.stamps.len(),
            entry.items.len(),
            "插入后时间戳仍一一对齐"
        );
    }

    /// 工具轮之后的迟到思考只回到本次响应开头，不跑到上一轮正文前
    #[test]
    fn late_thinking_starts_the_current_response_after_a_tool_round() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(&mut projection, &started(&session, &turn));
        for (seq, block) in [
            (1, thinking("seg-1", "first thought", None)),
            (
                2,
                ContentBlock::Text {
                    text: "first reply".to_owned(),
                },
            ),
            (
                3,
                ContentBlock::ToolCall {
                    call_id: "c-1".to_owned(),
                    name: "run".to_owned(),
                    arguments: "{}".to_owned(),
                    key_field: None,
                },
            ),
            (
                4,
                ContentBlock::ToolResult {
                    call_id: "c-1".to_owned(),
                    output: "ok".to_owned(),
                    is_error: false,
                },
            ),
            (
                5,
                ContentBlock::Text {
                    text: "second reply".to_owned(),
                },
            ),
        ] {
            apply(&mut projection, &delta(&session, &turn, seq, block));
        }
        apply(
            &mut projection,
            &delta(
                &session,
                &turn,
                6,
                thinking("seg-2", "second thought", Some(900)),
            ),
        );
        let items = &projection.turns[0].items;
        assert_eq!(items.len(), 5);
        assert!(
            matches!(&items[0], TranscriptItem::Thinking { segment, .. } if segment == "seg-1")
        );
        assert!(matches!(&items[1], TranscriptItem::Text { .. }));
        assert!(matches!(&items[2], TranscriptItem::ToolCall { .. }));
        assert!(
            matches!(&items[3], TranscriptItem::Thinking { segment, .. } if segment == "seg-2")
        );
        assert!(matches!(&items[4], TranscriptItem::Text { text } if text == "second reply"));
    }

    /// 适配器重复发整段文本时，收尾帧用完整文本校准，不把增量再追加一遍
    #[test]
    fn closing_frame_calibrates_text_without_duplicating_it() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &delta(&session, &turn, 1, thinking("seg-1", "a", None)),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 2, thinking("seg-1", "b", None)),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 3, thinking("seg-1", "ab", Some(8_000))),
        );
        assert!(matches!(
            &projection.turns[0].items[0],
            TranscriptItem::Thinking { text, elapsed_ms: Some(8_000), .. } if text == "ab"
        ));

        apply(
            &mut projection,
            &delta(&session, &turn, 4, thinking("seg-2", "x", None)),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 5, thinking("seg-2", "xyz", Some(1_000))),
        );
        let items = &projection.turns[0].items;
        assert!(matches!(
            &items[1],
            TranscriptItem::Thinking { text, elapsed_ms: Some(1_000), .. } if text == "xyz"
        ));
        assert_eq!(
            projection.bytes,
            items.iter().map(item_cost).sum::<usize>(),
            "替换文本后字节计数要跟上"
        );
    }

    /// 多段推理里收尾帧乱序、中间夹工具条目，都要各自归段
    #[test]
    fn segments_interleaved_with_tools_keep_their_own_timing() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply(
            &mut projection,
            &delta(&session, &turn, 1, thinking("seg-1", "a", None)),
        );
        apply(
            &mut projection,
            &delta(
                &session,
                &turn,
                2,
                ContentBlock::ToolCall {
                    call_id: "c-1".to_owned(),
                    name: "run".to_owned(),
                    arguments: "{}".to_owned(),
                    key_field: None,
                },
            ),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 3, thinking("seg-2", "b", None)),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 4, thinking("seg-1", "", Some(8_000))),
        );
        apply(
            &mut projection,
            &delta(&session, &turn, 5, thinking("seg-2", "", Some(3_000))),
        );
        let items = &projection.turns[0].items;
        assert_eq!(items.len(), 3);
        assert!(matches!(
            &items[0],
            TranscriptItem::Thinking { segment, elapsed_ms: Some(8_000), .. } if segment == "seg-1"
        ));
        assert!(matches!(
            &items[2],
            TranscriptItem::Thinking { segment, elapsed_ms: Some(3_000), .. } if segment == "seg-2"
        ));
    }
