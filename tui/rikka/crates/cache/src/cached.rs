//! 带权重的并发缓存：淘汰交给 `quick_cache`，这里补预算、作用域清理与记账

use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use quick_cache::sync::Cache;
use quick_cache::{DefaultHashBuilder, Lifecycle, OptionsBuilder, Weighter};

use crate::spill::Spill;
use crate::{Class, Scope, limits};

/// 权重函数：只按值算字节，键不参与
#[derive(Clone, Copy)]
struct Weighing<V> {
    weigh: fn(&V) -> u64,
}

impl<V> Weighing<V> {
    const fn new(weigh: fn(&V) -> u64) -> Self {
        Self { weigh }
    }
}

impl<K, V> Weighter<K, V> for Weighing<V> {
    fn weight(&self, _key: &K, value: &V) -> u64 {
        // 零权重条目永不成为淘汰候选，所以最少算 1 字节
        (self.weigh)(value).max(1)
    }
}

/// 淘汰钩子：被挤出热层的条目写进溢出池
///
/// 回调在分片写锁内跑，所以只压缩、不碰别的账本。这几处缓存都是单分片、被
/// 单个线程持有，锁内没有别的等待者，压缩耗时不会传导成争用
#[derive(Clone)]
struct SpillOnEvict<K, V> {
    spill: Option<Arc<Spill<K, V>>>,
    scope_of: fn(&K, &V) -> Scope,
}

impl<K: Eq + Hash + Clone, V: Clone> Lifecycle<K, V> for SpillOnEvict<K, V> {
    type RequestState = ();

    fn on_evict(&self, _state: &mut (), key: K, value: V) {
        let Some(spill) = &self.spill else {
            return;
        };
        let scope = (self.scope_of)(&key, &value);
        spill.put(key, &value, scope);
    }
}

/// 一个用途的缓存实例
///
/// 实例按用途分开持有，而不是把所有值类型塞进一张表：键空间、生命周期与
/// 协议绑定各不相同，混在一起会让淘汰互相踩
///
/// 作用域由键与值共同给出：图片字节、解码结果把会话编进键，UI 成品把会话
/// 存在值里——终端编码结论只带 `MediaKey` 回来，作用域进键就得再维护一张
/// 反向表
pub struct Cached<K, V> {
    class: Class,
    inner: Cache<K, V, Weighing<V>, DefaultHashBuilder, SpillOnEvict<K, V>>,
    scope_of: fn(&K, &V) -> Scope,
    spill: Option<Arc<Spill<K, V>>>,
    hits: AtomicU64,
    misses: AtomicU64,
    inserts: AtomicU64,
}

impl<K: Eq + Hash + Clone, V: Clone> Cached<K, V> {
    /// `scope_of` 决定条目归哪个释放边界，`weigh` 给出字节权重
    pub fn new(class: Class, scope_of: fn(&K, &V) -> Scope, weigh: fn(&V) -> u64) -> Self {
        Self::build(
            class,
            limits::items(class),
            limits::bytes(class),
            scope_of,
            weigh,
            None,
        )
    }

    /// 显式字节预算：一类用途拆成几段记账时用，各段之和才是这类用途的上限
    pub fn with_bytes(
        class: Class,
        bytes: u64,
        scope_of: fn(&K, &V) -> Scope,
        weigh: fn(&V) -> u64,
    ) -> Self {
        Self::build(class, limits::items(class), bytes, scope_of, weigh, None)
    }

    /// 带溢出池：热层淘汰的条目压缩后留在 `spill` 里，未命中时回填
    pub fn with_spill(
        class: Class,
        bytes: u64,
        scope_of: fn(&K, &V) -> Scope,
        weigh: fn(&V) -> u64,
        spill: Arc<Spill<K, V>>,
    ) -> Self {
        Self::build(
            class,
            limits::items(class),
            bytes,
            scope_of,
            weigh,
            Some(spill),
        )
    }

