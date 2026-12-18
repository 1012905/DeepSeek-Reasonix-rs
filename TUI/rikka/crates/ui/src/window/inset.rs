//! 列内子屏：宿主屏里的一块，位置由宿主报出的槽位定
//!
//! 子屏不是列：不进列宽权重、不进返回栈、不参与折叠与调宽。它记着开在哪个宿主
//! 屏上，宿主屏被换掉或停在返回栈里就跟着收；关掉它只影响它自己
//!
//! 子屏要的矩形由宿主报：宿主把这块区域的矩形写进 `Surface::slots`（列内坐标），
//! 管理器按槽位名落位。宿主这一帧没报就不画、矩形清零——身份与视图状态都留着，
//! 计划里也留着宽度 0 的它，宽回来第一帧就恢复
//!
//! 宽度由管理器按列宽算（[`inset_room`]），宿主只负责让位；槽位名由开合的一方
//! 给，一个槽位同时只放一块

use tui_render::Rect;

use super::layout::inset_room;
use super::{Applied, WindowId, WindowManager};
use crate::Screen;

/// 槽位名：宿主屏在 `Surface::slots` 里报出的一块矩形
pub(crate) type Slot = &'static str;

/// 子屏的身份：只增不改，关掉的不把身份让给新的
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct InsetId(u64);

/// 列内的一块子屏
#[derive(Debug)]
pub(crate) struct Inset {
    pub(crate) id: InsetId,
    pub(crate) screen: Screen,
    /// 开在哪个宿主屏上：宿主屏换了就跟着收
    pub(crate) host: Screen,
    /// 宿主报出的槽位名
    pub(crate) slot: Slot,
    /// 上一帧的整帧矩形；宽或高为 0 表示这一帧没画
    pub(crate) rect: Rect,
}

/// 渲染前交给宿主的一行事实：这一列已经有哪些子屏
#[derive(Debug, Clone)]
pub(crate) struct InsetPlan {
    pub(crate) id: InsetId,
    pub(crate) screen: Screen,
    pub(crate) slot: Slot,
    /// 这一帧该占的列数：宿主据此让位，宿主报回的槽位矩形应当同宽；
    /// 0 表示这一帧放不下，宿主不让位
    pub(crate) width: u16,
}

impl WindowManager {
    /// 全部子屏：扫描会话归位、文件树归位与身份去重都按它
    pub(crate) fn insets(&self) -> impl Iterator<Item = &Inset> {
        self.items.iter().flat_map(|column| column.insets.iter())
    }

    /// 按身份找子屏
    pub(crate) fn inset(&self, id: InsetId) -> Option<&Inset> {
        self.insets().find(|inset| inset.id == id)
    }

    /// 子屏上显示的是哪一屏
    pub(crate) fn inset_screen(&self, id: InsetId) -> Option<&Screen> {
        self.inset(id).map(|inset| &inset.screen)
    }

    /// 正在子屏里显示这一屏的那一块
    pub(crate) fn inset_showing(&self, screen: &Screen) -> Option<InsetId> {
        self.insets()
            .find(|inset| &inset.screen == screen)
            .map(|inset| inset.id)
    }

    /// 这一帧已有的子屏计划：宿主屏给不出槽位时宽度为 0，宿主不让位，
    /// 但身份留在计划里，收起与宽回来恢复都还认得出它
    pub(crate) fn plans_of(&self, column: WindowId, width: u16) -> Vec<InsetPlan> {
        let Some(item) = self.items.iter().find(|item| item.id == column) else {
            return Vec::new();
        };
        let room = inset_room(width, &item.screen).unwrap_or(0);
        item.insets
            .iter()
            .map(|inset| InsetPlan {
                id: inset.id,
                screen: inset.screen.clone(),
                slot: inset.slot,
                width: room,
            })
            .collect()
    }

    /// 在 `host` 那一列的 `slot` 上放一屏；同一槽位换人时把旧的一并交出。
    /// 这一屏已经在别处的子屏里就返回 `None`，由调用方去聚焦
    pub(crate) fn open_inset(
        &mut self,
        screen: Screen,
        host: WindowId,
        slot: Slot,
    ) -> Option<(InsetId, Vec<Screen>)> {
        if self.inset_showing(&screen).is_some() {
            return None;
        }
        let index = self.index_of(host)?;
        // 同一屏身份全帧只显示一份：别列返回栈里停着的同名屏是失效历史，
        // 留着那一列 `Esc` 弹回来会和这块子屏同时显示
        self.unpark(&screen, Some(index));
        let id = InsetId(self.next_inset);
        let host_screen = self.items[index].screen.clone();
        let column = &mut self.items[index];
        let replaced = column
            .insets
            .iter()
            .position(|inset| inset.slot == slot)
            .map(|position| column.insets.remove(position).screen);
        column.insets.push(Inset {
            id,
            screen,
            host: host_screen,
            slot,
            rect: Rect::new(0, 0, 0, 0),
        });
        self.next_inset += 1;
        self.clear_dangling_inset_focus();
        Some((id, replaced.into_iter().collect()))
    }

