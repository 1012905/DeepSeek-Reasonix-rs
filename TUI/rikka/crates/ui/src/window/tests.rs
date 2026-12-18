//! 窗口管理器的单元测试：宽度解算、折叠、开列关列、焦点与拖拽

use super::*;
use crate::UiAction;
use crate::window::layout::LIST_MIN_WIDTH;
use tui_render::Rect;

fn chat(id: &str) -> Screen {
    Screen::Chat(SessionId::new(id))
}

fn files(root: &str) -> Screen {
    Screen::Files(std::sync::Arc::from(std::path::Path::new(root)))
}

fn open_chat(columns: &mut WindowManager, id: &str) -> Option<SessionId> {
    let at = columns.focused().id;
    columns.open_chat_at(&SessionId::new(id), at)
}

fn columns(screens: &[(Screen, u16)]) -> WindowManager {
    let mut columns = WindowManager::single(screens[0].0.clone());
    columns.items[0].weight = screens[0].1;
    for (screen, weight) in &screens[1..] {
        let id = WindowId(columns.next_id);
        columns.next_id += 1;
        columns.items.push(Column {
            id,
            screen: screen.clone(),
            weight: *weight,
            width: 0,
            back: Vec::new(),
            insets: Vec::new(),
        });
    }
    columns
}

#[test]
fn a_single_column_takes_the_whole_width() {
    let mut columns = WindowManager::single(Screen::Launchpad);
    assert_eq!(columns.widths(80), Some(vec![80]));
    let plan = columns.layout(80, 24);
    assert_eq!(plan.placed.len(), 1);
    assert_eq!(plan.placed[0].rect, Rect::new(0, 0, 80, 24));
    assert!(plan.folded.is_empty());
}

#[test]
fn the_default_column_is_the_launchpad() {
    let columns = WindowManager::default();
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(columns.focused_chat().is_none());
}

#[test]
fn two_columns_split_the_space_minus_one_separator() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    // 120 − 1 列分隔 = 119，平分后零头给左边
    assert_eq!(columns.widths(120), Some(vec![60, 59]));
    let plan = columns.layout(120, 30);
    assert_eq!(plan.placed[0].rect, Rect::new(0, 0, 60, 30));
    assert_eq!(plan.placed[1].rect, Rect::new(61, 0, 59, 30));
    assert!(plan.folded.is_empty());
}

#[test]
fn two_chat_columns_need_eighty_nine_columns() {
    let columns = columns(&[(chat("s-1"), 100), (chat("s-2"), 100)]);
    assert_eq!(columns.widths(89), Some(vec![44, 44]));
    assert_eq!(columns.widths(88), None);
}

#[test]
fn a_narrow_terminal_compresses_to_the_hard_floor() {
    let mut columns = columns(&[(chat("s-1"), 100), (chat("s-2"), 100)]);
    let plan = columns.layout(80, 24);
    // 硬下限 36 + 36 + 1 = 73 ≤ 80：只压缩，不折叠
    assert_eq!(plan.placed[0].rect.width, 40);
    assert_eq!(plan.placed[1].rect.x, 41);
    assert_eq!(plan.placed[1].rect.width, 39);
    assert!(plan.folded.is_empty());
}

#[test]
fn below_the_hard_floor_the_rightmost_column_folds() {
    let mut columns = columns(&[(chat("s-1"), 100), (chat("s-2"), 100)]);
    let right = columns.items()[1].id;
    let plan = columns.layout(70, 24);
    // 36 + 36 + 1 = 73 > 70：右列折叠，焦点列吃满
    assert_eq!(plan.folded, vec![right]);
    assert_eq!(columns.fold_sides(&plan.folded), (false, true));
    assert_eq!(plan.placed.len(), 1);
    assert_eq!(plan.placed[0].id, columns.items()[0].id);
    assert_eq!(plan.placed[0].rect, Rect::new(0, 0, 70, 24));

    // 折叠只改版面：列还在，返回栈与绑定都没动
    assert_eq!(columns.items().len(), 2);
    assert_eq!(columns.items()[1].screen, chat("s-2"));

    // 宽回来就恢复
    let plan = columns.layout(120, 24);
    assert!(plan.folded.is_empty());
    assert_eq!(plan.placed.len(), 2);

    // 焦点搬到右列：折叠换到左边那列
    columns.focus_index(1);
    let plan = columns.layout(70, 24);
    assert_eq!(plan.folded, vec![columns.items()[0].id]);
    assert_eq!(columns.fold_sides(&plan.folded), (true, false));
    assert_eq!(plan.placed[0].id, columns.items()[1].id);
}

#[test]
fn a_page_column_folds_before_the_focused_chat() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    // 61 = 36 + 1 + 24：刚好放下，两列都按硬下限
    let plan = columns.layout(61, 24);
    assert!(plan.folded.is_empty());
    assert_eq!(plan.placed[0].rect.width, 36);
    assert_eq!(plan.placed[1].rect.width, 24);

    // 60 差一列：右列折叠，焦点列吃满
    let plan = columns.layout(60, 24);
    assert_eq!(plan.folded, vec![columns.items()[1].id]);
    assert_eq!(plan.placed.len(), 1);
    assert_eq!(plan.placed[0].rect.width, 60);

    // 焦点搬到会话屏：折叠的换成左边那条对话
    columns.focus_index(1);
    let plan = columns.layout(60, 24);
    assert_eq!(plan.folded, vec![columns.items()[0].id]);
    assert_eq!(columns.fold_sides(&plan.folded), (true, false));
    assert_eq!(plan.placed[0].id, columns.items()[1].id);
}

