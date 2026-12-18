//! 适配器生命周期浮层：挂起等待与退出确认
//!
//! 两者都是全局模态：挂起锁住全部输入，退出确认只认确认；文案来自适配器，
//! 标题与按钮由前端本地化

use tui_input::KeyCode;
use tui_render::{
    Constraint, Direction, Node, StackNode, TextNode, TextPoint, TextSpan, WrapMode, sanitize,
};
use tui_shell::{Action, LifecycleNotice};

use crate::UiAction;
use crate::i18n::t;
use crate::popups::{Ctx, HandleCx, Overlay, OverlayId, PopupOutcome};
use rikka_tui::button::Primary;
use rikka_tui::spinner;
use rikka_tui::surface::{Anchor, Extent, Footer, Shell, Title, inner_width, place, shell};

/// 面板宽度上限；终端更窄时按内容区收缩
const PANEL_WIDTH: u16 = 64;

/// 挂起：全屏加载圈 + 适配器文案，动画按本帧时钟推进
#[derive(Debug)]
pub struct SuspendOverlay {
    notice: LifecycleNotice,
    /// 浮层出现的帧时钟毫秒；与 `Layout::now_ms` 同基准
    started_ms: u64,
    /// 上一次画出的加载圈相位：相位没变就不用补帧
    phase: u8,
}

impl SuspendOverlay {
    pub fn new(notice: LifecycleNotice, started_ms: u64) -> Self {
        Self {
            notice,
            started_ms,
            phase: 0,
        }
    }

    fn phase_at(&self, now_ms: u64) -> u8 {
        spinner::index(now_ms.saturating_sub(self.started_ms))
    }
}

impl Overlay for SuspendOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::SUSPEND
    }

    /// 盖在请求与确认框之上；退出确认仍比它高
    fn rank(&self) -> u8 {
        40
    }

    /// 挂起期间任何输入都不往下层走
    fn handle(&mut self, _cx: &mut HandleCx<'_>, _effect: &crate::Effect) -> PopupOutcome {
        PopupOutcome::default()
    }

    /// 挂起不能靠 Ctrl+C 收起
    fn control_c(&mut self, _cx: &mut HandleCx<'_>) -> PopupOutcome {
        PopupOutcome::default()
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        self.phase = self.phase_at(cx.layout.now_ms);
        Some((compose_suspend(self, cx), None))
    }

    /// 加载圈一帧停 `spinner::PERIOD_MS`：相位没变就不请求整帧重绘
    fn animating(&self, now_ms: u64) -> bool {
        self.phase_at(now_ms) != self.phase
    }
}

/// 退出确认：只有确认；没有取消，也不接受 Esc/Ctrl+C/Ctrl+D
#[derive(Debug)]
pub struct ExitOverlay {
    notice: LifecycleNotice,
}

impl ExitOverlay {
    pub fn new(notice: LifecycleNotice) -> Self {
        Self { notice }
    }
}

impl Overlay for ExitOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::EXIT
    }

    /// 永远最上：退出确认不能被挂起或其它窗口盖住
    fn rank(&self) -> u8 {
        50
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        if !confirms(effect) {
            return PopupOutcome::default();
        }
        PopupOutcome {
            actions: vec![UiAction::Quit],
            close: true,
            ..PopupOutcome::default()
        }
    }

    /// 退出确认不能被 Ctrl+C 收起
    fn control_c(&mut self, _cx: &mut HandleCx<'_>) -> PopupOutcome {
        PopupOutcome::default()
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        Some((compose_exit(self, cx), None))
    }
}

/// Enter、SendPrompt 或点击确认按钮
fn confirms(effect: &crate::Effect) -> bool {
    match effect {
        crate::Effect::Action(Action::SendPrompt) => true,
        crate::Effect::Key(key) => key.code == KeyCode::Enter,
        crate::Effect::Hit { id, .. } => id == "exit:yes",
        _ => false,
    }
}

fn panel_width(content: tui_render::Rect) -> u16 {
    PANEL_WIDTH.min(content.width.saturating_sub(4)).max(20)
}

fn body_text(notice: &LifecycleNotice, fallback: &str) -> String {
    let text = sanitize(&notice.text);
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text
    }
}

fn compose_suspend<'a>(overlay: &SuspendOverlay, cx: &mut Ctx<'_>) -> Node<'a> {
    let content = cx.layout.content;
    let width = panel_width(content);
    let inner = inner_width(width);
    let glyph = spinner::glyph(overlay.phase);
    let body = body_text(&overlay.notice, t("lifecycle.suspend_fallback"));
    let line = format!("{glyph} {body}");
    // 与 TextNode 的悬挂缩进保持同一套测量：首行 2 列给加载圈，续行对齐
    let rows = cx
        .cache
        .wrap_hanging(&line, inner, 2, WrapMode::Wrap)
        .height();
    let rows = rows.min(content.height.saturating_sub(4)).max(1);
    let rect = place(
        Extent {
            width,
            height: rows.saturating_add(4),
        },
        Anchor::Center,
        content,
        content,
    );
    let text = TextNode::from_spans(vec![
        TextSpan::new(format!("{glyph} "), cx.theme.accent().bold()),
        TextSpan::new(body, cx.theme.body()),
    ])
    .hang(2)
    .wrap(WrapMode::Wrap);
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), Node::Empty);
    stack = stack.child(Constraint::Length(rows), Node::Text(text));
    let title = Title::new(t("lifecycle.suspend_label"));
    shell(
        rect,
        Shell::new(cx.theme.overlay_border()).title(title),
        cx.theme,
        Node::Stack(stack),
    )
}

fn compose_exit<'a>(overlay: &ExitOverlay, cx: &mut Ctx<'_>) -> Node<'a> {
    let content = cx.layout.content;
    let width = panel_width(content);
    let inner = inner_width(width);
    let body = body_text(&overlay.notice, t("lifecycle.exit_fallback"));
    let rows = cx.cache.wrap(&body, inner, WrapMode::Wrap).height();
    let rows = rows.min(content.height.saturating_sub(8)).max(1);
    let rect = place(
        Extent {
            width,
            height: rows.saturating_add(6),
        },
        Anchor::Center,
        content,
        content,
    );
    let text = TextNode::styled(body, cx.theme.body()).wrap(WrapMode::Wrap);
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), Node::Empty);
    stack = stack.child(Constraint::Length(rows), Node::Text(text));
    stack = stack.child(Constraint::Length(1), Node::Empty);
    let footer = Footer::hints(Vec::new()).primary(Primary::solid(
        "exit:yes",
        t("lifecycle.exit_confirm"),
        cx.theme,
    ));
    shell(
        rect,
        Shell::new(cx.theme.warning())
            .title(Title::new(t("lifecycle.exit_label")))
            .footer(footer)
            .hover(cx.hover),
        cx.theme,
        Node::Stack(stack),
    )
}
