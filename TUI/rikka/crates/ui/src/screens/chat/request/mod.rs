//! 请求面板：接管对话屏底部的问答面板
//!
//! 一页一个问题：表单每字段一页，审批与单选只有一页。面板只存交互状态，
//! 请求正文仍是唯一真相；请求 id 变化即重建，值与校验在 `answer.rs`

mod answer;
mod compose;
mod input;
mod page;

use std::borrow::Cow;

use serde_json::Value;
use tui_model::{RequestId, RequestKind, ResolvedCapabilities, UiRequest};
use tui_render::{CursorShape, Node, Rect, TextCache, TextPoint, WrapMode};
use tui_shell::{SessionEntry, request_surfaces_available};

use super::{ChatView, layout::TRANSCRIPT_MIN_ROWS};
use crate::focus::{FocusEdit, TextFocus};
use rikka_tui::editor::{Editor, EditorSpec, LineMode};
use rikka_tui::field::{FieldFrame, FieldScroll, FieldSpec, FieldTone, FieldWindow, cursor_shape};
use rikka_tui::list::ListCursor;
use rikka_tui::surface::FOOTER_ROWS;
use rikka_tui::text;

pub(crate) use page::{Page, PageKind};

/// 一页的答案；文本页的值仍在编辑器里，随页下标对齐
#[derive(Debug, Clone)]
enum Answer {
    None,
    One(String),
    Many(Vec<String>),
    Bool(bool),
}

/// 面板内容左右各缩的列数：分节靠它从外框里退出来
const INSET: u16 = 2;
/// 窄屏退回一列，编号与符号还排得开
const INSET_NARROW: u16 = 1;
/// 低于这个宽度就不再缩两列
const INSET_MIN_WIDTH: u16 = 40;
/// 低于这个宽度不画单选/多选标记，题面先保住
const MARKER_MIN_WIDTH: u16 = 30;

/// 内容左右各缩的列数，随面板宽度退档
fn inset(width: u16) -> u16 {
    if width >= INSET_MIN_WIDTH {
        INSET
    } else {
        INSET_NARROW
    }
}
/// 上下外框
const BORDER_ROWS: u16 = 2;

/// 这一帧的面板分区：`measure` 按内容区高度让位后写在这里，`compose` 照着画
#[derive(Debug, Clone, Copy, Default)]
struct PanelFrame {
    tabs: bool,
    /// 上边框下的一行留白
    pad_top: bool,
    /// 标签页与题面之间的一行
    gap_tabs: bool,
    /// 题面与正文之间的一行
    gap_prompt: bool,
    prompt_rows: u16,
    body_rows: u16,
    /// 选项区实际画选项的行数（不含上下省略行）
    option_rows: u16,
    more_above: bool,
    more_below: bool,
}

/// 一帧的纵向分区；留白与正文字段一起算总高，挤不下时按序撤
#[derive(Debug, Clone, Copy)]
struct FrameRows {
    tabs: bool,
    pad_top: bool,
    gap_tabs: bool,
    prompt: u16,
    gap_prompt: bool,
    body: u16,
}

impl FrameRows {
    fn total(self) -> u16 {
        BORDER_ROWS
            + u16::from(self.pad_top)
            + u16::from(self.tabs)
            + u16::from(self.gap_tabs)
            + self.prompt
            + u16::from(self.gap_prompt)
            + self.body
            + FOOTER_ROWS
    }
}

/// 面板正文宽度：外框与面板内边距各一列，内容再左右各缩 `inset`
fn text_width(width: u16) -> u16 {
    width
        .saturating_sub(4 + inset(width).saturating_mul(2))
        .max(1)
}

pub(crate) struct RequestPanel {
    pub(crate) id: RequestId,
    /// 命中 id 与文本区域名都带会话前缀，两列各有请求时不会撞
    namespace: String,
    kind: RequestKind,
    title: String,
    pages: Vec<Page>,
    active: usize,
    cursors: Vec<ListCursor>,
    answers: Vec<Answer>,
    /// 文本页与自定义回答行，按 pages 下标对齐
    editors: Vec<Editor>,
    /// 自定义回答行是否在编辑态
    custom_open: Vec<bool>,
    scrolls: Vec<FieldScroll>,
    /// 上一帧各页输入位的显示映射；点击与选区按它换算
    windows: Vec<FieldWindow>,
    expires_at_ms: Option<u64>,
    frame: PanelFrame,
    /// 面板这一帧的整帧矩形；滚轮归属按它判
    pub(crate) rect: Rect,
}

