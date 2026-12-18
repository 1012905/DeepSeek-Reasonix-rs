//! 结构变更：walk 期间只收集，消息走完再统一执行
//!
//! 视图与浮层不碰窗口集合，只把「要发生什么」写成 `Op`。绑定与关闭类由
//! [`WindowManager::apply`](super::WindowManager::apply) 执行，打开类要读文件树
//! 与拒绝提示，由 `Ui::apply_ops` 分流后再落到管理器上

use tui_model::SessionId;

use crate::Screen;
use crate::UiAction;
use crate::popups::{self, OverlayId};

use super::AnchorLife;
use super::inset::Slot;

/// 一次结构变更
pub(crate) enum Op {
    /// 打开一屏；默认落点由路由表算，`NewColumn` 一律另起一列
    Open {
        screen: Screen,
        target: Target,
        /// 开列宽度；复用已有列或原地进入时无效
        width: OpenWidth,
    },
    /// 注册屏生命周期绑定：锚屏按 `life` 失活时关闭 `screen`
    Bind {
        screen: Screen,
        anchor: Screen,
        life: AnchorLife,
    },
    /// 在焦点列里嵌一块子屏：宿主屏报出槽位，管理器把它的视图画进去
    OpenInset {
        screen: Screen,
        slot: Slot,
    },
    /// 收掉显示这一屏的那块子屏；没有就落空
    CloseInset {
        screen: Screen,
    },
    /// 压一个浮层：同一作用域同一种类替换，位置按 `rank` 定
    OpenOverlay {
        /// `None` 是屏幕级浮层；`Some` 是会话级，只在宿主可见时画
        host: Option<SessionId>,
        overlay: Box<dyn popups::Overlay>,
    },
    /// 退一层：弹返回栈；栈空时导航屏关列
    Back,
    Close(CloseScope),
    /// 领域驱动归位：会话已被前端删除；已有落地页则关掉停在它上面的列，否则
    /// 那一列回落地页，返回栈里的它一并摘掉
    SessionGone(SessionId),
}

/// 打开类动作的落点
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Target {
    /// 交给路由表：能复用就复用，放不下退回来源列
    #[default]
    Default,
    /// 原地进入，并把来源屏压进返回栈；落地页最近会话走这条
    Push,
    /// 另起一列；放不下就拒绝
    NewColumn,
}

/// 开列宽度：只在开列那一刻换算成权重，之后是普通权重列
///
/// 百分比按屏的最小宽兜底：给不出目标宽时先退最小宽，其余列的最小宽
/// 优先于新列的份额
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenWidth {
    /// 现有列权重的平均：与拖动后的像素权重同一量级
    #[default]
    Auto,
    /// 占整帧宽度的百分比（1..=100）
    Frame(u16),
    /// 占来源列当前宽度的百分比（1..=100）
    Source(u16),
}

#[derive(Debug)]
pub(crate) enum CloseScope {
    /// 关焦点屏：先退返回栈，栈空才落到列级联
    Screen,
    /// 关焦点列；浮层有自己的作用域，不在这里
    Column,
    /// 按宿主与种类收浮层
    Overlay {
        host: Option<SessionId>,
        kind: OverlayId,
    },
}

/// 执行结果：交给宿主的命令与「结构变过」
#[derive(Debug, Default)]
pub(crate) struct Applied {
    pub(crate) commands: Vec<UiAction>,
    /// 列、浮层或焦点变过：调用方要重新解析焦点
    pub(crate) structural: bool,
}

impl std::fmt::Debug for Op {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Open {
                screen,
                target,
                width,
            } => f
                .debug_struct("Open")
                .field("screen", screen)
                .field("target", target)
                .field("width", width)
                .finish(),
            Self::Bind {
                screen,
                anchor,
                life,
            } => f
                .debug_struct("Bind")
                .field("screen", screen)
                .field("anchor", anchor)
                .field("life", life)
                .finish(),
            Self::OpenOverlay { host, overlay } => f
                .debug_struct("OpenOverlay")
                .field("host", host)
                .field("kind", &overlay.kind())
                .finish(),
            Self::OpenInset { screen, slot } => f
                .debug_struct("OpenInset")
                .field("screen", screen)
                .field("slot", slot)
                .finish(),
            Self::CloseInset { screen } => f.debug_tuple("CloseInset").field(screen).finish(),
            Self::Back => f.write_str("Back"),
            Self::Close(scope) => f.debug_tuple("Close").field(scope).finish(),
            Self::SessionGone(session) => f.debug_tuple("SessionGone").field(session).finish(),
        }
    }
}
