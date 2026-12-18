//! 弹出式窗口：一个协议、一条分派、一个栈
//!
//! 每种窗口自己是一个类型并 `impl Overlay`：种类、叠放次序、滚轮归属、点外收起、
//! 文本位、键位上下文与对账都由它自己回答，本模块只留共用词汇与栈的排版
//!
//! 窗口只保存交互状态；正文与草稿仍是唯一真相，提交经 `UiAction` 回给 app
//!
//! 两种生命周期：会话窗口随宿主保存，屏幕级窗口各屏共用并恒在会话窗口之上。
//! 通知不在这里——它不接键盘、可叠多条、自己过期，是角标不是窗口
//!
//! 焦点只有一个答案：栈顶可见层。键盘归属、caret、Ctrl+C 与文本位都问它

mod branch;
mod completion;
mod confirm;
mod draft;
mod file_picker;
mod goal;
mod history;
#[cfg(feature = "media")]
mod image;
mod kernel;
mod lifecycle;
mod list_body;
mod picker;
mod rewind;
mod shortcuts;
mod skills;

use tui_input::{KeyCode, KeyEvent, MouseButton, MouseEventKind};
use tui_model::SessionId;
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_render::{Layer, Node, Rect, TextCache, TextPoint};
use tui_shell::Action;
use tui_shell::{AppState, SessionEntry};

use crate::UiAction;
use crate::focus::FocusEdit;
#[cfg(feature = "media")]
use crate::media::{ImageGeometry, MediaStore};
use rikka_tui::editor::Editor;
use rikka_tui::field::FieldWindow;
use rikka_tui::notification::NotificationKind;
use rikka_tui::theme::Theme;

pub(crate) use branch::{BranchChoice, BranchOverlay};
pub(crate) use completion::{CompletionOverlay, open_commands, token_anchor};
pub(crate) use confirm::ConfirmOverlay;
pub(crate) use draft::FullDraftState;
pub(crate) use file_picker::FilePickerOverlay;
pub use file_picker::{FilePick, FilePickMode};
pub(crate) use goal::GoalOverlay;
pub(crate) use history::open_history;
#[cfg(feature = "media")]
pub(crate) use image::open_image;
pub(crate) use kernel::{open_kernels, open_kernels_startup};
pub(crate) use lifecycle::{ExitOverlay, SuspendOverlay};
pub(crate) use picker::{PickerKind, PickerOverlay};
pub(crate) use rewind::open_rewind;
pub(crate) use shortcuts::ShortcutsOverlay;
pub(crate) use skills::open_skills;

/// 浮层的稳定种类标识：产品常量，管理器只比较相等
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct OverlayId(&'static str);

impl OverlayId {
    pub(crate) const COMPLETION: Self = Self("completion");
    pub(crate) const BRANCH: Self = Self("branch");
    pub(crate) const HISTORY: Self = Self("history");
    pub(crate) const FULL_DRAFT: Self = Self("full-draft");
    #[cfg(feature = "media")]
    pub(crate) const IMAGE: Self = Self("image");
    pub(crate) const SUSPEND: Self = Self("suspend");
    pub(crate) const EXIT: Self = Self("exit");
    pub(crate) const CONFIRM: Self = Self("confirm");
    pub(crate) const PICKER: Self = Self("picker");
    pub(crate) const FILE_PICKER: Self = Self("file-picker");
    pub(crate) const REWIND: Self = Self("rewind");
    pub(crate) const SHORTCUTS: Self = Self("shortcuts");
    pub(crate) const GOAL: Self = Self("goal");
    pub(crate) const SKILLS: Self = Self("skills");
    pub(crate) const KERNEL: Self = Self("kernel");
}

/// 当前窗口里收文本的那一格；`None` 表示窗口不接文本
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextSlot {
    Draft,
    FilePath,
    FileSearch,
}

impl TextSlot {
    /// 方向键是否走 EDITOR 上下文；路径编辑按裸键走，Tab/Enter 归窗口
    pub(crate) fn edit_keys(self) -> bool {
        matches!(self, Self::Draft | Self::FilePath)
    }
}

pub(crate) struct Entry {
    /// 宿主会话；`None` 是屏幕级
    pub(crate) host: Option<SessionId>,
    pub(crate) overlay: Box<dyn Overlay>,
}

impl std::fmt::Debug for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Entry")
            .field("host", &self.host)
            .field("kind", &self.overlay.kind())
            .finish()
    }
}