#[test]
fn both_sides_can_fold_around_the_focused_column() {
    let mut columns = columns(&[
        (chat("s-1"), 100),
        (chat("s-2"), 100),
        (Screen::Sessions, 100),
    ]);
    columns.focus_index(1);
    // 36 + 36 + 24 + 2 = 98 > 70：先折右列，再折左列，只剩焦点列
    let plan = columns.layout(70, 24);
    assert_eq!(
        plan.folded,
        vec![columns.items()[2].id, columns.items()[0].id]
    );
    assert_eq!(columns.fold_sides(&plan.folded), (true, true));
    assert_eq!(plan.placed.len(), 1);
    assert_eq!(plan.placed[0].rect.width, 70);
}

#[test]
fn weights_share_the_space_above_the_minimum() {
    let columns = columns(&[(chat("s-1"), 300), (Screen::Sessions, 100)]);
    // 可用 119 按 3:1 分，整除的零头给左边
    assert_eq!(columns.widths(120), Some(vec![90, 29]));
}

#[test]
fn opening_a_duplicate_only_moves_the_focus() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    assert_eq!(
        columns.open(Screen::Launchpad, 120, OpenWidth::Auto),
        Open::Focused
    );
    assert_eq!(columns.items().len(), 2);
    assert_eq!(columns.focused_index(), 1);
}

#[test]
fn a_new_column_lands_right_of_the_focus() {
    let mut columns = WindowManager::single(chat("s-1"));
    let opened = columns.open(Screen::Launchpad, 120, OpenWidth::Auto);
    assert!(matches!(opened, Open::Opened(_)));
    assert_eq!(columns.items().len(), 2);
    assert_eq!(columns.focused_index(), 1);
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert_eq!(columns.items()[0].screen, chat("s-1"));
    assert_eq!(opened, Open::Opened(columns.focused().id), "交出新列身份");
}

#[test]
fn opening_twice_does_not_duplicate_the_launchpad() {
    let mut columns = WindowManager::single(chat("s-1"));
    assert!(matches!(
        columns.open(Screen::Launchpad, 120, OpenWidth::Auto),
        Open::Opened(_)
    ));
    assert_eq!(
        columns.open(Screen::Launchpad, 120, OpenWidth::Auto),
        Open::Focused
    );
    assert_eq!(columns.items().len(), 2);
}

#[test]
fn fits_reports_the_columns_still_missing() {
    let mut columns = WindowManager::single(chat("s-1"));
    assert_eq!(columns.fits(CHAT_MIN_WIDTH, 120), Ok(()));
    assert_eq!(columns.fits(CHAT_MIN_WIDTH, 89), Ok(()));
    assert_eq!(columns.fits(CHAT_MIN_WIDTH, 88), Err(1));
    assert_eq!(columns.fits(CHAT_MIN_WIDTH, 80), Err(9));
    // 列表类更窄：对话 44 + 分隔 + 列表 28
    assert_eq!(columns.fits(LIST_MIN_WIDTH, 73), Ok(()));
    assert_eq!(columns.fits(LIST_MIN_WIDTH, 72), Err(1));
    columns.open(Screen::Sessions, 120, OpenWidth::Auto);
    // 三列：44 + 1 + 28 + 1 + 28
    assert_eq!(columns.fits(LIST_MIN_WIDTH, 102), Ok(()));
    assert_eq!(columns.fits(LIST_MIN_WIDTH, 101), Err(1));
}

#[test]
fn a_narrow_terminal_rejects_the_second_column() {
    let mut columns = WindowManager::single(chat("s-1"));
    // 44 + 1 + 44 = 89
    assert_eq!(
        columns.open(Screen::Launchpad, 88, OpenWidth::Auto),
        Open::TooNarrow(1)
    );
    assert_eq!(
        columns.open(Screen::Launchpad, 80, OpenWidth::Auto),
        Open::TooNarrow(9)
    );
    assert_eq!(columns.items().len(), 1);
}

#[test]
fn closing_the_last_column_returns_to_the_launchpad() {
    let mut columns = WindowManager::single(Screen::Sessions);
    columns.show(Screen::Help);
    let closed = columns.close(Screen::Launchpad).expect("有变化");
    assert_eq!(closed, vec![Screen::Help, Screen::Sessions]);
    assert_eq!(columns.items().len(), 1);
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(columns.focused().back.is_empty(), "回根屏就不再留着旧栈");
    assert!(columns.close(Screen::Launchpad).is_none(), "已经在根屏");
}

#[test]
fn closing_a_column_moves_the_focus_to_a_neighbour() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.open(Screen::Launchpad, 120, OpenWidth::Auto);
    assert_eq!(
        columns.close(Screen::Launchpad),
        Some(vec![Screen::Launchpad])
    );
    assert_eq!(columns.items().len(), 1);
    assert_eq!(columns.focused_index(), 0);
    assert_eq!(columns.screen(), &chat("s-1"));
}

