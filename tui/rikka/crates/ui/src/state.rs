//! UI 的表现状态：窗口与视图、全局偏好、交互态、通知、媒体、时钟与产出
//!
//! 会话真相仍只在 `Shell`；这里只存「这一帧怎么画」需要的东西。字段按用途分组，
//! 视图与分派只拿自己那几组，不再从一个大结构里挑拣

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tui_input::Keymap;
use tui_render::ImageProtocol;

#[cfg(feature = "media")]
use crate::media::{ImageGeometry, MediaMode, MediaStore};
use crate::popups::FilePick;
use crate::screens::files::Drag;
use crate::view::ViewStates;
use crate::window::WindowManager;
use crate::{Logo, Screen, Theme, ThemeChoice, UiAction};
use rikka_tui::notification::NotificationSystem;
use tui_shell::{Action, LifecycleNotice};

#[derive(Default)]
pub(crate) struct UiState {
    /// 窗口管理器：列与浮层的唯一所有者
    pub(crate) windows: WindowManager,
    /// 全部视图实例：`Screen` 身份到视图的唯一映射
    pub(crate) views: ViewStates,
    /// 上一帧的焦点屏：落地页提示只在切入边沿重掷
    pub(crate) last_focused: Option<Screen>,
    pub(crate) prefs: Prefs,
    pub(crate) interaction: Interaction,
    /// 适配器生命周期浮层的当前快照：与 `AppState` 对账用，不反过来写宿主
    pub(crate) lifecycle: Lifecycle,
    /// 屏幕级瞬时提示：容量、时长与堆叠都由通知系统管理
    pub(crate) notifications: NotificationSystem,
    /// 落地页 Logo 的图片槽：解析结果与失败标记，随协议/格像素变化作废
    pub(crate) logo_art: crate::logo::LogoArt,
    #[cfg(feature = "media")]
    pub(crate) media: Arc<MediaStore>,
    pub(crate) clock: Clock,
    /// 需要宿主轮询取走的产出
    pub(crate) outbox: Outbox,
}

/// 全局偏好：由宿主下发，UI 只读
pub(crate) struct Prefs {
    pub(crate) theme: Theme,
    /// 设置屏可切换的主题列表；内置与自定义主题都由 app 载入
    pub(crate) theme_catalog: Vec<ThemeChoice>,
    /// 实际生效的键位表；帮助屏据此显示覆盖后的 chord
    pub(crate) keymap: Keymap<Action>,
    /// 媒体默认路径：Auto / Text / Graphics，设置屏切换
    #[cfg(feature = "media")]
    pub(crate) media_mode: MediaMode,
    /// 终端图形协议；无媒体构建里不再有绘制路径，固定为 `None`，只留给设置屏显示
    pub(crate) image_protocol: ImageProtocol,
    /// 一格多少像素；探针可能在启动后修正
    #[cfg(feature = "media")]
    pub(crate) image_cell_px: (u16, u16),
    /// 缩略图与预览的几何
    #[cfg(feature = "media")]
    pub(crate) image_geometry: ImageGeometry,
    /// 会话名片头像：宿主按配置下发；未下发时名片只排文字
    #[cfg(feature = "media")]
    pub(crate) avatar: Option<tui_media::asset::AssetRef>,
    /// 回合落款换算本地时间用的时区偏移（秒）；由 app 启动时解析一次
    pub(crate) utc_offset_seconds: i32,
    /// 宿主工具目录：名字 → 展示类型与关键字段。app 启动时下发一次，
    /// 启动后不再变，因此不进重建判据
    pub(crate) host_tools: std::collections::HashMap<&'static str, HostTool>,
    /// 本机信息：启动时采集一次，卡片首帧读它
    pub(crate) system: crate::system::SystemInfo,
    /// 文件选择器是否显示大小列
    pub(crate) file_picker_show_size: bool,
    /// 代码文本是否按语言着色；关掉时所有出口回落素色
    pub(crate) syntax: bool,
    /// 落地页品牌区：宿主启动时下发，缺省内置字模
    pub(crate) logo: Logo,
    /// 启动配置里的可选启动组：`/kernel` 只在非空时存在
    pub(crate) kernels: Vec<KernelEntry>,
    /// vim 输入模式：只作用于提示词草稿，默认由宿主按配置打开
    #[cfg(feature = "vim")]
    pub(crate) vim: bool,
}