/// 「点到自己身外就收起」的判据：算自己的命中 id、id 前缀与可选文字区域
pub(crate) struct Outside {
    hits: &'static [&'static str],
    prefixes: &'static [&'static str],
    surfaces: &'static [&'static str],
}

impl Outside {
    fn owns_hit(&self, id: &str) -> bool {
        self.hits.contains(&id) || self.prefixes.iter().any(|prefix| id.starts_with(prefix))
    }

    fn owns_text(&self, region: &str) -> bool {
        self.surfaces.contains(&region)
    }
}

/// 浮层协议：一种窗口一个类型，行为都在自己身上
pub(crate) trait Overlay {
    fn kind(&self) -> OverlayId;

    /// 叠放次序：数值大的在上
    fn rank(&self) -> u8 {
        10
    }

    fn handle(&mut self, cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome;

    /// 裸 Ctrl+C：文本位有内容先清空，空位再收起窗口。
    /// 文本选区由分派层先复制并取消，不落到这里
    fn control_c(&mut self, cx: &mut HandleCx<'_>) -> PopupOutcome {
        clear_or_close(self, cx)
    }

    /// 一帧的树；返回的节点借住自己，`None` 表示这一帧画不出来
    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)>;

    /// 盖住整块内容区还是只遮挡自己的矩形
    fn covers(&self) -> bool {
        true
    }

    fn owns_scroll(&self, _target: Option<&str>) -> bool {
        true
    }

    /// 点外收起：只读浮层自报自己的命中 id、前缀与文字区域
    fn outside(&self) -> Option<Outside> {
        None
    }

    fn text_slot(&self, _session: Option<&SessionEntry>) -> Option<TextSlot> {
        None
    }

    /// 文本位落在哪一格：请求面板与文件选择器各按自己的表单回答
    fn text_at<'a>(
        &'a self,
        _session: Option<&SessionEntry>,
        _slot: TextSlot,
    ) -> Option<(String, &'a Editor, FieldWindow)> {
        None
    }

    /// 把一次写操作落到自己的文本位；宿主草稿（全屏草稿的 `Draft` 槽）由参数带入
    fn edit(
        &mut self,
        _session: Option<&SessionEntry>,
        _slot: TextSlot,
        _draft: Option<&mut Editor>,
        _edit: FocusEdit,
    ) -> bool {
        false
    }

    /// 窗口自己要补帧：`now_ms` 是本帧时钟
    fn animating(&self, _now_ms: u64) -> bool {
        false
    }

    /// 与前端状态对账；返回是否该收起
    fn sync(&mut self, _cx: &SyncCx<'_>) -> bool {
        false
    }

    /// 文件补全：按当前草稿给出要问适配器的查询
    fn completion_query(&self, _draft: &Editor) -> Option<String> {
        None
    }

    /// 浮层自己的键位上下文：本层绑定的键先于宿主屏与 `GLOBAL` 解析
    ///
    /// 返回自己的一层，不要复用 `GLOBAL`/`OVERLAY`/`EDITOR`。速查面板按它
    /// 自动收录 keymap 条目；返回 `None` 表示这一层只认裸键、不吃键位表。
    /// 文本位握着键盘时返回 `None`，方向键这类要留给 `EDITOR`
    fn keymap_context(&self) -> Option<&'static str> {
        None
    }

    /// 这个键算不算本浮层的语义键；只服务速查面板的同源断言
    fn claims(&self, _key: KeyEvent) -> bool {
        false
    }

    /// 速查面板里本浮层的条目，按自身状态给（表单态与选项态、路径编辑态）
    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<crate::shortcuts::Entry> {
        Vec::new()
    }

    /// 系统文件选择器的回传只落回选择器自己，别处没有这条入口
    fn as_file_picker_mut(&mut self) -> Option<&mut FilePickerOverlay> {
        None
    }
}