#[test]
fn close_reports_every_screen_the_column_owned() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.show(Screen::Sessions);
    columns.open(Screen::Launchpad, 120, OpenWidth::Auto);
    // 关掉右边那列落地页：它自己的栈里没有会话
    assert_eq!(
        columns.close(Screen::Launchpad),
        Some(vec![Screen::Launchpad])
    );
    // 左边那列停在会话屏，根还是 s-1：关列要把 s-1 一并交出来
    assert_eq!(
        columns.close(Screen::Launchpad),
        Some(vec![Screen::Sessions, chat("s-1")])
    );
}

#[test]
fn dropping_a_session_removes_a_duplicate_launchpad_column() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    assert!(columns.drop_session(&SessionId::new("s-1"), &mut Applied::default()));
    assert_eq!(columns.items().len(), 1);
    assert_eq!(columns.screen(), &Screen::Launchpad);
}

#[test]
fn dropping_the_only_chat_column_returns_to_the_launchpad() {
    let mut columns = WindowManager::single(chat("s-1"));
    assert!(columns.drop_session(&SessionId::new("s-1"), &mut Applied::default()));
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(columns.focused().back.is_empty());
}

#[test]
fn dropping_the_only_trajectory_column_returns_to_the_launchpad() {
    let mut columns = WindowManager::single(Screen::Trajectory(SessionId::new("s-1")));
    assert!(columns.drop_session(&SessionId::new("s-1"), &mut Applied::default()));
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(columns.focused().back.is_empty(), "列容器不能空");
}

#[test]
fn dropping_a_parked_session_only_clears_the_back_stack() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.show(Screen::Sessions);
    assert!(columns.drop_session(&SessionId::new("s-1"), &mut Applied::default()));
    assert_eq!(columns.screen(), &Screen::Sessions);
    assert!(columns.focused().back.is_empty());
}

#[test]
fn the_back_stack_belongs_to_the_focused_column() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.open(Screen::Launchpad, 120, OpenWidth::Auto);
    assert!(columns.show(Screen::Sessions));
    assert!(columns.has_back());
    assert_eq!(columns.focused().back, vec![Screen::Launchpad]);
    assert!(columns.pop_back().is_some());
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(!columns.has_back());
    assert!(columns.pop_back().is_none(), "栈空不落到别的屏");
    assert_eq!(columns.screen(), &Screen::Launchpad);
    // 左边那列没被碰过
    assert_eq!(columns.items()[0].screen, chat("s-1"));
    assert!(columns.items()[0].back.is_empty());
}

#[test]
fn columns_answer_which_one_shows_or_parks_a_screen() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    assert_eq!(
        columns.showing(&Screen::Sessions),
        Some(columns.items()[1].id)
    );
    assert_eq!(columns.showing(&Screen::Help), None);
    // 停在返回栈里的会话：屏幕上不是它
    columns.focus_index(0);
    columns.show(Screen::Help);
    assert_eq!(columns.showing(&chat("s-1")), None);
    assert_eq!(columns.parking(&chat("s-1")), Some(columns.items()[0].id));
}

#[test]
fn a_new_column_lands_beside_the_anchor_even_when_it_is_not_focused() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    let first = columns.items()[0].id;
    let opened = columns.open_beside(Screen::Launchpad, first, 160, OpenWidth::Auto);
    assert!(matches!(opened, Open::Opened(_)));
    assert_eq!(columns.focused_index(), 1, "新列插在锚点右侧");
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert_eq!(columns.items()[2].screen, Screen::Sessions, "右列让开");

    // 锚点已经关了：退回焦点列右侧
    columns.close(Screen::Sessions);
    let stale = WindowId(99);
    assert!(matches!(
        columns.open_beside(Screen::Settings, stale, 160, OpenWidth::Auto),
        Open::Opened(_)
    ));
    assert_eq!(columns.focused_index(), columns.items().len() - 1);
    assert_eq!(columns.screen(), &Screen::Settings);
}

#[test]
fn a_column_opened_left_sits_before_the_anchor() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    let anchor = columns.items()[1].id;
    let opened = columns.open_left(Screen::Help, anchor, 160, OpenWidth::Auto);
    let Open::Opened(id) = opened else {
        panic!("新列应开出来：{opened:?}");
    };
    assert_eq!(columns.items().len(), 3);
    assert_eq!(columns.items()[0].screen, chat("s-1"));
    assert_eq!(columns.items()[1].screen, Screen::Help, "开在锚点左侧");
    assert_eq!(columns.items()[2].screen, Screen::Sessions, "锚点右移");
    assert_eq!(columns.items()[1].id, id);
    assert_eq!(columns.focused_index(), 1, "新列拿焦点");
}

#[test]
fn focusing_by_column_id_ignores_a_closed_column() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    let second = columns.items()[1].id;
    assert!(columns.focus_id(second));
    assert_eq!(columns.focused_index(), 1);
    assert!(!columns.focus_id(second), "已经在它上面");
    let opened = columns.open(Screen::Launchpad, 200, OpenWidth::Auto);
    let opened = match opened {
        Open::Opened(id) => id,
        other => panic!("新列应开出来：{other:?}"),
    };
    columns.focus_id(opened);
    let closed = columns.close(Screen::Launchpad).expect("关掉落地页列");
    assert_eq!(closed, vec![Screen::Launchpad]);
    assert!(!columns.focus_id(opened), "列没了就当没发生");
}

