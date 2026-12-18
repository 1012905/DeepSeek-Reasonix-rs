//! 监听注册表：异步常驻与阻塞一次性，次数在这里扣

use tui_model::SessionId;

use crate::{Caller, WatchEvent, WatchId, WatchMode, WatchTarget};

#[derive(Debug, Clone)]
pub(crate) struct WatchEntry {
    pub id: WatchId,
    pub watcher: Caller,
    pub target: WatchTarget,
    pub events: Vec<WatchEvent>,
    pub mode: WatchMode,
    /// `None` 不限次数；阻塞监听恒为 `None`，命中即注销
    pub remaining: Option<u32>,
    /// 派遣成功后父 → 子自动登记的那一条
    pub auto: bool,
}

impl WatchEntry {
    pub fn accepts(&self, event: WatchEvent) -> bool {
        self.events.contains(&event)
    }
}

#[derive(Debug, Default)]
pub(crate) struct WatchRegistry {
    entries: Vec<WatchEntry>,
    next: u64,
}

impl WatchRegistry {
    pub fn register(
        &mut self,
        watcher: Caller,
        target: WatchTarget,
        events: Vec<WatchEvent>,
        mode: WatchMode,
        count: Option<u32>,
        auto: bool,
    ) -> WatchId {
        let id = WatchId::new(self.next);
        self.next = self.next.saturating_add(1);
        let remaining = match mode {
            WatchMode::Async => count,
            WatchMode::Blocking => None,
        };
        self.entries.push(WatchEntry {
            id,
            watcher,
            target,
            events,
            mode,
            remaining,
            auto,
        });
        id
    }

    /// 用户注册的监听数；派遣自动登记的不占上限
    pub fn user_len(&self) -> usize {
        self.entries.iter().filter(|entry| !entry.auto).count()
    }

    pub fn iter(&self) -> impl Iterator<Item = &WatchEntry> {
        self.entries.iter()
    }

    pub fn get(&self, id: WatchId) -> Option<&WatchEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn remove(&mut self, id: WatchId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }

    /// 注销同一监听方、同一目标的手动注册；`count = 0` 走这条。自动监听不在此列
    pub fn remove_target(&mut self, watcher: &Caller, target: &WatchTarget) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.auto || &entry.watcher != watcher || &entry.target != target);
        before - self.entries.len()
    }

    /// 消耗一次次数；返回是否已经用完（调用方据此注销）
    pub fn consume(&mut self, id: WatchId) -> bool {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        match entry.remaining.as_mut() {
            Some(remaining) => {
                *remaining = remaining.saturating_sub(1);
                *remaining == 0
            }
            None => false,
        }
    }

    /// 会话消失：摘掉指名监听它的注册，以及它自己登记的注册
    pub fn remove_session(&mut self, session: &SessionId) {
        self.entries.retain(|entry| {
            entry.target != WatchTarget::Session(session.clone())
                && !matches!(&entry.watcher, Caller::Session(owner) if owner == session)
        });
    }
}
