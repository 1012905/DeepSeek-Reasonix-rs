//! 请求面板：底部问答、页切换、多选、自定义与校验

use crate::support::*;
use tui_render::HitRegion;

const APPROVAL: &str = "运行 cargo test？";

fn hit_of(frame: &Frame, id: &str) -> HitRegion {
    frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .cloned()
        .unwrap_or_else(|| panic!("missing hit {id}"))
}

fn click(ui: &mut Ui, shell: &Shell, id: &str) -> Vec<UiAction> {
    press(
        ui,
        shell,
        Effect::Hit {
            id: id.to_owned(),
            action: None,
            count: 1,
        },
    )
}

fn key(code: KeyCode) -> Effect {
    Effect::Key(KeyEvent {
        code,
        modifiers: Modifiers::NONE,
    })
}

fn ctrl_key(code: KeyCode) -> Effect {
    Effect::Key(KeyEvent {
        code,
        modifiers: Modifiers::ctrl(),
    })
}

/// 找包含 `needle` 的行，返回该行起点右移 `offset` 列后的格子
fn cell_of(text: &str, needle: &str, offset: u16) -> (u16, u16) {
    for (y, line) in text.lines().enumerate() {
        if let Some(byte) = line.find(needle) {
            let x = u16::try_from(UnicodeWidthStr::width(&line[..byte])).unwrap() + offset;
            return (x, u16::try_from(y).unwrap());
        }
    }
    panic!("row missing: {needle}\n{text}");
}

fn choice_request(options: &[(&str, &str)]) -> UiRequest {
    UiRequest {
        id: RequestId::new("r-1"),
        kind: RequestKind::Approval,
        title: APPROVAL.to_owned(),
        body: "只读检查".to_owned(),
        options: options
            .iter()
            .map(|(id, label)| UiOption {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
                description: None,
                destructive: false,
            })
            .collect(),
        custom: false,
        fields: Vec::new(),
        expires_at_ms: None,
    }
}

/// 同一 id 重发要用更大的序号，否则前端按回放去重丢掉
fn reissue(shell: &mut Shell, session: &SessionId, request: UiRequest, seq: u64) {
    let mut seq = seq;
    apply(
        shell,
        &mut seq,
        AdapterEvent::Request {
            session: session.clone(),
            request,
        },
    );
}

fn bool_field(id: &str, label: &str) -> UiField {
    UiField {
        id: id.to_owned(),
        label: label.to_owned(),
        kind: UiFieldKind::Bool,
        required: true,
        default: Some(serde_json::json!(false)),
        options: Vec::new(),
        placeholder: None,
        max_len: None,
        multiple: false,
        custom: false,
        description: None,
    }
}

fn select_field(
    id: &str,
    label: &str,
    default: &str,
    multiple: bool,
    custom: bool,
    options: &[(&str, &str)],
) -> UiField {
    UiField {
        id: id.to_owned(),
        label: label.to_owned(),
        kind: UiFieldKind::Select,
        required: true,
        default: Some(serde_json::json!(default)),
        options: options
            .iter()
            .map(|(id, label)| UiOption {
                id: (*id).to_owned(),
                label: (*label).to_owned(),
                description: None,
                destructive: false,
            })
            .collect(),
        placeholder: None,
        max_len: None,
        multiple,
        custom,
        description: None,
    }
}

#[test]
fn the_panel_wears_the_shared_window_frame() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    let top = text
        .lines()
        .find(|row| row.contains('╭'))
        .unwrap_or_else(|| panic!("missing top frame\n{text}"));
    assert!(
        top.trim_start().starts_with("╭─ 请求 "),
        "标题要在上边框:\n{top}"
    );
    assert!(top.ends_with('╮'), "上边框没封口:\n{top}");
    let bottom = text
        .lines()
        .find(|row| row.contains('╯'))
        .unwrap_or_else(|| panic!("missing bottom frame\n{text}"));
    assert!(
        bottom.trim_start().starts_with('╰') && bottom.ends_with('╯'),
        "下边框没封口:\n{bottom}"
    );
}

