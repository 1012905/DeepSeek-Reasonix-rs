//! 卡片开合后的滚动回位与轨道滑块

use tui_render::Color;

use crate::support::*;
use crate::transcript::seed_long_chat;

/// 轨道列：内容区左右各留 2 列，轨道占正文右侧最后 2 列，`▕` 画在左列
fn rail_column(width: u16) -> u16 {
    width - 4
}

/// 轨道覆盖的行：每行最后一个可见字符就是轨道
fn rail_rows(frame: &Frame) -> Vec<u16> {
    let snapshot = frame.snapshot();
    (0..snapshot.height)
        .filter(|y| snapshot.row(*y).is_some_and(|row| row.ends_with('▕')))
        .collect()
}

fn thumb_rows(frame: &Frame, x: u16, accent: Color) -> Vec<u16> {
    let snapshot = frame.snapshot();
    (0..snapshot.height)
        .filter(|y| snapshot.row(*y).is_some_and(|row| row.ends_with('▕')))
        .filter(|y| {
            snapshot
                .style_at(x, *y)
                .is_some_and(|style| style.fg == Some(accent))
        })
        .collect()
}

#[test]
fn collapsing_the_last_card_scrolled_past_its_header_lands_on_the_bottom() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 2_500;
    let output = (1..=120)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    push_tool_turn(&mut shell, &mut seq, &session, "t-back", "c-back", &output);

    let mut ui = chat_ui(&shell);
    let _ = render(&mut ui, &shell, 100, 30, 1_000);
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-back"))]);
    let _ = render(&mut ui, &shell, 100, 30, 2_000);
    // 往下滚过卡片首行
    ui.dispatch(
        &shell.state,
        &[Effect::Scroll {
            point: tui_input::Point { x: 0, y: 0 },
            target: None,
            lines: 20,
        }],
    );
    let frame = render(&mut ui, &shell, 100, 30, 3_000);
    let first = frame.snapshot().rows.get(1).cloned().expect("first row");
    assert!(
        !first.text.contains("bash"),
        "the header must be above the viewport: {:?}",
        first.text
    );

    // 折叠最后一张卡：首行回到视口里，视图回贴底，不在下方留空
    ui.dispatch(&shell.state, &[click_once(&s1("tool:call:c-back"))]);
    let frame = render(&mut ui, &shell, 100, 30, 4_000);
    let after = frame.snapshot().text();
    assert!(!after.contains("已离开底部"), "折叠后应当贴底: {after}");
    assert!(
        frame
            .hits()
            .iter()
            .any(|hit| hit.id == s1("tool:call:c-back")),
        "折叠后首行仍要在视口里: {after}"
    );
    let fresh = render(&mut chat_ui(&shell), &shell, 100, 30, 5_000)
        .snapshot()
        .text();
    // Esc 收掉消息聚焦；用户消息的竖条常驻，两帧版面一致
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let settled = render(&mut ui, &shell, 100, 30, 5_500).snapshot().text();
    assert_eq!(settled, fresh, "折叠最后一张卡后要回到同一贴底帧");
}

#[test]
fn expanding_and_collapsing_a_card_at_the_bottom_stays_on_the_bottom() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 3_000;
    grow_chat(&mut shell, &session, 3, 10);
    let output = (1..=120)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    push_tool_turn(
        &mut shell, &mut seq, &session, "t-toggle", "c-toggle", &output,
    );

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 30, 1_000);
    let card = frame
        .hits()
        .iter()
        .find(|hit| hit.id == s1("tool:call:c-toggle"))
        .cloned()
        .expect("the last card is visible at the bottom");
    click_at(&mut ui, &shell, &frame, card.rect.x + 1, card.rect.y);
    let frame = render(&mut ui, &shell, 100, 30, 2_000);
    let expanded = frame.snapshot().text();
    assert!(
        expanded.contains("已离开底部"),
        "展开后视口离开底部: {expanded}"
    );
    let card = frame
        .hits()
        .iter()
        .find(|hit| hit.id == s1("tool:call:c-toggle"))
        .cloned()
        .expect("the expanded card keeps its header in place");
    click_at(&mut ui, &shell, &frame, card.rect.x + 1, card.rect.y);
    // Esc 收掉消息聚焦；用户消息的竖条常驻，两帧版面一致
    press(&mut ui, &shell, Effect::Action(Action::Escape));
    let after = render(&mut ui, &shell, 100, 30, 3_000).snapshot().text();
    let fresh = render(&mut chat_ui(&shell), &shell, 100, 30, 4_000)
        .snapshot()
        .text();
    assert_eq!(after, fresh, "折叠后应当回到底部，实际没有回位");
    assert!(!after.contains("已离开底部"), "{after}");
}

