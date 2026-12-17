//! 滚动、增量重建与流式

use crate::support::*;

#[test]
fn dragging_a_selection_to_the_top_scrolls_the_transcript() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 10);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 0);
    let surface = chat_id(&session, "transcript");
    let bounds = frame
        .texts()
        .surface_bounds(&surface)
        .expect("transcript text");
    // 正文顶上是页边距：拖到 y=0 才算离开选区表面
    assert!(
        bounds.y > 0,
        "the page margin must stay outside the surface"
    );
    // 空行只登记零宽区域，按钮行又被命中区压住：从底部往上挑一行真能起选区的文字
    let (x, y) = (bounds.y..bounds.bottom())
        .rev()
        .find_map(|y| {
            [bounds.x + 1, bounds.x + 4, bounds.right() / 2]
                .into_iter()
                .find_map(|x| {
                    let point = frame.texts().point_at_surface(x, y, &surface)?;
                    let region = frame.texts().region(&point.region)?;
                    if frame
                        .hits()
                        .hit_test(x, y)
                        .is_some_and(|hit| hit.z > region.z)
                    {
                        return None;
                    }
                    if frame
                        .hits()
                        .blockers()
                        .any(|blocker| blocker.z > region.z && blocker.rect.contains(x, y))
                    {
                        return None;
                    }
                    Some((x, y))
                })
        })
        .expect("selectable transcript text");

    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let now = Instant::now();
    let down = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
            x,
            y,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    ui.dispatch(&shell.state, &down);
    let drag = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::Drag(tui_input::MouseButton::Left),
            x,
            y: bounds.y.saturating_sub(1),
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        now,
    );
    assert_eq!(
        drag[0],
        Effect::SelectionDrag {
            surface: surface.clone(),
            edge: Some(DragEdge::Up),
        }
    );
    // 贴边那一刻先按当帧钉一次，内容不够滚时选区不会停在半路
    assert_eq!(drag.last(), Some(&Effect::SelectionChanged));
    ui.dispatch(&shell.state, &drag);
    assert!(
        ui.wants_frame(&shell.state, 100, 10),
        "the edge must keep the loop awake"
    );

    // 一个间隔推进一行；滚动后由 app 把端点钉在新帧的首行
    let mut after = render(&mut ui, &shell, 100, 30, 60);
    assert!(
        after.snapshot().text().contains("已离开底部"),
        "the edge did not scroll the transcript"
    );
    assert!(router.extend_drag(after.texts()));
    let top = after
        .texts()
        .regions()
        .iter()
        .filter(|region| region.surface.as_ref() == surface)
        .min_by_key(|region| region.rect.y)
        .expect("top row")
        .id
        .clone();
    assert_eq!(router.selection().focus().expect("focus").region, top);

    // 一路贴到顶：既然无处可滚，补帧必须自己停
    let mut now_ms = 60;
    let mut ticks = 0;
    while ui.wants_frame(&shell.state, 100, now_ms) {
        now_ms += 50;
        after = render(&mut ui, &shell, 100, 30, now_ms);
        router.extend_drag(after.texts());
        ticks += 1;
        assert!(ticks < 300, "the edge kept ticking after reaching the top");
    }
    assert!(ticks > 0, "the drag must advance at least one line");
    assert!(
        !ui.wants_frame(&shell.state, 100, now_ms + 50),
        "the edge must stop ticking once the transcript is at the top"
    );
}

#[test]
fn wheeling_a_transcript_that_fits_keeps_the_pill_hidden() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 34, 0).snapshot().text();
    assert!(!text.contains("已离开底部"), "{text}");

    press(
        &mut ui,
        &shell,
        Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: None,
            lines: -3,
        },
    );
    let text = render(&mut ui, &shell, 100, 34, 1).snapshot().text();
    assert!(
        !text.contains("已离开底部"),
        "one page must stay attached: {text}"
    );
}

#[test]
fn wheeling_back_onto_the_bottom_hides_the_pill() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    grow_chat(&mut shell, &session, 5, 8);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 0).snapshot().text();
    assert!(!text.contains("已离开底部"), "{text}");

    press(
        &mut ui,
        &shell,
        Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: None,
            lines: -3,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 1).snapshot().text();
    assert!(
        text.contains("已离开底部"),
        "scrolling up needs the pill: {text}"
    );

    press(
        &mut ui,
        &shell,
        Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: None,
            lines: 100,
        },
    );
    let text = render(&mut ui, &shell, 100, 30, 2).snapshot().text();
    assert!(
        !text.contains("已离开底部"),
        "the bottom clears the pill: {text}"
    );
}