    fn build(
        class: Class,
        items: usize,
        bytes: u64,
        scope_of: fn(&K, &V) -> Scope,
        weigh: fn(&V) -> u64,
        spill: Option<Arc<Spill<K, V>>>,
    ) -> Self {
        // 这几处缓存各自只被一个线程持有：分片换不来并行，只会把每片的权重上限
        // 切成 1/N，单个大条目因此会被静默拒收。单分片让单条上限贴近字节预算
        let options = OptionsBuilder::new()
            .estimated_items_capacity(items)
            .weight_capacity(bytes)
            .shards(1)
            .build()
            .expect("limits 给出了条目数与字节预算");
        Self {
            class,
            inner: Cache::with_options(
                options,
                Weighing::new(weigh),
                DefaultHashBuilder::default(),
                SpillOnEvict {
                    spill: spill.clone(),
                    scope_of,
                },
            ),
            scope_of,
            spill,
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            inserts: AtomicU64::new(0),
        }
    }

    pub const fn class(&self) -> Class {
        self.class
    }

    /// 命中；热层没有时问溢出池，取回的那份顺手回填热层
    pub fn get(&self, key: &K) -> Option<V> {
        if let Some(value) = self.inner.get(key) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(value);
        }
        if let Some(spill) = &self.spill
            && let Some(value) = spill.take(key)
        {
            self.inner.insert(key.clone(), value.clone());
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Some(value);
        }
        self.misses.fetch_add(1, Ordering::Relaxed);
        None
    }

    /// 只问有没有，不动热度，也不进命中统计
    pub fn contains(&self, key: &K) -> bool {
        self.inner.contains_key(key)
    }

    pub fn insert(&self, key: K, value: V) {
        self.inserts.fetch_add(1, Ordering::Relaxed);
        // 同键写回是替换，不是淘汰：旧值不该被压进溢出池
        let _pause = if self.inner.contains_key(&key) {
            self.spill.as_ref().map(|spill| spill.pause())
        } else {
            None
        };
        self.inner.insert(key, value);
    }

    /// 就地改一份值；改动的是账本类字段，不算一次命中
    ///
    /// `quick_cache` 没有 `get_mut`，这里取出来改完再写回：条目已存在，写回
    /// 只更新权重与热度。写回同键同样会触发淘汰钩子，所以期间暂停溢出池
    pub fn update<T>(&self, key: &K, update: impl FnOnce(&mut V) -> T) -> Option<T> {
        let mut value = self.inner.get(key)?;
        let _pause = self.spill.as_ref().map(|spill| spill.pause());
        let result = update(&mut value);
        self.inner.insert(key.clone(), value);
        Some(result)
    }

    /// 返回是否真的删掉了条目；溢出池里的那份一起丢，免得下次又被请回来
    pub fn remove(&self, key: &K) -> bool {
        let _pause = self.spill.as_ref().map(|spill| spill.pause());
        if let Some(spill) = &self.spill {
            spill.take(key);
        }
        self.inner.remove(key).is_some()
    }

    /// 清掉一个释放边界的全部条目，返回删除数
    pub fn clear_scope(&self, scope: &Scope) -> usize {
        let _pause = self.spill.as_ref().map(|spill| spill.pause());
        let before = self.inner.len();
        self.inner
            .retain(|key, value| (self.scope_of)(key, value) != *scope);
        let removed = before.saturating_sub(self.inner.len());
        if let Some(spill) = &self.spill {
            spill.clear_scope(scope);
        }
        removed
    }

    pub fn clear(&self) {
        let _pause = self.spill.as_ref().map(|spill| spill.pause());
        self.inner.clear();
        if let Some(spill) = &self.spill {
            spill.clear();
        }
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 已用字节：`quick_cache` 的权重和，即各类值自己报的 `byte_len`
    pub fn bytes(&self) -> u64 {
        self.inner.weight()
    }

    /// 全部条目的快照：迭代期间分片锁是持着的，复制出来再逐条改
    pub fn entries(&self) -> Vec<(K, V)> {
        self.inner.iter().collect()
    }

    pub fn stats(&self) -> StatsSnapshot {
        StatsSnapshot {
            class: self.class,
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            inserts: self.inserts.load(Ordering::Relaxed),
            entries: self.len(),
            bytes: self.bytes(),
        }
    }
}

