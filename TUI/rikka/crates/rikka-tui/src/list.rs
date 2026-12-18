//! 列表的交互游标：选中项、悬停高亮与可见窗口
//!
//! 选中项只由键盘和点击改变；悬停只提示指针所在行，不参与任何动作。滚轮
//! 只移动可见窗口，滚动之后窗口与选中项脱钩，直到下一次选中动作把窗口
//! 重新对齐。窗口一变，指针下的内容也换了，悬停下标要跟着窗口位移

/// 未排版前的可见行数；只影响首帧之前到达的事件，第一帧 `set_visible`
/// 之后事件与绘制共用排版结果
const DEFAULT_VISIBLE: usize = 8;

#[derive(Debug, Clone, Copy)]
pub struct ListCursor {
    selected: usize,
    hover: Option<usize>,
    offset: usize,
    visible: usize,
    detached: bool,
    /// 上次 `clamp` 的数据长度；长度变了，旧悬停下标就不再指向原来那一项
    last_len: Option<usize>,
}

impl Default for ListCursor {
    fn default() -> Self {
        Self {
            selected: 0,
            hover: None,
            offset: 0,
            visible: DEFAULT_VISIBLE,
            detached: false,
            last_len: None,
        }
    }
}

impl ListCursor {
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// 指针所在行；只画弱底色，不参与确认
    pub fn hover(&self) -> Option<usize> {
        self.hover
    }

    pub fn set_visible(&mut self, visible: usize) {
        self.visible = visible.max(1);
    }

    /// 悬停只改高亮，不动选中项
    pub fn set_hover(&mut self, hover: Option<usize>, len: usize) -> bool {
        let hover = hover.filter(|index| *index < len);
        if hover == self.hover {
            return false;
        }
        self.hover = hover;
        true
    }

    pub fn clear_hover(&mut self) -> bool {
        self.hover.take().is_some()
    }

    /// 点击或过滤后直接指定选中项；窗口重新对齐
    pub fn select(&mut self, index: usize, len: usize) -> bool {
        let index = index.min(len.saturating_sub(1));
        let changed = self.selected != index || self.detached || self.hover.is_some();
        self.selected = index;
        self.hover = None;
        self.detached = false;
        changed
    }

    /// 只改选中项，不碰悬停与窗口：窗口自己按行（组头占行）算的列表用这个
    pub fn set_selected(&mut self, index: usize, len: usize) -> bool {
        let index = index.min(len.saturating_sub(1));
        let changed = self.selected != index;
        self.selected = index;
        changed
    }

    /// 点中的行本就在指针下，窗口不能动：选中它时保留当前窗口，行不会从
    /// 指针下滑走。行不在窗口里（点击本不该发生）才退回对齐到选中项
    pub fn select_keeping_window(&mut self, index: usize, len: usize) -> bool {
        let start = self.start(len);
        let in_window = index >= start && index < start.saturating_add(self.visible).min(len);
        if !in_window {
            return self.select(index, len);
        }
        let changed = self.selected != index || self.detached || self.hover.is_some();
        self.selected = index;
        self.hover = None;
        self.offset = start;
        self.detached = true;
        changed
    }

    /// 过滤条件变化：回到首行，窗口回到顶部
    pub fn reset(&mut self) -> bool {
        let changed =
            self.selected != 0 || self.detached || self.offset != 0 || self.hover.is_some();
        self.selected = 0;
        self.hover = None;
        self.detached = false;
        self.offset = 0;
        changed
    }

    /// 键盘移动选中项；窗口重新跟上，指针下的悬停行随窗口位移
    pub fn move_selection(&mut self, delta: i32, len: usize) -> bool {
        let before = self.start(len);
        let mut changed = self.clamp(len);
        if len == 0 || delta == 0 {
            return changed;
        }
        let next = if delta < 0 {
            self.selected.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            self.selected.saturating_add(delta as usize).min(len - 1)
        };
        changed |= next != self.selected || self.detached;
        self.selected = next;
        self.detached = false;
        let hover = shift_hover(self.hover, before, self.start(len), len, self.visible);
        changed |= hover != self.hover;
        self.hover = hover;
        changed
    }

