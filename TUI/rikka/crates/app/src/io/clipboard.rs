//! 剪贴板图片 worker：读图可能起平台命令，不能占主线程
//!
//! 一次粘贴读一张，每个请求按自增编号独立成组排队；读到什么、成没成都由结果通道
//! 交回主线程。Unix 读图带 2s 超时（见 `tui-terminal`），这里只负责把它挪出 UI 线程

use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tui_model::SessionId;
use tui_terminal::{ClipboardImage, ClipboardImageError};
use tui_work::{Pool, Shutdown};

/// 退出时最多等一次读图收尾：读图自带超时，不拿它拖住进程
const SHUTDOWN_WAIT: Duration = Duration::from_millis(300);
/// 同时待读的请求上限：每个请求独立成组，人工粘贴到不了这个深度
const MAX_PENDING: usize = 8;

pub(crate) struct PasteResult {
    pub session: SessionId,
    pub result: Result<ClipboardImage, ClipboardImageError>,
}

struct Job {
    session: SessionId,
}

pub(crate) struct ClipboardImages {
    pool: Pool<u64, (), Job>,
    results: Receiver<PasteResult>,
    next: u64,
}

impl ClipboardImages {
    pub fn new() -> Self {
        let (results, receiver) = channel();
        let pool = Pool::new(
            "tui-clipboard",
            1,
            MAX_PENDING,
            Shutdown::Wait(SHUTDOWN_WAIT),
            |(), job: Job| PasteResult {
                result: tui_terminal::read_image(),
                session: job.session,
            },
            results,
        );
        Self {
            pool,
            results: receiver,
            next: 1,
        }
    }

    /// 排队读一次：键即组，排队中的旧请求不会被新请求顶掉；
    /// 组满只出现在极端连发，这次粘贴没有结果
    pub fn submit(&mut self, session: &SessionId) {
        let key = self.next;
        self.next = self.next.wrapping_add(1);
        let _ = self.pool.submit(
            key,
            (),
            Job {
                session: session.clone(),
            },
        );
    }

    pub fn try_result(&self) -> Option<PasteResult> {
        self.results.try_recv().ok()
    }
}
