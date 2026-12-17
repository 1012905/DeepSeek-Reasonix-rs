//! L5 产品 UI：对话屏、编辑器、正文渲染与状态行
//!
//! `Shell` 仍持有会话真相；这里只保存草稿、滚动与展开等表现状态

mod api;
mod attachment;
mod cards;
mod command;
mod diff;
mod dispatch;
mod file_content;
mod focus;
mod format;
mod goal_command;
mod i18n;
mod input;
mod layout;
mod logo;
#[cfg(feature = "media")]
mod media;
#[cfg(not(feature = "media"))]
mod placeholder;
mod popups;
mod route;
mod routes;
mod screens;
mod shortcuts;
mod state;
mod sync;
mod system;
mod theme;
mod tooltip;
mod view;
mod window;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use tui_fs::git::BranchTarget;
use tui_model::{ModelSpec, PromptDelivery, ProviderSpec, SessionId};
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_render::{ImageSurface, Renderer, TextPoint};

pub use crate::attachment::{
    AttachReject, Attachment, AttachmentId, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_TOTAL_BYTES,
    MAX_ATTACHMENTS,
};
pub use crate::i18n::{Lang, current, fill, git_error, set_language, shell_error, t, t_in, tf};
#[cfg(feature = "media")]
pub use crate::logo::{ImageLogo, LogoImageJob, LogoImageKind, LogoSource};
pub use crate::logo::{LOGO_PLACEMENT_PREFIX, Logo, LogoMode, LogoObject};
#[cfg(feature = "media")]
pub use crate::media::{
    EncodeState, ImageGeometry, MediaMode, encode_error_text as media_encode_text,
    error_text as media_error_text, error_text_in as media_error_text_in,
};
pub use crate::window::{AnchorLife, OpenWidth, WindowId};
use tui_shell::Action;

pub use dispatch::Outcome;

/// 一帧里流动的输入效果；动作类型固定为前端自己的 `Action`
pub type Effect = tui_input::InputEffect<Action>;
pub(crate) use state::UiState;

pub use command::skill_command_text;
pub(crate) use command::{
    AliasState, KernelCommand, SkillCommand, adapter_command, global_navigation, goal_args,
    kernel_command, next_agent_id, rcip_request, reserved_command, session_command, skill_aliases,
    skill_by_alias, skill_command, skill_name_addressable,
};
pub use goal_command::{GoalCommand, parse as parse_goal_command};

pub use crate::screens::pages::{LanguageChoice, NotificationChoice, SettingsView};
pub use rikka_tui::theme::{Theme, ThemeChoice, ThemeFile, parse_theme_file};

pub use crate::popups::{FilePick, FilePickMode};
pub use crate::state::{HostTool, KernelEntry};
pub use crate::system::SystemInfo;

const STREAM_REBUILD_MS: u64 = 50;

/// 返回栈上限：屏是单例，绕圈也不该无限长
const BACK_STACK_MAX: usize = 8;

/// 屏的身份。单例屏最多一个实例；`Chat` 按会话唯一，同会话不许双开。
/// 列的根屏是 `Launchpad`：最后一列关掉、返回栈弹空都回它
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Screen {
    Launchpad,
    /// 启动引导屏：空屏，只挂启动组选择浮层；只作无适配器启动时的根屏
    Guide,
    Chat(SessionId),
    Sessions,
    Settings,
    Providers,
    Help,
    Doctor,
    /// 文件树按根目录唯一；同一根再唤起只聚焦已有列
    Files(Arc<std::path::Path>),
    /// 轨迹按会话唯一；同一会话再唤起只聚焦已有列
    Trajectory(SessionId),
}

impl Screen {
    /// 导航类屏：`Esc` 在栈空时关列；对话与落地页不关
    pub(crate) fn is_navigation(&self) -> bool {
        !matches!(self, Self::Launchpad | Self::Chat(_))
    }

    /// 能不能当列内子屏：只读屏可以，有输入位、带会话或本身就是队列根的不行
    pub(crate) fn is_insettable(&self) -> bool {
        !matches!(
            self,
            Self::Launchpad | Self::Guide | Self::Chat(_) | Self::Sessions | Self::Providers
        )
    }
}