impl RequestPanel {
    pub(crate) fn new(request: &UiRequest, namespace: &str) -> Self {
        let pages = page::build(request);
        let page_count = pages.len();
        let mut answers = vec![Answer::None; pages.len()];
        let mut editors = Vec::with_capacity(pages.len());
        let mut custom_open = vec![false; pages.len()];
        let mut cursors = vec![ListCursor::default(); pages.len()];
        for (index, page) in pages.iter().enumerate() {
            let mut spec = match page.kind {
                PageKind::Text { multiline: true } => EditorSpec::multiline(),
                _ => EditorSpec::single(),
            };
            if let Some(max) = page.max_len {
                spec = spec.with_chars(max as usize);
            }
            let mut editor = Editor::new(spec);
            let field = page.field.and_then(|field| request.fields.get(field));
            match (page.kind, field) {
                (PageKind::Bool, Some(field)) => {
                    answers[index] = Answer::Bool(
                        field
                            .default
                            .as_ref()
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    );
                }
                (PageKind::Text { .. }, Some(field)) => {
                    let text = default_text(field.default.as_ref());
                    if !text.is_empty() {
                        editor.insert_text(&text);
                    }
                }
                (PageKind::Choice { multiple: false }, Some(field)) => {
                    let text = default_text(field.default.as_ref());
                    if !text.is_empty() {
                        if page.custom && !field.options.iter().any(|option| option.id == text) {
                            custom_open[index] = true;
                            cursors[index].select(page.options.len(), page.options.len() + 1);
                            editor.insert_text(&text);
                        } else {
                            answers[index] = Answer::One(text);
                            if let Some(selected) =
                                field
                                    .options
                                    .iter()
                                    .position(|option| match &answers[index] {
                                        Answer::One(value) => value == &option.id,
                                        _ => false,
                                    })
                            {
                                cursors[index].select(
                                    selected,
                                    field.options.len() + usize::from(page.custom),
                                );
                            }
                        }
                    }
                }
                (PageKind::Choice { multiple: true }, Some(field)) => {
                    let picks = field
                        .default
                        .as_ref()
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    answers[index] = Answer::Many(picks);
                }
                _ => {}
            }
            // 没有选项的自定义页再无别的输入位，直接把自定义行交给键盘
            if only_input(page) {
                custom_open[index] = true;
                cursors[index].select(0, 1);
            }
            editors.push(editor);
        }
        Self {
            id: request.id.clone(),
            namespace: namespace.to_owned(),
            kind: request.kind,
            title: request.title.clone(),
            pages,
            active: 0,
            cursors,
            answers,
            editors,
            custom_open,
            scrolls: (0..page_count).map(|_| FieldScroll::default()).collect(),
            windows: vec![FieldWindow::default(); page_count],
            expires_at_ms: request.expires_at_ms,
            frame: PanelFrame::default(),
            rect: Rect::new(0, 0, 0, 0),
        }
    }

    pub(crate) fn seconds_left(&self, now_ms: u64) -> Option<u64> {
        self.expires_at_ms
            .map(|deadline| deadline.saturating_sub(now_ms).div_ceil(1000))
    }

    /// 当前页是否握着文本输入：文本页恒真，选择题只有自定义行在编辑态
    pub(crate) fn is_editing(&self) -> bool {
        match self.pages[self.active].kind {
            PageKind::Text { .. } => true,
            _ => self.custom_open[self.active],
        }
    }

    fn editing_index(&self) -> Option<usize> {
        if self.is_editing() {
            Some(self.active)
        } else {
            None
        }
    }