/// 裸 Ctrl+C 的默认语义：文本位有内容先清空，空位再收起窗口。
/// 要在等待态拦下收起的窗口（文件选择器）也复用这一份
pub(crate) fn clear_or_close<O: Overlay + ?Sized>(
    overlay: &mut O,
    cx: &mut HandleCx<'_>,
) -> PopupOutcome {
    let Some(slot) = overlay.text_slot(cx.session) else {
        return PopupOutcome {
            close: true,
            ..PopupOutcome::default()
        };
    };
    if overlay.edit(cx.session, slot, cx.draft.as_deref_mut(), FocusEdit::Clear) {
        PopupOutcome {
            ..PopupOutcome::default()
        }
    } else {
        PopupOutcome {
            close: true,
            ..PopupOutcome::default()
        }
    }
}

/// 处理一条消息要的外部状态
pub(crate) struct HandleCx<'a> {
    pub app: &'a AppState,
    pub session: Option<&'a SessionEntry>,
    pub draft: Option<&'a mut Editor>,
}

/// 对账要的外部状态
pub(crate) struct SyncCx<'a> {
    pub app: &'a AppState,
    pub session: Option<&'a SessionEntry>,
    pub draft: Option<&'a Editor>,
    pub kernels: &'a [crate::KernelEntry],
}

/// 窗口栈：插入时按 `rank` 排序，同种窗口只留一份
#[derive(Debug, Default)]
pub(crate) struct Stack {
    entries: Vec<Entry>,
}

impl Stack {
    pub(crate) fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub(crate) fn entries_mut(&mut self) -> &mut [Entry] {
        &mut self.entries
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn remove(&mut self, index: usize) {
        if index < self.entries.len() {
            self.entries.remove(index);
        }
    }

    pub(crate) fn session(&self, host: &SessionId) -> Option<&dyn Overlay> {
        self.entries
            .iter()
            .find(|entry| entry.host.as_ref() == Some(host))
            .map(|entry| entry.overlay.as_ref())
    }

    /// 会话窗口只有一份：同会话再开就是替换，位置不动
    pub(crate) fn set_session(&mut self, host: &SessionId, overlay: Box<dyn Overlay>) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.host.as_ref() == Some(host))
        {
            entry.overlay = overlay;
            return;
        }
        self.insert(Entry {
            host: Some(host.clone()),
            overlay,
        });
    }

    pub(crate) fn session_mut<'a>(
        &'a mut self,
        host: &SessionId,
    ) -> Option<&'a mut (dyn Overlay + 'static)> {
        self.entries
            .iter_mut()
            .find(|entry| entry.host.as_ref() == Some(host))
            .map(|entry| entry.overlay.as_mut())
    }

    pub(crate) fn clear_session(&mut self, host: &SessionId) {
        self.entries
            .retain(|entry| entry.host.as_ref() != Some(host));
    }

    /// 屏幕级窗口：同种替换，异种按 `rank` 叠放
    pub(crate) fn set_global(&mut self, overlay: Box<dyn Overlay>) {
        let kind = overlay.kind();
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| entry.host.is_none() && entry.overlay.kind() == kind)
        {
            entry.overlay = overlay;
            return;
        }
        self.insert(Entry {
            host: None,
            overlay,
        });
    }

    pub(crate) fn global_mut<'a>(
        &'a mut self,
        kind: OverlayId,
    ) -> Option<&'a mut (dyn Overlay + 'static)> {
        self.entries
            .iter_mut()
            .find(|entry| entry.host.is_none() && entry.overlay.kind() == kind)
            .map(|entry| entry.overlay.as_mut())
    }

    pub(crate) fn clear_global(&mut self, kind: OverlayId) {
        self.entries
            .retain(|entry| entry.host.is_some() || entry.overlay.kind() != kind);
    }

    /// 栈顶可见层：键盘归它。`attached` 为空时只剩屏幕级窗口可见
    pub(crate) fn focus(&self, attached: Option<&SessionId>) -> Option<usize> {
        (0..self.entries.len())
            .rev()
            .find(|index| self.visible(*index, attached))
    }

    pub(crate) fn visible(&self, index: usize, attached: Option<&SessionId>) -> bool {
        match self.entries.get(index).map(|entry| &entry.host) {
            Some(None) => true,
            Some(Some(host)) => attached == Some(host),
            None => false,
        }
    }

    fn insert(&mut self, entry: Entry) {
        let rank = entry.overlay.rank();
        let at = self
            .entries
            .iter()
            .position(|slot| slot.overlay.rank() > rank)
            .unwrap_or(self.entries.len());
        self.entries.insert(at, entry);
    }
}

