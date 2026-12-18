use super::*;

    #[test]
    fn trimming_an_item_drops_its_stamp_too() {
        let mut projection = SessionProjection::new();
        let session = session();
        let turn = TurnId::new("t-1");
        apply_at(&mut projection, &started(&session, &turn), Some(0));
        apply_at(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: turn.clone(),
                text: "hi".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
            Some(0),
        );
        // 一条就把预算撑破：裁掉整轮条目时时刻表跟着走
        apply_at(
            &mut projection,
            &delta(
                &session,
                &turn,
                1,
                ContentBlock::Text {
                    text: "x".repeat(9 * 1024 * 1024),
                },
            ),
            Some(1_000),
        );
        let entry = &projection.turns[0];
        assert_eq!(entry.items.len(), entry.stamps.len());
    }

    #[test]
    fn accumulated_usage_keeps_trimmed_turns() {
        let mut projection = SessionProjection::new();
        let session = session();
        let first = TurnId::new("t-1");
        apply(&mut projection, &started(&session, &first));
        apply(
            &mut projection,
            &AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn: first.clone(),
                usage: Some(Usage {
                    input_tokens: 100,
                    cache_hit_tokens: Some(60),
                    cache_miss_tokens: Some(40),
                    output_tokens: 10,
                    cost_usd: None,
                }),
                ended_at_ms: None,
            },
        );
        // 第二条超大正文把第一条挤出条目预算；累计仍要算上被裁掉的回合
        let second = TurnId::new("t-2");
        apply(&mut projection, &started(&session, &second));
        apply(
            &mut projection,
            &delta(
                &session,
                &second,
                1,
                ContentBlock::Text {
                    text: "x".repeat(9 * 1024 * 1024),
                },
            ),
        );
        assert!(projection.turns.iter().all(|turn| turn.turn != first));
        let (usage, partial) = projection.accumulated_usage().unwrap();
        assert_eq!(usage.input_tokens, 100);
        assert_eq!(usage.cache_hit_tokens, Some(60));
        assert_eq!(usage.output_tokens, 10);
        assert!(!partial, "运行中的回合还没结算，不算缺失");
    }

    #[test]
    fn estimate_keeps_trimmed_turns_across_a_rewind() {
        let mut projection = SessionProjection::new();
        let session = session();
        let first = TurnId::new("t-1");
        apply(&mut projection, &started(&session, &first));
        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: first.clone(),
                text: "hello world".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        );
        apply(
            &mut projection,
            &AdapterEvent::TurnCompleted {
                session: session.clone(),
                turn: first.clone(),
                usage: None,
                ended_at_ms: None,
            },
        );
        // 第二条超大正文把第一条挤出条目预算；估算要留住它的量
        let second = TurnId::new("t-2");
        apply(&mut projection, &started(&session, &second));
        apply(
            &mut projection,
            &delta(
                &session,
                &second,
                1,
                ContentBlock::Text {
                    text: "x".repeat(9 * 1024 * 1024),
                },
            ),
        );
        assert!(projection.turns.iter().all(|turn| turn.turn != first));
        // 回退到第二条：它被截掉，但被裁掉的第一条仍留在会话估算里
        apply(
            &mut projection,
            &AdapterEvent::SessionRewound {
                session: session.clone(),
                at: second,
            },
        );
        let usage = projection.estimated_usage().expect("已结算回合还在");
        assert_eq!(usage.input_tokens, 3);
        assert_eq!(usage.output_tokens, 0);
    }
