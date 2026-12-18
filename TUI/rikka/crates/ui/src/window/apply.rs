//! 结构类 Op 的唯一执行点：绑定、关列、收窗与会话归位都从这里落地

use tui_model::SessionId;

use super::{Applied, CloseScope, Op, WindowManager};
use crate::Screen;
use crate::UiAction;
use crate::popups;

impl WindowManager {
    /// 结构类变更的唯一执行点：按序执行；指向已移除窗口的 op 自然落空
    pub(crate) fn apply(&mut self, ops: Vec<Op>) -> Applied {
        let mut applied = Applied::default();
        for op in ops {
            match op {
                Op::Back => {
                    // 焦点在子屏上先收子屏：它没有返回栈可弹，也不该把宿主列带走
                    if let Some(closed) = self.close_focused_inset() {
                        self.detach_screens(vec![closed], &mut applied);
                        applied.structural = true;
                    } else if let Some(closed) = self.pop_back() {
                        self.detach_screens(vec![closed], &mut applied);
                        applied.structural = true;
                    } else if self.screen().is_navigation() {
                        self.close_focused(&mut applied);
                    }
                }
                Op::Bind {
                    screen,
                    anchor,
                    life,
                } => {
                    self.bind(screen, anchor, life);
                }
                Op::CloseInset { screen } => {
                    if let Some(closed) = self.close_inset(&screen) {
                        self.detach_screens(vec![closed], &mut applied);
                        applied.structural = true;
                    }
                }
                Op::Close(CloseScope::Screen) => self.close_screen(&mut applied),
                Op::Close(CloseScope::Column) => self.close_column(&mut applied),
                Op::Close(CloseScope::Overlay { host, kind }) => {
                    if self.close_overlay(host.as_ref(), kind) {
                        applied.structural = true;
                    }
                }
                Op::SessionGone(session) => {
                    if self.drop_session(&session, &mut applied) {
                        applied.structural = true;
                    }
                }
                // 打开类由 `Ui::apply_ops` 先分流并落地：落点要读文件树状态与拒绝提示
                Op::Open { .. } | Op::OpenOverlay { .. } | Op::OpenInset { .. } => {}
            }
        }
        self.reconcile_bindings(&mut applied);
        self.reconcile_insets(&mut applied);
        applied
    }

    /// 关焦点屏：有返回栈只退栈，不关列；栈空才进入列级联
    fn close_screen(&mut self, applied: &mut Applied) {
        // 焦点在子屏上，「当前屏」就是那一块：先收它，宿主列不动
        if let Some(closed) = self.close_focused_inset() {
            self.detach_screens(vec![closed], applied);
            applied.structural = true;
            return;
        }
        if let Some(closed) = self.pop_back() {
            self.detach_screens(vec![closed], applied);
            applied.structural = true;
            return;
        }
        self.close_column(applied);
    }

    /// 关焦点列：它不是最后一列时移除；最后一列没有并排的屏可留，
    /// 收掉它拥有的会话后显式退出
    fn close_column(&mut self, applied: &mut Applied) {
        if self.items.len() == 1 {
            let screens: Vec<Screen> = {
                let column = &self.items[0];
                std::iter::once(&column.screen)
                    .chain(column.back.iter())
                    .cloned()
                    .collect()
            };
            self.detach_screens(screens, applied);
            applied.commands.push(UiAction::Quit);
            applied.structural = true;
            return;
        }
        let Some(screens) = self.close(Screen::Launchpad) else {
            return;
        };
        applied.structural = true;
        self.detach_screens(screens, applied);
    }

    /// 关焦点列：它握着的会话交回宿主；最后一列换成落地页
    fn close_focused(&mut self, applied: &mut Applied) {
        let Some(screens) = self.close(Screen::Launchpad) else {
            return;
        };
        applied.structural = true;
        self.detach_screens(screens, applied);
    }

    /// 被关掉的屏里，会话交回宿主，只读视图放掉保活；页面/文件树没有会话可交
    pub(crate) fn detach_screens(&self, screens: Vec<Screen>, applied: &mut Applied) {
        for screen in screens {
            match screen {
                Screen::Chat(session) => applied.commands.push(UiAction::Detach { session }),
                Screen::Trajectory(session) => applied.commands.push(UiAction::Unview { session }),
                _ => {}
            }
        }
    }

    /// 按宿主与种类收浮层；同一种类只可能有一份
    fn close_overlay(&mut self, host: Option<&SessionId>, kind: popups::OverlayId) -> bool {
        let index = self
            .overlays()
            .iter()
            .position(|entry| entry.overlay.kind() == kind && entry.host.as_ref() == host);
        match index {
            Some(index) => {
                self.overlay_remove(index);
                true
            }
            None => false,
        }
    }
}