/// 一帧里正文与输入位的位置；每个窗口都按它算自己的矩形
#[derive(Debug, Clone, Copy)]
pub(crate) struct Layout {
    pub content: Rect,
    /// 输入位这一帧的矩形：补全、历史都贴着它的上沿摆放
    pub input: Rect,
    /// 内容区最后一行是状态行：全屏草稿铺到它上面为止，不盖住它
    pub status: bool,
    pub now_ms: u64,
}

/// 组装窗口节点要的所有外部状态；收在这里是因为逐个传要十一个参数
pub(crate) struct Ctx<'a> {
    pub(crate) app: &'a AppState,
    /// 焦点列的会话：会话窗口的键盘归属与版面都按它
    pub(crate) focused: Option<&'a SessionId>,
    /// 会话窗口要它；落地页与页面屏没有会话，只剩屏幕级窗口能画
    pub(crate) session: Option<&'a SessionEntry>,
    /// 窗口里的输入位指的是这一份草稿：对话屏是草稿，落地页是落地页草稿
    pub(crate) draft: Option<&'a mut Editor>,
    /// 焦点列的内容区与输入位；屏幕级窗口也按它摆
    pub(crate) layout: Layout,
    pub(crate) theme: &'a Theme,
    #[cfg(feature = "media")]
    pub(crate) media: &'a MediaStore,
    #[cfg(feature = "media")]
    pub(crate) protocol: ImageProtocol,
    #[cfg(feature = "media")]
    pub(crate) cell_px: (u16, u16),
    #[cfg(feature = "media")]
    pub(crate) geometry: ImageGeometry,
    pub(crate) cache: &'a mut TextCache,
    /// 指针下的命中 id：窗口里的提示行按钮据此画悬停底色
    pub(crate) hover: Option<&'a str>,
}

/// 启动组选择器落定：`startup` 为真表示引导屏的启动选择，确认框用启动文案
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KernelPick {
    pub id: String,
    pub startup: bool,
}

#[derive(Debug, Default)]
pub(crate) struct PopupOutcome {
    pub(crate) actions: Vec<UiAction>,
    pub(crate) close: bool,
    /// 全屏草稿里按 Enter：关闭窗口后由对话屏按当前投递语义发送
    pub(crate) submit: bool,
    /// 选择器落定：种类、归属会话与选中的 id；落地页选择由调用方存预选
    pub(crate) picked: Option<(PickerKind, Option<SessionId>, String)>,
    /// 文件选择器落定：模式与目标路径
    pub(crate) file_pick: Option<FilePick>,
    /// 分支浮层落定：目录、分支与落地方式；不关窗时也可写回待选
    pub(crate) branch_pick: Option<BranchChoice>,
    /// 分支确认框：`Some(true)` 批准，`Some(false)` 取消
    pub(crate) branch_switch: Option<bool>,
    /// 启动组选择器落定：选中的启动组与是否来自引导屏的启动选择，由分派层再压确认框
    pub(crate) kernel_pick: Option<KernelPick>,
    /// 启动确认被取消：引导屏要回到必选的启动组选择器
    pub(crate) kernel_cancel: bool,
    /// 窗口事件要弹的右上角通知：读取失败、校验失败与截断等一次性提示
    pub(crate) notices: Vec<(NotificationKind, String)>,
}

