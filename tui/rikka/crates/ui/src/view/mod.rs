//! 版面分发：视图协议、列的渲染编排，以及正文列数与输入窗口的首行
//!
//! 核心只认 [`View`]：焦点列当前是哪种视图由 [`ViewStates`] 回答，分派与渲染
//! 都不再 match 具体屏。视图自己持有状态、自己处理消息、自己出树

mod state;

pub(crate) use state::ViewStates;

use std::path::PathBuf;
use std::sync::Arc;

use tui_input::Keymap;
use tui_model::SessionId;
use tui_render::{
    CursorShape, Frame, HighlightSpan, ImageProtocol, Layer, LayersNode, Node, Rect, TextCache,
    TextPoint,
};
use tui_shell::AppState;

use crate::focus::{FocusEdit, TextFocus, ViewRoute};
use crate::layout::{GUTTER_MIN_WIDTH, GUTTER_WIDTH, content_rect};
#[cfg(feature = "media")]
use crate::media::{ImageGeometry, MediaMode, MediaStore};
use crate::popups;
use crate::window::{InsetPlan, Slot, WindowId};
use crate::{KernelEntry, Outcome, Screen, Theme, Ui};
use rikka_tui::notification::NotificationSystem;
use tui_shell::Action;

/// 视图协议：一屏的状态、消息与树都在自己身上
///
/// 视图不碰窗口集合，也不反向写宿主：结构变更写进 [`Outcome::ops`]，交给宿主的
/// 命令写进 `actions`，跨视图的协作（插入提及、重取 git）写成 [`ViewTask`]
pub(crate) trait View {
    /// 一条消息；批量语义由分派层逐条重解析，视图不感知批次
    ///
    /// `cache` 是宿主的文本缓存：滚动与视觉行移动要按当前宽度测量行高，
    /// 视图自己不持渲染器
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, cache: &mut TextCache) -> Outcome;

    /// 裸 Ctrl+C：输入位有内容先清空，空位再决定这一屏是否关闭。
    /// 正文/输入位的文本选区由分派层先复制并取消，不落到这里
    fn control_c(&mut self, _cx: &Cx<'_>) -> Outcome {
        let mut outcome = Outcome::default();
        if !self.edit(FocusEdit::Clear) {
            outcome.close_screen();
        }
        outcome
    }

    /// 本列这一屏的树；只按局部矩形排版，几何换算留给列合成
    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface;

    /// 当前收键盘的文本位；没有输入位时返回 `None`
    fn text_focus(&self) -> Option<TextFocus<'_>> {
        None
    }

    /// 把一次写操作落到自己的输入位
    fn edit(&mut self, _edit: FocusEdit) -> bool {
        false
    }

    /// 这一屏的键位回答
    fn route(&self) -> ViewRoute {
        ViewRoute::NONE
    }

    /// 这个键是不是本屏登记的语义键
    ///
    /// 只服务快捷键速查与同源断言，不参与分派：普通字符仍要落到编辑器
    fn claims(&self, _app: &AppState, _key: tui_input::KeyEvent) -> bool {
        false
    }

    /// 屏自己的裸键；键位的真实处理仍在 `handle` 里，这里只声明
    fn shortcuts(&self, _app: &AppState) -> Vec<crate::shortcuts::Entry> {
        Vec::new()
    }

    /// 没有事件也要补的帧：倒计时、流式重建、贴边拖选
    fn wants_frame(&self, _cx: &Cx<'_>) -> bool {
        false
    }
}