    pub(crate) fn text_focus(&self) -> Option<TextFocus<'_>> {
        let index = self.editing_index()?;
        Some(TextFocus {
            region: Cow::Owned(self.region(index)),
            editor: &self.editors[index],
            window: self.windows[index],
        })
    }

    pub(crate) fn edit(&mut self, edit: FocusEdit) -> bool {
        let Some(index) = self.editing_index() else {
            return false;
        };
        let changed = edit.apply(&mut self.editors[index]);
        if changed {
            self.after_edit(index);
        }
        changed
    }

    /// 输入位改动后的收尾：跟住滚动；单选页自定义回答一有内容就自动成为
    /// 已选答案，清掉之前选中的选项（清空自定义文本后回到未答，不回退旧选项）
    fn after_edit(&mut self, index: usize) {
        self.scrolls[index].follow();
        if matches!(self.pages[index].kind, PageKind::Choice { multiple: false })
            && !self.editors[index].is_empty()
        {
            self.answers[index] = Answer::None;
        }
    }

    /// 自定义行是否勾中：有内容即自动勾上，单选页靠它成为已选答案
    fn custom_checked(&self, index: usize) -> bool {
        self.pages[index].custom && !self.editors[index].is_empty()
    }

    pub(crate) fn cursor_shape(&self) -> CursorShape {
        self.editing_index()
            .and_then(|index| self.editors.get(index))
            .map_or(CursorShape::Bar, cursor_shape)
    }

    /// 速查面板的条目：按当前页给键位；`claims` 必须认这里列出的键
    pub(crate) fn shortcuts(&self) -> Vec<crate::shortcuts::Entry> {
        use crate::shortcuts::{Entry, note};
        use tui_input::{Chord, KeyCode, Modifiers};

        let bare = |code| Chord::new(code, Modifiers::NONE);
        let ctrl = Modifiers::ctrl();
        let page = self.active_page();
        let mut entries = Vec::new();
        match page.kind {
            PageKind::Choice { multiple } => {
                entries.push(Entry::new(
                    vec![
                        bare(KeyCode::Up),
                        bare(KeyCode::Down),
                        Chord::new(KeyCode::Char('p'), ctrl),
                        Chord::new(KeyCode::Char('n'), ctrl),
                    ],
                    crate::t("shortcut.move").to_owned(),
                ));
                if multiple {
                    entries.push(Entry::new(
                        vec![bare(KeyCode::Char(' '))],
                        crate::t("request.toggle").to_owned(),
                    ));
                }
            }
            PageKind::Text { .. } => {
                entries.push(Entry::key(
                    KeyCode::Tab,
                    crate::t("shortcut.move_field").to_owned(),
                ));
                entries.push(note(crate::t("shortcut.type_field").to_owned()));
            }
            PageKind::Bool => {
                entries.push(Entry::new(
                    vec![bare(KeyCode::Char(' '))],
                    crate::t("shortcut.change_value").to_owned(),
                ));
            }
        }
        if self.pages.len() > 1 && !matches!(page.kind, PageKind::Text { .. }) {
            entries.push(Entry::key(
                KeyCode::Tab,
                crate::t("shortcut.move_field").to_owned(),
            ));
        }
        entries.push(Entry::key(
            KeyCode::Enter,
            crate::t("shortcut.submit").to_owned(),
        ));
        entries.push(Entry::chord(
            Chord::new(KeyCode::Enter, ctrl),
            crate::t("shortcut.submit_direct").to_owned(),
        ));
        let cancel = match self.kind {
            RequestKind::Approval | RequestKind::PlanReview => crate::t("shortcut.reject"),
            _ => crate::t("shortcut.cancel"),
        };
        entries.push(Entry::key(KeyCode::Esc, cancel.to_owned()));
        entries
    }

    /// 面板这一帧要的行数；按预算与让位顺序收敛
    pub(crate) fn measure(
        &mut self,
        width: u16,
        content_height: u16,
        cache: &mut TextCache,
    ) -> u16 {
        // 折行与量高都按正文宽度，与 `compose` 同源
        let width = text_width(width);
        let pages = self.pages.len();
        let active = self.active;
        let page = &self.pages[active];
        let kind = page.kind;
        let rows_len = self.row_count(active);
        let prompt = page.prompt.clone();
        let marker = prompt_marker(page, width);
        let tabs = pages > 1;
        let wrap_width = prompt_width(width, marker);
        let prompt_empty = prompt.trim().is_empty();
        let prompt_rows = if prompt_empty && marker.is_none() {
            0
        } else if prompt_empty {
            1
        } else {
            cache
                .wrap(&prompt, wrap_width, WrapMode::Wrap)
                .height()
                .clamp(1, 3)
        };
        let body_desired = match kind {
            PageKind::Choice { .. } => u16::try_from(rows_len).unwrap_or(u16::MAX),
            PageKind::Text { multiline } => {
                let spec = measure_spec(page, multiline);
                spec.rows(&self.editors[active], width.max(1), cache)
                    .clamp(1, 3)
            }
            PageKind::Bool => 1,
        };
        let body_min = match kind {
            PageKind::Choice { .. } => u16::try_from(rows_len.min(3))
                .unwrap_or(3)
                .min(body_desired),
            _ => 1.min(body_desired),
        };
        let prompt_min = u16::from(prompt_rows > 0);
        let fixed_min = BORDER_ROWS + prompt_min + body_min + FOOTER_ROWS;
        let budget = (content_height * 3 / 5)
            .min(content_height.saturating_sub(TRANSCRIPT_MIN_ROWS))
            .max(fixed_min);
        let mut rows = FrameRows {
            tabs,
            // 留白是装饰：先于题面与正文让位
            pad_top: true,
            gap_tabs: tabs && prompt_rows > 0,
            prompt: prompt_rows,
            gap_prompt: prompt_rows > 0 && body_desired > 0,
            body: body_desired,
        };
        // 让位顺序：题面压到 1 行 → 选项窗收到 3 行
        // → 分节留白由下往上 → 标签页 → 题面；底栏永不撤
        if rows.total() > budget && rows.prompt > 1 {
            rows.prompt = 1;
        }
        if rows.total() > budget && rows.body > body_min {
            let fixed = rows.total().saturating_sub(rows.body);
            rows.body = budget.saturating_sub(fixed).max(body_min).min(body_desired);
        }
        if rows.total() > budget {
            rows.gap_tabs = false;
        }
        if rows.total() > budget {
            rows.gap_prompt = false;
        }
        // 上边框那一行留白最后撤：面板顶到边框上最显挤
        if rows.total() > budget {
            rows.pad_top = false;
        }
        if rows.total() > budget {
            rows.tabs = false;
            rows.gap_tabs = false;
        }
        if rows.total() > budget {
            rows.prompt = 0;
            rows.gap_prompt = false;
        }
        let height = rows.total().min(content_height.max(1));
        let (option_rows, more_above, more_below) = if matches!(kind, PageKind::Choice { .. }) {
            self.option_window(rows.body)
        } else {
            (rows.body, false, false)
        };
        self.frame = PanelFrame {
            tabs: rows.tabs,
            pad_top: rows.pad_top,
            gap_tabs: rows.gap_tabs,
            gap_prompt: rows.gap_prompt,
            prompt_rows: rows.prompt,
            body_rows: rows.body,
            option_rows,
            more_above,
            more_below,
        };
        height
    }

    /// 选项窗：在 `rows` 行里扣掉上下省略提示，返回实际选项行数与提示位
    fn option_window(&mut self, rows: u16) -> (u16, bool, bool) {
        let active = self.active;
        let len = self.row_count(active);
        if len == 0 || rows == 0 {
            self.cursors[active].set_visible(1);
            return (0, false, false);
        }
        let rows = usize::from(rows);
        let mut options = rows;
        for _ in 0..4 {
            self.cursors[active].set_visible(options);
            let at = self.cursors[active].start(len);
            let top = usize::from(at > 0);
            let bottom = usize::from(at + options < len);
            let next = rows.saturating_sub(top).saturating_sub(bottom).max(1);
            if next == options {
                break;
            }
            options = next;
        }
        self.cursors[active].set_visible(options);
        let start = self.cursors[active].start(len);
        // 滚轮能把窗口滚过键盘光标；把光标收进可见窗口，回车与空格
        // 才不会落到看不见的选项上
        let selected = self.cursors[active].selected();
        if selected < start || selected >= start.saturating_add(options) {
            let target = if selected < start {
                start
            } else {
                start.saturating_add(options - 1)
            };
            self.cursors[active].select_keeping_window(target, len);
        }
        (
            u16::try_from(options).unwrap_or(u16::MAX),
            start > 0,
            start + options < len,
        )
    }

    /// 滚轮在面板上：选项窗自己滚；选项窗不动时也吃掉这一下
    pub(crate) fn scroll_options(&mut self, lines: i32) {
        let active = self.active;
        if !matches!(self.pages[active].kind, PageKind::Choice { .. }) {
            return;
        }
        let len = self.row_count(active);
        self.cursors[active].scroll(lines, len);
    }

    pub(crate) fn surface(&self) -> String {
        format!("{}request-panel", self.namespace)
    }

    pub(crate) fn compose(
        &mut self,
        rect: Rect,
        now_ms: u64,
        theme: &rikka_tui::theme::Theme,
        cache: &mut TextCache,
        hover: Option<&str>,
    ) -> (Node<'static>, Option<TextPoint>) {
        compose::compose(self, rect, now_ms, theme, cache, hover)
    }

    fn region(&self, index: usize) -> String {
        format!("{}request:input:{index}", self.namespace)
    }

    fn hit(&self, suffix: &str) -> String {
        format!("{}request:{suffix}", self.namespace)
    }

    fn answered(&self, index: usize) -> bool {
        match self.pages[index].kind {
            PageKind::Bool => true,
            PageKind::Text { .. } => !self.editors[index].is_empty(),
            PageKind::Choice { .. } => {
                let picked = match &self.answers[index] {
                    Answer::One(value) => !value.is_empty(),
                    Answer::Many(values) => !values.is_empty(),
                    _ => false,
                };
                picked || self.custom_checked(index)
            }
        }
    }

    fn option_selected(&self, index: usize, id: &str) -> bool {
        match &self.answers[index] {
            Answer::One(value) => value == id,
            Answer::Many(values) => values.iter().any(|value| value == id),
            _ => false,
        }
    }

    /// 选项列表的行数：自定义行排在选项之后
    fn row_count(&self, index: usize) -> usize {
        self.pages[index].options.len() + usize::from(self.pages[index].custom)
    }

    /// 自定义行在列表里的行号；没有自定义行时正好越界
    fn custom_row(&self, index: usize) -> usize {
        self.pages[index].options.len()
    }

    /// 键盘光标是否停在自定义行上
    fn on_custom(&self) -> bool {
        let active = self.active;
        self.pages[active].custom && self.cursors[active].selected() == self.custom_row(active)
    }

    fn open_custom(&mut self) {
        let active = self.active;
        if !self.pages[active].custom {
            return;
        }
        self.custom_open[active] = true;
        let row = self.custom_row(active);
        let rows = self.row_count(active);
        self.cursors[active].select(row, rows);
        self.scrolls[active].follow();
    }

    fn close_custom(&mut self) {
        let active = self.active;
        self.custom_open[active] = false;
    }

    fn active_page(&self) -> &Page {
        &self.pages[self.active]
    }

    fn next_page(&mut self) {
        let pages = self.pages.len();
        self.active = (self.active + 1) % pages;
        self.finish_page_switch();
    }

    fn prev_page(&mut self) {
        let pages = self.pages.len();
        self.active = (self.active + pages - 1) % pages;
        self.finish_page_switch();
    }

    fn finish_page_switch(&mut self) {
        self.custom_open.iter_mut().for_each(|open| *open = false);
        self.open_only_input();
    }

    /// 切到只有自定义行的页时重新握住键盘
    fn open_only_input(&mut self) {
        let active = self.active;
        if only_input(&self.pages[active]) {
            self.custom_open[active] = true;
            self.cursors[active].select(0, 1);
        }
    }
}

