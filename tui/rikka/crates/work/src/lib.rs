//! 键控作业：同一组只保留最新，交给有界线程组执行
//!
//! `Board` 只管「谁还在排队、哪个作业被顶掉」，线程与结果通道归 `Pool`：每个
//! worker 独占一份状态，结果经共享通道回主线程。裸用 `Board` 时要并行就起多个
//! 线程各自 `next()`；关闭必须显式 `close()`：wait 中的 worker 握着
//! `Arc<Board>`，只靠 drop 等不到析构

mod pool;

pub use pool::{Pool, Shutdown};

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Condvar, Mutex, MutexGuard};

/// 一次提交的结果
#[derive(Debug, PartialEq, Eq)]
pub enum Submit<K, J> {
    /// 新组入队
    Queued,
    /// 同组已有作业：旧的键与作业一并归还，新作业留在原位
    Replaced(K, J),
    /// 组数已达上限，或板子已关闭；作业未入队
    Rejected,
}

/// 板子的计数快照
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub groups: usize,
    pub dequeued: u64,
    pub replaced: u64,
    pub rejected: u64,
}

/// 键控工作板
///
/// 每个组最多排一个作业；重复提交同组不会增长队列，只把旧作业换出来
pub struct Board<G, K, J> {
    inner: Mutex<Inner<G, K, J>>,
    ready: Condvar,
    max_groups: usize,
}

struct Inner<G, K, J> {
    slots: HashMap<G, Slot<K, J>>,
    /// 就绪组的 FIFO；被取消或取走的组留下墓碑，出队时跳过
    order: VecDeque<G>,
    closed: bool,
    dequeued: u64,
    replaced: u64,
    rejected: u64,
}

struct Slot<K, J> {
    key: K,
    job: J,
}