#[test]
fn the_approval_panel_sits_on_the_content_bottom_and_answers() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains(APPROVAL), "{text}");
    assert!(text.contains("只读检查"), "{text}");
    assert!(text.contains("1. 允许"), "{text}");
    assert!(text.contains("esc 拒绝"), "{text}");
    // 底边是外框最后一行：内容区 y=1、高 28，按钮在框内倒数第二行
    let submit = hit_of(&frame, &s1("request:submit"));
    assert_eq!(submit.rect.y, 27, "底栏要在外框之内\n{text}");
    let bottom = text.lines().nth(28).expect("row 28");
    assert!(
        bottom.trim().ends_with('╯'),
        "外框底边要贴内容区末行\n{text}"
    );
    // 命中 id 全部带会话前缀
    assert!(
        frame
            .hits()
            .iter()
            .filter(|hit| hit.id.contains("request:"))
            .all(|hit| hit.id.starts_with(&ns(&session))),
        "面板命中 id 必须带会话前缀"
    );
    // 画出来的行就点得到
    for (label, expected) in [
        ("1. 允许", s1("request:option:0")),
        ("2. 拒绝", s1("request:option:1")),
    ] {
        let row = text
            .lines()
            .position(|line| line.contains(label))
            .unwrap_or_else(|| panic!("`{label}` missing\n{text}")) as u16;
        let x = hit_of(&frame, &expected).rect.x;
        let hit = frame
            .hits()
            .hit_test(x, row)
            .unwrap_or_else(|| panic!("row {row} is not hittable"));
        assert_eq!(hit.id, expected, "row {row}");
    }

    // 单选点中即提交
    let outcome = click(&mut ui, &shell, &s1("request:option:1"));
    assert!(
        matches!(
            outcome.as_slice(),
            [UiAction::Respond { value, .. }] if value == &serde_json::json!("deny")
        ),
        "{outcome:?}"
    );
    shell
        .respond(&session, &RequestId::new("r-1"), serde_json::json!("deny"))
        .expect("respond");
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(!text.contains("esc 拒绝"), "面板该收起: {text}");
}

#[test]
fn a_request_without_its_capability_leaves_the_draft_alone() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(!text.contains(APPROVAL), "{text}");
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    assert_eq!(ui.draft_text(&session), Some("x"));
}

#[test]
fn form_pages_switch_with_tabs_and_submit_every_field() {
    let request = simple_form(vec![
        text_field("name", "名称", ""),
        bool_field("confirm", "确认"),
        select_field(
            "mode",
            "模式",
            "fast",
            false,
            false,
            &[("fast", "快速"), ("careful", "谨慎")],
        ),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    for tab in ["名称", "确认", "模式"] {
        assert!(text.contains(tab), "tab `{tab}` missing: {text}");
    }
    assert!(text.contains("Tab 切换"), "{text}");

    for ch in ['a', 'b', 'c'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("abc"), "{text}");

    press(&mut ui, &shell, key(KeyCode::Tab));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("[ ] 确认"), "bool page: {text}");
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("[x] 确认"), "bool toggle: {text}");

    press(&mut ui, &shell, key(KeyCode::Tab));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("快速 ✓"), "select page: {text}");
    press(&mut ui, &shell, key(KeyCode::Down));
    let actions = press(&mut ui, &shell, key(KeyCode::Char(' ')));
    assert!(actions.is_empty(), "空格只选中，不提交: {actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("谨慎 ✓"), "{text}");

    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["name"], serde_json::json!("abc"));
    assert_eq!(value["confirm"], serde_json::json!(true));
    assert_eq!(value["mode"], serde_json::json!("careful"));
}

#[test]
fn a_tab_click_switches_the_page() {
    let request = simple_form(vec![
        text_field("name", "名称", "hi"),
        text_field("alias", "别名", "world"),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    click(&mut ui, &shell, &s1("request:tab:1"));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("world"), "second page value: {text}");
}

#[test]
fn clicking_the_custom_row_opens_the_editor_without_answering() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let actions = click(&mut ui, &shell, &s1("request:option:2"));
    assert!(actions.is_empty(), "点自定义行只进编辑: {actions:?}");
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. x"), "{text}");
}