/// 量文本页高度用的形态：不带命中区，提示符与正文页一致
fn measure_spec<'a>(page: &'a Page, multiline: bool) -> FieldSpec<'a> {
    FieldSpec {
        region: "",
        prefix: "❯ ",
        tag: None,
        placeholder: page.placeholder.as_deref().unwrap_or(""),
        lines: if multiline {
            LineMode::Multi
        } else {
            LineMode::Single
        },
        frame: FieldFrame::Bare,
        tone: FieldTone::Quiet,
        mask: false,
        icon: None,
    }
}

/// 自定义行是不是这一页唯一的输入位
fn only_input(page: &Page) -> bool {
    page.custom && page.options.is_empty()
}

/// 题面可用宽度：右上角有类型标记时给它让出标记与一格间隔
fn prompt_width(width: u16, marker: Option<&str>) -> u16 {
    let reserved = marker.map_or(0, |marker| text::width(marker).saturating_add(1));
    width.saturating_sub(reserved).max(1)
}

/// 题面右上角的类型标记：只有选择题有单选/多选之分；窄屏先撤掉，把宽度还给题面
fn prompt_marker(page: &Page, width: u16) -> Option<&'static str> {
    if width < MARKER_MIN_WIDTH {
        return None;
    }
    match page.kind {
        PageKind::Choice { multiple: true } => Some(crate::t("request.multiple")),
        PageKind::Choice { multiple: false } => Some(crate::t("request.single")),
        _ => None,
    }
}

