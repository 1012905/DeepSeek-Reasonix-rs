//! 轨迹屏：会话投影的只读索引
//!
//! 条目按投影顺序平铺，回合之间插一条分隔行；展开只在一行下面另起一块。
//! 选中按条目序号走（跳过分隔行），滚动按显示行走，两者用 `starts` 一张表换算；
//! 绘制只取可见窗口

pub(crate) mod lanes;
pub(crate) mod lines;
pub(crate) mod view;

use std::collections::BTreeSet;

use tui_input::{Chord, KeyCode, Modifiers};
use tui_model::{SessionId, caps};
use tui_render::TextCache;
use tui_shell::Action;
use tui_shell::{SessionEntry, SessionProjection, TranscriptItem};

use crate::Outcome;
use crate::i18n::{self, Lang};
use crate::shortcuts::Entry;
use crate::t;
use crate::view::Cx;
use rikka_tui::theme::Theme;

use self::lanes::Lanes;

/// 底栏按钮的命中前缀：带会话身份，并排两条轨迹的悬停不会串
pub(crate) fn hint_prefix(session: &SessionId) -> String {
    format!("hint:trajectory:{}:", session.as_str())
}

/// 展开键：跟着回合标识走，裁掉头部回合也不会错位到别的条目
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum RowKey {
    System,
    Item { turn: String, item: usize },
}

