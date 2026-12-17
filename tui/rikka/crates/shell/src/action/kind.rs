//! Shell 自有动作枚举：适配器不会给这些动作绑键。

use tui_input::EditCommand;
use tui_model::{RequestId, SessionId};

/// Shell-owned action ids. Adapters never bind keys to these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    SendPrompt,
    /// 把剪贴板里的图片贴进草稿；适配器不支持附件时只提示
    PasteImage,
    /// Queue the draft behind the running turn instead of steering it.
    QueueFollowUp,
    /// Interrupt the running turn, then deliver the draft.
    InterruptAndSend,
    /// `Esc` 的界面语义：关闭浮层、清草稿、退上一屏；回合在跑时由对话屏换成打断
    Escape,
    NewSession,
    SwitchSession(SessionId),
    OpenRequest(RequestId),
    OpenModel,
    OpenAgents,
    /// 打开权限档位选择器；档位来自当前会话的 `SessionMeta.permission`
    OpenPermission,
    /// 打开思考等级选择器；只在适配器声明 `models.effort` 时存在
    OpenEffort,
    /// 切到目录里的下一个 agent；会话内直接生效，落地页只改下一次创建
    CycleAgent,
    OpenSettings,
    Quit,
    // Navigation and scrolling; the consuming screen decides the amount.
    ScrollUp,
    ScrollDown,
    PageUp,
    PageDown,
    ScrollTop,
    ScrollBottom,
    // Editing and selection.
    Edit(EditCommand),
    ToggleVim,
    // Screens, panels and overlays.
    OpenHistory,
    OpenExternalEditor,
    ExpandDraft,
    ToggleTranscript,
    OpenTrajectory,
    /// 快捷键速查：内容是按下这一刻的当前上下文
    OpenShortcuts,
    OpenDashboard,
    OpenContextPanel,
    ToggleSidePanel,
    // 文件树屏级键位：树里 `Ctrl+R`/`Ctrl+Z` 不落到全局的历史与撤销
    /// 重读已加载目录并重取 git 快照
    FilesRefresh,
    /// 隐藏项开关
    FilesToggleHidden,
    /// 树与「只看改动」的切换
    FilesToggleChanged,
    /// 打开选中文件；打开方式未落地前只提示
    FilesOpen,
    /// 在资源管理器里定位选中项；仅 Windows 有绑定
    FilesReveal,
    /// Cycle the shell media path preference: Auto → Text → Graphics.
    #[cfg(feature = "media")]
    CycleMediaMode,
    Confirm,
    Dismiss,
    FocusNext,
    FocusPrev,
}
