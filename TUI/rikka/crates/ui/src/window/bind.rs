//! 屏生命周期绑定：绑定屏跟随锚屏的存活状态关闭
//!
//! 绑定按屏身份记录，锚屏失活时绑定屏按「关屏」语义退出：有返回栈就弹栈，
//! 否则关列；只剩一列时换成落地页。关闭可以级联——绑定屏本身也可以是别的
//! 屏的锚
//!
//! 结算发生在结构变更之后：关闭类 `Op` 由 [`WindowManager::apply`] 末尾收口，
//! 打开类与直接落地路径由 `Ui` 在各自入口调用 [`WindowManager::reconcile_bindings`]

use std::collections::HashSet;

use super::{Applied, WindowManager};
use crate::Screen;

/// 锚屏的存活判定
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorLife {
    /// 锚屏从所有列（当前屏与返回栈）消失
    Destroyed,
    /// 锚屏不再是任何列的当前屏；折叠列仍算前台
    NotForeground,
}

#[derive(Debug)]
pub(super) struct Binding {
    pub(super) screen: Screen,
    pub(super) anchor: Screen,
    pub(super) life: AnchorLife,
}

impl WindowManager {
    /// 注册绑定：`screen` 跟随 `anchor`；两侧都必须已在列里（当前屏或返回栈），
    /// 否则不注册并返回 false。同一屏重复注册覆盖旧锚
    pub(crate) fn bind(&mut self, screen: Screen, anchor: Screen, life: AnchorLife) -> bool {
        if screen == anchor || !self.screen_live(&screen) || !self.screen_live(&anchor) {
            return false;
        }
        self.bindings.retain(|binding| binding.screen != screen);
        self.bindings.push(Binding {
            screen,
            anchor,
            life,
        });
        true
    }

    /// 结算绑定：关闭锚屏已失活的绑定屏，直到没有新的关闭
    ///
    /// 返回是否有结构变化；宿主命令写进 `applied.commands`
    pub(crate) fn reconcile_bindings(&mut self, applied: &mut Applied) -> bool {
        let mut changed = false;
        loop {
            let live: HashSet<Screen> = self
                .items
                .iter()
                .flat_map(|column| std::iter::once(&column.screen).chain(column.back.iter()))
                .cloned()
                .collect();
            self.bindings
                .retain(|binding| live.contains(&binding.screen));
            let Some(index) = self
                .bindings
                .iter()
                .position(|binding| !self.anchor_alive(binding))
            else {
                break;
            };
            let binding = self.bindings.remove(index);
            changed |= self.close_bound(&binding.screen, applied);
        }
        changed
    }

    fn anchor_alive(&self, binding: &Binding) -> bool {
        match binding.life {
            AnchorLife::Destroyed => self.screen_live(&binding.anchor),
            AnchorLife::NotForeground => self.screen_foreground(&binding.anchor),
        }
    }

    fn screen_live(&self, screen: &Screen) -> bool {
        self.items
            .iter()
            .any(|column| &column.screen == screen || column.back.contains(screen))
    }

    /// 折叠只影响版面，不参与前台判定
    fn screen_foreground(&self, screen: &Screen) -> bool {
        self.items.iter().any(|column| &column.screen == screen)
    }

    /// 按屏关闭语义移除一屏：返回栈里的条目直接摘掉，当前屏弹栈或关列；
    /// 最后一列换成落地页，不退出程序
    fn close_bound(&mut self, screen: &Screen, applied: &mut Applied) -> bool {
        let mut changed = false;
        let mut removed = Vec::new();
        for column in &mut self.items {
            let before = column.back.len();
            let mut kept = Vec::with_capacity(before);
            for entry in column.back.drain(..) {
                if &entry == screen {
                    removed.push(entry);
                } else {
                    kept.push(entry);
                }
            }
            column.back = kept;
            changed |= before != column.back.len();
        }
        if !removed.is_empty() {
            self.detach_screens(removed, applied);
        }
        let Some(index) = self
            .items
            .iter()
            .position(|column| &column.screen == screen)
        else {
            if changed {
                applied.structural = true;
            }
            return changed;
        };
        self.drag = None;
        if self.items[index].back.is_empty() {
            if self.items.len() == 1 {
                let old = std::mem::replace(&mut self.items[index].screen, Screen::Launchpad);
                self.detach_screens(vec![old], applied);
            } else {
                let mut screens = self.remove_at(index);
                screens.push(screen.clone());
                self.detach_screens(screens, applied);
            }
        } else {
            let back = self.items[index]
                .back
                .pop()
                .expect("back stack is not empty");
            let old = std::mem::replace(&mut self.items[index].screen, back);
            self.detach_screens(vec![old], applied);
        }
        applied.structural = true;
        true
    }
}