#[test]
fn open_chat_lands_in_the_target_column() {
    let mut columns = WindowManager::single(Screen::Launchpad);
    assert_eq!(open_chat(&mut columns, "s-1"), None);
    assert_eq!(columns.screen(), &chat("s-1"));
    assert!(columns.focused().back.is_empty(), "附着即根屏");
}

#[test]
fn push_chat_from_the_launchpad_leaves_the_launchpad_in_back() {
    let mut columns = WindowManager::single(Screen::Launchpad);
    let at = columns.focused().id;
    assert_eq!(
        columns.push_chat_at(&SessionId::new("s-1"), at),
        None,
        "落地页列没有会话可顶替"
    );
    assert_eq!(columns.screen(), &chat("s-1"));
    assert_eq!(columns.focused().back, vec![Screen::Launchpad]);
    assert_eq!(columns.pop_back(), Some(chat("s-1")));
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(columns.focused().back.is_empty());
}

#[test]
fn open_chat_focuses_the_column_that_already_shows_it() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    assert_eq!(open_chat(&mut columns, "s-1"), None);
    assert_eq!(columns.focused_index(), 0);
    assert_eq!(columns.items().len(), 2);
}

#[test]
fn open_chat_takes_the_target_column_and_reports_the_old_session() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    let second = columns.items()[1].id;
    assert_eq!(
        columns.open_chat_at(&SessionId::new("s-2"), second),
        None,
        "落地页列没有会话可顶替"
    );
    assert_eq!(columns.items()[1].screen, chat("s-2"));
    assert_eq!(columns.focused_index(), 1);

    // 再把 s-3 塞进左列：s-1 被顶出来，交给调用方 detach
    let first = columns.items()[0].id;
    assert_eq!(
        columns.open_chat_at(&SessionId::new("s-3"), first),
        Some(SessionId::new("s-1"))
    );
    assert_eq!(columns.items()[0].screen, chat("s-3"));
}

#[test]
fn open_chat_does_not_start_a_second_column() {
    let mut columns = WindowManager::single(chat("s-1"));
    let at = columns.items()[0].id;
    columns.open_chat_at(&SessionId::new("s-2"), at);
    // 换绑只发生在指定的那一列；新列由 `open` 负责
    assert_eq!(columns.items().len(), 1);
    assert_eq!(columns.screen(), &chat("s-2"));
}

#[test]
fn open_chat_calls_a_parked_chat_back_instead_of_rebinding() {
    let mut columns = WindowManager::single(Screen::Launchpad);
    open_chat(&mut columns, "s-1");
    columns.show(Screen::Sessions);
    // 会话停在返回栈里：回到那一列，不占别的列；列表留在栈底给 Esc 用
    assert_eq!(open_chat(&mut columns, "s-1"), None);
    assert_eq!(columns.screen(), &chat("s-1"));
    assert_eq!(columns.focused().back, vec![Screen::Sessions]);
    assert_eq!(columns.items().len(), 1);
}

#[test]
fn a_gone_target_column_falls_back_to_the_focus() {
    let mut columns = WindowManager::single(Screen::Launchpad);
    let stale = WindowId(99);
    assert_eq!(columns.open_chat_at(&SessionId::new("s-1"), stale), None);
    assert_eq!(columns.screen(), &chat("s-1"));
}

#[test]
fn focused_chat_is_none_on_a_page() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.show(Screen::Sessions);
    assert!(columns.focused_chat().is_none());
}

#[test]
fn resizing_stops_at_the_minimum_width() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    assert!(columns.resize(true, 120));
    assert_eq!(columns.widths(120), Some(vec![65, 54]));
    // 反向一路缩到最小宽后不再变
    for _ in 0..10 {
        columns.resize(false, 120);
    }
    assert_eq!(columns.widths(120), Some(vec![44, 75]));
    assert!(!columns.resize(false, 120));
}

#[test]
fn resizing_needs_two_columns() {
    let mut columns = WindowManager::single(chat("s-1"));
    assert!(!columns.resize(true, 120));
}

#[test]
fn focusing_walks_the_row_and_stops_at_the_edges() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.open(Screen::Launchpad, 120, OpenWidth::Auto);
    assert!(!columns.focus_right());
    assert!(columns.focus_left());
    assert!(!columns.focus_left());
    assert_eq!(columns.focused_index(), 0);
}

#[test]
fn dragging_a_divider_keeps_the_third_column_put() {
    let mut columns = columns(&[
        (chat("s-1"), 100),
        (chat("s-2"), 100),
        (Screen::Sessions, 100),
    ]);
    let left = columns.items()[0].id;
    let middle = columns.items()[1].id;
    let right = columns.items()[2].id;
    let plan = columns.layout(160, 24);
    assert_eq!(
        plan.placed
            .iter()
            .map(|entry| entry.rect.width)
            .collect::<Vec<_>>(),
        vec![53, 53, 52]
    );

    assert!(columns.begin_resize(left, middle, 53));
    // 拉到 70：中列会被最小宽 44 拦住，左列停在 62
    assert!(columns.drag_to(70));
    let plan = columns.layout(160, 24);
    assert_eq!(
        plan.placed
            .iter()
            .map(|entry| entry.rect.width)
            .collect::<Vec<_>>(),
        vec![62, 44, 52]
    );
    assert_eq!(plan.placed[1].rect.x, 63, "分隔列跟着左列走");
    assert_eq!(plan.placed[2].rect.x, 108, "第三列让位但宽度不动");
    assert_eq!(plan.placed[2].id, right, "第三列身份不变");
    assert_eq!(plan.placed[2].rect.width, 52, "其余列按末次实际宽保留");
}