#[test]
fn the_custom_row_closes_the_list_without_a_pencil_and_underlines_when_idle() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    let (x, y) = cell_of(&text, "自定义回答", 0);
    let style = frame.snapshot().style_at(x, y).expect("custom cell");
    assert!(style.underline, "未聚焦的自定义行要带下划线:\n{text}");

    // 光标移进自定义行：选中底色接手，下划线撤掉
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Down));
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    let (x, y) = cell_of(&text, "自定义回答", 0);
    let style = frame.snapshot().style_at(x, y).expect("custom cell");
    assert!(!style.underline, "聚焦后不该再带下划线:\n{text}");
    let row_bg = style.bg;
    let (x, y) = cell_of(&text, "允许", 0);
    let option_bg = frame.snapshot().style_at(x, y).and_then(|style| style.bg);
    assert_ne!(row_bg, option_bg, "选中块要离开选项行:\n{text}");
}

#[test]
fn a_two_digit_list_widens_the_number_column() {
    let labels = ["一", "二", "三", "四", "五", "六", "七", "八", "九"];
    let mut request = choice_request(&labels.map(|label| (label, label)));
    request.custom = true;
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 40, 1_000).snapshot().text();
    assert!(text.contains(" 9. 九"), "{text}");
    assert!(text.contains("10. 自定义回答"), "{text}");
}

#[test]
fn a_multiple_select_toggles_ids_and_appends_custom_text() {
    let request = simple_form(vec![select_field(
        "langs",
        "语言",
        "",
        true,
        true,
        &[("rust", "Rust"), ("go", "Go")],
    )]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("[ ] Rust"), "{text}");
    assert!(text.contains("多选"), "{text}");
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("[x] Rust"), "{text}");
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("[x] Go"), "{text}");

    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Enter));
    for ch in ['x', 'y'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["langs"], serde_json::json!(["rust", "go", "xy"]));
}

#[test]
fn a_custom_single_select_takes_free_text_from_the_custom_row() {
    let request = simple_form(vec![select_field(
        "flavor",
        "口味",
        "mild",
        false,
        true,
        &[("mild", "清淡"), ("spicy", "微辣")],
    )]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("清淡 ✓"), "{text}");
    assert!(text.contains("自定义回答"), "{text}");

    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Enter));
    for ch in ['x', 'y'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let outcome = press(&mut ui, &shell, Effect::Action(Action::Confirm));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["flavor"], serde_json::json!("xy"));
}

#[test]
fn validation_failure_keeps_the_panel_and_jumps_to_the_missing_field() {
    let request = simple_form(vec![
        text_field("name", "名称", ""),
        text_field("tail", "尾项", "ok"),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, key(KeyCode::Tab));
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    assert!(
        !outcome
            .iter()
            .any(|action| matches!(action, UiAction::Respond { .. })),
        "{outcome:?}"
    );
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("⚠ 请先填写必填字段"), "{text}");

    type_key(&mut ui, &shell, KeyCode::Char('x'));
    press(&mut ui, &shell, key(KeyCode::Enter));
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["name"], serde_json::json!("x"));
    assert_eq!(value["tail"], serde_json::json!("ok"));
}

#[test]
fn the_panel_counts_down_and_marks_itself_expired() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    let mut request = approval_request();
    request.expires_at_ms = Some(5_000);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("剩余 4s"), "countdown missing: {text}");
    let text = render(&mut ui, &shell, 100, 30, 4_000).snapshot().text();
    assert!(text.contains("剩余 1s"), "countdown did not tick: {text}");
    let text = render(&mut ui, &shell, 100, 30, 5_000).snapshot().text();
    assert!(text.contains("已过期"), "expiry not shown: {text}");
}

#[test]
fn a_multiline_text_page_takes_at_most_three_rows() {
    let request = simple_form(vec![
        text_field("name", "名称", "hi"),
        multiline_field("note", "备注", "1\n2\n3\n4\n5\n6"),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let first = render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, key(KeyCode::Tab));
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let header_row = |frame: &Frame| {
        frame
            .snapshot()
            .text()
            .lines()
            .position(|line| line.contains("╭─ 请求"))
            .expect("panel header")
    };
    assert_eq!(
        header_row(&first) - header_row(&frame),
        2,
        "多行字段最多占三行\n{}",
        frame.snapshot().text()
    );
    let text = frame.snapshot().text();
    for line in ["4", "5", "6"] {
        assert!(
            text.lines()
                .filter_map(|row| row.split('│').nth(1))
                .any(|body| body.trim() == line),
            "caret 停在末行的三行窗口里: {text}"
        );
    }
}

#[test]
fn a_text_page_respects_max_len() {
    let mut field = text_field("name", "名称", "");
    field.max_len = Some(4);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, simple_form(vec![field]));
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    for ch in "abcdef".chars() {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["name"], serde_json::json!("abcd"));
}