impl<G, K, J> Board<G, K, J> {
    pub fn new(max_groups: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                slots: HashMap::new(),
                order: VecDeque::new(),
                closed: false,
                dequeued: 0,
                replaced: 0,
                rejected: 0,
            }),
            ready: Condvar::new(),
            max_groups: max_groups.max(1),
        }
    }

    /// 提交一个作业；同组的旧作业会被顶掉并归还
    pub fn submit(&self, group: G, key: K, job: J) -> Submit<K, J>
    where
        G: Eq + Hash + Clone,
    {
        let mut inner = self.lock();
        if inner.closed {
            inner.rejected = inner.rejected.saturating_add(1);
            return Submit::Rejected;
        }
        if let Some(slot) = inner.slots.get_mut(&group) {
            let old = std::mem::replace(slot, Slot { key, job });
            inner.replaced = inner.replaced.saturating_add(1);
            return Submit::Replaced(old.key, old.job);
        }
        if inner.slots.len() >= self.max_groups {
            inner.rejected = inner.rejected.saturating_add(1);
            return Submit::Rejected;
        }
        inner.slots.insert(group.clone(), Slot { key, job });
        inner.order.push_back(group);
        drop(inner);
        self.ready.notify_one();
        Submit::Queued
    }

    /// 阻塞取一个作业；板子关闭后返回 `None`
    pub fn next(&self) -> Option<(K, J)>
    where
        G: Eq + Hash + Clone,
    {
        let mut inner = self.lock();
        loop {
            if let Some(item) = take(&mut inner) {
                return Some(item);
            }
            if inner.closed {
                return None;
            }
            inner = self
                .ready
                .wait(inner)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// 非阻塞取一个作业
    pub fn try_next(&self) -> Option<(K, J)>
    where
        G: Eq + Hash + Clone,
    {
        let mut inner = self.lock();
        take(&mut inner)
    }

    /// 丢弃某组还没被取走的作业；返回是否确实丢掉了一个
    pub fn cancel(&self, group: &G) -> bool
    where
        G: Eq + Hash,
    {
        let mut inner = self.lock();
        inner.slots.remove(group).is_some()
    }

    /// 丢掉所有排队作业，已取走的作业不受影响
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.slots.clear();
        inner.order.clear();
    }

    /// 关闭板子：唤醒所有等待者，排队作业丢弃，后续提交一律拒绝
    pub fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.slots.clear();
        inner.order.clear();
        drop(inner);
        self.ready.notify_all();
    }

    pub fn stats(&self) -> Stats {
        let inner = self.lock();
        Stats {
            groups: inner.slots.len(),
            dequeued: inner.dequeued,
            replaced: inner.replaced,
            rejected: inner.rejected,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }

    fn lock(&self) -> MutexGuard<'_, Inner<G, K, J>> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn take<G, K, J>(inner: &mut Inner<G, K, J>) -> Option<(K, J)>
where
    G: Eq + Hash,
{
    while let Some(group) = inner.order.pop_front() {
        if let Some(slot) = inner.slots.remove(&group) {
            inner.dequeued = inner.dequeued.saturating_add(1);
            return Some((slot.key, slot.job));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    fn board(max: usize) -> Board<&'static str, u32, String> {
        Board::new(max)
    }

    #[test]
    fn groups_dequeue_in_submission_order() {
        let board = board(8);
        assert_eq!(board.submit("a", 1, "one".to_owned()), Submit::Queued);
        assert_eq!(board.submit("b", 2, "two".to_owned()), Submit::Queued);
        assert_eq!(board.try_next(), Some((1, "one".to_owned())));
        assert_eq!(board.try_next(), Some((2, "two".to_owned())));
        assert_eq!(board.try_next(), None);
    }

    #[test]
    fn the_same_group_keeps_its_position_and_returns_the_old_job() {
        let board = board(8);
        board.submit("a", 1, "old".to_owned());
        board.submit("b", 2, "other".to_owned());
        assert_eq!(
            board.submit("a", 3, "new".to_owned()),
            Submit::Replaced(1, "old".to_owned())
        );
        assert_eq!(board.stats().groups, 2);
        assert_eq!(board.try_next(), Some((3, "new".to_owned())));
        assert_eq!(board.try_next(), Some((2, "other".to_owned())));
        assert_eq!(board.stats().replaced, 1);
    }

    #[test]
    fn rapid_replacements_keep_only_the_latest_job() {
        let board = board(4);
        for key in 0..20u32 {
            board.submit("preview", key, format!("job-{key}"));
        }
        assert_eq!(board.stats().groups, 1);
        assert_eq!(board.stats().replaced, 19);
        assert_eq!(board.try_next(), Some((19, "job-19".to_owned())));
        assert_eq!(board.try_next(), None);
    }

    #[test]
    fn cancel_drops_a_queued_job_without_breaking_the_order() {
        let board = board(8);
        board.submit("a", 1, "one".to_owned());
        board.submit("b", 2, "two".to_owned());
        assert!(board.cancel(&"a"));
        assert!(!board.cancel(&"a"), "重复取消返回假");
        assert_eq!(board.try_next(), Some((2, "two".to_owned())));
        assert_eq!(board.try_next(), None);
    }

    #[test]
    fn capacity_counts_groups_not_jobs() {
        let board = board(2);
        assert_eq!(board.submit("a", 1, "one".to_owned()), Submit::Queued);
        assert_eq!(board.submit("b", 2, "two".to_owned()), Submit::Queued);
        assert_eq!(board.submit("c", 3, "three".to_owned()), Submit::Rejected);
        assert_eq!(
            board.submit("a", 4, "again".to_owned()),
            Submit::Replaced(1, "one".to_owned()),
            "替换不受上限影响"
        );
        assert_eq!(board.stats().rejected, 1);
    }

    #[test]
    fn clear_drops_everything_queued() {
        let board = board(8);
        board.submit("a", 1, "one".to_owned());
        board.submit("b", 2, "two".to_owned());
        board.clear();
        assert_eq!(board.stats().groups, 0);
        assert_eq!(board.try_next(), None);
    }

    #[test]
    fn closing_wakes_a_blocked_worker() {
        let board = Arc::new(board(8));
        let worker = Arc::clone(&board);
        let handle = thread::spawn(move || worker.next());
        thread::sleep(Duration::from_millis(20));
        board.close();
        assert_eq!(handle.join().expect("worker"), None);
        assert_eq!(
            board.submit("a", 1, "late".to_owned()),
            Submit::Rejected,
            "关闭后不再接收作业"
        );
    }

    #[test]
    fn two_consumers_take_each_job_once() {
        let board: Arc<Board<u32, u32, u32>> = Arc::new(Board::new(16));
        for index in 0..8u32 {
            board.submit(index, index, index);
        }
        let mut workers = Vec::new();
        for _ in 0..2 {
            let board = Arc::clone(&board);
            workers.push(thread::spawn(move || {
                let mut taken = Vec::new();
                while let Some((key, _)) = board.try_next() {
                    taken.push(key);
                }
                taken
            }));
        }
        let mut taken: Vec<u32> = workers
            .into_iter()
            .flat_map(|worker| worker.join().expect("worker"))
            .collect();
        taken.sort_unstable();
        assert_eq!(taken, (0..8).collect::<Vec<_>>());
        assert_eq!(board.stats().dequeued, 8);
    }
}