#[test]
fn drag_updates_are_absolute_from_the_press_x() {
    let mut columns = columns(&[(chat("s-1"), 100), (chat("s-2"), 100)]);
    let left = columns.items()[0].id;
    let right = columns.items()[1].id;
    columns.layout(120, 24);

    assert!(columns.begin_resize(left, right, 60));
    assert!(columns.drag_to(70));
    // 下一次仍按按下点 60 结算，不能把 70 当基准再叠一次
    assert!(columns.drag_to(60));
    let plan = columns.layout(120, 24);
    assert_eq!(plan.placed[0].rect.width, 60);
    assert_eq!(plan.placed[1].rect.width, 59);
}

#[test]
fn dragging_stops_at_the_minimum_width() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    let left = columns.items()[0].id;
    let right = columns.items()[1].id;
    columns.layout(120, 24);

    assert!(columns.begin_resize(left, right, 60));
    // 一路拖到 10：左列停在 44，右列吃满剩下的 75
    assert!(columns.drag_to(10));
    let plan = columns.layout(120, 24);
    assert_eq!(plan.placed[0].rect.width, 44);
    assert_eq!(plan.placed[1].rect.width, 75);
    assert_eq!(plan.placed[1].rect.x, 45);

    // 再往右拖：左列变宽，右列停在最小宽 44
    assert!(columns.drag_to(120));
    let plan = columns.layout(120, 24);
    assert_eq!(plan.placed[0].rect.width, 75);
    assert_eq!(plan.placed[1].rect.width, 44);
}

#[test]
fn compressed_columns_drag_against_the_hard_floor() {
    let mut columns = columns(&[(chat("s-1"), 100), (chat("s-2"), 100)]);
    let left = columns.items()[0].id;
    let right = columns.items()[1].id;
    let plan = columns.layout(80, 24);
    assert_eq!(plan.placed[0].rect.width, 40, "压缩档先保住硬下限");

    // 当前 40/39 都低于最小宽 44：这一档的下限是硬下限 36
    assert!(columns.begin_resize(left, right, 40));
    assert!(columns.drag_to(20));
    let plan = columns.layout(80, 24);
    assert_eq!(plan.placed[0].rect.width, 36);
    assert_eq!(plan.placed[1].rect.width, 43);
}

#[test]
fn a_new_column_keeps_the_scale_after_a_drag() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    let left = columns.items()[0].id;
    let right = columns.items()[1].id;
    columns.layout(120, 24);
    assert!(columns.begin_resize(left, right, 60));
    assert!(columns.drag_to(70));

    // 权重已经变成像素量级：新列取平均值，不会一开就占掉半屏
    let opened = columns.open(Screen::Help, 200, OpenWidth::Auto);
    let Open::Opened(id) = opened else {
        panic!("新列应开出来：{opened:?}");
    };
    let weight = columns
        .items()
        .iter()
        .find(|column| column.id == id)
        .expect("新列")
        .weight;
    assert_eq!(weight, 59);
}

#[test]
fn closing_a_column_drops_the_drag() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Launchpad, 100)]);
    let left = columns.items()[0].id;
    let right = columns.items()[1].id;
    columns.layout(120, 24);
    assert!(columns.begin_resize(left, right, 60));
    assert!(columns.dragging().is_some());
    columns.close(Screen::Launchpad);
    assert!(columns.dragging().is_none());
}

#[test]
fn a_destroyed_anchor_closes_its_bound_screen() {
    let mut columns = columns(&[(chat("s-1"), 100), (files("root"), 100)]);
    columns.bind(files("root"), chat("s-1"), AnchorLife::Destroyed);
    let applied = columns.apply(vec![Op::Close(CloseScope::Column)]);
    assert!(applied.structural);
    assert_eq!(columns.items().len(), 1, "树跟着对话列一起关掉");
    assert_eq!(columns.screen(), &Screen::Launchpad);
    assert!(columns.bindings.is_empty(), "绑定随绑定屏一起清掉");
}

#[test]
fn a_parked_anchor_keeps_a_destroyed_binding() {
    let mut columns = columns(&[(chat("s-1"), 100), (files("root"), 100)]);
    columns.bind(files("root"), chat("s-1"), AnchorLife::Destroyed);
    assert!(columns.show(Screen::Settings));
    let mut applied = Applied::default();
    columns.reconcile_bindings(&mut applied);
    assert_eq!(columns.items().len(), 2, "锚屏退到返回栈不算销毁");
    assert_eq!(columns.items()[0].back, vec![chat("s-1")]);
}

