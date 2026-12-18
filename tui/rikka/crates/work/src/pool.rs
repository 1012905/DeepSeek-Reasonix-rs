//! 线程组：把键控板上的作业交给有界 worker
//!
//! 板子只负责排队与顶替，线程和结果通道在这里收口：每个 worker 独占一份状态，
//! 作业结果经共享通道回主线程。worker panic 只损失当前作业——状态重建后继续
//! 消费；关闭策略由调用方选，退出路径可以只等一小段就把线程放走

use std::hash::Hash;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{Board, Stats, Submit};

/// 关闭时怎么收尾
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shutdown {
    /// 等所有 worker 退出；作业时长有界时用
    Join,
    /// 最多等这么久，超时把线程放走；退出路径用，不拿长作业拖住进程
    Wait(Duration),
}

/// 键控线程组
///
/// 作业按组合并后交给 `threads` 个 worker；每个 worker 有自己的状态，同一份
/// 结果通道按完成顺序回传。去重只作用在排队上：作业被取走后同组再提交会另起
/// 一件，旧结果由调用方按 key 丢弃
pub struct Pool<G, K, J> {
    board: Arc<Board<G, K, J>>,
    workers: Vec<JoinHandle<()>>,
    panics: Arc<AtomicU64>,
    shutdown: Shutdown,
}

impl<G, K, J> Pool<G, K, J>
where
    G: Eq + Hash + Clone + Send + 'static,
    K: Send + 'static,
    J: Send + 'static,
{
    /// 没有逐线程状态时的构造
    ///
    /// # Panics
    ///
    /// 线程创建失败时 panic，与 `thread::spawn` 一致
    pub fn new<R>(
        name: &str,
        threads: usize,
        max_groups: usize,
        shutdown: Shutdown,
        work: impl Fn(K, J) -> R + Send + Sync + 'static,
        results: Sender<R>,
    ) -> Self
    where
        R: Send + 'static,
    {
        Self::with_state(
            name,
            threads,
            max_groups,
            shutdown,
            || (),
            move |(), key, job| work(key, job),
            results,
        )
    }

    /// 每个 worker 先跑一次 `init`，作业在各自的状态上执行
    ///
    /// # Panics
    ///
    /// 线程创建失败时 panic，与 `thread::spawn` 一致
    pub fn with_state<R, S>(
        name: &str,
        threads: usize,
        max_groups: usize,
        shutdown: Shutdown,
        init: impl Fn() -> S + Send + Sync + 'static,
        work: impl Fn(&mut S, K, J) -> R + Send + Sync + 'static,
        results: Sender<R>,
    ) -> Self
    where
        R: Send + 'static,
        S: 'static,
    {
        let board = Arc::new(Board::new(max_groups));
        let init = Arc::new(init);
        let work = Arc::new(work);
        let panics = Arc::new(AtomicU64::new(0));
        let threads = threads.max(1);
        let mut workers = Vec::with_capacity(threads);
        for index in 0..threads {
            let board = Arc::clone(&board);
            let init = Arc::clone(&init);
            let work = Arc::clone(&work);
            let panics = Arc::clone(&panics);
            let results = results.clone();
            let worker = thread::Builder::new()
                .name(format!("{name}-{index}"))
                .spawn(move || {
                    let mut state = (*init)();
                    while let Some((key, job)) = board.next() {
                        match catch_unwind(AssertUnwindSafe(|| (*work)(&mut state, key, job))) {
                            Ok(result) => {
                                if results.send(result).is_err() {
                                    break;
                                }
                            }
                            Err(_) => {
                                panics.fetch_add(1, Ordering::Relaxed);
                                // 状态可能被 panic 打断在半路，换一份干净的继续
                                state = (*init)();
                            }
                        }
                    }
                })
                .expect("worker thread");
            workers.push(worker);
        }
        Self {
            board,
            workers,
            panics,
            shutdown,
        }
    }

    /// 提交一个作业；同组的旧作业会被顶掉并归还
    pub fn submit(&self, group: G, key: K, job: J) -> Submit<K, J> {
        self.board.submit(group, key, job)
    }

    pub fn stats(&self) -> Stats {
        self.board.stats()
    }

    /// 累计被 panic 打断的作业数；worker 本身已恢复
    pub fn panics(&self) -> u64 {
        self.panics.load(Ordering::Relaxed)
    }

    pub fn is_closed(&self) -> bool {
        self.board.is_closed()
    }

    /// 丢掉所有排队作业，已取走的作业不受影响
    pub fn clear(&self) {
        self.board.clear();
    }

    /// 关闭板子：排队作业丢弃，后续提交一律拒绝；worker 在取完手上作业后退出
    pub fn close(&self) {
        self.board.close();
    }
}

