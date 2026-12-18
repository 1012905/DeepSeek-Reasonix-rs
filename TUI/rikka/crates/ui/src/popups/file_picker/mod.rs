//! 文件选择器：目录/文件两模式，三栏文件管理器版式
//!
//! 顶部是导航栏与搜索框，左侧是快捷访问、磁盘/挂载点与底部系统选择器入口，
//! 右侧是带列头的主列表。
//! 列表行自绘并逐行登记命中区，而不是可选文字：可选文字的第二下点击在输入层
//! 被选词接管，双击拿不到 `Hit { count: 2 }`；游标、悬停与点击落点与会话列表
//! 共用 `list` 的同一套构件
//!
//! 目录读取同步进行；条目上限收窄过滤范围，路径编辑支持 `~`、相对路径与 `..`

mod chrome;
mod compose;
mod dir;
mod format;
mod input;
mod list;
mod nav;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_render::{Node, TextPoint};
use tui_shell::SessionEntry;

use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, TextSlot, clear_or_close};
use crate::focus::FocusEdit;
use crate::i18n::t;
use crate::shortcuts::{Entry as Shortcut, note};
use rikka_tui::editor::{Editor, EditorSpec};
use rikka_tui::field::FieldWindow;
use rikka_tui::list::ListCursor;
use rikka_tui::notification::NotificationKind;
use rikka_tui::search::SearchField;

const PANEL: &str = "file-picker-panel";
const ITEM_PREFIX: &str = "file:";
const NAV_PREFIX: &str = "file-picker:nav:";
const COLUMN_PREFIX: &str = "file-picker:col:";
const CRUMB_PREFIX: &str = "file-picker:crumb:";
const SEARCH_REGION: &str = "file-picker-search";
const PATH_REGION: &str = "file-picker-path";
const MAX_WIDTH: u16 = 120;
const MAX_HEIGHT: u16 = 40;
const MAX_ENTRIES: usize = 2000;
/// 含右侧分隔线列
const SIDEBAR_WIDTH: u16 = 21;
const SIDEBAR_MIN_INNER: u16 = 58;
const DATE_WIDTH: u16 = 16;
const SIZE_WIDTH: u16 = 9;
const COLUMN_GAP: u16 = 2;
const NAME_MIN: u16 = 12;
/// 主列表左右各留一列，别与侧栏分隔线及面板边框贴死
const MAIN_PAD: u16 = 1;

const PARENT: &str = "file-picker:parent";
const SELECT: &str = "file-picker:select";
const PATH_BUTTON: &str = "file-picker:path";
const HIDDEN: &str = "file-picker:hidden";
const SYSTEM_PICKER: &str = "file-picker:system-picker";
const CLOSE: &str = "file-picker:close";

const OUTSIDE_HITS: &[&str] = &[
    PANEL,
    PARENT,
    SELECT,
    PATH_BUTTON,
    HIDDEN,
    SYSTEM_PICKER,
    CLOSE,
];
const OUTSIDE_PREFIXES: &[&str] = &[ITEM_PREFIX, NAV_PREFIX, COLUMN_PREFIX, CRUMB_PREFIX];
const SURFACES: &[&str] = &[SEARCH_REGION, PATH_REGION];

/// 选择器要拿什么：目录模式只看当前所在目录，文件模式只认高亮的文件
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilePickMode {
    Dir,
    File,
}

/// 选中结果；宿主按模式解释 `path`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePick {
    pub mode: FilePickMode,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    Parent,
    Drive,
    Dir,
    File,
}

