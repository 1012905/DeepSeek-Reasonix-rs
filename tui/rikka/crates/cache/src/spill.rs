//! 压缩溢出层：热层淘汰时写入，命中时回填
//!
//! 不是持久化缓存：进程退出即全部丢失，也没有目录与格式兼容问题。写入只发生
//! 在淘汰路径上，所以平时不为它付 CPU；取回即删除，回填后的条目重新归热层管

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use crate::Scope;

/// 值类型的编解码
///
/// `encode` 返回 `None` 表示这份值不值得留：文本成品重算比解压更便宜。
/// 字节格式由使用方定义，溢出层只当不透明载荷
#[derive(Clone, Copy)]
pub struct Codec<V> {
    encode: fn(&V) -> Option<Vec<u8>>,
    decode: fn(&[u8]) -> Option<V>,
}

impl<V> Codec<V> {
    pub const fn new(encode: fn(&V) -> Option<Vec<u8>>, decode: fn(&[u8]) -> Option<V>) -> Self {
        Self { encode, decode }
    }
}

struct Spilled {
    bytes: Vec<u8>,
    /// 归属：删除会话时按它整批丢弃，不必解压后再判断
    scope: Scope,
}

struct Inner<K> {
    entries: HashMap<K, Spilled>,
    /// 写入顺序：超预算从队首淘汰
    order: VecDeque<K>,
    bytes: u64,
}

/// 一个用途的溢出池
pub struct Spill<K, V> {
    budget: u64,
    codec: Codec<V>,
    /// 清理路径上暂停写入：删掉的东西不该再被存一份
    paused: AtomicBool,
    inner: Mutex<Inner<K>>,
}

impl<K: Eq + Hash + Clone, V> Spill<K, V> {
    pub fn new(budget: u64, codec: Codec<V>) -> Self {
        Self {
            budget,
            codec,
            paused: AtomicBool::new(false),
            inner: Mutex::new(Inner {
                entries: HashMap::new(),
                order: VecDeque::new(),
                bytes: 0,
            }),
        }
    }

    /// 淘汰时写入；返回是否留下了一份
    pub fn put(&self, key: K, value: &V, scope: Scope) -> bool {
        if self.paused.load(Ordering::SeqCst) {
            return false;
        }
        let Some(bytes) = (self.codec.encode)(value) else {
            return false;
        };
        let len = bytes.len() as u64;
        // 单条就超预算的，存进来只会把别的挤掉
        if len > self.budget {
            return false;
        }
        let mut inner = self.lock();
        if let Some(old) = inner.entries.insert(key.clone(), Spilled { bytes, scope }) {
            inner.bytes = inner.bytes.saturating_sub(old.bytes.len() as u64);
            inner.order.retain(|entry| entry != &key);
        }
        inner.order.push_back(key);
        inner.bytes = inner.bytes.saturating_add(len);
        while inner.bytes > self.budget {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some(old) = inner.entries.remove(&oldest) {
                inner.bytes = inner.bytes.saturating_sub(old.bytes.len() as u64);
            }
        }
        true
    }

    /// 取回一份并删除；解码失败按丢失处理
    pub fn take(&self, key: &K) -> Option<V> {
        let mut inner = self.lock();
        let spilled = inner.entries.remove(key)?;
        inner.bytes = inner.bytes.saturating_sub(spilled.bytes.len() as u64);
        inner.order.retain(|entry| entry != key);
        (self.codec.decode)(&spilled.bytes)
    }