/// 逐层借出节点：`split_last_mut` 给出互不重叠的可变切片，N 个节点才能各自
/// 借住自己那一层的状态活到一帧结束。返回焦点层的 caret
pub(crate) fn compose_stack<'a>(
    entries: &'a mut [Entry],
    focus: Option<usize>,
    ctx: &mut Ctx<'_>,
    layers: &mut Vec<Layer<'a>>,
) -> Option<TextPoint> {
    let mut caret = None;
    walk(entries, 0, focus, ctx, layers, &mut caret);
    caret
}

fn walk<'a>(
    entries: &'a mut [Entry],
    base: usize,
    focus: Option<usize>,
    ctx: &mut Ctx<'_>,
    layers: &mut Vec<Layer<'a>>,
    caret: &mut Option<TextPoint>,
) {
    let Some((last, rest)) = entries.split_last_mut() else {
        return;
    };
    let index = base + rest.len();
    walk(rest, base, focus, ctx, layers, caret);
    // 会话窗口只在宿主列是焦点列时画；屏幕级窗口不看焦点
    let in_focus = ctx.focused.is_some_and(|id| last.host.as_ref() == Some(id));
    if !in_focus && last.host.is_some() {
        return;
    }
    let layout = ctx.layout;
    let session = ctx.session;
    // 屏幕级浮层没有宿主列，但仍贴着焦点屏工作：落地页的技能列举要把
    // `/skill:<name>` 填回落地页草稿，补全也要按它重算
    let draft = if in_focus || last.host.is_none() {
        ctx.draft.as_deref_mut()
    } else {
        None
    };
    let opaque = last.overlay.covers().then_some(layout.content);
    let Some((node, point)) = last.overlay.render(&mut Ctx {
        app: ctx.app,
        focused: ctx.focused,
        session,
        draft,
        layout,
        theme: ctx.theme,
        #[cfg(feature = "media")]
        media: ctx.media,
        #[cfg(feature = "media")]
        protocol: ctx.protocol,
        #[cfg(feature = "media")]
        cell_px: ctx.cell_px,
        #[cfg(feature = "media")]
        geometry: ctx.geometry,
        cache: &mut *ctx.cache,
        hover: ctx.hover,
    }) else {
        return;
    };
    if focus == Some(index) {
        *caret = point;
    }
    layers.push(Layer { node, opaque });
}

/// 这一下是不是「收起」：窗口先收，收完剩下的交回屏
pub(crate) fn dismisses(effect: &crate::Effect) -> bool {
    matches!(
        effect,
        crate::Effect::Action(Action::Escape | Action::Dismiss)
            | crate::Effect::Key(KeyEvent {
                code: KeyCode::Esc,
                ..
            })
    )
}

