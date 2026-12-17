//! 缓存契约：释放边界、按用途的预算、带权重的并发淘汰与记账
//!
//! 淘汰算法由 `quick_cache` 提供，这一层只回答四个问题：条目归哪个释放边界、
//! 每类用途多少预算、命中与插入怎么记账、被挤出热层的值要不要留一份压缩副本。
//! 线程、解码与具体值类型属于使用方

mod cached;
pub mod limits;
mod spill;
mod types;

pub use cached::{Cached, StatsSnapshot};
pub use limits::{bytes, items};
pub use spill::{Codec, Pause, Spill};
pub use types::{Class, Scope, SessionKey};