fn default_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

impl RequestPanel {
    /// 同一请求重发：页结构没变才沿用已答值
    fn same_structure(&self, request: &UiRequest) -> bool {
        self.kind == request.kind
            && self.title == request.title
            && self.pages == page::build(request)
    }

    /// 只换期限不动答案；返回倒计时是否需要重画
    fn sync_expiry(&mut self, request: &UiRequest) -> bool {
        let changed = self.expires_at_ms != request.expires_at_ms;
        self.expires_at_ms = request.expires_at_ms;
        changed
    }
}

impl ChatView {
    /// 与前端状态对账：建、换或收面板；返回（是否变了，是否新开）
    pub(crate) fn sync_panel(
        &mut self,
        entry: &SessionEntry,
        capabilities: &ResolvedCapabilities,
    ) -> (bool, bool) {
        if let Some(panel) = self.panel.as_mut()
            && let Some(pending) = entry.pending_requests.get(&panel.id)
            && !pending.responding
            && request_surfaces_available(capabilities, pending.request.kind)
        {
            if panel.same_structure(&pending.request) {
                return (panel.sync_expiry(&pending.request), false);
            }
            // 同一 id 换了页或选项：就地重建，旧答案作废
            *panel = RequestPanel::new(&pending.request, &self.namespace);
            self.close_armed_at = None;
            return (true, false);
        }
        let had = self.panel.take().is_some();
        let next = entry.pending_requests.values().find(|pending| {
            !pending.responding && request_surfaces_available(capabilities, pending.request.kind)
        });
        match next {
            Some(pending) => {
                let namespace = self.namespace.clone();
                self.panel = Some(RequestPanel::new(&pending.request, &namespace));
                // 新请求到了：上一秒在对话屏上计的关屏确认不能落到它头上
                self.close_armed_at = None;
                (true, !had)
            }
            None => (had, false),
        }
    }
}

impl RequestPanel {
    /// 取值交给 `answer`，这里只给需要的页与编辑器；供 `answer` 子模块使用
    fn page_value(&self, index: usize, page: &Page) -> Value {
        match page.kind {
            PageKind::Bool => Value::Bool(matches!(self.answers[index], Answer::Bool(true))),
            PageKind::Text { .. } => Value::String(self.editors[index].text().to_owned()),
            PageKind::Choice { multiple: false } => {
                if self.custom_checked(index) {
                    Value::String(self.editors[index].text().to_owned())
                } else {
                    match &self.answers[index] {
                        Answer::One(value) => Value::String(value.clone()),
                        _ => Value::String(String::new()),
                    }
                }
            }
            PageKind::Choice { multiple: true } => {
                let mut items = match &self.answers[index] {
                    Answer::Many(values) => values.clone(),
                    _ => Vec::new(),
                };
                if self.custom_checked(index) {
                    items.push(self.editors[index].text().to_owned());
                }
                Value::Array(items.into_iter().map(Value::String).collect())
            }
        }
    }
}