#[test]
fn a_short_terminal_keeps_the_footer_and_the_options() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 20, 10, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("↵ 确认"), "footer must survive: {text}");
    for (prefix, expected) in [
        ("1. 允许", s1("request:option:0")),
        ("2. 拒绝", s1("request:option:1")),
    ] {
        let rect = hit_of(&frame, &expected).rect;
        let line = text
            .lines()
            .nth(usize::from(rect.y))
            .unwrap_or_else(|| panic!("row {} missing\n{text}", rect.y));
        assert!(line.contains(prefix), "`{prefix}` missing\n{text}");
        let hit = frame
            .hits()
            .hit_test(rect.x, rect.y)
            .unwrap_or_else(|| panic!("row {} is not hittable", rect.y));
        assert_eq!(hit.id, expected, "row {}", rect.y);
    }
    let submit = hit_of(&frame, &s1("request:submit"));
    assert_eq!(submit.rect.y, 7, "按钮在框内、底边是 8\n{text}");
    let bottom = text.lines().nth(8).expect("row 8");
    assert!(
        bottom.trim().ends_with('╯'),
        "外框底边要贴内容区末行\n{text}"
    );
}

#[test]
fn the_draft_is_hidden_but_preserved_while_the_panel_is_open() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    ui.dispatch(&shell.state, &[paste("hello")]);
    open_request(&mut shell, &session, approval_request());
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(!text.contains("❯ hello"), "draft must hide: {text}");
    assert!(
        frame.texts().region(&s1("draft")).is_none(),
        "draft region must not register"
    );
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    assert_eq!(ui.draft_text(&session), Some("hello"), "草稿不收字");

    shell
        .dismiss(&session, &RequestId::new("r-1"))
        .expect("dismiss");
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(text.contains("❯ hello"), "draft must come back: {text}");
}

#[test]
fn escape_dismisses_without_validation() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(
        &mut shell,
        &session,
        simple_form(vec![text_field("name", "名称", "")]),
    );
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let outcome = press(&mut ui, &shell, key(KeyCode::Esc));
    assert!(
        matches!(
            outcome.as_slice(),
            [UiAction::Dismiss { request, .. }] if request == &RequestId::new("f-1")
        ),
        "{outcome:?}"
    );
    shell
        .dismiss(&session, &RequestId::new("f-1"))
        .expect("dismiss");
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(!text.contains("esc 取消"), "面板该收起: {text}");
}

#[test]
fn ctrl_c_clears_the_focused_field_and_keeps_the_panel() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(
        &mut shell,
        &session,
        simple_form(vec![text_field("name", "名称", "hello")]),
    );
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(!text.contains("❯ hello"), "字段该清空: {text}");
    assert!(text.contains("补全信息"), "面板该留着: {text}");
    assert!(
        !text.contains("再次按下Ctrl+C关闭界面"),
        "清空不该进关屏确认: {text}"
    );
}

#[test]
fn ctrl_c_without_text_falls_through_to_the_close_confirmation() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    let mut request = approval_request();
    request.custom = false;
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);

    // 面板没有可清的字：不吞键，弹对话屏的二次确认
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("再次按下Ctrl+C关闭界面"), "{text}");
    assert!(text.contains(APPROVAL), "面板该留着: {text}");

    // 窗口内第二下才关屏
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(
        matches!(
            actions.as_slice(),
            [UiAction::Detach { .. }, UiAction::Quit]
        ),
        "{actions:?}"
    );
}

