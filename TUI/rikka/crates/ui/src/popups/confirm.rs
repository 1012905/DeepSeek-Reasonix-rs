//! 确认框：打断与删除会话前的二次确认

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_model::SessionId;
use tui_render::{Constraint, Direction, Node, Rect, StackNode, TextNode, TextPoint, WrapMode};
use tui_shell::{Action, SessionEntry};

use crate::UiAction;
use crate::i18n::{t, tf};
use crate::popups::Ctx;
use crate::shortcuts::Entry;
use rikka_tui::button::{Button, Item, Primary};
use rikka_tui::surface::{Anchor, Extent, Footer, Shell, Title, fit, inner_width, place, shell};
use rikka_tui::theme::Theme;

use super::{HandleCx, Overlay, OverlayId, PopupOutcome};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    Interrupt(SessionId),
    Delete(SessionId),
    /// 发送前切换分支：由落地页结算待定启动
    BranchSwitch,
    /// 确认后以该启动组重启整个 rikka-tui
    KernelRestart(String),
}

#[derive(Debug, Clone)]
pub struct ConfirmOverlay {
    pub body: String,
    pub action: ConfirmAction,
}

impl ConfirmOverlay {
    pub fn interrupt(session: SessionId) -> Self {
        Self {
            body: t("confirm.interrupt_body").to_owned(),
            action: ConfirmAction::Interrupt(session),
        }
    }

    pub fn delete(session: SessionId) -> Self {
        Self {
            body: t("confirm.delete_body").to_owned(),
            action: ConfirmAction::Delete(session),
        }
    }

    /// 发送前换分支：正文带上目标分支名，确认后才做 checkout
    pub fn branch_switch(branch: &str) -> Self {
        Self {
            body: tf("confirm.branch_body", &[("branch", branch)]),
            action: ConfirmAction::BranchSwitch,
        }
    }

    /// `/kernel <id>` 或选择器选中的启动组：确认后会结束当前会话并重启进程
    pub fn kernel_restart(id: &str) -> Self {
        Self {
            body: tf("confirm.kernel_body", &[("id", id)]),
            action: ConfirmAction::KernelRestart(id.to_owned()),
        }
    }

    /// 引导屏选中的启动组：确认后用该启动组启动进程，还没有会话可结束
    pub fn kernel_start(id: &str) -> Self {
        Self {
            body: tf("confirm.kernel_start_body", &[("id", id)]),
            action: ConfirmAction::KernelRestart(id.to_owned()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmChoice {
    Approve,
    Reject,
}

pub fn handle_confirm(effect: &crate::Effect) -> Option<ConfirmChoice> {
    match effect {
        crate::Effect::Action(Action::SendPrompt) => Some(ConfirmChoice::Approve),
        crate::Effect::Action(Action::Escape) => Some(ConfirmChoice::Reject),
        crate::Effect::Key(key) => match key.code {
            KeyCode::Enter => Some(ConfirmChoice::Approve),
            KeyCode::Esc => Some(ConfirmChoice::Reject),
            KeyCode::Char('y') if !key.modifiers.ctrl && !key.modifiers.alt => {
                Some(ConfirmChoice::Approve)
            }
            KeyCode::Char('n') if !key.modifiers.ctrl && !key.modifiers.alt => {
                Some(ConfirmChoice::Reject)
            }
            _ => None,
        },
        crate::Effect::Hit { id, .. } if id == "confirm:yes" => Some(ConfirmChoice::Approve),
        crate::Effect::Hit { id, .. } if id == "confirm:no" => Some(ConfirmChoice::Reject),
        _ => None,
    }
}

pub fn compose_confirm(
    confirm: &ConfirmOverlay,
    content: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Node<'static> {
    let rect = place(
        Extent {
            width: 60,
            height: 6,
        },
        Anchor::Center,
        content,
        content,
    );
    let inner = inner_width(rect.width);
    let body = TextNode::styled(fit(&confirm.body, inner), theme.body()).wrap(WrapMode::NoWrap);
    // 确认与取消都落在底栏：确认是这一屏唯一的实心按钮，取消是可点的文字按钮
    let footer = Footer::hints(vec![Item::button(Button::new(
        "confirm:no",
        t("confirm.no"),
        theme.dim(),
    ))])
    .primary(Primary::solid("confirm:yes", t("confirm.yes"), theme));
    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Length(1), Node::Empty);
    stack = stack.child(Constraint::Length(1), Node::Text(body));
    shell(
        rect,
        Shell::new(theme.warning())
            .title(Title::new(t("confirm.label")))
            .footer(footer)
            .hover(hover),
        theme,
        Node::Stack(stack),
    )
}

impl Overlay for ConfirmOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::CONFIRM
    }

    /// 确认框压在普通浮层之上；适配器挂起与退出确认再压它
    fn rank(&self) -> u8 {
        30
    }

    /// Ctrl+C 收起时也要把分支确认按取消结算，别把待定启动留在落地页
    fn control_c(&mut self, _cx: &mut HandleCx<'_>) -> PopupOutcome {
        PopupOutcome {
            close: true,
            branch_switch: (self.action == ConfirmAction::BranchSwitch).then_some(false),
            kernel_cancel: matches!(self.action, ConfirmAction::KernelRestart(_)),
            ..PopupOutcome::default()
        }
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        match handle_confirm(effect) {
            Some(ConfirmChoice::Approve) => {
                match &self.action {
                    ConfirmAction::Interrupt(session) => {
                        outcome.actions.push(UiAction::Interrupt {
                            session: session.clone(),
                        });
                    }
                    ConfirmAction::Delete(session) => {
                        outcome.actions.push(UiAction::Delete {
                            session: session.clone(),
                        });
                    }
                    ConfirmAction::BranchSwitch => {
                        outcome.branch_switch = Some(true);
                    }
                    ConfirmAction::KernelRestart(id) => {
                        outcome
                            .actions
                            .push(UiAction::KernelRestart { id: id.clone() });
                    }
                }
                outcome.close = true;
            }
            Some(ConfirmChoice::Reject) => {
                if self.action == ConfirmAction::BranchSwitch {
                    outcome.branch_switch = Some(false);
                }
                if matches!(self.action, ConfirmAction::KernelRestart(_)) {
                    outcome.kernel_cancel = true;
                }
                outcome.close = true;
            }
            None => {}
        }
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        Some((
            compose_confirm(self, cx.layout.content, cx.theme, cx.hover),
            None,
        ))
    }

    /// 确认框只认这两对键，别的一概吞掉
    fn claims(&self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Enter | KeyCode::Esc => true,
            KeyCode::Char('y' | 'n') => !key.modifiers.ctrl && !key.modifiers.alt,
            _ => false,
        }
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        vec![
            Entry::new(
                vec![bare(KeyCode::Enter), bare(KeyCode::Char('y'))],
                t("shortcut.confirm").to_owned(),
            ),
            Entry::new(
                vec![bare(KeyCode::Esc), bare(KeyCode::Char('n'))],
                t("shortcut.cancel").to_owned(),
            ),
        ]
    }
}
