use super::*;

    #[test]
    fn a_result_prompt_marks_its_turn_as_a_continuation() {
        let mut projection = SessionProjection::new();
        let session = session();
        let first = TurnId::new("t-1");
        apply(&mut projection, &started(&session, &first));
        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: first.clone(),
                text: "画个图".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        );
        apply(
            &mut projection,
            &delta(
                &session,
                &first,
                1,
                ContentBlock::Text {
                    text: "先看看".to_owned(),
                },
            ),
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

        let result = result_message([(
            "t-1:0",
            &CallResult {
                tool: "echo".to_owned(),
                status: Status::Ok,
                text: "回路是通的".to_owned(),
            },
        )]);
        let second = TurnId::new("t-2");
        apply(&mut projection, &started(&session, &second));
        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: second.clone(),
                text: result,
                delivery: PromptDelivery::FollowUp,
                attachments: Vec::new(),
            },
        );

        assert!(!projection.turns[0].rcip_continuation);
        assert!(projection.turns[1].rcip_continuation);
    }

    #[test]
    fn awaiting_survives_a_turn_start_and_clears_on_the_next_message() {
        let mut projection = SessionProjection::new();
        let session = session();
        let first = TurnId::new("t-1");
        apply(&mut projection, &started(&session, &first));
        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: first.clone(),
                text: "跑一下".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        );
        apply(
            &mut projection,
            &delta(
                &session,
                &first,
                1,
                ContentBlock::Text {
                    text: "看看\n<｜rcip_start｜>\n<｜echo_start｜>\nhi\n<｜echo_end｜>\n<｜rcip_end｜>\n"
                        .to_owned(),
                },
            ),
        );
        let reports = [HostCallResult {
            id: "t-1:0".to_owned(),
            result: CallResult {
                tool: "echo".to_owned(),
                status: Status::Ok,
                text: "ok".to_owned(),
            },
        }];
        let marked = projection.mark_awaiting(&reports);
        assert_eq!(marked.as_slice(), std::slice::from_ref(&first));
        assert!(projection.turns[0].awaiting_continuation);

        let second = TurnId::new("t-2");
        apply(&mut projection, &started(&session, &second));
        assert!(
            projection.turns[0].awaiting_continuation,
            "新回合刚开跑时还不知道它是不是回灌，落款继续压着"
        );

        apply(
            &mut projection,
            &AdapterEvent::UserMessage {
                session: session.clone(),
                turn: second,
                text: "换一版".to_owned(),
                delivery: PromptDelivery::Steer,
                attachments: Vec::new(),
            },
        );
        assert!(!projection.turns[0].awaiting_continuation);
    }