#[test]
fn ctrl_c_leaves_the_hidden_draft_alone() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    ui.dispatch(&shell.state, &[paste("draft text")]);
    let mut request = approval_request();
    request.custom = false;
    open_request(&mut shell, &session, request);
    render(&mut ui, &shell, 100, 30, 1_000);

    // 面板没有可清的字：Ctrl+C 只进关屏确认，不碰被遮住的草稿
    press(&mut ui, &shell, Effect::ControlC);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(!text.contains("draft text"), "面板在时草稿该藏着: {text}");
    press(&mut ui, &shell, key(KeyCode::Esc));
    shell
        .dismiss(&session, &RequestId::new("r-1"))
        .expect("dismiss");
    let text = render(&mut ui, &shell, 100, 30, 2_000).snapshot().text();
    assert!(
        text.contains("draft text"),
        "草稿不该被 Ctrl+C 清掉: {text}"
    );
}

#[test]
fn a_new_request_disarms_a_pending_close_confirmation() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, Effect::ControlC);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("再次按下Ctrl+C关闭界面"), "{text}");

    // 请求在确认窗口内到达：关屏计时作废，Ctrl+C 先归面板
    let mut request = approval_request();
    request.custom = false;
    open_request(&mut shell, &session, request);
    render(&mut ui, &shell, 100, 30, 1_000);
    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "新请求该重新计时: {actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains(APPROVAL), "面板该留着: {text}");
}

#[test]
fn ctrl_c_clears_the_custom_answer_then_falls_through() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    // 光标移到自定义行，回车进入编辑
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Enter));
    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. x"), "{text}");

    let actions = press(&mut ui, &shell, Effect::ControlC);
    assert!(actions.is_empty(), "{actions:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. 自定义回答"), "自定义行该清空: {text}");
    assert!(text.contains(APPROVAL), "面板该留着: {text}");
    assert!(
        !text.contains("再次按下Ctrl+C关闭界面"),
        "清空不该进关屏确认: {text}"
    );
}

#[test]
fn typing_a_digit_without_custom_does_not_pick_an_option() {
    let mut request = approval_request();
    request.custom = false;
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let outcome = type_key(&mut ui, &shell, KeyCode::Char('1'));
    assert!(outcome.is_empty(), "数字不能直选选项: {outcome:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("1. 允许"), "{text}");
    assert!(!text.contains('✓'), "未答前不能出现勾: {text}");
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    assert!(
        matches!(
            outcome.as_slice(),
            [UiAction::Respond { value, .. }] if value == &serde_json::json!("allow")
        ),
        "{outcome:?}"
    );
}

#[test]
fn typing_a_character_auto_focuses_the_custom_input_without_switching_pages() {
    let request = simple_form(vec![
        select_field(
            "one",
            "单选",
            "mild",
            false,
            true,
            &[("mild", "清淡"), ("spicy", "微辣")],
        ),
        select_field(
            "two",
            "第二个",
            "a",
            false,
            false,
            &[("a", "甲"), ("b", "乙")],
        ),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("清淡 ✓"), "{text}");

    // 光标还在选项上，直接打字符：自动进自定义输入框，不直选、不换题
    let outcome = type_key(&mut ui, &shell, KeyCode::Char('1'));
    assert!(outcome.is_empty(), "输入字符不能提交或切页: {outcome:?}");
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. 1"), "字符要落进自定义输入框: {text}");
    assert!(!text.contains("甲"), "不能跳到下一题: {text}");
    assert!(
        !text.contains("清淡 ✓") && !text.contains("微辣 ✓"),
        "编辑中不画勾、旧选项也要取消: {text}"
    );

    type_key(&mut ui, &shell, KeyCode::Char('x'));
    press(&mut ui, &shell, key(KeyCode::Esc));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. 自定义回答 ✓  1x"), "{text}");
}

#[test]
fn enter_selects_the_highlighted_single_option() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    assert!(
        matches!(
            outcome.as_slice(),
            [UiAction::Respond { value, .. }] if value == &serde_json::json!("allow")
        ),
        "回车要选中光标那一项: {outcome:?}"
    );
}

#[test]
fn ctrl_p_and_n_move_the_choice_cursor() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, ctrl_key(KeyCode::Char('n')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("2. 拒绝"), "{text}");
    press(&mut ui, &shell, Effect::Action(Action::OpenContextPanel));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("1. 允许"), "{text}");
    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    assert!(
        matches!(
            outcome.as_slice(),
            [UiAction::Respond { value, .. }] if value == &serde_json::json!("allow")
        ),
        "{outcome:?}"
    );
}