#[derive(Debug, Clone)]
struct Entry {
    kind: EntryKind,
    name: String,
    name_lower: String,
    path: PathBuf,
    modified_ms: Option<u64>,
    /// 只有文件有大小；目录与盘符留空
    size: Option<u64>,
    /// 点开头或 Windows 隐藏属性；`Ctrl+H` 控制是否列出
    hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortColumn {
    Name,
    Modified,
    Size,
}

#[derive(Debug, Clone, Copy)]
struct SortState {
    column: SortColumn,
    descending: bool,
}

impl Default for SortState {
    fn default() -> Self {
        Self {
            column: SortColumn::Name,
            descending: false,
        }
    }
}

#[derive(Debug, Clone)]
struct NavItem {
    label: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct NavSection {
    title: &'static str,
    items: Vec<NavItem>,
}

#[derive(Debug, Clone)]
pub(crate) struct FilePickerOverlay {
    mode: FilePickMode,
    /// 当前目录；`None` 是 Windows 的「此电脑」
    current: Option<PathBuf>,
    /// 父目录行；盘符根上的父行指向「此电脑」，Unix 根没有这一行
    parent: Option<Entry>,
    entries: Vec<Entry>,
    cursor: ListCursor,
    filter: SearchField,
    /// 上一帧是否画出搜索行：画不下时不进搜索、也不留词
    search_drawn: bool,
    editing: bool,
    path: Editor,
    /// 路径编辑这一帧的显示映射：点击落点与选区都按它换算
    path_window: FieldWindow,
    /// 当前目录读取失败：列表为空，不再叠「无匹配项」
    read_failed: bool,
    /// 读目录失败、目录截断等事件攒下的右上角通知
    notices: Vec<(NotificationKind, String)>,
    sort: SortState,
    show_size: bool,
    /// 隐藏项是否列出；和文件树一样默认不列，`Ctrl+H` 切换
    show_hidden: bool,
    utc_offset: i32,
    nav: Vec<NavSection>,
    /// 在等的系统选择器请求编号：回传只落给还在等它的这一层
    system_pending: Option<u64>,
}

impl FilePickerOverlay {
    pub(crate) fn open(
        mode: FilePickMode,
        start: Option<PathBuf>,
        show_size: bool,
        utc_offset: i32,
    ) -> Self {
        let mut picker = Self {
            mode,
            current: None,
            parent: None,
            entries: Vec::new(),
            cursor: ListCursor::default(),
            filter: SearchField::default(),
            search_drawn: false,
            editing: false,
            path: Editor::new(EditorSpec::single()),
            path_window: FieldWindow::default(),
            read_failed: false,
            notices: Vec::new(),
            sort: SortState::default(),
            show_size,
            show_hidden: false,
            utc_offset,
            nav: nav::nav_sections(),
            system_pending: None,
        };
        match start.or_else(|| std::env::current_dir().ok()) {
            Some(path) => picker.open_at(path),
            None if cfg!(windows) => picker.load_drives(),
            None => picker.load_dir(PathBuf::from("/")),
        }
        picker
    }

    /// 取走打开时攒下的通知：初读目录失败或截断由 `Ui::open_file_picker` 补进通知队列
    pub(crate) fn take_notices(&mut self) -> Vec<(NotificationKind, String)> {
        std::mem::take(&mut self.notices)
    }

    pub(crate) fn outside(&self) -> Outside {
        Outside {
            hits: OUTSIDE_HITS,
            prefixes: OUTSIDE_PREFIXES,
            surfaces: SURFACES,
        }
    }

    /// 滚轮落在面板内任何可点区域都归选择器，避免穿透到下层正文
    pub(crate) fn owns_scroll(&self, target: Option<&str>) -> bool {
        target.is_some_and(|id| {
            id == PANEL || id.starts_with("file-picker:") || id.starts_with(ITEM_PREFIX)
        })
    }

    /// 路径编辑态与搜索态各占一格输入位；两者互斥，搜索行画不下时只剩路径
    pub(crate) fn text_slot(&self) -> Option<TextSlot> {
        if self.editing {
            Some(TextSlot::FilePath)
        } else {
            (self.search_drawn && self.filter.is_focused()).then_some(TextSlot::FileSearch)
        }
    }

    pub(crate) fn text_at(&self, slot: TextSlot) -> Option<(&'static str, &Editor, FieldWindow)> {
        match slot {
            TextSlot::FilePath if self.editing => Some((PATH_REGION, &self.path, self.path_window)),
            TextSlot::FileSearch if self.filter.is_focused() => {
                Some((SEARCH_REGION, self.filter.editor(), self.filter.window()))
            }
            _ => None,
        }
    }

    pub(crate) fn edit_at(&mut self, slot: TextSlot, edit: FocusEdit) -> bool {
        match slot {
            TextSlot::FilePath if self.editing => edit.apply(&mut self.path),
            TextSlot::FileSearch if self.filter.is_focused() => {
                edit.apply(self.filter.editor_mut())
            }
            _ => false,
        }
    }
}

impl Overlay for FilePickerOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::FILE_PICKER
    }

    /// 选择器排在会话窗口之上、确认框之下
    fn rank(&self) -> u8 {
        20
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        input::handle(self, effect, &mut outcome);
        outcome.notices.append(&mut self.notices);
        outcome
    }

    fn as_file_picker_mut(&mut self) -> Option<&mut FilePickerOverlay> {
        Some(self)
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        let (node, caret) = compose::compose(self, cx.layout.content, cx.theme, cx.hover);
        Some((node, caret))
    }

    fn owns_scroll(&self, target: Option<&str>) -> bool {
        FilePickerOverlay::owns_scroll(self, target)
    }

    fn outside(&self) -> Option<Outside> {
        // 等系统选择器时不认点外收起：对话框还没回来，窗口先留着
        self.system_pending
            .is_none()
            .then(|| FilePickerOverlay::outside(self))
    }

    /// 等系统选择器时 Ctrl+C 不收起；路径行有内容时照样先清空
    fn control_c(&mut self, cx: &mut HandleCx<'_>) -> PopupOutcome {
        let outcome = clear_or_close(self, cx);
        if self.system_pending.is_none() {
            return outcome;
        }
        PopupOutcome {
            ..PopupOutcome::default()
        }
    }