/// 会话落进哪一列：路由表算好的列，或新开一列
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachTarget {
    /// 原地换绑；来源是导航页时压栈，落地页不压
    Column(WindowId),
    /// 原地换绑；落地页也压栈（来源是会话屏时仍清栈）
    PushColumn(WindowId),
    /// 另起一列；宽度意图只在开列那一刻用一次
    NewColumn(OpenWidth),
}

#[derive(Debug, Clone)]
pub enum UiAction {
    Prompt {
        session: SessionId,
        text: String,
        delivery: PromptDelivery,
        /// 正文里 chip 仍然写在 `text` 里；字节随这一份一起走
        attachments: Vec<Attachment>,
    },
    /// 读一次系统剪贴板：宿主在自己的 worker 里读，结果经 `attach_image` 落成 chip
    PasteImage {
        session: SessionId,
    },
    /// 重取一次技能目录：裸 `/skill` 列举时刷新，旧列表先顶上
    RefreshSkills {
        session: SessionId,
    },
    /// 目录级技能目录：落地页按 cwd 取，已经是最新就不发
    LoadDirSkills {
        cwd: Option<String>,
    },
    /// 重取目录级技能目录：裸 `/skill` 列举时刷新，旧列表先顶上
    RefreshDirSkills {
        cwd: Option<String>,
    },
    /// 落地页的 `/skill:<name> [任务]`：技能挂在会话上，先建会话再触发
    StartSkill {
        skill: String,
        text: String,
        cwd: Option<PathBuf>,
        model: Option<String>,
        agent: Option<String>,
        /// 思考等级；只作用于这一次新建
        effort: Option<String>,
        /// 发送前要落地的分支目标；`None` 表示按 cwd 现状
        branch: Option<BranchTarget>,
        column: WindowId,
    },
    /// 触发一次技能：`text` 是跟在技能名后面的任务原文，空串表示只加载技能
    Skill {
        session: SessionId,
        skill: String,
        text: String,
        delivery: PromptDelivery,
    },
    /// 适配器命令：`command` 是会话目录里的名字，不带 `/`；`args` 按空白切分。
    /// 前端不猜语义，执行结果由适配器的事件与应答带来
    Invoke {
        session: SessionId,
        command: String,
        args: Vec<String>,
    },
    /// 打断正在跑的回合：回合以 cancelled 收尾，会话回到空闲
    Interrupt {
        session: SessionId,
    },
    Compact {
        session: SessionId,
        delivery: PromptDelivery,
    },
    /// `/goal`：查看或控制当前目标；`args` 交给 `parse_goal_command` 解析。
    /// status 只查 `goal.state`，set/pause/resume/clear 要 `goal.control`，带预算另要 `goal.budget`
    Goal {
        session: SessionId,
        args: String,
    },
    /// `/rikkatui`：说明由 app 生成，`text` 是用户跟在命令后的要求
    RcipBrief {
        session: SessionId,
        text: String,
        delivery: PromptDelivery,
    },
    Copy(String),
    /// 外部编辑器：会话草稿与落地页草稿各一条写回路径，`None` 表示落地页
    ExternalEditor {
        session: Option<SessionId>,
        text: String,
    },
    Quit,
    /// `/kernel <id>` 确认后由 app 用该启动组重新执行本进程
    KernelRestart {
        id: String,
    },
    /// 落地页首句：`column` 是发出它的列，建好的会话回到那一列
    StartPrompt {
        text: String,
        /// 首句来自 `/rikkatui`：说明由 app 拼在正文前一起发
        brief: bool,
        /// 底角 cwd 按钮选中的工作目录；只作用于这一次新建
        cwd: Option<PathBuf>,
        model: Option<String>,
        agent: Option<String>,
        /// 思考等级；只作用于这一次新建
        effort: Option<String>,
        /// 发送前要落地的分支目标；`None` 表示按 cwd 现状
        branch: Option<BranchTarget>,
        column: WindowId,
    },
    /// 落地页的 `/goal <目标>`：目标是会话级的，先建会话再设定
    StartGoal {
        /// `/goal` 之后的原文，由 app 解析与控制
        args: String,
        cwd: Option<PathBuf>,
        model: Option<String>,
        agent: Option<String>,
        effort: Option<String>,
        /// 发送前要落地的分支目标；`None` 表示按 cwd 现状
        branch: Option<BranchTarget>,
        column: WindowId,
    },
    NewSession {
        model: Option<String>,
        agent: Option<String>,
        effort: Option<String>,
    },
    OpenModel {
        query: Option<String>,
    },
    SetModel {
        session: SessionId,
        model: String,
    },
    OpenAgents {
        query: Option<String>,
    },
    /// 权限档位选择器：档位来自当前会话的 `SessionMeta.permission`
    OpenPermission {
        query: Option<String>,
    },
    /// 思考等级选择器：档位来自当前模型
    OpenEffort {
        query: Option<String>,
    },
    SetEffort {
        session: SessionId,
        effort: String,
    },
    /// 底角 cwd 按钮：打开目录选择器，`start` 是当前选中的目录
    OpenCwdPicker {
        start: Option<PathBuf>,
    },
    /// 底角分支按钮：取一次分支目录，取回后由 UI 打开分支浮层
    OpenBranches {
        dir: PathBuf,
    },
    /// `/files`：在来源列左侧开文件树。`path` 为空时取会话 cwd，再退回程序 cwd
    OpenFiles {
        session: Option<SessionId>,
        path: Option<PathBuf>,
    },
    /// 文件选择器：把高亮项交给宿主，在资源管理器里定位
    RevealPath {
        path: PathBuf,
    },
    /// 文件选择器：调起系统原生选择器，结果按 `request` 回到仍在等待的选择器
    OpenSystemPicker {
        request: u64,
        mode: FilePickMode,
        start: Option<PathBuf>,
        title: String,
    },
    SetAgent {
        session: SessionId,
        agent: String,
    },
    SetPermission {
        session: SessionId,
        mode: String,
    },
    /// 让会话可见：先附着，再按落点放进列
    Attach {
        session: SessionId,
        target: AttachTarget,
    },
    /// 关掉一列对话：会话移出可见集合，纯本地状态
    Detach {
        session: SessionId,
    },
    /// 只读视图开始看一个会话：不附着，投影升到完整档并按需补历史
    View {
        session: SessionId,
    },
    /// 只读视图关了
    Unview {
        session: SessionId,
    },
    /// 分叉出新会话，历史停在该回合并包含它；新会话的草稿留空
    Fork {
        session: SessionId,
        at: tui_model::TurnId,
    },
    /// 打开回退列表；`at` 有值表示从该回合的落款按钮进入，游标预选那一轮
    OpenRewind {
        session: SessionId,
        at: Option<tui_model::TurnId>,
    },
    /// 回退到该回合之前；成功由 `session_rewound` 事件确认
    Rewind {
        session: SessionId,
        at: tui_model::TurnId,
    },
    Rename {
        session: SessionId,
        title: String,
    },
    Delete {
        session: SessionId,
    },
    Respond {
        session: SessionId,
        request: tui_model::RequestId,
        value: serde_json::Value,
    },
    /// 用户放弃这条请求：不带回答，拒绝或取消由适配器决定
    Dismiss {
        session: SessionId,
        request: tui_model::RequestId,
    },
    CompleteFiles {
        session: SessionId,
        query: String,
        limit: Option<u32>,
    },
    SetTheme {
        name: String,
    },
    SetLanguage {
        language: crate::screens::pages::LanguageChoice,
    },
    #[cfg(feature = "media")]
    SetMediaMode {
        mode: MediaMode,
    },
    SetNotifications {
        policy: crate::screens::pages::NotificationChoice,
    },
    SetMouse {
        enabled: bool,
    },
    SetRcipBrief {
        enabled: bool,
    },
    SetTimeContext {
        enabled: bool,
    },
    /// 开关 vim：`None` 取反，`Some` 显式落值
    #[cfg(feature = "vim")]
    SetVim {
        enabled: Option<bool>,
    },
    /// 打开供应商管理前先取一次能力矩阵
    LoadManageSupport,
    /// 重新拉供应商目录
    LoadProviders,
    SaveProvider {
        provider: ProviderSpec,
        /// 只写不回读；`None` 表示保持原密钥
        api_key: Option<String>,
    },
    RemoveProvider {
        id: String,
    },
    ProbeProvider {
        provider: Option<String>,
        protocol: Option<String>,
        base_url: String,
        headers: BTreeMap<String, String>,
        api_key: Option<String>,
    },
    /// 没有供应商概念时保存单条模型元数据
    SaveModel {
        model: ModelSpec,
    },
}