#[test]
fn ctrl_enter_submits_from_any_page_and_jumps_to_the_missing_field() {
    let request = simple_form(vec![
        text_field("name", "名称", ""),
        text_field("tail", "尾项", "ok"),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, key(KeyCode::Tab));
    let outcome = press(&mut ui, &shell, Effect::Action(Action::InterruptAndSend));
    assert!(
        !outcome
            .iter()
            .any(|action| matches!(action, UiAction::Respond { .. })),
        "{outcome:?}"
    );
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("⚠ 请先填写必填字段"), "{text}");
    assert!(text.contains("名称"), "应跳到缺失页: {text}");

    type_key(&mut ui, &shell, KeyCode::Char('x'));
    let outcome = press(&mut ui, &shell, Effect::Action(Action::InterruptAndSend));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["name"], serde_json::json!("x"));
    assert_eq!(value["tail"], serde_json::json!("ok"));
}

#[test]
fn the_option_window_scrolls_with_ellipsis_and_the_wheel() {
    let request = choice_request(&[
        ("a", "A"),
        ("b", "B"),
        ("c", "C"),
        ("d", "D"),
        ("e", "E"),
        ("f", "F"),
        ("g", "G"),
        ("h", "H"),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 60, 14, 1_000);
    let text = frame.snapshot().text();
    assert!(text.contains("1. A"), "{text}");
    assert!(text.contains("↓ 还有 6 项"), "{text}");
    assert!(!text.contains("3. C"), "窗口只露两行: {text}");

    let option = hit_of(&frame, &s1("request:option:0"));
    press(
        &mut ui,
        &shell,
        Effect::Scroll {
            point: tui_input::Point {
                x: option.rect.x,
                y: option.rect.y,
            },
            target: None,
            lines: 2,
        },
    );
    let text = render(&mut ui, &shell, 60, 14, 1_000).snapshot().text();
    assert!(text.contains("↑ 还有 2 项"), "{text}");
    assert!(text.contains("3. C"), "{text}");
}

#[test]
fn dragging_the_prompt_copies_it() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    let (x, y) = cell_of(&text, "只读检查", 0);
    let width = u16::try_from(UnicodeWidthStr::width("只读检查")).unwrap();
    let actions = drag_copy(&mut ui, &shell, &frame, (x, y), (x + width, y));
    assert!(
        matches!(actions.as_slice(), [UiAction::Copy(copied)] if copied == "只读检查"),
        "{actions:?}\n{text}"
    );
}

#[test]
fn the_same_request_id_keeps_answers_when_only_the_expiry_changes() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    let mut request = approval_request();
    request.expires_at_ms = Some(5_000);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("拒绝 ✓"), "{text}");

    let mut renewed = approval_request();
    renewed.expires_at_ms = Some(20_000);
    reissue(&mut shell, &session, renewed, 900);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("剩余 19s"), "期限要更新: {text}");
    assert!(text.contains("拒绝 ✓"), "页结构没变要保留已答: {text}");
}

#[test]
fn a_changed_page_structure_rebuilds_the_panel() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("拒绝 ✓"), "{text}");

    let mut changed = approval_request();
    changed.options.retain(|option| option.id == "allow");
    reissue(&mut shell, &session, changed, 900);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(!text.contains("拒绝 ✓"), "结构变了旧答案要作废: {text}");
    assert!(!text.contains("2. 拒绝"), "结构变了旧选项要撤掉: {text}");
}

#[test]
fn the_prompt_marks_single_and_multiple_choice() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("单选"), "{text}");
}