    fn text_slot(&self, _session: Option<&SessionEntry>) -> Option<TextSlot> {
        FilePickerOverlay::text_slot(self)
    }

    /// 列表态自报一层键位：`Ctrl+R`/`Ctrl+H`/`Ctrl+E` 先于宿主屏与
    /// `GLOBAL` 解析；路径编辑态与搜索态把键盘交回输入位
    fn keymap_context(&self) -> Option<&'static str> {
        (!self.editing && !self.filter.is_focused()).then_some(tui_input::FILE_PICKER)
    }

    fn text_at<'a>(
        &'a self,
        _session: Option<&SessionEntry>,
        slot: TextSlot,
    ) -> Option<(String, &'a Editor, FieldWindow)> {
        let (region, editor, window) = FilePickerOverlay::text_at(self, slot)?;
        Some((region.to_owned(), editor, window))
    }

    fn edit(
        &mut self,
        _session: Option<&SessionEntry>,
        slot: TextSlot,
        _draft: Option<&mut Editor>,
        edit: FocusEdit,
    ) -> bool {
        FilePickerOverlay::edit_at(self, slot, edit)
    }

    fn claims(&self, key: KeyEvent) -> bool {
        // 输入位握着键盘时只剩两个收尾键，其余按键都归文本
        if self.editing || self.filter.is_focused() {
            return matches!(key.code, KeyCode::Esc | KeyCode::Enter)
                || (!key.modifiers.ctrl && !key.modifiers.alt);
        }
        match key.code {
            KeyCode::Esc
            | KeyCode::Enter
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Backspace => true,
            KeyCode::Char('l' | 'L') => key.modifiers.ctrl,
            KeyCode::Tab | KeyCode::BackTab => {
                self.search_drawn && !key.modifiers.ctrl && !key.modifiers.alt
            }
            KeyCode::Char('r' | 'R' | 'h' | 'H') => key.modifiers.ctrl,
            #[cfg(windows)]
            KeyCode::Char('e' | 'E') => key.modifiers.ctrl,
            KeyCode::Char(_) => !key.modifiers.ctrl && !key.modifiers.alt,
            _ => false,
        }
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Shortcut> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        if self.editing {
            return vec![
                Shortcut::key(KeyCode::Enter, t("shortcut.apply_path").to_owned()),
                Shortcut::key(KeyCode::Esc, t("shortcut.cancel_edit").to_owned()),
                note(t("shortcut.edit_active").to_owned()),
            ];
        }
        if self.filter.is_focused() {
            return vec![
                Shortcut::key(KeyCode::Enter, t("shortcut.choose").to_owned()),
                Shortcut::key(KeyCode::Esc, t("shortcut.cancel").to_owned()),
                Shortcut::new(
                    vec![bare(KeyCode::Tab), bare(KeyCode::BackTab)],
                    t("shortcut.focus").to_owned(),
                ),
                note(t("shortcut.filter").to_owned()),
            ];
        }
        let mut entries = vec![
            Shortcut::new(
                vec![bare(KeyCode::Up), bare(KeyCode::Down)],
                t("shortcut.move").to_owned(),
            ),
            Shortcut::key(KeyCode::Home, t("action.scroll_top").to_owned()),
            Shortcut::key(KeyCode::End, t("action.scroll_bottom").to_owned()),
            Shortcut::key(KeyCode::Left, t("shortcut.parent_dir").to_owned()),
            Shortcut::key(KeyCode::Right, t("shortcut.open").to_owned()),
            Shortcut::key(KeyCode::Enter, t("shortcut.choose").to_owned()),
            Shortcut::chord(
                Chord::new(KeyCode::Enter, Modifiers::ctrl()),
                t("shortcut.commit").to_owned(),
            ),
            Shortcut::chord(
                Chord::new(KeyCode::Char('l'), Modifiers::ctrl()),
                t("shortcut.edit_path").to_owned(),
            ),
            Shortcut::key(KeyCode::Backspace, t("shortcut.parent_dir").to_owned()),
        ];
        // 等系统选择器时 Esc 不收起，速查里也不列它
        if self.system_pending.is_none() {
            entries.push(Shortcut::key(KeyCode::Esc, t("shortcut.close").to_owned()));
        }
        // 搜索行画不下时 `/` 不生效，速查里也不给假键位
        if self.search_drawn {
            entries.push(Shortcut::new(
                vec![bare(KeyCode::Tab), bare(KeyCode::BackTab)],
                t("shortcut.focus").to_owned(),
            ));
            entries.push(Shortcut::key(
                KeyCode::Char('/'),
                t("shortcut.search").to_owned(),
            ));
        }
        entries
    }
}