/// 视图要用的一切外部状态；`views` 自己不在里面，避免自引用
pub(crate) struct Cx<'a> {
    pub app: &'a AppState,
    pub theme: Theme,
    pub hover: Option<&'a str>,
    pub keymap: &'a Keymap<Action>,
    pub theme_catalog: &'a [crate::ThemeChoice],
    /// 启动配置里的启动组；空时 `/kernel` 不存在
    pub kernels: &'a [KernelEntry],
    #[cfg(feature = "media")]
    pub media: &'a Arc<MediaStore>,
    /// 文件树拖拽：对话屏按落点画高亮边框
    pub drag: Option<&'a crate::screens::files::Drag>,
    /// 终端图形协议；无媒体构建里不再有绘制路径，只留给设置屏显示
    pub protocol: ImageProtocol,
    #[cfg(feature = "media")]
    pub cell_px: (u16, u16),
    #[cfg(feature = "media")]
    pub geometry: ImageGeometry,
    #[cfg(feature = "media")]
    pub media_mode: MediaMode,
    /// 会话名片头像；未配置时不画图
    #[cfg(feature = "media")]
    pub avatar: Option<tui_media::asset::AssetRef>,
    pub utc_offset_seconds: i32,
    /// 代码文本是否按语言着色；关掉时所有出口回落素色
    pub syntax: bool,
    /// 宿主工具目录：正文按它的 `kind` 决定走媒体还是文本
    pub host_tools: &'a std::collections::HashMap<&'static str, crate::HostTool>,
    /// 落地页品牌区：宿主下发，缺省内置字模
    pub logo: &'a crate::Logo,
    /// 落地页 Logo 的图片槽：解析结果与失败标记
    pub logo_art: &'a crate::logo::LogoArt,
    /// 本机信息：名片开头的账号与系统几行
    pub system: &'a crate::system::SystemInfo,
    pub now_ms: u64,
    /// 这一列的身份：命中 id 前缀与提及落点都按它算
    pub column: WindowId,
    /// 这一列的宽：`wants_frame` 要按列宽测量正文行
    #[cfg_attr(not(feature = "media"), allow(dead_code))]
    pub width: u16,
    pub focused: bool,
    /// 这一列拥有的会话：页面屏的帮助内容按它取会话
    pub owner: Option<SessionId>,
    /// 宿主上开着的浮层：视图只问表现相关的问题（倒计时、光标形状）
    pub overlay: Option<&'a dyn popups::Overlay>,
    /// 这一列右侧可给出的子屏列数；`None` 是放不下，宿主这一帧不给槽位。
    /// 只在渲染期填，输入分派的 `Cx` 里恒为 `None`
    pub inset_room: Option<u16>,
    /// 这一列已经有的子屏；宿主据此决定让位与槽位。只在渲染期填
    pub insets: &'a [InsetPlan],
}

/// 视图处理完一条消息后要宿主代做的跨视图工作
///
/// 视图不持兄弟视图，也不持窗口集合：文件树要说「把这条路径插进某列对话」时
/// 只能交回来，由分派层在 `views` 与 `windows` 都可借的位置执行
#[derive(Debug)]
pub(crate) enum ViewTask {
    /// 把路径插进发起列（或最左可见对话列）的草稿
    Mention {
        root: Arc<std::path::Path>,
        origin: WindowId,
        path: PathBuf,
        dir: bool,
    },
    /// 重新取一次 git 快照
    RefreshGit { root: Arc<std::path::Path> },
    /// 在资源管理器里定位这一项；UI 不 spawn 进程，交给宿主
    Reveal { path: PathBuf },
    /// 一次不成事的操作：右上角说一句
    Reject(String),
    /// 中性提示：右上角说一句，不是失败
    Info(String),
}

/// 一屏的绘制产物：自己的树、浮层要用的几何、光标与通知高度
///
/// 树必须不借屏状态，`Ui::render` 才能在同一帧里再叠浮层与通知
pub(crate) struct Surface {
    pub root: Node<'static>,
    pub content: Rect,
    pub input: Rect,
    pub status: bool,
    /// 会话级窗口的宿主；其余屏为 `None`
    pub host: Option<SessionId>,
    /// 宿主的槽位：名字 → 列内矩形，子屏按名字落在这里。不报就是这列没有子屏
    pub slots: Vec<(Slot, Rect)>,
    pub caret: Option<TextPoint>,
    pub cursor: CursorShape,
    /// 有窗口在时 caret 完全由窗口决定（对话屏：窗口没给就隐藏）
    pub popup_caret: bool,
    /// 窗口握着键盘时，屏自己的 caret 是否让位（落地页）
    pub suppress_caret: bool,
    /// 通知堆叠可用的行数
    pub notify_rows: u16,
}