#[test]
fn ctrl_c_copies_a_text_field_selection_then_keeps_the_panel() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(
        &mut shell,
        &session,
        simple_form(vec![text_field("name", "名称", "hello")]),
    );
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('a'),
            modifiers: Modifiers::ctrl(),
        },
    );
    assert_eq!(
        effects,
        vec![Effect::Action(Action::Edit(EditCommand::SelectAll))]
    );
    ui.dispatch(&shell.state, &effects);
    let effects = screen_effects(
        &mut ui,
        &shell,
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers: Modifiers::ctrl(),
        },
    );
    let outcome = ui.dispatch(&shell.state, &effects);
    assert!(
        matches!(outcome.actions.as_slice(), [UiAction::Copy(text)] if text == "hello"),
        "{:?}",
        outcome.actions
    );
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("补全信息"), "面板该留着: {text}");
    assert!(text.contains("hello"), "字段不该被清空: {text}");
}

/// 外框之内的一行正文：两侧边框之间的内容
fn inside(row: &str) -> &str {
    row.split('│').nth(1).unwrap_or("").trim()
}

#[test]
fn the_panel_leaves_a_blank_row_between_sections() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    let rows: Vec<&str> = text.lines().collect();
    let top = rows
        .iter()
        .position(|row| row.contains('╭'))
        .unwrap_or_else(|| panic!("missing top frame\n{text}"));
    assert!(inside(rows[top + 1]).is_empty(), "上边框下要留白:\n{text}");
    let prompt = rows
        .iter()
        .position(|row| inside(row).starts_with("只读检查"))
        .unwrap_or_else(|| panic!("missing prompt\n{text}"));
    assert!(
        inside(rows[prompt + 1]).is_empty(),
        "题面与选项之间要留白:\n{text}"
    );
    let custom = rows
        .iter()
        .position(|row| inside(row).contains("自定义回答"))
        .unwrap_or_else(|| panic!("missing custom row\n{text}"));
    assert!(
        inside(rows[custom]).starts_with("3. "),
        "自定义行接在有序列表末尾:\n{text}"
    );
    // 正文不贴外框：外框内再让出一列内边距与两列缩进
    let option = rows
        .iter()
        .position(|row| inside(row).contains("1. 允许"))
        .unwrap_or_else(|| panic!("missing option\n{text}"));
    let raw = rows[option].split('│').nth(1).unwrap_or("");
    assert!(
        raw.starts_with("   1."),
        "选项要缩进两列:\n{}",
        rows[option]
    );
}

#[test]
fn option_descriptions_line_up_in_one_column() {
    let mut request = choice_request(&[("a", "瞬间移动"), ("b", "时间暂停")]);
    request.options[0].description = Some("想去哪就去哪，通勤时间清零".to_owned());
    request.options[1].description = Some("随时暂停世界，摸鱼神器".to_owned());
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    let (first, first_row) = cell_of(&text, "想去哪就去哪", 0);
    let (second, second_row) = cell_of(&text, "随时暂停世界", 0);
    assert_eq!(first, second, "描述要从同一列起:\n{text}");
    assert!(second_row > first_row, "每个选项一行:\n{text}");
    assert!(text.contains("瞬间移动"), "{text}");
}

#[test]
fn a_single_choice_marks_the_answer_with_a_green_tick_after_the_label() {
    let mut request = choice_request(&[("a", "301 Moved Permanently"), ("b", "302 Found")]);
    request.options[0].description = Some("永久重定向".to_owned());
    request.options[1].description = Some("临时重定向".to_owned());
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        !text.contains("[ ]") && !text.contains("[x]"),
        "单选不画方框:\n{text}"
    );
    assert!(!text.contains('✓'), "未作答不留勾:\n{text}");

    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    assert!(
        text.contains("2. 302 Found ✓"),
        "选中项标签后要跟勾:\n{text}"
    );
    assert_eq!(text.matches('✓').count(), 1, "只给选中的选项打勾:\n{text}");
    let (x, y) = cell_of(&text, "302 Found ✓", 10);
    let style = frame.snapshot().style_at(x, y).expect("勾格");
    assert_eq!(
        style.fg,
        Some(Theme::default().success),
        "勾要取轨迹屏同款绿色:\n{text}"
    );
    let (first, first_row) = cell_of(&text, "永久重定向", 0);
    let (second, second_row) = cell_of(&text, "临时重定向", 0);
    assert_eq!(first, second, "选中后说明列也不跳:\n{text}");
    assert!(second_row > first_row, "每个选项一行:\n{text}");
}