#[test]
fn not_foreground_closes_when_the_anchor_is_covered() {
    let mut columns = columns(&[(chat("s-1"), 100), (files("root"), 100)]);
    columns.bind(files("root"), chat("s-1"), AnchorLife::NotForeground);
    assert!(columns.show(Screen::Settings));
    let mut applied = Applied::default();
    assert!(columns.reconcile_bindings(&mut applied));
    assert_eq!(columns.items().len(), 1);
    assert_eq!(columns.screen(), &Screen::Settings);
}

#[test]
fn a_folded_column_still_counts_as_foreground() {
    let mut columns = columns(&[(files("root"), 100), (chat("s-1"), 100)]);
    columns.bind(files("root"), chat("s-1"), AnchorLife::NotForeground);
    let plan = columns.layout(60, 24);
    assert_eq!(plan.folded, vec![columns.items()[1].id], "锚屏 chat 被折叠");
    let mut applied = Applied::default();
    assert!(!columns.reconcile_bindings(&mut applied));
    assert_eq!(columns.items().len(), 2, "折叠不触发 NotForeground");
}

#[test]
fn bindings_close_cascade() {
    let mut columns = columns(&[
        (chat("s-1"), 100),
        (files("root"), 100),
        (Screen::Help, 100),
    ]);
    columns.bind(Screen::Help, files("root"), AnchorLife::Destroyed);
    columns.bind(files("root"), chat("s-1"), AnchorLife::Destroyed);
    columns.apply(vec![Op::Close(CloseScope::Column)]);
    assert_eq!(columns.items().len(), 1, "树与帮助页依次关闭");
    assert_eq!(columns.screen(), &Screen::Launchpad);
}

#[test]
fn a_bound_screen_with_history_pops_instead_of_removing_the_column() {
    let mut columns = columns(&[
        (chat("s-1"), 100),
        (Screen::Help, 100),
        (Screen::Sessions, 100),
    ]);
    columns.items[1].back.push(Screen::Launchpad);
    columns.bind(Screen::Help, chat("s-1"), AnchorLife::Destroyed);
    columns.apply(vec![Op::Close(CloseScope::Column)]);
    assert_eq!(columns.items().len(), 2);
    assert_eq!(columns.items()[0].screen, Screen::Launchpad, "先弹返回栈");
    assert!(columns.items()[0].back.is_empty());
    assert_eq!(columns.items()[1].screen, Screen::Sessions);
}

#[test]
fn closing_the_bound_screen_drops_its_binding() {
    let mut columns = columns(&[(chat("s-1"), 100), (files("root"), 100)]);
    columns.bind(files("root"), chat("s-1"), AnchorLife::Destroyed);
    columns.focus_index(1);
    columns.apply(vec![Op::Close(CloseScope::Column)]);
    assert!(columns.bindings.is_empty(), "绑定屏自己关掉后不留死绑定");
    assert_eq!(columns.screen(), &chat("s-1"));
}

#[test]
fn a_binding_needs_both_screens_in_a_column() {
    let mut anchor_only = columns(&[(files("root"), 100)]);
    assert!(
        !anchor_only.bind(files("root"), chat("s-1"), AnchorLife::Destroyed),
        "锚屏不在列里"
    );
    assert!(anchor_only.bindings.is_empty());

    let mut screen_only = columns(&[(chat("s-1"), 100)]);
    assert!(
        !screen_only.bind(files("ghost"), chat("s-1"), AnchorLife::Destroyed),
        "绑定屏不在列里"
    );
    assert!(screen_only.bindings.is_empty());
}

#[test]
fn a_screen_cannot_bind_to_itself() {
    let mut columns = columns(&[(chat("s-1"), 100)]);
    columns.bind(chat("s-1"), chat("s-1"), AnchorLife::Destroyed);
    assert!(columns.bindings.is_empty());
}

#[test]
fn a_column_opens_at_a_percentage_of_the_frame() {
    let mut columns = WindowManager::single(chat("s-1"));
    let opened = columns.open(files("root"), 120, OpenWidth::Frame(30));
    assert!(matches!(opened, Open::Opened(_)));
    // 可用 119：树拿 36，对话拿剩下的 83
    let plan = columns.layout(120, 24);
    assert_eq!(
        plan.placed
            .iter()
            .map(|entry| entry.rect.width)
            .collect::<Vec<_>>(),
        vec![83, 36]
    );
}

#[test]
fn a_column_opens_at_a_percentage_of_the_source_column() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    columns.layout(200, 24);
    assert_eq!(columns.focused().width, 100, "来源列先排出来");
    // 来源列 100 → 目标 30；整除零头归最左列，树拿 31
    let opened = columns.open(files("root"), 200, OpenWidth::Source(30));
    assert!(matches!(opened, Open::Opened(_)));
    let plan = columns.layout(200, 24);
    assert_eq!(plan.placed[0].rect.width, 84);
    assert_eq!(plan.placed[1].rect.width, 31);
    assert_eq!(plan.placed[2].rect.width, 83, "右邻按权重让位");
}

#[test]
fn a_percentage_below_the_minimum_falls_back_to_the_minimum() {
    // 80 列单列：30% 是 24，低于文件树最小宽 28
    let mut columns = WindowManager::single(chat("s-1"));
    let opened = columns.open(files("root"), 80, OpenWidth::Source(30));
    assert!(matches!(opened, Open::Opened(_)));
    let plan = columns.layout(80, 24);
    assert_eq!(plan.placed[1].rect.width, 28);
}