impl Ui {
    /// 折叠集合跟着当前宽度与焦点走：对账前先对齐，不能读上一帧的表
    pub(crate) fn refresh_folded(&mut self) {
        // 首次 sync 可能早于首次 render，还没有帧宽就别把列全折了
        self.state.windows.refresh_folded();
    }

    /// 本帧视口宽度：折叠集合在 `sync` 之前就按当前宽度刷新
    ///
    /// 请求对账与补帧不能读上一帧的折叠表；`render` 还会按实际版面再写一次。
    /// 宽度变了就结束分隔线拖动：指针几何按旧帧算，继续拖会错位
    pub fn set_viewport(&mut self, width: u16) {
        if self.state.windows.frame_width() != width {
            self.state.windows.end_resize();
        }
        self.state.windows.set_frame_width(width);
        self.refresh_folded();
    }

    /// `now_ms` 是 epoch 毫秒。整帧只读这一个时钟，会话年龄与 working 秒数
    /// 才能在同一基准上复现
    pub fn render(&mut self, app: &AppState, width: u16, height: u16, now_ms: u64) -> Frame {
        self.state.notifications.settle(now_ms);
        self.state.clock.now_ms = now_ms;
        // 焦点切到落地页的那一帧重掷提示语、重读底角分支；同屏补帧与缩放不再换
        let focused = self.state.windows.screen().clone();
        if matches!(focused, Screen::Launchpad)
            && !matches!(self.state.last_focused, Some(Screen::Launchpad))
        {
            self.state.views.launchpad_mut().enter(now_ms);
        }
        self.state.last_focused = Some(focused);
        let theme = self.state.prefs.theme;
        if self.state.windows.frame_width() != width {
            self.state.windows.end_resize();
        }
        self.state.windows.set_frame_width(width);
        let composition = self.render_columns(app, width, height, now_ms);
        let surface = composition.focused;
        self.state
            .windows
            .set_layout(composition.rects, composition.folded);
        let focus = self.state.windows.overlay_focus(surface.host.as_ref());
        // 键盘在子屏里：宿主的输入位不占光标，浮层自己的光标照旧
        let mut caret = if self.state.windows.focused_inset().is_none() {
            surface.caret.clone()
        } else {
            None
        };
        let mut layers = vec![Layer {
            node: composition.root,
            opaque: None,
        }];
        // 提示层是否让位要在浮层合成前定：合成后的层借住浮层状态，不能再问栈
        let overlays_open = !self.state.windows.overlays_is_empty();
        if overlays_open {
            let screen = self.focused_screen().clone();
            let session = surface.host.as_ref().and_then(|id| app.sessions.get(id));
            // 浮层的草稿跟焦点屏走：对话屏是会话草稿，落地页是落地页草稿
            let draft = self.state.views.draft_mut(&screen);
            let mut ctx = popups::Ctx {
                app,
                focused: surface.host.as_ref(),
                session,
                draft,
                layout: popups::Layout {
                    content: surface.content,
                    input: surface.input,
                    status: surface.status,
                    now_ms,
                },
                theme: &theme,
                #[cfg(feature = "media")]
                media: &self.state.media,
                #[cfg(feature = "media")]
                protocol: self.state.prefs.image_protocol,
                #[cfg(feature = "media")]
                cell_px: self.state.prefs.image_cell_px,
                #[cfg(feature = "media")]
                geometry: self.state.prefs.image_geometry,
                cache: self.renderer.cache(),
                hover: self.state.interaction.hover.as_deref(),
            };
            let popup_caret = popups::compose_stack(
                self.state.windows.overlays_mut(),
                focus,
                &mut ctx,
                &mut layers,
            );
            if surface.popup_caret || popup_caret.is_some() {
                caret = popup_caret;
            } else if surface.suppress_caret && focus.is_some() {
                caret = None;
            }
        }
        // 提示层：叠在列内容与浮层之上、通知之下；挂起与退出确认期间不画
        if app.suspend.is_none() && app.exit_request.is_none() {
            if overlays_open {
                self.state.interaction.pinned_tooltip = None;
            }
            if let Some(layer) = crate::tooltip::layer(
                &self.state.interaction,
                overlays_open,
                now_ms,
                content_rect(width, height),
                &theme,
                self.renderer.cache(),
            ) {
                layers.push(layer);
            }
        }
        // 视图建树时攒下的通知（文件树首次读根目录的失败/截断）在出帧前补进通知队列
        let notices = self.state.views.take_notices();
        for (kind, text) in notices {
            self.state.notifications.push(kind, text);
        }
        let mut root = match layers.len() {
            1 => layers.pop().expect("base layer").node,
            _ => Node::Layers(LayersNode { layers }),
        };
        // 生命周期浮层是独占面：toast 不能盖在挂起或退出确认之上
        if app.suspend.is_none() && app.exit_request.is_none() {
            root = decorate(
                root,
                content_rect(width, height),
                surface.notify_rows,
                &self.state.notifications,
                theme,
            );
        }
        let mut frame = self.renderer.render(width, height, &mut root);
        // 提示源按帧刷新：锚点与载荷都取这一帧的命中表，下一帧合成时用
        crate::tooltip::refresh(&frame, &mut self.state.interaction);
        if let Some(point) = caret
            && let Some(cell) = frame.texts().cell_for_offset(&point)
        {
            frame.set_cursor(cell.x, cell.y, surface.cursor);
        }
        frame
    }

