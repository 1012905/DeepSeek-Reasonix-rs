//! 会话管理屏：工作区栏 + 会话列表 + 搜索栏
//!
//! 对齐 /resume：≥84 列显示工作区栏（名称与路径两行一条），会话单行一条；动作按能力显隐
//! 悬停只画底色，选中只由点击和键盘决定；键盘焦点在工作区、列表与搜索栏
//! 三者间轮转，落在点击过的那一栏，或用 Tab 手动切换。方向键按轴归属：
//! ←→ 换工作区、↑↓ 走会话，做完动作把焦点带到对应的栏。会话行双击才进入，
//! 单击只移动选中

mod body;
mod focus;
mod input;
mod items;
mod keys;
pub(crate) mod view;
mod workspaces;

use workspaces::Workspaces;

use tui_render::{Rect, TextCache};

use crate::focus::{FocusEdit, TextFocus, ViewRoute};
use crate::i18n::t;
use crate::view::{Cx, Surface, View};
use crate::window::{InsetPlan, Slot};
use crate::{Outcome, Screen};
use rikka_tui::editor::{Editor, EditorSpec, LineMode};
use rikka_tui::field::{FieldFrame, FieldSpec, FieldTone, FieldWindow};
use rikka_tui::list::{ListCursor, window_start};
use rikka_tui::search::SearchField;

pub use body::{BodySpec, render_body};

/// 搜索与重命名各是一个输入位；区域 id 就是可选文本 `TextRegion` 的名字
const SEARCH_REGION: &str = "sessions-search";
const RENAME_REGION: &str = "sessions-rename";

/// 轨迹面板的槽位名：本屏在 `Surface::slots` 里按这个名字报矩形
pub(crate) const TRACE_SLOT: Slot = "sessions-trace";

/// 模态输入：重命名会挡住列表按键；搜索只是焦点，不是模态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    List,
    Rename,
}

/// 键盘焦点：工作区栏与会话列表；搜索词是否拿着键盘由 `SearchField` 自己回答
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Pane {
    Rail,
    #[default]
    List,
}

impl Pane {
    /// 版面放不下工作区栏时，焦点回到列表
    fn available(self, rail: bool) -> Self {
        match self {
            Self::Rail if !rail => Self::List,
            _ => self,
        }
    }
}

pub struct SessionsView {
    cursor: ListCursor,
    /// 选中的工作区按主 checkout 路径记住：过滤会改变分组的下标，路径不会
    group: Option<String>,
    /// cwd → 主 checkout 的缓存；非 git 目录落 `None`，退回原目录名
    workspaces: Workspaces,
    /// 鼠标下的工作区行；只画高亮，不改选中
    group_hover: Option<usize>,
    /// 上次排版的分组数；分组数变了旧悬停下标不可信
    group_len: Option<usize>,
    /// 上次排版的工作区可见条数；键盘移动选中项时用它算窗口位移
    rail_items: usize,
    /// 工作区窗口起点：滚轮滚开后就停在这里
    rail_offset: usize,
    /// 工作区窗口是否已脱钩；键盘一动选中项就贴回选中行
    rail_detached: bool,
    focus: Pane,
    filter: SearchField,
    mode: Mode,
    rename: Editor,
    last_rail: bool,
    /// 上次排版是否有搜索栏；放不下时 Tab 跳过它
    last_search: bool,
    /// 上一帧重命名输入的显示映射：点击落点与选区都按它换算
    rename_window: FieldWindow,
    /// 上一帧本列右侧可给出的子屏列数；`None` 是太窄、放不下
    inset_room: Option<u16>,
    /// 上一帧本列已有的子屏：`t` 的开合与跟随都读它
    insets: Vec<InsetPlan>,
}

impl Default for SessionsView {
    fn default() -> Self {
        Self {
            cursor: ListCursor::default(),
            group: None,
            workspaces: Workspaces::default(),
            group_hover: None,
            group_len: None,
            rail_items: 0,
            rail_offset: 0,
            rail_detached: false,
            focus: Pane::List,
            filter: SearchField::default(),
            mode: Mode::List,
            rename: Editor::new(EditorSpec::single()),
            last_rail: false,
            last_search: false,
            rename_window: FieldWindow::default(),
            inset_room: None,
            insets: Vec::new(),
        }
    }
}

impl SessionsView {
    /// 当前工作区在过滤后分组里的位置；组已消失时回到第一组
    fn group_index(&self, groups: &[items::Group]) -> usize {
        self.group
            .as_deref()
            .and_then(|key| groups.iter().position(|group| group.key == key))
            .unwrap_or(0)
    }