    /// 收掉显示这一屏的子屏，返回它的屏交给调用方 `Unview`
    pub(crate) fn close_inset(&mut self, screen: &Screen) -> Option<Screen> {
        for column in &mut self.items {
            let Some(position) = column
                .insets
                .iter()
                .position(|inset| &inset.screen == screen)
            else {
                continue;
            };
            let inset = column.insets.remove(position);
            if self.focused_inset == Some(inset.id) {
                self.focused_inset = None;
            }
            return Some(inset.screen);
        }
        None
    }

    /// 收掉焦点所在的那块子屏：`Esc` 与关屏在子屏上先走这条
    pub(crate) fn close_focused_inset(&mut self) -> Option<Screen> {
        let id = self.focused_inset?;
        for column in &mut self.items {
            let Some(position) = column.insets.iter().position(|inset| inset.id == id) else {
                continue;
            };
            self.focused_inset = None;
            return Some(column.insets.remove(position).screen);
        }
        self.focused_inset = None;
        None
    }

    /// 键盘交给这块子屏：它所在的那一列一起拿到焦点
    pub(crate) fn focus_inset(&mut self, id: InsetId) -> bool {
        let Some(index) = self
            .items
            .iter()
            .position(|column| column.insets.iter().any(|inset| inset.id == id))
        else {
            return false;
        };
        let moved = index != self.focused;
        if moved {
            self.drag = None;
            self.focused = index;
        }
        let focus = self.focused_inset != Some(id);
        self.focused_inset = Some(id);
        moved || focus
    }

    /// 键盘当前是否在某块子屏上
    pub(crate) fn focused_inset(&self) -> Option<InsetId> {
        self.focused_inset
    }

    /// 键盘交回宿主屏
    pub(crate) fn clear_inset_focus(&mut self) -> bool {
        self.focused_inset.take().is_some()
    }

    /// 子屏已经不在任何一列：键盘交回宿主屏
    ///
    /// 换槽位、关列、会话归位都会摘掉子屏，摘完由这里收口；还在就别动键盘
    pub(super) fn clear_dangling_inset_focus(&mut self) -> bool {
        let Some(id) = self.focused_inset else {
            return false;
        };
        if self.insets().any(|inset| inset.id == id) {
            return false;
        }
        self.focused_inset = None;
        true
    }

    /// 键盘当前归谁：焦点在子屏就是它，否则是焦点列的屏
    pub(crate) fn focused_view(&self) -> &Screen {
        self.focused_inset
            .and_then(|id| self.inset_screen(id))
            .unwrap_or(&self.items[self.focused].screen)
    }

    /// 记下这一帧子屏落在哪：点击归位与滚轮路由都按整帧矩形算
    pub(crate) fn set_inset_rect(&mut self, id: InsetId, rect: Rect) {
        for column in &mut self.items {
            if let Some(inset) = column.insets.iter_mut().find(|inset| inset.id == id) {
                inset.rect = rect;
                return;
            }
        }
    }

    /// 每帧开头清零：宿主不报槽位就没有这一块，旧矩形不能继续接点击
    pub(crate) fn clear_inset_rects(&mut self) {
        for column in &mut self.items {
            for inset in &mut column.insets {
                inset.rect = Rect::new(0, 0, 0, 0);
            }
        }
    }

    /// 指针落在哪一块子屏上：返回它所在的那一列与它的身份
    pub(crate) fn inset_at(&self, point: tui_input::Point) -> Option<(WindowId, InsetId)> {
        self.items.iter().find_map(|column| {
            column
                .insets
                .iter()
                .find(|inset| inset.rect.width > 0 && inset.rect.contains(point.x, point.y))
                .map(|inset| (column.id, inset.id))
        })
    }

    /// 子屏跟着宿主屏存亡：宿主屏被换掉、停在返回栈里或整列没了，这块一起收
    ///
    /// 与屏绑定同一批结算，宿主命令进 `applied.commands`
    pub(crate) fn reconcile_insets(&mut self, applied: &mut Applied) -> bool {
        let mut removed = Vec::new();
        for column in &mut self.items {
            let mut kept = Vec::with_capacity(column.insets.len());
            for inset in column.insets.drain(..) {
                if inset.host == column.screen {
                    kept.push(inset);
                } else {
                    removed.push(inset.screen);
                }
            }
            column.insets = kept;
        }
        let changed = self.clear_dangling_inset_focus();
        if removed.is_empty() {
            return changed;
        }
        self.detach_screens(removed, applied);
        applied.structural = true;
        true
    }
}