#[test]
fn the_pill_is_a_button_that_returns_to_the_bottom() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 8);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 20, 0);
    for _ in 0..4 {
        press(&mut ui, &shell, Effect::Action(Action::ScrollUp));
    }

    let frame = render(&mut ui, &shell, 100, 20, 1);
    assert!(frame.snapshot().text().contains("已离开底部"));
    let pill = frame
        .hits()
        .iter()
        .find(|hit| hit.id == s1("chat-back-to-bottom"))
        .expect("pill 要有命中区");
    // 内容区右沿 = 100 - PAGE_X(2)，再让出滚动轨两列
    assert_eq!(
        pill.rect.right(),
        96,
        "pill 要摆在右边且不挡滑块: {:?}",
        pill.rect
    );

    ui.dispatch(
        &shell.state,
        &[Effect::Hover(Some(s1("chat-back-to-bottom")))],
    );
    let hovered = render(&mut ui, &shell, 100, 20, 2);
    assert_eq!(
        row_bg(&hovered, &s1("chat-back-to-bottom")),
        Some(Theme::default().hover),
        "悬停 pill 要铺底色"
    );

    press(
        &mut ui,
        &shell,
        Effect::Hit {
            id: s1("chat-back-to-bottom"),
            action: pill.action.clone(),
            count: 1,
        },
    );
    let text = render(&mut ui, &shell, 100, 20, 3).snapshot().text();
    assert!(!text.contains("已离开底部"), "点 pill 要回到底部: {text}");
}

#[test]
fn incremental_rebuild_matches_a_fresh_build() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let before = render(&mut ui, &shell, 120, 32, 0);
    assert!(before.snapshot().text().contains("先定"));

    let mut seq = 200;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: TurnId::new("t-1"),
            seq: Seq(201),
            block: ContentBlock::Text {
                text: "\n\n增量追加的一段。".to_owned(),
            },
        },
    );

    let reused = render(&mut ui, &shell, 120, 32, 1_000).snapshot().text();
    let fresh = render(&mut chat_ui(&shell), &shell, 120, 32, 1_000)
        .snapshot()
        .text();
    assert_eq!(reused, fresh);
    assert!(reused.contains("增量追加的一段。"), "{reused}");
}

#[test]
fn a_throttled_stream_rebuild_asks_for_the_next_frame() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    assert!(!ui.wants_frame(&shell.state, 100, 1_001));

    // 同一段的后续 delta 只改字节数，不是结构变化，会被 50 ms 节流挡住
    let turn = TurnId::new("t-1");
    shell.apply_event(EventNotification::session(
        Seq(100),
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn,
            seq: Seq(100),
            block: ContentBlock::Text {
                text: "，追加".to_owned(),
            },
        },
    ));
    assert!(
        !ui.wants_frame(&shell.state, 100, 1_010),
        "still inside the window"
    );
    assert!(
        ui.wants_frame(&shell.state, 100, 1_050),
        "the due frame is missing"
    );

    let text = render(&mut ui, &shell, 100, 30, 1_050).snapshot().text();
    assert!(
        text.contains("，追加"),
        "deferred rebuild never ran: {text}"
    );
    assert!(!ui.wants_frame(&shell.state, 100, 1_050));
}

#[test]
fn leaving_chat_stops_session_driven_frames() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    assert!(!ui.wants_frame(&shell.state, 100, 1_001));

    ui.show(Screen::Help);
    render(&mut ui, &shell, 100, 30, 1_050);
    // working 秒数跳变与过期的 rows_key 都不该把非对话屏钉在 60 fps
    assert!(!ui.wants_frame(&shell.state, 100, 5_000));
    shell.apply_event(EventNotification::session(
        Seq(200),
        AdapterEvent::ContentDelta {
            session,
            turn: TurnId::new("t-1"),
            seq: Seq(200),
            block: ContentBlock::Text {
                text: "，追加".to_owned(),
            },
        },
    ));
    assert!(!ui.wants_frame(&shell.state, 100, 6_000));

    // 通知跨屏，过期时仍要补一帧来清除
    ui.toast("提示");
    render(&mut ui, &shell, 100, 30, 6_000);
    assert!(ui.wants_frame(&shell.state, 100, 9_000));
    render(&mut ui, &shell, 100, 30, 9_000);
    assert!(!ui.wants_frame(&shell.state, 100, 9_000));

    ui.open_chat(&SessionId::new("s-1"), ui.focused_column());
    assert!(ui.wants_frame(&shell.state, 100, 9_000));
}

#[test]
fn working_indicator_advances_once_per_spinner_period() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    let first = working_row(&render(&mut ui, &shell, 100, 30, 1_000));
    assert!(first.trim_start().starts_with('⠋'), "{first}");

    assert!(!ui.wants_frame(&shell.state, 100, 1_050), "一帧内不该补帧");
    assert!(ui.wants_frame(&shell.state, 100, 1_100), "相位变了要补帧");
    let second = working_row(&render(&mut ui, &shell, 100, 30, 1_100));
    assert!(second.trim_start().starts_with('⠙'), "{second}");
    assert!(!ui.wants_frame(&shell.state, 100, 1_199));
}