    /// 滚轮只移动可见窗口，选中项原地不动；指针没动，悬停按窗口位移跟着走
    pub fn scroll(&mut self, delta: i32, len: usize) -> bool {
        if len == 0 || delta == 0 {
            return false;
        }
        let before = self.start(len);
        let max = len.saturating_sub(self.visible);
        let next = i32::try_from(before)
            .unwrap_or(i32::MAX)
            .saturating_add(delta)
            .clamp(0, i32::try_from(max).unwrap_or(i32::MAX)) as usize;
        if next == before && !self.detached {
            return false;
        }
        let hover = shift_hover(self.hover, before, next, len, self.visible);
        let changed = next != before || hover != self.hover;
        self.hover = hover;
        self.offset = next;
        self.detached = true;
        changed
    }

    /// 数据长度变化时旧悬停失效；再把选中项、悬停与窗口收敛到新长度内
    pub fn clamp(&mut self, len: usize) -> bool {
        let cleared = if self.last_len.is_some_and(|last| last != len) {
            self.clear_hover()
        } else {
            false
        };
        self.last_len = Some(len);
        let selected = self.selected.min(len.saturating_sub(1));
        let hover = self.hover.filter(|index| *index < len);
        let offset = self.offset.min(len.saturating_sub(self.visible));
        let changed =
            cleared || selected != self.selected || hover != self.hover || offset != self.offset;
        self.selected = selected;
        self.hover = hover;
        self.offset = offset;
        changed
    }

    /// 可见窗口起点：未脱钩时跟着选中项，脱钩后停在自己滚到的位置
    pub fn start(&self, len: usize) -> usize {
        let max = len.saturating_sub(self.visible);
        if self.detached {
            self.offset.min(max)
        } else {
            self.selected
                .min(len.saturating_sub(1))
                .saturating_sub(self.visible - 1)
                .min(max)
        }
    }
}

/// 行命中 id 是 `{prefix}{index}`；前缀不符时没有行号，上界由调用方给
pub fn parse_row(id: &str, prefix: &str) -> Option<usize> {
    id.strip_prefix(prefix)?.parse().ok()
}

/// 行命中 id 是 `{prefix}{index}`：前缀不符或越界都算没命中
pub fn row_index(id: &str, prefix: &str, len: usize) -> Option<usize> {
    parse_row(id, prefix).filter(|index| *index < len)
}

/// 指针下的行号；指针不在本列表的行上时为 `None`，正是清悬停要的值
pub fn hover_row(target: Option<&str>, prefix: &str, len: usize) -> Option<usize> {
    target.and_then(|id| row_index(id, prefix, len))
}

/// 环形定位：从 `selected` 的下一个开始扫描，返回首个满足 `hit` 的行号；
/// 一圈都没有时返回 `None`，选中项不动
pub fn find_next<T>(items: &[T], selected: usize, hit: impl Fn(&T) -> bool) -> Option<usize> {
    let len = items.len();
    if len == 0 {
        return None;
    }
    let start = selected.min(len - 1);
    (1..=len)
        .map(|step| (start + step) % len)
        .find(|index| hit(&items[*index]))
}

/// 名字的第一个字符与该字母按大小写不敏感比较
pub fn initial_matches(name: &str, letter: char) -> bool {
    name.chars()
        .next()
        .is_some_and(|first| first.to_lowercase().eq(letter.to_lowercase()))
}

/// 鼠标点击如何触发进入。选择器、补全、历史、轨迹、最近会话与审批选项
/// 单击即进入；会话列表与文件选择器要双击，单击只把选中挪到指针下那一行
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickEntry {
    Single,
    Double,
}

impl ClickEntry {
    /// 这一次点击是否已经够到进入的点击数
    pub fn activates(self, clicks: u8) -> bool {
        match self {
            Self::Single => clicks >= 1,
            Self::Double => clicks >= 2,
        }
    }
}

/// 列表行点击的共用落点：单击把选中挪到指针下那一行，窗口保持原地，
/// 行不会从指针下滑走；`entry` 决定要几下才进入。命中不是本列表的行
/// 返回 `None`，否则给出进入的行号与这一下是否已经够到进入
pub fn click_row(
    cursor: &mut ListCursor,
    id: &str,
    prefix: &str,
    len: usize,
    clicks: u8,
    entry: ClickEntry,
) -> Option<(usize, bool)> {
    let index = row_index(id, prefix, len)?;
    cursor.select_keeping_window(index, len);
    Some((index, entry.activates(clicks)))
}

