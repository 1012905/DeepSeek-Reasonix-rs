//! `--smoke`：无头契约自检

use std::error::Error;

use tui_input::{
    ClickThreshold, InputEvent, InputRouter, KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent,
    MouseEventKind, Point, RouteContext, classify_gesture,
};
use tui_model::{
    AdapterEvent, CapabilitySet, EventNotification, PromptDelivery, RequestId, Seq, SessionId, caps,
};
use tui_protocol::{Message, decode, encode_line};
use tui_render::{Canvas, HitAction, HitMap, HitRegion, Node, Rect, Style, TextNode};
use tui_shell::{Action, AppState, Shell};
use tui_ui::Ui;

use crate::command::demo;

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let capabilities = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::CHAT_TOOLS)
        .with(caps::INTERACTION_APPROVALS)
        .with(caps::SESSIONS_LIST)
        .with(caps::SESSIONS_CREATE)
        .with(caps::SESSIONS_PARK)
        .with(caps::SESSIONS_REPLAY);
    let state = AppState::new(demo::adapter_info(), capabilities.clone());
    assert!(state.has(caps::CHAT_STREAM));
    assert!(state.resolved.issues().is_empty());

    let shell_caps = CapabilitySet::new()
        .with(caps::CHAT_STREAM)
        .with(caps::PROMPT_SEND)
        .with(caps::PROMPT_DELIVERY)
        .with(caps::SESSIONS_CREATE);
    let mut shell = Shell::new(demo::adapter_info(), shell_caps);
    let session = SessionId::new("smoke-session");
    shell.apply_event(EventNotification::session(
        Seq(1),
        AdapterEvent::SessionCreated {
            meta: tui_model::SessionMeta {
                id: session.clone(),
                title: "Smoke".to_owned(),
                cwd: None,
                status: tui_model::SessionStatus::Idle,
                updated_at_ms: 0,
                model: None,
                agent: None,
                effort: None,
                permission: None,
            },
        },
    ));
    shell.attach(&session)?;
    shell.apply_event(EventNotification::session(
        Seq(2),
        AdapterEvent::TurnStarted {
            session: session.clone(),
            turn: tui_model::TurnId::new("t-1"),
        },
    ));
    shell.apply_event(EventNotification::session(
        Seq(3),
        AdapterEvent::UserMessage {
            session: session.clone(),
            turn: tui_model::TurnId::new("t-1"),
            text: "hello".to_owned(),
            delivery: PromptDelivery::Steer,
            attachments: Vec::new(),
            skills: Vec::new(),
        },
    ));
    shell.apply_event(EventNotification::session(
        Seq(4),
        AdapterEvent::ContentDelta {
            session: session.clone(),
            turn: tui_model::TurnId::new("t-1"),
            seq: Seq(4),
            block: tui_model::ContentBlock::Text {
                text: "world".to_owned(),
            },
        },
    ));
    let projection = shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .expect("shell projection");
    assert_eq!(projection.turns[0].items.len(), 2);
    assert!(!tui_shell::action_available(
        &tui_model::ResolvedCapabilities::resolve(&CapabilitySet::new()),
        &Action::SendPrompt
    ));
    let mut ui = Ui::new();
    ui.set_system_info(tui_ui::SystemInfo {
        user: "smoke".to_owned(),
        host: "host".to_owned(),
        version: "9.9.9".to_owned(),
        ..tui_ui::SystemInfo::default()
    });
    let column = ui.focused_column();
    ui.open_chat(&session, column);
    let frame = ui.render(&shell.state, 80, 24, 0);
    let canvas_text = frame.canvas().to_text();
    assert!(canvas_text.contains("RIKKA TUI"), "{canvas_text}");

    let message = Message::request(
        RequestId::new("smoke-1"),
        "initialize",
        serde_json::json!({ "protocol": tui_protocol::ProtocolVersion::CURRENT }),
    );
    let line = encode_line(&message)?;
    assert_eq!(decode(&line)?, message);

    let mut canvas = Canvas::new(20, 3);
    canvas.put_str(0, 0, "hello 世界", Style::default());
    assert!(canvas.get(6, 0).is_some());

    let mut renderer = tui_render::Renderer::new();
    let mut tree = tui_render::Node::Stack(
        tui_render::StackNode::new(tui_render::Direction::Vertical)
            .child(
                tui_render::Constraint::Length(1),
                tui_render::Node::text("header"),
            )
            .child(
                tui_render::Constraint::Fill(1),
                tui_render::Node::styled_text("body", Style::new().bold()),
            ),
    );
    let frame = renderer.render(20, 3, &mut tree);
    assert_eq!(frame.canvas().to_text().lines().next(), Some("header"));
    assert!(frame.canvas().get(0, 1).unwrap().style.bold);

    let mut hit = HitMap::default();
    hit.push(
        HitRegion::new("smoke", Rect::new(0, 0, 4, 1))
            .action(HitAction::new(tui_shell::Action::Quit)),
    );
    assert!(hit.hit_test(1, 0).is_some());

    let gesture = classify_gesture(
        Point { x: 2, y: 1 },
        Point { x: 2, y: 1 },
        50,
        1,
        ClickThreshold::default(),
    );
    assert_eq!(gesture, tui_input::Gesture::Click);

    let mut selectable = Node::Text(TextNode::plain("select me").selectable("smoke"));
    let frame = renderer.render(20, 2, &mut selectable);
    let context = RouteContext {
        overlays: &[],
        screen: "smoke",
        editing: false,
        edit_keys: false,
        allow_hover: false,
        caret: None,
    };
    let mut router = InputRouter::<tui_shell::Action>::new(tui_shell::default_keymap());
    let effects = router.handle(
        &InputEvent::Key(KeyEvent {
            code: KeyCode::Char('r'),
            modifiers: Modifiers::ctrl(),
        }),
        &frame,
        &context,
        std::time::Instant::now(),
    );
    assert_eq!(effects, vec![tui_ui::Effect::Action(Action::OpenHistory)]);

    let now = std::time::Instant::now();
    for (kind, x) in [
        (MouseEventKind::Down(MouseButton::Left), 0),
        (MouseEventKind::Drag(MouseButton::Left), 9),
        (MouseEventKind::Up(MouseButton::Left), 9),
        (MouseEventKind::Down(MouseButton::Right), 9),
    ] {
        let effects = router.handle(
            &InputEvent::Mouse(MouseEvent {
                kind,
                x,
                y: 0,
                modifiers: Modifiers::NONE,
            }),
            &frame,
            &context,
            now,
        );
        // 选中不复制；右键那一击才写剪贴板
        let copied = effects.contains(&tui_ui::Effect::CopyText("select me".to_owned()));
        assert_eq!(copied, kind == MouseEventKind::Down(MouseButton::Right));
    }

    Ok(())
}