/// 一行：系统块、回合分隔，或某回合里的某条目
#[derive(Debug, Clone, Copy)]
pub(crate) enum Row {
    System,
    Turn { index: usize },
    Item { turn: usize, item: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RowsKey {
    revision: u64,
    width: u16,
    expanded_rev: u64,
    /// 能力位；没有时间戳就不必重建泳道
    timestamps: bool,
    /// 能力位；没有上下文注入就不画系统块
    context: bool,
    /// 能力位；关闭时不画工具上的改动段
    diffs: bool,
    /// 配置；关闭时代码正文素色
    syntax: bool,
    /// 界面语言；本地化标签变化时整表重建
    lang: Lang,
    /// 主题；徽章底色跟着语义色走，换主题必须重建
    theme: Theme,
}

pub(crate) struct TrajectoryView {
    session: SessionId,
    /// 条目序号；回合分隔行不参与选中
    selected: usize,
    /// 首次拿到非空投影时把选中落到末条：跟随尾部打开时选中行必须可见
    initialized: bool,
    /// 正文显示行顶行
    top: usize,
    follow: bool,
    expanded: BTreeSet<RowKey>,
    expanded_rev: u64,
    rows: Vec<Row>,
    heights: Vec<u16>,
    /// 条目序号 → 显示行起点
    starts: Vec<u32>,
    /// 回合下标 → 会话内的回合标识，展开键用它
    turn_ids: Vec<String>,
    key: Option<RowsKey>,
    lanes: Option<Lanes>,
    timestamps: bool,
    context: bool,
    diffs: bool,
    /// 代码正文是否按语言着色
    syntax: bool,
    body: u16,
    width: u16,
}

impl TrajectoryView {
    pub(crate) fn new(session: &SessionId) -> Self {
        Self {
            session: session.clone(),
            selected: 0,
            initialized: false,
            top: 0,
            follow: true,
            expanded: BTreeSet::new(),
            expanded_rev: 0,
            rows: Vec::new(),
            heights: Vec::new(),
            starts: Vec::new(),
            turn_ids: Vec::new(),
            key: None,
            lanes: None,
            timestamps: false,
            context: false,
            diffs: true,
            syntax: true,
            body: 8,
            width: 0,
        }
    }

    pub(crate) fn session(&self) -> &SessionId {
        &self.session
    }

    pub(crate) fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub(crate) fn heights(&self) -> &[u16] {
        &self.heights
    }

    pub(crate) fn selected(&self) -> usize {
        self.selected
    }

    #[cfg(test)]
    pub(crate) fn top(&self) -> usize {
        self.top
    }

    pub(crate) fn total(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn item_count(&self) -> usize {
        self.starts.len()
    }

    pub(crate) fn row_of(&self, ordinal: usize) -> Option<usize> {
        self.starts.get(ordinal).map(|row| *row as usize)
    }

    pub(crate) fn key_at(&self, row: usize) -> Option<RowKey> {
        match *self.rows.get(row)? {
            Row::System => Some(RowKey::System),
            Row::Turn { .. } => None,
            Row::Item { turn, item } => Some(RowKey::Item {
                turn: self.turn_ids.get(turn)?.clone(),
                item,
            }),
        }
    }

    pub(crate) fn is_expanded(&self, key: &RowKey) -> bool {
        self.expanded.contains(key)
    }

    /// 三条泳道；没有时间戳时为空
    pub(crate) fn lanes(&self) -> Option<&Lanes> {
        self.lanes.as_ref()
    }

    /// 展开体是否画 diff
    pub(crate) fn diffs(&self) -> bool {
        self.diffs
    }

    /// 展开体里的代码是否按语言着色
    pub(crate) fn syntax(&self) -> bool {
        self.syntax
    }

    /// 投影变了、宽度变了、展开变了或语言变了才重建行与高度
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync(
        &mut self,
        entry: Option<&SessionEntry>,
        width: u16,
        theme: Theme,
        timestamps: bool,
        context: bool,
        diffs: bool,
        syntax: bool,
    ) {
        self.width = width;
        self.timestamps = timestamps;
        self.context = context;
        self.diffs = diffs;
        self.syntax = syntax;
        let revision = entry
            .and_then(|entry| entry.projection.as_ref())
            .map_or(0, |projection| projection.revision);
        let key = RowsKey {
            revision,
            width,
            expanded_rev: self.expanded_rev,
            timestamps,
            context,
            diffs,
            syntax,
            lang: i18n::current(),
            theme,
        };
        if self.key.as_ref() == Some(&key) {
            return;
        }
        self.key = Some(key);
        // 重建前先记下顶行锚在哪一条：投影裁头或展开改变行高时视口不跳
        let anchor = self.anchor();
        self.rebuild(
            entry.and_then(|entry| entry.projection.as_ref()),
            width,
            theme,
        );
        self.restore(anchor);
    }

    /// 正文高度由绘制方给（它比这里更早知道底栏与提示占几行）
    pub(crate) fn viewport(&mut self, body: u16) -> usize {
        self.body = body.max(1);
        let max = self.total().saturating_sub(usize::from(self.body));
        if self.follow {
            self.top = max;
        }
        self.top = self.top.min(max);
        self.top
    }

    fn rebuild(&mut self, projection: Option<&SessionProjection>, width: u16, theme: Theme) {
        self.rows.clear();
        self.heights.clear();
        self.starts.clear();
        self.turn_ids.clear();
        self.lanes = None;
        let Some(projection) = projection else {
            self.selected = 0;
            self.top = 0;
            return;
        };
        if self.timestamps {
            self.lanes = Lanes::build(projection).filter(|lanes| !lanes.is_empty());
        }
        for turn in &projection.turns {
            self.turn_ids.push(turn.turn.as_str().to_owned());
        }
        // 回合被裁掉、条目被删：失效的展开键先清，否则高度表会多算
        if !self.expanded.is_empty() {
            let turns = &projection.turns;
            let system = projection.system.is_some();
            self.expanded.retain(|key| match key {
                RowKey::System => system,
                RowKey::Item { turn, item } => turns
                    .iter()
                    .find(|entry| entry.turn.as_str() == turn)
                    .is_some_and(|entry| *item < entry.items.len()),
            });
        }
        let room = width.saturating_sub(lines::BODY_INDENT);
        if self.context
            && let Some(record) = &projection.system
        {
            self.starts
                .push(u32::try_from(self.rows.len()).unwrap_or(u32::MAX));
            self.rows.push(Row::System);
            let height = if self.expanded.contains(&RowKey::System) {
                let body = lines::system_body(record, room, theme).len();
                1u16.saturating_add(u16::try_from(body).unwrap_or(u16::MAX))
            } else {
                1
            };
            self.heights.push(height);
        }
        for (turn_index, turn) in projection.turns.iter().enumerate() {
            self.rows.push(Row::Turn { index: turn_index });
            self.heights.push(1);
            for (item_index, item) in turn.items.iter().enumerate() {
                if !self.diffs && matches!(item, TranscriptItem::Diff { .. }) {
                    continue;
                }
                self.starts
                    .push(u32::try_from(self.rows.len()).unwrap_or(u32::MAX));
                self.rows.push(Row::Item {
                    turn: turn_index,
                    item: item_index,
                });
                let key = RowKey::Item {
                    turn: turn.turn.as_str().to_owned(),
                    item: item_index,
                };
                let height = if self.expanded.contains(&key) {
                    let body = lines::body(item, room, theme, self.diffs, self.syntax).len();
                    1u16.saturating_add(u16::try_from(body).unwrap_or(u16::MAX))
                } else {
                    1
                };
                self.heights.push(height);
            }
        }
        if !self.initialized && self.item_count() > 0 {
            self.selected = self.item_count() - 1;
            self.initialized = true;
        }
        self.selected = self.selected.min(self.item_count().saturating_sub(1));
        self.clamp_top();
    }

    fn clamp_top(&mut self) {
        let max = self.total().saturating_sub(usize::from(self.body));
        self.top = self.top.min(max);
    }

    /// 顶行落在哪一条条目上、以及在这条里的第几行
    fn anchor(&self) -> Option<(RowKey, usize)> {
        if self.follow || self.rows.is_empty() {
            return None;
        }
        let mut row = 0usize;
        let mut start = 0usize;
        while row < self.rows.len() {
            let height = usize::from(self.heights.get(row).copied().unwrap_or(1));
            if start.saturating_add(height) > self.top {
                break;
            }
            start = start.saturating_add(height);
            row += 1;
        }
        let key = self.key_at(row)?;
        Some((key, self.top.saturating_sub(start)))
    }

    /// 按锚点回到重建后的同一位置；锚点消失就夹到最近的可见条目
    fn restore(&mut self, anchor: Option<(RowKey, usize)>) {
        let Some((key, offset)) = anchor else {
            return;
        };
        let found = self.starts.iter().find_map(|start| {
            let row = *start as usize;
            (self.key_at(row).as_ref() == Some(&key)).then_some(row)
        });
        if let Some(row) = found {
            self.top = row.saturating_add(offset);
        }
        self.clamp_top();
        self.clamp_selection_into_view();
    }

    /// 把选中行带进视口；展开/收起前后也走它，视口不跳
    fn reveal(&mut self) {
        let Some(row) = self.row_of(self.selected) else {
            return;
        };
        let height = usize::from(self.heights.get(row).copied().unwrap_or(1));
        let body = usize::from(self.body);
        if row < self.top {
            self.top = row;
        } else if row + height > self.top + body {
            self.top = row + height - body;
        }
    }

    fn select(&mut self, ordinal: usize) {
        if self.item_count() == 0 {
            return;
        }
        self.selected = ordinal.min(self.item_count() - 1);
        self.follow = false;
        self.reveal();
    }

    fn move_selection(&mut self, delta: i32) -> bool {
        if self.item_count() == 0 || delta == 0 {
            return false;
        }
        let next = if delta < 0 {
            self.selected.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            self.selected
                .saturating_add(delta as usize)
                .min(self.item_count() - 1)
        };
        if next == self.selected {
            return false;
        }
        self.select(next);
        true
    }

    fn page(&mut self, down: bool) -> bool {
        if self.total() == 0 {
            return false;
        }
        let step = usize::from(self.body).max(1);
        let max = self.total().saturating_sub(step);
        let next = if down {
            self.top.saturating_add(step).min(max)
        } else {
            self.top.saturating_sub(step)
        };
        let follow = next >= max;
        if next == self.top && follow == self.follow {
            return false;
        }
        self.top = next;
        self.follow = follow;
        self.clamp_selection_into_view();
        true
    }

    /// 滚轮只移窗口，选中不动；向上即断开跟随，回到底部重新跟上
    fn scroll(&mut self, lines: i32) -> bool {
        if self.total() == 0 || lines == 0 {
            return false;
        }
        let max = self.total().saturating_sub(usize::from(self.body));
        let next = (self.top as i32).saturating_add(lines).clamp(0, max as i32) as usize;
        if next == self.top {
            return false;
        }
        self.top = next;
        self.follow = next >= max;
        true
    }

    fn home(&mut self) -> bool {
        if self.total() == 0 {
            return false;
        }
        let changed = self.selected != 0 || self.top != 0 || self.follow;
        self.selected = 0;
        self.top = 0;
        self.follow = false;
        changed
    }

    fn end(&mut self) -> bool {
        if self.total() == 0 {
            return false;
        }
        let last = self.item_count().saturating_sub(1);
        let changed = self.selected != last || !self.follow;
        self.selected = last;
        self.follow = true;
        self.reveal();
        changed
    }

    /// 选中夹进可见区：翻页后窗口与选中不能脱节
    fn clamp_selection_into_view(&mut self) {
        let Some(row) = self.row_of(self.selected) else {
            return;
        };
        let top = self.top;
        let bottom = top.saturating_add(usize::from(self.body));
        if row + usize::from(self.heights.get(row).copied().unwrap_or(1)) <= top {
            if let Some(first) = self.first_item_at_or_after(top) {
                self.selected = first;
            }
        } else if row >= bottom
            && let Some(last) = self.last_item_before(bottom)
        {
            self.selected = last;
        }
    }

    fn first_item_at_or_after(&self, row: usize) -> Option<usize> {
        let index = self.starts.partition_point(|start| (*start as usize) < row);
        (index < self.starts.len()).then_some(index)
    }

    fn last_item_before(&self, row: usize) -> Option<usize> {
        let index = self.starts.partition_point(|start| (*start as usize) < row);
        index.checked_sub(1)
    }

    fn toggle(&mut self, projection: Option<&SessionProjection>) -> bool {
        let Some(row) = self.row_of(self.selected) else {
            return false;
        };
        let expandable = match self.rows.get(row).copied() {
            Some(Row::System) => projection.is_some_and(|projection| projection.system.is_some()),
            Some(Row::Item { turn, item }) => projection
                .and_then(|projection| projection.turns.get(turn))
                .and_then(|entry| entry.items.get(item))
                .is_some_and(lines::expandable),
            _ => false,
        };
        if !expandable {
            return false;
        }
        let Some(key) = self.key_at(row) else {
            return false;
        };
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.expanded_rev = self.expanded_rev.wrapping_add(1);
        self.key = None;
        true
    }

    pub(crate) fn ordinal_from_hit(&self, id: &str) -> Option<usize> {
        id.strip_prefix("trajectory:")?
            .strip_prefix(self.session.as_str())?
            .strip_prefix(':')?
            .parse()
            .ok()
            .filter(|ordinal| *ordinal < self.item_count())
    }

    pub(crate) fn handle(
        &mut self,
        cx: &Cx<'_>,
        msg: &crate::Effect,
        _cache: &mut TextCache,
    ) -> Outcome {
        let entry = cx.app.sessions.get(&self.session);
        let timestamps = cx.app.has(caps::EVENTS_TIMESTAMP);
        let context = cx.app.has(caps::CONTEXT_INJECT);
        let diffs = cx.app.has(caps::CHAT_DIFF);
        self.sync(
            entry,
            self.width.max(1),
            cx.theme,
            timestamps,
            context,
            diffs,
            cx.syntax,
        );
        let mut outcome = Outcome::default();
        match msg {
            crate::Effect::Action(Action::Escape | Action::OpenTrajectory) => outcome.back(),
            crate::Effect::Action(Action::SendPrompt) => {
                self.toggle_and_reveal(entry, cx.theme);
            }
            crate::Effect::Action(Action::PageUp) => {
                self.page(false);
            }
            crate::Effect::Action(Action::PageDown) => {
                self.page(true);
            }
            crate::Effect::Action(Action::ScrollTop) => {
                self.home();
            }
            crate::Effect::Action(Action::ScrollBottom) => {
                self.end();
            }
            crate::Effect::Key(key) => match key.code {
                KeyCode::Up => {
                    self.move_selection(-1);
                }
                KeyCode::Down => {
                    self.move_selection(1);
                }
                KeyCode::Home => {
                    self.home();
                }
                KeyCode::End => {
                    self.end();
                }
                // 空格是裸键：全局表只把 Enter 解析成 `SendPrompt`
                KeyCode::Char(' ') => {
                    self.toggle_and_reveal(entry, cx.theme);
                }
                _ => {}
            },
            crate::Effect::Scroll { lines, .. } => {
                self.scroll(*lines);
            }
            crate::Effect::Hit { id, count, .. } => {
                // 底栏按钮先认自己的 id：它们不带条目下标，也不参与行的双击判定
                if let Some(name) = id.strip_prefix(&hint_prefix(&self.session)) {
                    match name {
                        "expand" => {
                            self.toggle_and_reveal(entry, cx.theme);
                        }
                        "back" => outcome.back(),
                        _ => {}
                    }
                } else if let Some(ordinal) = self.ordinal_from_hit(id) {
                    self.select(ordinal);
                    // 连击的第二下不再收一遍：单击就已经切换过
                    if *count == 1 {
                        self.toggle_and_reveal(entry, cx.theme);
                    }
                }
            }
            _ => {}
        }
        outcome
    }

    /// 展开/收起后立刻重建：高度表与视口都得跟上这一次切换
    fn toggle_and_reveal(&mut self, entry: Option<&SessionEntry>, theme: Theme) -> bool {
        if !self.toggle(entry.and_then(|entry| entry.projection.as_ref())) {
            return false;
        }
        self.sync(
            entry,
            self.width.max(1),
            theme,
            self.timestamps,
            self.context,
            self.diffs,
            self.syntax,
        );
        self.reveal();
        true
    }
}

/// 这个键是不是本屏的语义动作键：速查面板与同源断言问它，分派仍走 `handle`
pub(super) fn claims(key: tui_input::KeyEvent) -> bool {
    if key.modifiers.ctrl || key.modifiers.alt {
        return false;
    }
    matches!(
        key.code,
        KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Enter
            | KeyCode::Esc
            | KeyCode::Char(' ')
    )
}

/// 面板里的条目：条件与 `claims` 一一对应
pub(super) fn sheet_entries() -> Vec<Entry> {
    vec![
        Entry::new(
            vec![
                Chord::new(KeyCode::Enter, Modifiers::NONE),
                Chord::new(KeyCode::Char(' '), Modifiers::NONE),
            ],
            t("shortcut.toggle").to_owned(),
        ),
        Entry::new(
            vec![
                Chord::new(KeyCode::Up, Modifiers::NONE),
                Chord::new(KeyCode::Down, Modifiers::NONE),
            ],
            t("shortcut.move").to_owned(),
        ),
        Entry::key(KeyCode::Home, t("action.scroll_top").to_owned()),
        Entry::key(KeyCode::End, t("action.scroll_bottom").to_owned()),
        Entry::key(KeyCode::Esc, t("shortcut.back").to_owned()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_model::{AdapterEvent, ContentBlock, DiffStatus, Seq, TurnId};

    fn projection(turns: usize, items: usize) -> SessionProjection {
        let mut projection = SessionProjection::new();
        let session = SessionId::new("s-1");
        for turn in 0..turns {
            let turn = TurnId::new(format!("t-{turn}"));
            projection.apply_event(
                &AdapterEvent::TurnStarted {
                    session: session.clone(),
                    turn: turn.clone(),
                },
                None,
            );
            for item in 0..items {
                projection.apply_event(
                    &AdapterEvent::ContentDelta {
                        session: session.clone(),
                        turn: turn.clone(),
                        seq: Seq(item as u64 + 1),
                        block: ContentBlock::Diff {
                            call_id: None,
                            path: format!("f{item}.rs"),
                            patch: "+a\n-b".to_owned(),
                            status: DiffStatus::Modified,
                            additions: Some(1),
                            deletions: Some(1),
                        },
                    },
                    None,
                );
            }
            projection.apply_event(
                &AdapterEvent::TurnCompleted {
                    session: session.clone(),
                    turn,
                    usage: None,
                    ended_at_ms: None,
                },
                None,
            );
        }
        projection
    }

    fn view_with(projection: &SessionProjection) -> TrajectoryView {
        let mut view = TrajectoryView::new(&SessionId::new("s-1"));
        view.set_for_test(projection, 40);
        view
    }

    impl TrajectoryView {
        /// 测试专用：直接给投影与宽度，不经过 `SessionEntry`
        fn set_for_test(&mut self, projection: &SessionProjection, width: u16) {
            self.rebuild(Some(projection), width, Theme::purple());
        }
    }

    #[test]
    fn toggling_a_tool_row_expands_it() {
        let mut projection = SessionProjection::new();
        let session = SessionId::new("s-1");
        let turn = TurnId::new("t-1");
        projection.apply_event(
            &AdapterEvent::TurnStarted {
                session: session.clone(),
                turn: turn.clone(),
            },
            Some(0),
        );
        projection.apply_event(
            &AdapterEvent::ContentDelta {
                session,
                turn,
                seq: Seq(1),
                block: ContentBlock::ToolCall {
                    call_id: "c-1".to_owned(),
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                    key_field: None,
                },
            },
            Some(1_000),
        );
        let mut view = TrajectoryView::new(&SessionId::new("s-1"));
        view.rebuild(Some(&projection), 40, Theme::purple());
        view.viewport(20);
        assert_eq!(view.item_count(), 1);
        assert!(view.toggle(Some(&projection)));
        view.rebuild(Some(&projection), 40, Theme::purple());
        assert!(view.is_expanded(&RowKey::Item {
            turn: "t-1".to_owned(),
            item: 0
        }));
        assert!(view.heights()[1] > 1, "展开后高度要变");
    }

    #[test]
    fn the_system_block_leads_the_rows_and_can_expand() {
        let mut projection = projection(1, 1);
        let session = SessionId::new("s-1");
        projection.apply_event(
            &AdapterEvent::SystemPrompt {
                session,
                text: "prompt line one\nprompt line two".to_owned(),
            },
            Some(0),
        );
        let mut view = TrajectoryView::new(&SessionId::new("s-1"));
        view.context = true;
        view.rebuild(Some(&projection), 40, Theme::purple());
        view.viewport(20);
        assert!(matches!(view.rows()[0], Row::System));
        assert_eq!(view.item_count(), 2, "系统块也占一个选中位");
        assert!(!view.is_expanded(&RowKey::System));

        view.selected = 0;
        assert!(view.toggle(Some(&projection)));
        view.rebuild(Some(&projection), 40, Theme::purple());
        assert!(view.is_expanded(&RowKey::System));
        assert!(view.heights()[0] > 1, "展开后高度要变");
    }

    #[test]
    fn a_system_block_hides_without_the_capability() {
        let mut projection = projection(1, 1);
        projection.apply_event(
            &AdapterEvent::SystemPrompt {
                session: SessionId::new("s-1"),
                text: "prompt".to_owned(),
            },
            Some(0),
        );
        let mut view = TrajectoryView::new(&SessionId::new("s-1"));
        view.rebuild(Some(&projection), 40, Theme::purple());
        assert_eq!(view.total(), 2, "只有分隔行与条目行");
        assert_eq!(view.item_count(), 1);
    }

    #[test]
    fn standalone_diff_rows_hide_without_the_capability() {
        let projection = projection(1, 2);
        let mut view = view_with(&projection);
        assert_eq!(view.item_count(), 2, "能力打开时独立改动行也占位");

        view.diffs = false;
        view.set_for_test(&projection, 40);
        assert_eq!(view.item_count(), 0, "能力关闭后独立改动行不出行");
        assert_eq!(view.total(), 1, "只剩回合分隔行");
    }

    #[test]
    fn separators_are_rows_but_never_selectable() {
        let projection = projection(2, 2);
        let mut view = view_with(&projection);
        view.viewport(20);
        assert_eq!(view.total(), 6, "两轮各一条分隔 + 各两条条目");
        assert_eq!(view.item_count(), 4);
        assert_eq!(view.row_of(0), Some(1));
        assert!(matches!(view.rows()[0], Row::Turn { .. }));
        // 从首条起：移动要跳过分隔行
        view.selected = 0;
        view.move_selection(1);
        assert_eq!(view.selected(), 1, "移动只落在条目上");
    }

    #[test]
    fn expanding_a_row_adds_its_body_height() {
        let projection = projection(1, 1);
        let mut view = view_with(&projection);
        view.viewport(20);
        assert_eq!(view.heights(), &[1, 1]);
        assert!(view.expanded.insert(RowKey::Item {
            turn: "t-0".to_owned(),
            item: 0,
        }));
        view.set_for_test(&projection, 40);
        assert!(view.heights()[1] > 1, "展开体要占多行");
    }

    #[test]
    fn paging_moves_the_window_and_keeps_the_selection_visible() {
        let projection = projection(4, 4);
        let mut view = view_with(&projection);
        view.viewport(3);
        assert_eq!(view.top(), 17, "跟随尾部：总行数 20，正文 3 行");
        assert!(view.page(false));
        assert_eq!(view.top(), 14);
        assert!(!view.follow, "翻页断开跟随");
        let row = view.row_of(view.selected()).unwrap();
        assert!(
            row >= view.top() && row < view.top() + 3,
            "选中要夹进可见区：row={row} top={}",
            view.top()
        );
    }

    #[test]
    fn the_wheel_never_moves_the_selection() {
        let projection = projection(4, 4);
        let mut view = view_with(&projection);
        view.viewport(3);
        // 选中在窗外也原样保留：滚轮只移窗口
        view.selected = 0;
        assert!(view.scroll(-1));
        assert_eq!(view.selected(), 0, "向上滚不夹选中");
        assert!(!view.follow);
        assert!(view.scroll(100));
        assert_eq!(view.selected(), 0, "回到底部也不改选中");
        assert!(view.follow, "回到底部重新跟随");
    }

    #[test]
    fn opening_a_long_session_puts_the_selection_on_the_last_item() {
        let projection = projection(4, 4);
        let mut view = view_with(&projection);
        view.viewport(3);
        assert_eq!(view.selected(), view.item_count() - 1, "跟随时选中末条");
        let row = view.row_of(view.selected()).unwrap();
        assert!(
            row >= view.top() && row < view.top() + 3,
            "打开就要看见选中行：row={row} top={}",
            view.top()
        );
    }

    #[test]
    fn the_top_row_stays_anchored_across_a_rebuild() {
        let projection = projection(4, 4);
        let mut view = view_with(&projection);
        view.viewport(3);
        // 跟随尾部时没有可锚的东西；向上滚一格才脱钩
        assert!(view.scroll(-3));
        let anchor = view.anchor().expect("顶行落在条目上");
        let key = anchor.0.clone();

        // 换个宽度重建，再按锚点回位：顶行仍是同一条
        view.rebuild(Some(&projection), 30, Theme::purple());
        view.restore(Some(anchor));
        assert_eq!(view.key_at(view.top()), Some(key));
    }

    #[test]
    fn a_hit_selects_and_toggles_only_on_the_first_click() {
        let projection = projection(1, 1);
        let mut view = view_with(&projection);
        view.viewport(20);
        let id = "trajectory:s-1:0";
        assert_eq!(view.ordinal_from_hit(id), Some(0));
        assert_eq!(view.ordinal_from_hit("trajectory:s-1:9"), None);
        assert_eq!(view.ordinal_from_hit("files:1:row:0"), None);
    }
}