/// 一个用途的记账快照
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsSnapshot {
    pub class: Class,
    pub hits: u64,
    pub misses: u64,
    pub inserts: u64,
    pub entries: usize,
    pub bytes: u64,
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::spill::Codec;

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct Key {
        session: &'static str,
        id: u32,
    }

    /// 作用域在键里：与 `BlobKey`、`SourceKey` 同一形状
    fn scope_of_key(key: &Key, _value: &Arc<Vec<u8>>) -> Scope {
        Scope::Session(key.session.into())
    }

    /// 作用域在值里：与 UI 的成品条目同一形状
    #[derive(Debug, Clone, PartialEq, Eq, Hash)]
    struct Id(u32);

    #[derive(Clone)]
    struct Scoped {
        scope: Scope,
        bytes: Vec<u8>,
    }

    fn scope_of_value(_key: &Id, value: &Scoped) -> Scope {
        value.scope.clone()
    }

    fn weigh_scoped(value: &Scoped) -> u64 {
        value.bytes.len() as u64
    }

    fn weigh(value: &Arc<Vec<u8>>) -> u64 {
        value.len() as u64
    }

    fn encode_bytes(value: &Arc<Vec<u8>>) -> Option<Vec<u8>> {
        Some(value.to_vec())
    }

    fn decode_bytes(bytes: &[u8]) -> Option<Arc<Vec<u8>>> {
        Some(Arc::new(bytes.to_vec()))
    }

    fn spill() -> Arc<Spill<Key, Arc<Vec<u8>>>> {
        Arc::new(Spill::new(1024, Codec::new(encode_bytes, decode_bytes)))
    }

    fn key(session: &'static str, id: u32) -> Key {
        Key { session, id }
    }

    #[test]
    fn hits_and_misses_are_counted_per_instance() {
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::build(Class::Blob, 4, 1024, scope_of_key, weigh, None);
        assert!(cache.get(&key("s-1", 1)).is_none());
        cache.insert(key("s-1", 1), Arc::new(vec![1, 2, 3]));
        assert_eq!(
            cache.get(&key("s-1", 1)).map(|bytes| bytes.to_vec()),
            Some(vec![1, 2, 3])
        );

        let stats = cache.stats();
        assert_eq!((stats.hits, stats.misses), (1, 1));
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 3);
    }

    #[test]
    fn a_scope_clear_leaves_other_scopes_alone() {
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::build(Class::Blob, 8, 4096, scope_of_key, weigh, None);
        cache.insert(key("s-1", 1), Arc::new(vec![0; 4]));
        cache.insert(key("s-1", 2), Arc::new(vec![0; 4]));
        cache.insert(key("s-2", 1), Arc::new(vec![0; 4]));

        assert_eq!(cache.clear_scope(&Scope::Session("s-1".into())), 2);
        assert!(cache.get(&key("s-1", 1)).is_none());
        assert!(cache.get(&key("s-2", 1)).is_some());
    }

    #[test]
    fn a_scope_clear_reads_the_value_when_the_key_has_no_session() {
        let cache: Cached<Id, Scoped> =
            Cached::build(Class::Artifact, 8, 4096, scope_of_value, weigh_scoped, None);
        let scoped = |session: &'static str, bytes: usize| Scoped {
            scope: Scope::Session(session.into()),
            bytes: vec![0; bytes],
        };
        cache.insert(Id(1), scoped("s-1", 4));
        cache.insert(Id(2), scoped("s-2", 4));
        cache.insert(
            Id(3),
            Scoped {
                scope: Scope::Global,
                bytes: vec![0; 4],
            },
        );

        assert_eq!(cache.clear_scope(&Scope::Session("s-1".into())), 1);
        assert_eq!(cache.len(), 2, "别的会话与常驻条目不受影响");
        assert!(cache.contains(&Id(2)));
        assert!(cache.contains(&Id(3)));
    }

    #[test]
    fn a_global_clear_skips_session_entries() {
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::build(Class::Source, 8, 4096, |_, _| Scope::Global, weigh, None);
        cache.insert(key("s-1", 1), Arc::new(vec![0; 4]));
        assert_eq!(cache.clear_scope(&Scope::Global), 1);
        assert!(cache.is_empty());
    }

    #[test]
    fn crossing_the_budget_evicts_and_keeps_the_newest() {
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::build(Class::Blob, 8, 64, scope_of_key, weigh, None);
        for id in 0..8 {
            cache.insert(key("s-1", id), Arc::new(vec![0; 32]));
        }
        assert!(cache.bytes() <= 64 + 32, "预算之上还能容纳一条新条目");
        assert!(cache.len() < 8, "超出预算必须淘汰");
    }

    #[test]
    fn an_update_rewrites_the_value_without_counting_a_hit() {
        let cache: Cached<Id, Scoped> =
            Cached::build(Class::Artifact, 8, 4096, scope_of_value, weigh_scoped, None);
        cache.insert(
            Id(1),
            Scoped {
                scope: Scope::Global,
                bytes: vec![0; 4],
            },
        );

        let changed = cache.update(&Id(1), |value| {
            value.bytes.push(1);
            value.bytes.len()
        });
        assert_eq!(changed, Some(5));
        assert_eq!(cache.bytes(), 5);
        assert_eq!(cache.stats().hits, 0);

        assert!(cache.update(&Id(2), |_| ()).is_none(), "缺条目就什么也不做");
        assert!(cache.contains(&Id(1)));
    }

    #[test]
    fn an_empty_value_still_counts_one_byte() {
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::build(Class::Blob, 8, 64, scope_of_key, weigh, None);
        cache.insert(key("s-1", 1), Arc::new(Vec::new()));
        assert_eq!(cache.bytes(), 1);
    }

    #[test]
    fn an_evicted_entry_comes_back_from_the_spill() {
        let spill = spill();
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::with_spill(Class::Blob, 8, scope_of_key, weigh, Arc::clone(&spill));
        // 预算 8 字节装不下三份 4 字节；谁被挤出由准入策略决定，不假设顺序
        for id in 1..=3 {
            cache.insert(key("s-1", id), Arc::new(vec![id as u8; 4]));
        }
        let evicted = (1..=3)
            .map(|id| key("s-1", id))
            .find(|key| !cache.contains(key))
            .expect("预算不足必须有条目被挤出");
        assert!(!spill.is_empty(), "被挤出热层的那条落进溢出池");

        let back = cache.get(&evicted).expect("未命中时从溢出池回填");
        assert_eq!(back.len(), 4, "回填的是同一份值");
        assert!(
            back.windows(2).all(|pair| pair[0] == pair[1]),
            "回填的值保持了写入时的内容"
        );
        assert!(cache.contains(&evicted), "回填后重新归热层管");
        assert!(cache.stats().hits >= 1, "回填算一次命中");
        // 回填会把热层里别的条目挤出去，那条再落进溢出池，所以这里不断言池空
    }

    #[test]
    fn clearing_a_scope_does_not_spill_what_it_deletes() {
        let spill = spill();
        let cache: Cached<Key, Arc<Vec<u8>>> =
            Cached::with_spill(Class::Blob, 4096, scope_of_key, weigh, Arc::clone(&spill));
        cache.insert(key("s-1", 1), Arc::new(vec![0; 4]));
        assert_eq!(cache.clear_scope(&Scope::session("s-1")), 1);
        assert!(cache.is_empty());
        assert!(spill.is_empty(), "删除会话不该把删掉的东西存进溢出池");
    }
}