#[test]
fn an_answered_custom_single_choice_puts_the_tick_after_its_label() {
    let mut shell = shell(full_caps().with(caps::INTERACTION_APPROVALS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, approval_request());
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("1. 允许 ✓"), "{text}");
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Enter));
    for ch in ['x', 'y'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. xy"), "编辑态只有编号与输入:\n{text}");
    assert!(!text.contains('✓'), "编辑中不画勾:\n{text}");
    assert!(
        !text.contains("允许 ✓"),
        "有自定义回答后旧选项不能留着勾:\n{text}"
    );

    press(&mut ui, &shell, key(KeyCode::Esc));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(
        text.contains("3. 自定义回答 ✓  xy"),
        "有内容后标签跟勾:\n{text}"
    );
    assert_eq!(text.matches('✓').count(), 1, "单选只能有一处勾:\n{text}");
    assert!(
        !text.contains("[ ]") && !text.contains("[x]"),
        "单选自定义行没有方框:\n{text}"
    );
}

#[test]
fn custom_text_replaces_the_selected_single_option_instead_of_stacking() {
    let request = simple_form(vec![select_field(
        "flavor",
        "口味",
        "mild",
        false,
        true,
        &[("mild", "清淡"), ("spicy", "微辣")],
    )]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("清淡 ✓"), "{text}");

    // 回车进入自定义编辑并输入内容：旧选项的勾立刻消失
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Down));
    press(&mut ui, &shell, key(KeyCode::Enter));
    for ch in ['x', 'y'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. xy"), "{text}");
    assert!(
        !text.contains("清淡 ✓"),
        "输入自定义回答后旧选项不能再打勾:\n{text}"
    );
    assert!(!text.contains('✓'), "编辑中不画勾:\n{text}");

    // 清空自定义文本：不恢复旧选项，单选保持未答
    press(&mut ui, &shell, key(KeyCode::Backspace));
    press(&mut ui, &shell, key(KeyCode::Backspace));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. 自定义回答"), "{text}");
    assert!(
        !text.contains('✓'),
        "清空自定义回答后不该回退旧选项:\n{text}"
    );

    // 重新输入并退出编辑：只有自定义行带勾，无需手动勾选
    for ch in ['x', 'y'] {
        type_key(&mut ui, &shell, KeyCode::Char(ch));
    }
    press(&mut ui, &shell, key(KeyCode::Esc));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("3. 自定义回答 ✓  xy"), "{text}");
    assert_eq!(text.matches('✓').count(), 1, "单选只能有一处勾:\n{text}");
    assert!(
        !text.contains("清淡 ✓") && !text.contains("微辣 ✓"),
        "{text}"
    );

    // 改选另一个选项：自定义文本被清掉，勾移回选项
    press(&mut ui, &shell, key(KeyCode::Up));
    press(&mut ui, &shell, key(KeyCode::Char(' ')));
    let text = render(&mut ui, &shell, 100, 30, 1_000).snapshot().text();
    assert!(text.contains("微辣 ✓"), "{text}");
    assert!(!text.contains("xy"), "改选选项要清空自定义回答:\n{text}");
    assert_eq!(text.matches('✓').count(), 1, "{text}");

    let outcome = press(&mut ui, &shell, key(KeyCode::Enter));
    let Some(UiAction::Respond { value, .. }) = outcome.first() else {
        panic!("expected a response, got {outcome:?}");
    };
    assert_eq!(value["flavor"], serde_json::json!("spicy"));
}

#[test]
fn the_active_tab_carries_the_underline() {
    let request = simple_form(vec![
        text_field("name", "名称", ""),
        bool_field("confirm", "确认"),
    ]);
    let mut shell = shell(full_caps().with(caps::INTERACTION_QUESTIONS));
    let session = seed_chat(&mut shell);
    open_request(&mut shell, &session, request);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let text = frame.snapshot().text();
    let (x, y) = cell_of(&text, "名称", 0);
    let style = frame.snapshot().style_at(x, y).expect("tab cell");
    assert!(style.underline, "当前页标签要带下划线:\n{text}");
    let (x, y) = cell_of(&text, "确认", 0);
    let style = frame.snapshot().style_at(x, y).expect("tab cell");
    assert!(!style.underline, "非当前页不该带下划线:\n{text}");
}