/// 不建游标的整列表（会话屏的工作区栏）只有选中项：窗口起点要让选中行
/// 始终落在可见范围内
pub fn window_start(selected: usize, visible: usize, total: usize) -> usize {
    if visible == 0 {
        return 0;
    }
    selected
        .saturating_sub(visible.saturating_sub(1))
        .min(total.saturating_sub(visible))
}

/// 窗口从 `from` 移到 `to`：指针没动，它下面换成了平移后的数据项。旧悬停
/// 不在旧窗口里、或平移后越界时直接失效
pub fn shift_hover(
    hover: Option<usize>,
    from: usize,
    to: usize,
    len: usize,
    visible: usize,
) -> Option<usize> {
    let shift = to as i64 - from as i64;
    hover.and_then(|index| {
        (index >= from && index < from.saturating_add(visible).min(len))
            .then_some(index as i64 + shift)
            .filter(|next| *next >= 0 && *next < len as i64)
            .map(|next| next as usize)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_moves_the_window_without_touching_the_selection() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        cursor.select(5, 10);
        assert_eq!(cursor.selected(), 5);
        assert_eq!(cursor.start(10), 3);

        assert!(cursor.scroll(1, 10));
        assert_eq!(cursor.selected(), 5, "wheel must not move the selection");
        assert_eq!(cursor.start(10), 4);

        assert!(cursor.scroll(-1, 10));
        assert_eq!(cursor.start(10), 3);
    }

    #[test]
    fn keyboard_re_attaches_the_window_to_the_selection() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        cursor.select(5, 10);
        cursor.scroll(-3, 10);
        assert_eq!(cursor.start(10), 0);

        assert!(cursor.move_selection(1, 10));
        assert_eq!(cursor.selected(), 6);
        assert_eq!(
            cursor.start(10),
            4,
            "the window follows the selection again"
        );
    }

    #[test]
    fn scrolling_clamps_at_both_ends() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        assert!(!cursor.scroll(-1, 10), "already at the top");
        assert!(!cursor.scroll(1, 2), "shorter than the window");
    }

    #[test]
    fn hover_never_moves_the_selection() {
        let mut cursor = ListCursor::default();
        cursor.select(1, 5);
        assert!(cursor.set_hover(Some(3), 5));
        assert_eq!(cursor.hover(), Some(3));
        assert_eq!(cursor.selected(), 1);

        assert!(cursor.set_hover(Some(9), 5), "超出范围的行清掉悬停");
        assert_eq!(cursor.hover(), None);
        assert_eq!(cursor.selected(), 1);

        assert!(cursor.set_hover(Some(3), 5));
        cursor.move_selection(1, 5);
        assert_eq!(cursor.selected(), 2, "键盘从选中行出发，不看悬停");
        assert_eq!(cursor.hover(), Some(3));
    }

    #[test]
    fn wheel_moves_the_hover_along_with_the_window() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        cursor.clamp(10);
        assert!(cursor.set_hover(Some(1), 10));
        assert_eq!(cursor.hover(), Some(1));

        assert!(cursor.scroll(1, 10));
        assert_eq!(cursor.hover(), Some(2), "指针下现在是下一项");
        assert_eq!(cursor.selected(), 0, "选中项仍不动");
        assert!(cursor.scroll(1, 10));
        assert_eq!(cursor.hover(), Some(3));
        assert!(cursor.scroll(-2, 10));
        assert_eq!(cursor.hover(), Some(1));
    }

    #[test]
    fn keyboard_window_shift_keeps_the_hover_under_the_pointer() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        cursor.select(0, 10);
        assert!(cursor.set_hover(Some(2), 10));
        for _ in 0..3 {
            cursor.move_selection(1, 10);
        }
        assert_eq!(cursor.selected(), 3);
        assert_eq!(cursor.start(10), 1);
        assert_eq!(cursor.hover(), Some(3), "指针那一行现在显示第 4 项");
    }

    #[test]
    fn a_hover_outside_the_window_is_dropped_on_wheel() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        cursor.select(8, 10);
        assert_eq!(cursor.start(10), 6);
        assert!(cursor.set_hover(Some(1), 10));

        assert!(cursor.scroll(-1, 10));
        assert_eq!(cursor.hover(), None);
        assert_eq!(cursor.selected(), 8);
    }

    #[test]
    fn clamp_drops_hover_only_when_the_data_length_changes() {
        let mut cursor = ListCursor::default();
        cursor.clamp(5);
        assert!(cursor.set_hover(Some(3), 5));
        assert!(!cursor.clamp(5), "候选没变时悬停要留着");
        assert_eq!(cursor.hover(), Some(3));

        assert!(cursor.clamp(2), "候选重建后旧下标不可信");
        assert_eq!(cursor.hover(), None);
        assert!(!cursor.clamp(2));
    }

    #[test]
    fn reset_returns_to_the_first_row() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(2);
        cursor.select(4, 10);
        cursor.set_hover(Some(5), 10);
        assert!(cursor.reset());
        assert_eq!(cursor.selected(), 0);
        assert_eq!(cursor.hover(), None);
        assert_eq!(cursor.start(10), 0);
        assert!(!cursor.reset());
    }

    #[test]
    fn window_start_keeps_the_selected_row_visible() {
        assert_eq!(window_start(0, 5, 20), 0);
        assert_eq!(window_start(4, 5, 20), 0);
        assert_eq!(window_start(5, 5, 20), 1);
        assert_eq!(window_start(19, 5, 20), 15);
        assert_eq!(window_start(3, 5, 3), 0, "总数不足一屏时停在顶部");
        assert_eq!(window_start(19, 0, 20), 0, "没有可见行就不许开窗");
    }

    #[test]
    fn clicking_keeps_the_window_under_the_pointer() {
        let mut cursor = ListCursor::default();
        cursor.set_visible(3);
        cursor.select(8, 10);
        assert_eq!(cursor.start(10), 6);

        cursor.set_hover(Some(7), 10);
        assert!(cursor.select_keeping_window(7, 10));
        assert_eq!(cursor.selected(), 7);
        assert_eq!(cursor.start(10), 6, "窗口不能挪动，点击的行要留在指针下");
        assert_eq!(cursor.hover(), None);
    }

    #[test]
    fn click_row_selects_first_and_returns_entry_only_when_the_clicks_allow_it() {
        let mut cursor = ListCursor::default();
        assert_eq!(
            click_row(&mut cursor, "row:3", "row:", 5, 1, ClickEntry::Double),
            Some((3, false)),
            "双击列表的第一下只挪选中"
        );
        assert_eq!(cursor.selected(), 3);
        assert_eq!(
            click_row(&mut cursor, "row:2", "row:", 5, 2, ClickEntry::Double),
            Some((2, true)),
            "第二下才够到进入"
        );
        assert_eq!(cursor.selected(), 2);
        assert_eq!(
            click_row(&mut cursor, "row:4", "row:", 5, 1, ClickEntry::Single),
            Some((4, true)),
            "单击列表第一下就进入"
        );
        assert_eq!(cursor.selected(), 4);
        assert_eq!(
            click_row(&mut cursor, "other:1", "row:", 5, 1, ClickEntry::Double),
            None,
            "不是本列表的行不碰选中"
        );
        assert_eq!(
            click_row(&mut cursor, "row:9", "row:", 5, 1, ClickEntry::Double),
            None,
            "越界的行号不算命中"
        );
        assert_eq!(cursor.selected(), 4);
    }

    #[test]
    fn a_cyclic_scan_finds_the_next_hit_and_wraps_around() {
        let names = ["alpha", "beta", "bravo", "charlie"];
        let hit = |name: &&str| initial_matches(name, 'b');
        assert_eq!(find_next(&names, 0, hit), Some(1));
        assert_eq!(
            find_next(&names, 1, |name| initial_matches(name, 'A')),
            Some(0),
            "大小写不敏感，绕回开头才找到"
        );
        assert_eq!(
            find_next(&names, 3, |name| initial_matches(name, 'c')),
            Some(3),
            "整圈后落回自己"
        );
        assert_eq!(
            find_next(&names, 0, |name| initial_matches(name, 'z')),
            None
        );
        assert_eq!(find_next::<&str>(&[], 0, |_| true), None);
    }

    #[test]
    fn skipped_rows_and_wide_letters_stay_out_of_the_jump() {
        let rows = [("alpha", true), ("bravo", false), ("中文", true)];
        let hit = |row: &(&str, bool)| row.1 && initial_matches(row.0, 'b');
        assert_eq!(find_next(&rows, 0, hit), None, "不参与的行直接跳过");
        assert_eq!(
            find_next(&rows, 2, |row| row.1 && initial_matches(row.0, '中')),
            Some(2)
        );
        assert_eq!(
            find_next(&rows, 0, |row| row.1 && initial_matches(row.0, 'ā')),
            None
        );
    }
}