/// 一次点击是否落在窗口外面：命中的不是自己、文字不在自己的区域，或只剩
/// 一次裸左键抬起都算外面。滚轮与悬停不参与——滚轮穿透由 `owns_scroll` 管
pub(crate) fn outside_effect(owner: &Outside, effect: &crate::Effect) -> bool {
    match effect {
        crate::Effect::Hit { id, .. } => !owner.owns_hit(id),
        crate::Effect::Caret { point, .. } => !owner.owns_text(&point.region),
        crate::Effect::Mouse(event) => matches!(event.kind, MouseEventKind::Up(MouseButton::Left)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use tui_input::KeyCode;

    use super::*;
    use rikka_tui::list::ListCursor;

    fn session(id: &str) -> SessionId {
        SessionId::new(id)
    }

    fn history() -> Box<dyn Overlay> {
        Box::new(history::HistoryOverlay {
            query: String::new(),
            cursor: ListCursor::default(),
        })
    }

    fn picker() -> Box<dyn Overlay> {
        let app = tui_shell::Shell::new(
            tui_model::AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            tui_model::CapabilitySet::new(),
        )
        .state;
        Box::new(PickerOverlay::new(
            PickerKind::Model,
            None,
            None,
            None,
            &app,
            String::new(),
        ))
    }

    fn confirm() -> Box<dyn Overlay> {
        Box::new(ConfirmOverlay::interrupt(session("s-1")))
    }

    #[test]
    fn only_the_read_only_windows_claim_an_outside_click() {
        let history = history();
        let owner = history
            .outside()
            .expect("history dismisses on an outside click");
        assert!(owner.owns_hit("history-panel"));
        assert!(owner.owns_hit("history:3"));
        assert!(owner.owns_text("overlay-history"));
        assert!(!owner.owns_hit("body"));
        assert!(!owner.owns_text("overlay-files"));
        assert!(picker().outside().is_some());
        // 模态与没有外面的窗口不接这一手
        assert!(FullDraftState::default().outside().is_none());
        assert!(confirm().outside().is_none());
    }

    #[test]
    fn a_confirm_box_sits_above_a_picker_and_a_session_window() {
        let mut stack = Stack::default();
        stack.set_global(confirm());
        stack.set_global(picker());
        stack.set_session(&session("s-1"), history());
        // 后开的确认框仍在下层窗口之上：次序由 rank 定，与插入先后无关
        assert_eq!(
            stack.focus(Some(&session("s-1"))),
            Some(2),
            "确认框必须最上"
        );
        stack.set_global(confirm());
        assert_eq!(stack.focus(Some(&session("s-1"))), Some(2));
    }

    #[test]
    fn a_session_window_belongs_to_its_own_session() {
        let mut stack = Stack::default();
        stack.set_session(&session("s-1"), history());
        assert!(stack.focus(Some(&session("s-1"))).is_some());
        assert!(stack.focus(Some(&session("s-2"))).is_none());
        // 没有会话的屏（落地页、会话管理）看不见会话窗口
        assert!(stack.focus(None).is_none());
    }

    #[test]
    fn opening_a_window_again_replaces_it_in_place() {
        let mut stack = Stack::default();
        stack.set_session(&session("s-1"), history());
        stack.set_session(&session("s-1"), Box::new(FullDraftState::default()));
        assert_eq!(stack.entries().len(), 1);
        assert_eq!(
            stack.session(&session("s-1")).map(|overlay| overlay.kind()),
            Some(OverlayId::FULL_DRAFT)
        );

        stack.set_global(picker());
        stack.set_global(picker());
        assert_eq!(stack.entries().len(), 2);
    }

    #[test]
    fn a_settled_request_closes_with_its_session() {
        let mut stack = Stack::default();
        stack.set_session(&session("s-1"), history());
        stack.set_global(confirm());
        stack.clear_session(&session("s-1"));
        assert!(stack.session(&session("s-1")).is_none());
        assert!(stack.focus(None).is_some(), "屏幕级窗口不受影响");
    }

    #[test]
    fn the_last_window_takes_the_keyboard() {
        let mut stack = Stack::default();
        stack.set_session(&session("s-1"), history());
        assert_eq!(stack.focus(Some(&session("s-1"))), Some(0));
        stack.set_global(picker());
        assert_eq!(stack.focus(Some(&session("s-1"))), Some(1));
        assert!(stack.entries()[1].overlay.owns_scroll(Some("model-panel")));
        assert!(!stack.entries()[1].overlay.owns_scroll(Some("body")));
    }

    #[test]
    fn only_the_text_windows_declare_a_slot() {
        let history = history::HistoryOverlay {
            query: String::new(),
            cursor: ListCursor::default(),
        };
        assert_eq!(history.text_slot(None), None);
        let draft = FullDraftState::default();
        assert_eq!(draft.text_slot(None), Some(TextSlot::Draft));
        assert!(draft.text_slot(None).is_some_and(TextSlot::edit_keys));
        assert!(matches!(
            confirm::handle_confirm(&crate::Effect::Key(KeyEvent {
                code: KeyCode::Char('y'),
                modifiers: tui_input::Modifiers::NONE,
            })),
            Some(confirm::ConfirmChoice::Approve)
        ));
    }
}