    /// 草稿选区的几何：正文选区由 `InputRouter` 自己处理，这里只补编辑框一份
    ///
    /// 两者共用 `TextRegion::spans_for`，差别只在区间来源；换算都走
    /// `TextFocus::window`，窗口左界之外的部分不会落进选区
    pub fn selection_spans(&self, app: &AppState, frame: &Frame) -> Vec<HighlightSpan> {
        let Some(focus) = self.active_text(app) else {
            return Vec::new();
        };
        let Some(range) = focus.editor.selection() else {
            return Vec::new();
        };
        let Some(region) = frame.texts().region(&focus.region) else {
            return Vec::new();
        };
        let range = focus.window.display(range.start)..focus.window.display(range.end);
        region.spans_for(range)
    }
}

/// 通知堆叠在内容区右上角，不改变底层版面
/// `stack_rows` 是底部固定区之上的可用高度，通知不会压住输入簇或底栏
fn decorate<'a>(
    root: Node<'a>,
    content: Rect,
    stack_rows: u16,
    notifications: &NotificationSystem,
    theme: Theme,
) -> Node<'a> {
    let mut layers = vec![Layer {
        node: root,
        opaque: None,
    }];
    let stack = Rect::new(content.x, content.y, content.width, stack_rows);
    layers.extend(notifications.layers(stack, &theme));
    if layers.len() == 1 {
        return layers.pop().expect("base layer").node;
    }
    Node::Layers(LayersNode { layers })
}

/// 正文可用列数：内容区宽度减去行首缩进与右侧滚动轨
pub(crate) fn content_columns(width: u16) -> u16 {
    let content = content_rect(width, 0);
    let gutter = if content.width >= GUTTER_MIN_WIDTH {
        GUTTER_WIDTH
    } else {
        0
    };
    content
        .width
        .saturating_sub(2)
        .saturating_sub(gutter)
        .max(1)
}

/// 缩略图按配置格盒封顶；终端更窄时按可用正文宽度收缩，避免被直接裁掉右半边
#[cfg(feature = "media")]
pub(crate) fn thumbnail_columns(width: u16, geometry: ImageGeometry) -> u16 {
    content_rect(width, 0)
        .width
        .saturating_sub(2)
        .clamp(1, geometry.thumbnail.0.max(1))
}

pub(crate) fn elapsed_seconds(working_since: Option<u64>, now_ms: u64) -> u64 {
    working_since.map_or(0, |since| now_ms.saturating_sub(since) / 1000)
}