#[test]
fn hidden_working_indicator_does_not_ask_for_frames() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 20, 1_000).snapshot().text();
    assert!(!text.contains("少女祈愿中"), "矮屏要让位: {text}");
    assert!(
        !ui.wants_frame(&shell.state, 100, 1_100),
        "画不出来的运行指示不该补帧"
    );
}

fn working_row(frame: &Frame) -> String {
    frame
        .snapshot()
        .rows
        .iter()
        .map(|row| row.text.clone())
        .find(|row| row.contains("少女祈愿中"))
        .expect("运行指示行")
}

/// 滚轮只归指针压着的那一块：单行草稿滚不动，正文也不许跟着走
#[test]
fn wheeling_over_a_single_line_draft_keeps_the_transcript_still() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 8);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 20, 0);
    let before = frame.snapshot().text();
    let draft = frame
        .texts()
        .region(&s1("draft"))
        .expect("draft region")
        .rect;
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: false,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind: tui_input::MouseEventKind::ScrollUp,
            x: draft.x.saturating_add(1),
            y: draft.y,
            modifiers: Modifiers::NONE,
        }),
        &frame,
        &context,
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);
    assert_eq!(ui.draft_text(&session), Some(""), "the draft must not move");
    let after = render(&mut ui, &shell, 100, 20, 2).snapshot().text();
    assert_eq!(
        after, before,
        "a wheel over the card must not scroll the transcript"
    );
}

/// 长对话：每回合两段，末段带回合号，贴底时只有最后一回合的末段可见
pub(crate) fn seed_long_chat(shell: &mut Shell, session: &SessionId, turns: usize) {
    let mut seq = 900;
    for index in 0..turns {
        let turn = TurnId::new(format!("t-long-{index}"));
        apply(
            shell,
            &mut seq,
            AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
        );
        let next = Seq(seq + 1);
        apply(
            shell,
            &mut seq,
            AdapterEvent::ContentDelta {
                session: session.clone(),
                turn: turn.clone(),
                seq: next,
                block: ContentBlock::Text {
                    text: format!(
                        "区块 {index}

末段 {index}"
                    ),
                },
            },
        );
        apply(
            shell,
            &mut seq,
            AdapterEvent::TurnCompleted {
                ended_at_ms: None,
                session: session.clone(),
                turn,
                usage: None,
            },
        );
    }
}

pub(crate) fn transcript_text(ui: &mut Ui, shell: &Shell, now_ms: u64) -> String {
    render(ui, shell, 100, 20, now_ms).snapshot().text()
}

#[test]
fn a_stuck_transcript_keeps_its_last_rows_across_redraws() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 8);
    let mut ui = chat_ui(&shell);
    let first = transcript_text(&mut ui, &shell, 0);
    assert!(
        first.contains("末段 7"),
        "the newest row is cut off:
{first}"
    );
    let second = transcript_text(&mut ui, &shell, 1);
    assert_eq!(first, second, "a stuck transcript must not move by itself");
}

/// 上滚后新内容到达：视图停在原处，不被流式追加拖着走
#[test]
fn streaming_does_not_move_a_detached_transcript() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 8);
    let mut ui = chat_ui(&shell);
    transcript_text(&mut ui, &shell, 0);
    for _ in 0..4 {
        press(&mut ui, &shell, Effect::Action(Action::ScrollUp));
    }
    let before: Vec<String> = {
        let frame = render(&mut ui, &shell, 100, 20, 1);
        (1..12)
            .map(|y| frame.snapshot().row(y).unwrap_or("").to_owned())
            .collect()
    };
    let turn = TurnId::new("t-stream");
    let mut seq = 960;
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: turn.clone(),
        },
    );
    let next = Seq(seq + 1);
    apply(
        &mut shell,
        &mut seq,
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn,
            seq: next,
            block: ContentBlock::Text {
                text: "新回合

仍在到达"
                    .to_owned(),
            },
        },
    );
    let after: Vec<String> = {
        let frame = render(&mut ui, &shell, 100, 20, 2);
        (1..12)
            .map(|y| frame.snapshot().row(y).unwrap_or("").to_owned())
            .collect()
    };
    assert_eq!(before, after, "streaming must not shift a detached view");
}

#[test]
fn scrolling_up_and_back_returns_to_the_same_bottom_frame() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 8);
    let mut ui = chat_ui(&shell);
    let bottom = transcript_text(&mut ui, &shell, 0);
    for _ in 0..5 {
        press(&mut ui, &shell, Effect::Action(Action::ScrollUp));
    }
    let up = transcript_text(&mut ui, &shell, 1);
    assert_ne!(up, bottom, "wheel up must move the transcript");
    assert!(
        !up.contains("末段 7"),
        "the newest row must scroll away:
{up}"
    );
    for _ in 0..5 {
        press(&mut ui, &shell, Effect::Action(Action::ScrollDown));
    }
    assert_eq!(transcript_text(&mut ui, &shell, 2), bottom);
}