/// 启动组在命令层的展示信息；真正的启动参数留在 app 的启动配置里
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KernelEntry {
    pub id: String,
    pub description: Option<String>,
}

/// 宿主工具目录项：app 启动时从 RCIP 工具表下发
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HostTool {
    /// 展示类型，例如 `svg`；UI 认不得就只画文本
    pub kind: &'static str,
    /// 关键字段名：调用体是 JSON 对象时取该字段的值展示（字符串转义后加双引号），缺省展示原文
    pub key_field: Option<&'static str>,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            theme_catalog: Vec::new(),
            keymap: tui_shell::default_keymap(),
            #[cfg(feature = "media")]
            media_mode: MediaMode::default(),
            #[cfg(feature = "media")]
            image_protocol: ImageProtocol::default(),
            #[cfg(not(feature = "media"))]
            image_protocol: ImageProtocol::None,
            #[cfg(feature = "media")]
            image_cell_px: (0, 0),
            #[cfg(feature = "media")]
            image_geometry: ImageGeometry::default(),
            #[cfg(feature = "media")]
            avatar: None,
            utc_offset_seconds: 0,
            host_tools: std::collections::HashMap::new(),
            system: crate::system::SystemInfo::default(),
            file_picker_show_size: false,
            syntax: true,
            logo: Logo::default(),
            kernels: Vec::new(),
            #[cfg(feature = "vim")]
            vim: false,
        }
    }
}

/// 交互态：指针悬停、绑定提示、跨列拖拽与终端窗口前景
#[derive(Default)]
pub(crate) struct Interaction {
    /// 指针下的命中区 id：按钮据此画悬停底色。命中 id 按屏命名，换屏不会串亮
    pub(crate) hover: Option<String>,
    /// 指针进入当前悬停目标的时刻（epoch ms）：悬浮提示按它算停留
    pub(crate) hover_since: u64,
    /// 点击钉住的提示：常驻到点外收起、Esc 或触发源消失
    pub(crate) pinned_tooltip: Option<crate::tooltip::PinnedTooltip>,
    /// 上一帧带提示载荷的命中区：锚点与载荷都在帧坐标，下一帧合成提示层用
    pub(crate) tooltip_sources: Vec<crate::tooltip::TooltipSource>,
    /// 文件树拖拽：源行与当前指针下的输入卡
    pub(crate) drag: Option<Drag>,
    /// 终端窗口是否在前台；失焦时通知不打扰，悬停与拖拽一并作废
    pub(crate) focused: bool,
}

/// 适配器生命周期浮层的表现快照
#[derive(Default)]
pub(crate) struct Lifecycle {
    pub(crate) suspend: Option<LifecycleNotice>,
    pub(crate) exit: Option<LifecycleNotice>,
}

/// 时钟：整帧只读这一个，会话年龄与 working 秒数才在同一基准上
#[derive(Default)]
pub(crate) struct Clock {
    pub(crate) now_ms: u64,
}

/// 待宿主取走的产出：文件选择结果、git 快照请求与绑定结算命令
///
/// 都由 app 每轮轮询，与 `Outcome.actions` 的区别是它们跨过了分派返回值
#[derive(Default)]
pub(crate) struct Outbox {
    /// 文件选择器确认后的结果槽
    pub(crate) file_pick: Option<FilePick>,
    /// 待提交给 app 的 git 快照请求：根与自增编号
    pub(crate) files_git: Vec<(Arc<Path>, u64)>,
    /// 待宿主执行的资源管理器定位请求
    pub(crate) files_reveal: Vec<PathBuf>,
    /// 直接落地路径（attach/show/sync）结算出的宿主命令
    pub(crate) actions: Vec<UiAction>,
    /// 已从会话表消失的会话：宿主据此丢掉自己这边的缓存与在途拉取
    pub(crate) forgotten: Vec<tui_model::SessionId>,
}