impl<G, K, J> Drop for Pool<G, K, J> {
    fn drop(&mut self) {
        self.board.close();
        match self.shutdown {
            Shutdown::Join => {
                for worker in self.workers.drain(..) {
                    let _ = worker.join();
                }
            }
            Shutdown::Wait(timeout) => {
                let deadline = Instant::now() + timeout;
                while !self.workers.iter().all(JoinHandle::is_finished) {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                // 到点还没退的直接放走：进程要退，长作业不值得等
                for worker in self.workers.drain(..) {
                    if worker.is_finished() {
                        let _ = worker.join();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::mpsc::channel;

    use super::*;
    use crate::Submit;

    #[test]
    fn workers_drain_every_job_and_report_results() {
        let (results_tx, results) = channel();
        let pool: Pool<u32, u32, u32> = Pool::new(
            "test",
            2,
            16,
            Shutdown::Join,
            |key, job| key + job,
            results_tx,
        );
        for index in 0..8u32 {
            assert_eq!(pool.submit(index, index, index), Submit::Queued);
        }
        let mut received = Vec::new();
        for _ in 0..8 {
            received.push(results.recv().expect("result"));
        }
        received.sort_unstable();
        assert_eq!(
            received,
            (0..8u32).map(|index| index * 2).collect::<Vec<_>>()
        );
        assert_eq!(pool.stats().dequeued, 8);
    }

    #[test]
    fn worker_state_survives_across_jobs() {
        let (results_tx, results) = channel();
        let pool: Pool<u32, u32, u32> = Pool::with_state(
            "test",
            1,
            8,
            Shutdown::Join,
            || 0u32,
            |state, _key, _job| {
                *state += 1;
                *state
            },
            results_tx,
        );
        pool.submit(1, 1, 1);
        pool.submit(2, 2, 2);
        assert_eq!(results.recv().expect("first"), 1);
        assert_eq!(results.recv().expect("second"), 2);
    }

    #[test]
    fn a_panicking_job_leaves_the_worker_alive() {
        let (results_tx, results) = channel();
        let pool: Pool<u32, u32, u32> = Pool::new(
            "test",
            1,
            8,
            Shutdown::Join,
            |_key, job| {
                assert_ne!(job, 99, "boom");
                job
            },
            results_tx,
        );
        pool.submit(1, 1, 99);
        pool.submit(2, 2, 7);
        assert_eq!(results.recv().expect("survivor"), 7);
        assert_eq!(pool.panics(), 1);
    }

    #[test]
    fn wait_shutdown_does_not_block_on_a_long_job() {
        let (results_tx, _results) = channel();
        let started = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&started);
        let pool: Pool<u32, u32, u32> = Pool::new(
            "test",
            1,
            4,
            Shutdown::Wait(Duration::from_millis(50)),
            move |_key, job| {
                flag.store(true, Ordering::Relaxed);
                thread::sleep(Duration::from_millis(400));
                job
            },
            results_tx,
        );
        pool.submit(0, 0, 0);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !started.load(Ordering::Relaxed) {
            assert!(Instant::now() < deadline, "job never started");
            thread::sleep(Duration::from_millis(1));
        }
        let clock = Instant::now();
        drop(pool);
        assert!(clock.elapsed() < Duration::from_millis(300));
    }

    #[test]
    fn closing_rejects_late_submissions() {
        let (results_tx, _results) = channel();
        let pool: Pool<u32, u32, u32> =
            Pool::new("test", 2, 8, Shutdown::Join, |_key, job| job, results_tx);
        pool.close();
        assert_eq!(pool.submit(1, 1, 1), Submit::Rejected);
    }

    #[test]
    fn every_worker_initializes_its_own_state() {
        let (results_tx, results) = channel();
        let gate = Arc::new(Barrier::new(3));
        let inits = Arc::new(AtomicUsize::new(0));
        let init_gate = Arc::clone(&gate);
        let init_count = Arc::clone(&inits);
        let pool: Pool<u32, u32, u32> = Pool::with_state(
            "test",
            2,
            8,
            Shutdown::Join,
            move || {
                init_count.fetch_add(1, Ordering::SeqCst);
                init_gate.wait();
                1u32
            },
            |state, _key, _job| *state,
            results_tx,
        );
        gate.wait();
        assert_eq!(inits.load(Ordering::SeqCst), 2, "每个 worker 各初始化一次");
        pool.submit(1, 1, 1);
        pool.submit(2, 2, 2);
        assert_eq!(results.recv().expect("first"), 1);
        assert_eq!(results.recv().expect("second"), 1);
    }
}