#[test]
fn expanding_a_card_keeps_the_upper_view_still() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    let mut seq = 2_200;
    for index in 1..=6 {
        let output = if index == 6 {
            (1..=30)
                .map(|line| format!("tail {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            format!("result {index}")
        };
        push_tool_turn(
            &mut shell,
            &mut seq,
            &session,
            &format!("t-hold-{index}"),
            &format!("c-hold-{index}"),
            &output,
        );
    }

    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 100, 24, 1_000);
    let target = frame
        .hits()
        .iter()
        .find(|hit| hit.id == s1("tool:call:c-hold-6"))
        .cloned()
        .expect("last tool card");
    // 上面那张卡只有一行结果，没有第二态也不登记卡级点击，按文本行定位
    let row_of = |frame: &Frame, text: &str| {
        frame
            .snapshot()
            .rows
            .iter()
            .position(|row| row.text.contains(text))
            .unwrap_or_else(|| panic!("{text} missing")) as u16
    };
    let above = row_of(&frame, "result 5");
    click_at(&mut ui, &shell, &frame, target.rect.x + 1, target.rect.y);

    let frame = render(&mut ui, &shell, 100, 24, 2_000);
    assert_eq!(
        row_of(&frame, "result 5"),
        above,
        "the upper rows must not move"
    );
    let header = frame
        .hits()
        .iter()
        .find(|hit| hit.id == s1("tool:call:c-hold-6"))
        .cloned()
        .expect("the expanded card keeps its header");
    assert_eq!(
        header.rect.y, target.rect.y,
        "the result grows below the header"
    );
}

#[test]
fn the_scroll_rail_scales_the_thumb_with_the_content() {
    let mut shell = shell(full_caps());
    let session = seed_chat(&mut shell);
    seed_long_chat(&mut shell, &session, 8);
    let mut ui = chat_ui(&shell);
    let (width, height) = (100, 30);

    let frame = render(&mut ui, &shell, width, height, 0);
    let rail = rail_rows(&frame);
    assert!(rail.len() > 4, "轨道要覆盖整屏正文: {rail:?}");
    let thumb = thumb_rows(&frame, rail_column(width), ui.theme().accent);
    assert!(thumb.len() > 1, "滑块要按视口占比给长度: {thumb:?}");
    assert_eq!(thumb.last(), rail.last(), "贴底时滑块末行贴着轨道末行");
    assert!(
        thumb.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "滑块必须连续: {thumb:?}"
    );

    // 上滚一行：起点最多退一格，不会瞬移到中间。行高在滚动中才被实测，
    // 内容总高会小幅变化，滑块长度允许跟着浮动一两格
    press(&mut ui, &shell, Effect::Action(Action::ScrollUp));
    let frame = render(&mut ui, &shell, width, height, 1);
    let after = thumb_rows(&frame, rail_column(width), ui.theme().accent);
    let drift = after.len().abs_diff(thumb.len());
    assert!(drift <= 2, "滑块长度只允许小幅浮动，实际差了 {drift} 格");
    let moved = thumb[0].saturating_sub(after[0]);
    assert!(moved <= 1, "上滚一行最多退一格，实际退了 {moved} 格");

    // 一直滚到顶：滑块首行贴着轨道首行
    for _ in 0..200 {
        press(&mut ui, &shell, Effect::Action(Action::ScrollUp));
    }
    let frame = render(&mut ui, &shell, width, height, 2);
    let top = thumb_rows(&frame, rail_column(width), ui.theme().accent);
    assert!(!top.is_empty(), "到顶后滑块仍在: {top:?}");
    assert_eq!(
        top.first(),
        rail_rows(&frame).first(),
        "到顶时滑块贴着轨道顶端"
    );
}

#[test]
fn a_transcript_that_fits_paints_no_thumb() {
    let mut shell = shell(full_caps());
    seed_chat(&mut shell);
    let mut ui = chat_ui(&shell);
    let frame = render(&mut ui, &shell, 120, 50, 0);
    assert!(!rail_rows(&frame).is_empty(), "短正文也保留轨道");
    assert!(
        thumb_rows(&frame, rail_column(120), ui.theme().accent).is_empty(),
        "没有可滚内容就不画滑块"
    );
}