    /// 清掉一个释放边界的条目，返回删除数
    pub fn clear_scope(&self, scope: &Scope) -> usize {
        let mut inner = self.lock();
        let keys: Vec<K> = inner
            .entries
            .iter()
            .filter(|(_, spilled)| spilled.scope == *scope)
            .map(|(key, _)| key.clone())
            .collect();
        let mut removed = 0;
        for key in keys {
            if let Some(spilled) = inner.entries.remove(&key) {
                inner.bytes = inner.bytes.saturating_sub(spilled.bytes.len() as u64);
                inner.order.retain(|entry| entry != &key);
                removed += 1;
            }
        }
        removed
    }

    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.entries.clear();
        inner.order.clear();
        inner.bytes = 0;
    }

    pub fn len(&self) -> usize {
        self.lock().entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 压缩后的字节数
    pub fn bytes(&self) -> u64 {
        self.lock().bytes
    }

    /// 清理期间暂停写入；离开作用域时恢复
    pub fn pause(&self) -> Pause<'_> {
        self.paused.store(true, Ordering::SeqCst);
        Pause { flag: &self.paused }
    }

    fn lock(&self) -> MutexGuard<'_, Inner<K>> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

/// 暂停标记的守卫
pub struct Pause<'a> {
    flag: &'a AtomicBool,
}

impl Drop for Pause<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 键是 `fn(&V)` 形状，`V` 就是 `Vec<u8>`，不能换成切片
    #[allow(clippy::ptr_arg)]
    fn encode(value: &Vec<u8>) -> Option<Vec<u8>> {
        Some(value.clone())
    }

    fn decode(bytes: &[u8]) -> Option<Vec<u8>> {
        Some(bytes.to_vec())
    }

    fn refuse(_value: &Vec<u8>) -> Option<Vec<u8>> {
        None
    }

    fn codec() -> Codec<Vec<u8>> {
        Codec::new(encode, decode)
    }

    fn scope(id: &str) -> Scope {
        Scope::session(id)
    }

    #[test]
    fn a_put_can_be_taken_back_once() {
        let spill: Spill<u32, Vec<u8>> = Spill::new(1024, codec());
        assert!(spill.put(1, &vec![7, 7, 7], scope("s-1")));
        assert_eq!(spill.take(&1), Some(vec![7, 7, 7]));
        assert!(spill.take(&1).is_none(), "取回即删除");
        assert!(spill.is_empty());
        assert_eq!(spill.bytes(), 0);
    }

    #[test]
    fn the_codec_can_refuse_to_spill() {
        let spill: Spill<u32, Vec<u8>> = Spill::new(1024, Codec::new(refuse, decode));
        assert!(!spill.put(1, &vec![0; 4], scope("s-1")));
        assert!(spill.is_empty());
    }

    #[test]
    fn crossing_the_budget_evicts_the_oldest() {
        let spill: Spill<u32, Vec<u8>> = Spill::new(8, codec());
        assert!(spill.put(1, &vec![0; 4], scope("s-1")));
        assert!(spill.put(2, &vec![0; 4], scope("s-1")));
        assert!(spill.put(3, &vec![0; 4], scope("s-1")));
        assert_eq!(spill.len(), 2, "预算按写入顺序淘汰");
        assert!(spill.take(&1).is_none());
        assert!(spill.take(&3).is_some());
    }

    #[test]
    fn one_oversized_value_is_dropped_instead_of_clearing_the_pool() {
        let spill: Spill<u32, Vec<u8>> = Spill::new(8, codec());
        assert!(spill.put(1, &vec![0; 4], scope("s-1")));
        assert!(!spill.put(2, &vec![0; 64], scope("s-1")));
        assert_eq!(spill.len(), 1);
    }

    #[test]
    fn a_scope_clear_leaves_other_scopes_alone() {
        let spill: Spill<u32, Vec<u8>> = Spill::new(1024, codec());
        spill.put(1, &vec![0; 4], scope("s-1"));
        spill.put(2, &vec![0; 4], scope("s-2"));

        assert_eq!(spill.clear_scope(&scope("s-1")), 1);
        assert!(spill.take(&1).is_none());
        assert!(spill.take(&2).is_some());
    }

    #[test]
    fn pausing_stops_writes_until_the_guard_drops() {
        let spill: Spill<u32, Vec<u8>> = Spill::new(1024, codec());
        {
            let _pause = spill.pause();
            assert!(!spill.put(1, &vec![0; 4], scope("s-1")));
        }
        assert!(spill.put(1, &vec![0; 4], scope("s-1")));
    }
}