#[test]
fn an_oversized_percentage_leaves_the_other_column_its_minimum() {
    let mut columns = WindowManager::single(chat("s-1"));
    let opened = columns.open(files("root"), 120, OpenWidth::Source(100));
    assert!(matches!(opened, Open::Opened(_)));
    // 120 可用 119：对话先保 44，树拿剩下的 75
    let plan = columns.layout(120, 24);
    assert_eq!(plan.placed[0].rect.width, 44);
    assert_eq!(plan.placed[1].rect.width, 75);
}

#[test]
fn a_percentage_is_fixed_once_and_then_drags_like_a_weight() {
    let mut columns = WindowManager::single(chat("s-1"));
    columns.open(files("root"), 120, OpenWidth::Frame(30));
    columns.layout(120, 24);
    let left = columns.items()[0].id;
    let right = columns.items()[1].id;
    // 开列后是普通权重列：分隔线照常拖动
    assert!(columns.begin_resize(left, right, 83));
    assert!(columns.drag_to(90));
    let plan = columns.layout(120, 24);
    assert_eq!(plan.placed[1].rect.x, 91);
    assert_eq!(plan.placed[1].rect.width, 29);
}

#[test]
fn a_folded_column_keeps_the_width_it_had_before_the_fold() {
    let mut columns = columns(&[
        (chat("s-1"), 100),
        (chat("s-2"), 100),
        (Screen::Sessions, 100),
    ]);
    columns.focus_right();
    columns.focus_right();
    let left = columns.items()[0].id;
    let middle = columns.items()[1].id;
    columns.layout(160, 24);

    assert!(columns.begin_resize(left, middle, 53));
    assert!(columns.drag_to(70));
    let plan = columns.layout(160, 24);
    assert_eq!(plan.placed[1].rect.width, 44);

    // 70 列：中列被折掉，左列与第三列还在
    let plan = columns.layout(70, 24);
    assert_eq!(plan.placed.len(), 2);
    assert!(plan.folded.contains(&middle));

    // 宽回来：中列按折叠前的 44 接上，而不是按压缩时看到的宽
    let plan = columns.layout(160, 24);
    assert_eq!(plan.placed.len(), 3);
    assert_eq!(plan.placed[1].rect.width, 44);
    assert_eq!(plan.placed[2].rect.width, 52);
}

fn trace(id: &str) -> Screen {
    Screen::Trajectory(SessionId::new(id))
}

#[test]
fn an_inset_lands_in_its_host_column_and_one_slot_holds_one_screen() {
    let mut columns = WindowManager::single(Screen::Sessions);
    let host = columns.focused().id;
    let (id, replaced) = columns
        .open_inset(trace("s-1"), host, "trace")
        .expect("槽位空着");
    assert!(replaced.is_empty());
    assert_eq!(columns.insets().count(), 1);
    assert_eq!(columns.inset_screen(id), Some(&trace("s-1")));
    assert!(columns.focus_inset(id));

    // 同一身份已经在子屏里：不再开第二块
    assert!(columns.open_inset(trace("s-1"), host, "trace").is_none());

    // 同一槽位换人：旧的一并交回，列里仍只有一块；旧块拿着键盘就交回宿主
    let (next, replaced) = columns
        .open_inset(trace("s-2"), host, "trace")
        .expect("槽位空着");
    assert_eq!(replaced, vec![trace("s-1")]);
    assert_eq!(columns.insets().count(), 1);
    assert_eq!(columns.focused_inset(), None);
    assert_ne!(id, next);

    // 宿主列已经不在了：放不下
    assert!(
        columns
            .open_inset(trace("s-3"), WindowId(99), "trace")
            .is_none()
    );
}

#[test]
fn opening_an_inset_unparks_the_same_screen_from_other_columns() {
    let mut columns = columns(&[(chat("s-1"), 100), (Screen::Sessions, 100)]);
    // 左列把另一条轨迹停进返回栈：它只是失效历史
    assert!(columns.show(trace("s-2")));
    assert!(columns.show(Screen::Help));
    assert!(columns.items()[0].back.contains(&trace("s-2")));

    // 右列把它嵌成子屏：左列的旧历史跟着摘掉，`Esc` 弹回来不会复活第二份
    let host = columns.items()[1].id;
    columns
        .open_inset(trace("s-2"), host, "trace")
        .expect("槽位空着");
    assert_eq!(columns.items()[0].back, vec![chat("s-1")]);
}

#[test]
fn an_inset_dies_with_the_screen_it_was_opened_on() {
    let mut columns = WindowManager::single(Screen::Sessions);
    let host = columns.focused().id;
    let (id, _) = columns
        .open_inset(trace("s-1"), host, "trace")
        .expect("槽位空着");
    assert!(columns.focus_inset(id));

    // 宿主屏换掉：结算时子屏一起收，只读屏交回 Unview
    columns.show(Screen::Help);
    let mut applied = Applied::default();
    assert!(columns.reconcile_insets(&mut applied));
    assert_eq!(columns.insets().count(), 0);
    assert_eq!(columns.focused_inset(), None);
    assert!(
        applied.commands.iter().any(
            |action| matches!(action, UiAction::Unview { session } if session.as_str() == "s-1")
        ),
        "{:?}",
        applied.commands
    );

    // 再结算一次就没东西可收了
    let mut applied = Applied::default();
    assert!(!columns.reconcile_insets(&mut applied));
}

