//! 输入卡：边框、焦点、会话图标与输入卡上沿的提示簇

use crate::support::*;

#[test]
fn the_input_card_draws_only_its_border() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let theme = Theme::default();
    let snapshot = frame.snapshot();
    let column_of = |text: &str, glyph: char| {
        text.char_indices()
            .find(|(_, ch)| *ch == glyph)
            .map(|(byte, _)| text[..byte].width() as u16)
    };
    let (_, corner_y) = snapshot
        .rows
        .iter()
        .enumerate()
        .find_map(|(y, row)| column_of(&row.text, '╭').map(|x| (x, y as u16)))
        .expect("rounded input card");
    let row = snapshot.row(corner_y).expect("input card row");
    let left = column_of(row, '╭').expect("left corner");
    let right = column_of(row, '╮').expect("right corner");
    // 整张卡（含边框格）都只留页面底色：任何一格铺输入底色都会在圆角轮廓外露出方角
    for y in corner_y..corner_y + 3 {
        for x in left..=right {
            let bg = snapshot.style_at(x, y).and_then(|style| style.bg);
            assert_eq!(bg, Some(theme.background), "({x},{y}) 不该有输入底色");
        }
    }
}

/// 输入卡边框与提示符跟分屏焦点走：聚焦列紫边亮提示符，焦点落到别的列一起退回灰
#[test]
fn the_input_border_follows_the_column_focus() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 120, 30, 0);
    let theme = Theme::default();
    let border = |frame: &Frame| {
        let draft = frame.texts().region(&s1("draft")).expect("draft").rect;
        let y = draft.y.saturating_sub(1);
        let snapshot = frame.snapshot();
        let row = snapshot.row(y).expect("input border row");
        let x = row
            .char_indices()
            .find(|(_, ch)| *ch == '╭')
            .map(|(byte, _)| row[..byte].width() as u16)
            .expect("left corner");
        snapshot.style_at(x, y).and_then(|style| style.fg)
    };
    let prompt = |frame: &Frame| {
        let draft = frame.texts().region(&s1("draft")).expect("draft").rect;
        frame
            .snapshot()
            .style_at(draft.x, draft.y)
            .and_then(|style| style.fg)
    };

    let frame = render(&mut ui, &shell, 120, 30, 1);
    assert_eq!(border(&frame), Some(theme.focus), "聚焦列用紫边");
    assert_eq!(prompt(&frame), Some(theme.accent), "聚焦的提示符用强调色");

    press(&mut ui, &shell, Effect::Action(Action::OpenTrajectory));
    let frame = render(&mut ui, &shell, 120, 30, 2);
    assert_eq!(border(&frame), Some(theme.border), "焦点离开后回到灰边");
    assert_eq!(prompt(&frame), Some(theme.muted), "提示符跟着变灰");
}

#[test]
fn the_input_card_icon_opens_the_sessions_screen() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let snapshot = frame.snapshot();
    let top = snapshot
        .rows
        .iter()
        .rposition(|row| row.text.contains('╭'))
        .expect("输入卡上边框");
    let row = &snapshot.rows[top + 1];
    let icon = row
        .text
        .chars()
        .position(|ch| ch == '⌸')
        .unwrap_or_else(|| panic!("图标缺失: {}", snapshot.text()));
    // 图标压在左边框那一格：与上边框的圆角同一列，左边没有竖线
    assert_eq!(
        snapshot.rows[top].text.chars().nth(icon),
        Some('╭'),
        "图标要落在边框列: {}",
        row.text
    );
    assert!(
        row.text.chars().take(icon).all(|ch| ch != '│'),
        "图标左边不该有竖线: {}",
        row.text
    );
    let tail: String = row.text.chars().skip(icon).collect();
    assert!(tail.starts_with("⌸ ❯"), "图标后紧跟提示符: {}", row.text);

    let id = s1("chat-sessions");
    assert!(
        frame.hits().iter().any(|hit| hit.id == id),
        "图标要登记命中区: {id}"
    );

    press(&mut ui, &shell, click_once(&id));
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id.starts_with("sessions-row:")),
        "点图标要进会话列表: {}",
        frame.snapshot().text()
    );
}

#[test]
fn hovering_the_input_card_icon_lights_up_the_overflowing_glyph() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    render(&mut ui, &shell, 100, 30, 1_000);

    // `⌸` 缺字时会被回退字体画出格：底色要连右边那列内边距一起铺
    let id = s1("chat-sessions");
    ui.dispatch(&shell.state, &[Effect::Hover(Some(id.clone()))]);
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .expect("图标命中区");
    assert_eq!(hit.rect.width, 2, "符号字形右侧留一列: {hit:?}");
    for x in hit.rect.x..hit.rect.right() {
        let bg = frame
            .snapshot()
            .style_at(x, hit.rect.y)
            .and_then(|style| style.bg);
        assert_eq!(
            bg,
            Some(Theme::default().hover),
            "悬停底色要盖满图标格与右侧留白: x={x}"
        );
    }
}

#[test]
fn working_line_and_todos_stick_to_the_input_card() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    working(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 120, 32, 1_000);
    let snapshot = frame.snapshot();
    let rows: Vec<&str> = snapshot.rows.iter().map(|row| row.text.as_str()).collect();
    let corner = rows
        .iter()
        .rposition(|row| row.contains('╭'))
        .expect("input card");
    assert!(
        rows[corner].contains('╮'),
        "输入卡上边框缺失: {}",
        rows[corner]
    );
    // 提示簇贴住输入卡上沿：待办是最外那一行，运行指示紧贴它，留白退到提示簇上方
    assert!(
        rows[corner - 1].contains("画布局"),
        "待办要贴住输入卡: {}",
        rows[corner - 1]
    );
    let working = rows
        .iter()
        .rposition(|row| row.contains("少女祈愿中"))
        .expect("运行指示行");
    assert_eq!(working, corner - 2, "运行指示要贴住待办: {}", rows[working]);
    assert!(
        rows[working - 1].trim_end_matches('▕').trim().is_empty(),
        "留白要挪到提示簇上方: {}",
        rows[working - 1]
    );
}