pub struct RouteInfo {
    pub screen: &'static str,
    /// 浮层键位上下文，从下到上；路由器按逆序先问最上面的
    pub overlays: Vec<&'static str>,
    pub editing: bool,
    /// 编辑键位归编辑器：方向键、Shift 扩选、退格都走 `Action::Edit`
    pub edit_keys: bool,
    pub caret: Option<TextPoint>,
}

pub struct Ui {
    pub(crate) state: UiState,
    renderer: Renderer,
}

impl Default for Ui {
    fn default() -> Self {
        Self::new()
    }
}

impl Ui {
    pub fn new() -> Self {
        Self {
            state: UiState {
                prefs: state::Prefs {
                    #[cfg(feature = "media")]
                    image_cell_px: ImageProtocol::default().cell_px(),
                    ..state::Prefs::default()
                },
                interaction: state::Interaction {
                    focused: true,
                    ..state::Interaction::default()
                },
                ..UiState::default()
            },
            renderer: Renderer::new(),
        }
    }

    /// 宿主工具目录：名字 → 展示类型与关键字段。app 启动时下发一次；之后新增的工具
    /// 不会出现在已画的正文里，改了要重开
    pub fn set_host_tools(&mut self, tools: impl IntoIterator<Item = (&'static str, HostTool)>) {
        self.state.prefs.host_tools = tools.into_iter().collect();
    }

    /// 落地页品牌区：由宿主在启动时下发；缺省为内置字模与产品名
    pub fn set_logo(&mut self, logo: Logo) {
        self.state.prefs.logo = logo;
        self.state.logo_art.clear();
    }

    /// 启动配置里的启动组：空列表时 `/kernel` 既不出现在补全、帮助与快捷键里，
    /// 手打也按普通文本处理
    pub fn set_kernels(&mut self, kernels: impl IntoIterator<Item = KernelEntry>) {
        self.state.prefs.kernels = kernels.into_iter().collect();
    }

    /// 进入引导屏：根屏换成空的 `Guide`，有启动组时压入必选的启动组选择浮层
    ///
    /// 只在无适配器启动时调用；引导屏的根屏身份不参与普通导航与关闭回落
    pub fn start_guide(&mut self) {
        self.state.windows = crate::window::WindowManager::single(Screen::Guide);
        let column = self.focused_column();
        self.state.views.ensure(&Screen::Guide, column);
        self.state.last_focused = Some(Screen::Guide);
        let kernels = self.state.prefs.kernels.clone();
        if !kernels.is_empty() {
            self.state
                .windows
                .set_global(Box::new(popups::open_kernels_startup(&kernels)));
        }
    }

    /// 开关提示词草稿的 vim；已有会话与落地页就地换模式，新建会话按新值落
    #[cfg(feature = "vim")]
    pub fn set_vim(&mut self, enabled: bool) {
        if self.state.prefs.vim == enabled {
            return;
        }
        self.state.prefs.vim = enabled;
        self.state.views.set_vim(enabled);
    }

    #[cfg(feature = "vim")]
    pub fn vim_enabled(&self) -> bool {
        self.state.prefs.vim
    }

    /// 落地页 Logo 的图片解析结果：app 解出像素后回填；返回槽位成品是否变化
    pub fn set_logo_art(&mut self, slot: u8, surface: Arc<ImageSurface>) -> bool {
        self.state.logo_art.set(slot, surface)
    }

    /// 落地页 Logo 的图片槽不可用（解析或终端编码失败）；回退链下行，返回槽位状态是否变化
    pub fn logo_art_failed(&mut self, slot: u8) -> bool {
        self.state.logo_art.fail(slot)
    }

    /// 需要 app 解析的 Logo 图片槽：协议允许且还没有结论
    #[cfg(feature = "media")]
    pub fn logo_image_jobs(&self) -> Vec<LogoImageJob> {
        let protocol = self.state.prefs.image_protocol;
        self.state
            .prefs
            .logo
            .slots()
            .into_iter()
            .filter_map(|(slot, object)| {
                crate::logo::job(slot, object, protocol, &self.state.logo_art)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