#[test]
fn closing_a_column_hands_back_its_insets() {
    let mut columns = columns(&[(Screen::Sessions, 100), (chat("s-1"), 100)]);
    let host = columns.items()[0].id;
    columns
        .open_inset(trace("s-2"), host, "trace")
        .expect("槽位空着");
    let screens = columns.close(Screen::Launchpad).expect("有变化");
    assert_eq!(screens, vec![Screen::Sessions, trace("s-2")]);
}

#[test]
fn dropping_a_chat_column_hands_back_its_live_insets() {
    let mut columns = columns(&[(Screen::Launchpad, 100), (chat("s-1"), 100)]);
    columns.focus_index(1);
    columns
        .open_inset(trace("s-2"), columns.items()[1].id, "trace")
        .expect("槽位空着");
    let mut applied = Applied::default();
    assert!(columns.drop_session(&SessionId::new("s-1"), &mut applied));
    assert_eq!(columns.items().len(), 1);
    assert!(
        applied.commands.iter().any(
            |action| matches!(action, UiAction::Unview { session } if session.as_str() == "s-2")
        ),
        "{:?}",
        applied.commands
    );
}

#[test]
fn dropping_a_session_closes_its_trajectory_insets() {
    let mut columns = columns(&[(Screen::Sessions, 100), (chat("s-1"), 100)]);
    let (id, _) = columns
        .open_inset(trace("s-1"), columns.items()[0].id, "trace")
        .expect("槽位空着");
    assert!(columns.focus_inset(id));
    let mut applied = Applied::default();
    assert!(columns.drop_session(&SessionId::new("s-1"), &mut applied));
    assert_eq!(columns.insets().count(), 0, "轨迹子屏跟着会话一起收");
    assert_eq!(columns.focused_inset(), None);
}

#[test]
fn inset_rects_come_from_the_frame_and_expire_with_it() {
    let mut columns = WindowManager::single(Screen::Sessions);
    let host = columns.focused().id;
    let (id, _) = columns
        .open_inset(trace("s-1"), host, "trace")
        .expect("槽位空着");

    // 宿主这一帧报了槽位：整帧矩形登记下来，指针落进去就归它
    columns.set_inset_rect(id, Rect::new(80, 4, 40, 20));
    assert_eq!(
        columns.inset_at(tui_input::Point { x: 100, y: 10 }),
        Some((host, id))
    );
    assert!(
        columns
            .inset_at(tui_input::Point { x: 10, y: 10 })
            .is_none()
    );

    // 下一帧宿主不报：矩形清零，点击不再落进去
    columns.clear_inset_rects();
    assert!(
        columns
            .inset_at(tui_input::Point { x: 100, y: 10 })
            .is_none()
    );
}

#[test]
fn the_room_for_an_inset_follows_the_column_width() {
    let mut columns = WindowManager::single(Screen::Sessions);
    let host = columns.focused().id;
    assert!(columns.plans_of(host, 120).is_empty(), "没有子屏就不出计划");

    let (id, _) = columns
        .open_inset(trace("s-1"), host, "trace")
        .expect("槽位空着");
    // 120 列：会话屏最小 28 加一列分隔，45% 夹到 54
    let plan = columns.plans_of(host, 120);
    assert_eq!(plan[0].width, 54);
    assert_eq!(plan[0].id, id);
    // 34 列才让得出来；再窄宽度归零，宿主不让位，但计划还在
    assert_eq!(columns.plans_of(host, 63)[0].width, 34);
    assert_eq!(columns.plans_of(host, 62)[0].width, 0);
    assert_eq!(columns.plans_of(host, 62)[0].screen, trace("s-1"));
}

#[test]
fn removing_another_column_keeps_the_inset_focus() {
    let mut columns = columns(&[(Screen::Sessions, 100), (chat("s-1"), 100)]);
    let host = columns.items()[0].id;
    let (id, _) = columns
        .open_inset(trace("s-2"), host, "trace")
        .expect("槽位空着");
    assert!(columns.focus_inset(id));

    // 删的是另一列：子屏还活着，键盘不该被打回宿主
    columns.remove_at(1);
    assert_eq!(columns.focused_inset(), Some(id));
    assert_eq!(columns.focused_view(), &trace("s-2"));
}

#[test]
fn the_keyboard_can_be_handed_to_an_inset_or_taken_back() {
    let mut columns = columns(&[(Screen::Sessions, 100), (chat("s-1"), 100)]);
    let host = columns.items()[0].id;
    let (id, _) = columns
        .open_inset(trace("s-1"), host, "trace")
        .expect("槽位空着");
    assert_eq!(columns.focused_view(), &Screen::Sessions);

    // 焦点在第二列，交给子屏要连列一起搬回去
    assert!(columns.focus_inset(id));
    assert_eq!(columns.focused().id, host);
    assert_eq!(columns.focused_view(), &trace("s-1"));

    // 换列即交回宿主屏
    assert!(columns.focus_right());
    assert_eq!(columns.focused_inset(), None);
    assert_eq!(columns.focused_view(), &chat("s-1"));
}