    /// 分组一变，鼠标下的旧下标不再指向原来那个工作区；窗口贴回选中行
    fn clamp_rail(&mut self, len: usize) {
        if self.group_len.is_some_and(|last| last != len) {
            self.group_hover = None;
            self.rail_detached = false;
        } else {
            self.group_hover = self.group_hover.filter(|index| *index < len);
        }
        self.group_len = Some(len);
    }

    /// 工作区窗口起点：没脱钩时跟着选中行，脱钩后停在自己滚到的位置
    fn rail_start(&mut self, selected: usize, visible: usize, total: usize) -> usize {
        if self.rail_detached {
            self.rail_offset = self.rail_offset.min(total.saturating_sub(visible));
            self.rail_offset
        } else {
            window_start(selected, visible, total)
        }
    }

    /// 搜索栏与重命名占用键盘时整屏禁用悬停
    pub(crate) fn editing(&self) -> bool {
        self.mode == Mode::Rename || self.search_focused()
    }

    /// 搜索栏是否拿着键盘焦点：决定要不要画光标
    pub(crate) fn search_focused(&self) -> bool {
        self.mode == Mode::List && self.filter.is_focused()
    }

    /// 当前收文本的输入位：区域、编辑器与显示映射
    pub(crate) fn active_text(&self) -> Option<(&'static str, &Editor, FieldWindow)> {
        match self.mode {
            Mode::Rename => Some((RENAME_REGION, &self.rename, self.rename_window)),
            Mode::List if self.filter.is_focused() => {
                Some((SEARCH_REGION, self.filter.editor(), self.filter.window()))
            }
            _ => None,
        }
    }

    /// 重命名行的视图参数；不在重命名态时没有这一行
    pub(crate) fn rename_field<'a>(&self, prefix: &'a str) -> Option<(FieldSpec<'a>, &Editor)> {
        (self.mode == Mode::Rename).then(|| {
            let spec = FieldSpec {
                region: RENAME_REGION,
                prefix,
                tag: None,
                placeholder: "",
                lines: LineMode::Single,
                frame: FieldFrame::Bare,
                tone: FieldTone::Quiet,
                mask: false,
                icon: None,
            };
            (spec, &self.rename)
        })
    }

    /// 记住上一帧重命名输入的显示映射：点击换算要用，跨帧保留
    pub(crate) fn remember_rename_window(&mut self, rename: FieldWindow) {
        self.rename_window = rename;
    }

    /// 记住上一帧的子屏事实：版面由 `render` 定，按键与跟随只能读这一份
    pub(crate) fn remember_insets(&mut self, room: Option<u16>, insets: &[InsetPlan]) {
        self.inset_room = room;
        self.insets.clear();
        self.insets.extend_from_slice(insets);
    }

    /// 本列已有的轨迹面板
    pub(crate) fn trace(&self) -> Option<&InsetPlan> {
        self.insets
            .iter()
            .find(|plan| matches!(plan.screen, Screen::Trajectory(_)))
    }

    /// 把一次写操作落到当前输入位；与 `active_text` 同一个 match
    ///
    /// 搜索词清掉后列表要回全量，`cursor.reset()` 与打字路径一致
    pub(crate) fn edit_focus(&mut self, edit: FocusEdit) -> bool {
        let (search, editor) = match self.mode {
            Mode::Rename => (false, &mut self.rename),
            Mode::List if self.filter.is_focused() => (true, self.filter.editor_mut()),
            _ => return false,
        };
        let changed = edit.apply(editor);
        if changed && search && edit == FocusEdit::Clear {
            self.cursor.reset();
        }
        changed
    }
}

/// 重命名行的前缀；绘制与光标换算都从这里取
pub(crate) fn rename_prefix() -> String {
    format!("{}{}", t("sessions.rename"), t("format.colon"))
}

impl View for SessionsView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, _cache: &mut TextCache) -> Outcome {
        input::handle(self, cx.app, std::slice::from_ref(msg))
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        view::render_sessions(self, cx, area, cache)
    }

    fn text_focus(&self) -> Option<TextFocus<'_>> {
        self.active_text()
            .map(|(region, editor, window)| TextFocus {
                region: std::borrow::Cow::Borrowed(region),
                editor,
                window,
            })
    }

    fn edit(&mut self, edit: FocusEdit) -> bool {
        self.edit_focus(edit)
    }

    fn route(&self) -> ViewRoute {
        ViewRoute {
            editing: self.editing(),
            edit_keys: false,
        }
    }

    fn claims(&self, app: &tui_shell::AppState, key: tui_input::KeyEvent) -> bool {
        keys::claims(self, app, key)
    }

    fn shortcuts(&self, app: &tui_shell::AppState) -> Vec<crate::shortcuts::Entry> {
        keys::sheet_entries(self, app)
    }
}
