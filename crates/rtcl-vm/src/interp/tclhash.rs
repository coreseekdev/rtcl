//! Tcl hash-table iteration order — a faithful replay of tclsh 8.6's
//! `Tcl_HashTable` (generic/tclHash.c) mechanics for string keys:
//!
//! - hash: `result += (result << 3) + byte` over UTF-8 bytes (`TclHashStringKey`,
//!   u64 on this platform — `size_t result`);
//! - index: `hash & (numBuckets - 1)`, numBuckets starts at `TCL_SMALL_HASH_TABLE`
//!   (4) and `rebuildSize` at `size * REBUILD_MULTIPLIER` (3 → 12);
//! - insert prepends to the bucket chain; an existing key keeps its position;
//! - on the insert that pushes `entries >= rebuildSize`, the table is rebuilt:
//!   numBuckets and rebuildSize ×4, entries re-inserted (prepended) walking the
//!   old table bucket 0..N, each chain head→tail;
//! - iteration walks buckets 0..N, each chain head→tail.
//!
//! Iteration surfaces (`info commands`, `info vars`, `array names`, `chan
//! names`, `namespace children`, …) replay the table's insertion sequence
//! through [`tcl_order`]; surfaces whose tables see deletions replay the
//! full insert/delete history through [`tcl_order_events`].  Storage maps
//! stay unordered.

use crate::types::{mut_methods, ref_methods};

// `TclHashStringKey` — multiply by 9, add byte, over UTF-8 bytes.
/// `TclHashStringKey` — multiply by 9, add byte, over UTF-8 bytes.
pub fn tcl_hash(key: &str) -> u64 {
    let bytes = key.as_bytes();
    let mut result = 0u64;
    for &b in bytes {
        result = result.wrapping_add(result.wrapping_shl(3).wrapping_add(b as u64));
    }
    result
}

/// One emulated Tcl string-key table.  The keys are borrowed: a listing
/// has them already.  Kept generic enough to also serve `dict info`
/// (bucket statistics).
///
/// arr-list 批：平链存储（桶头 = 条目下标 + 1，条目 `Vec` 单表 + `next`
/// 链）——原形每桶一个 `Vec<&str>`，80k 键面 ~50k 个小桶各一次堆分配
/// + push 增长，rebuild 走 `Vec::remove/insert(0)` 的整链搬移；平链形
/// 分配面只剩两张 `Vec` 的倍增，rebuild 为纯重挂链。序语义逐位保持
/// （头插、rebuild 旧桶 0..N 链头→尾遍历逐条目头插、迭代桶 0..N 链
/// 头→尾——oracle 钉形测试逐字节兜底）。
///
/// ARCH-TODO B1 止血（2026-12-05）：键类型泛化 `S`（`&'a str` 重放面 /
/// `String` 增量面），新增 [`TclTable::insert_find`]（真实表语义：在席
/// 键保位不重挂——`record_ns_insert` 等增量漏斗用）与空闲槽复用
/// `free`（删除摘链后槽位回收，churn 面内存有界——B1 的
/// oo_ns_events 事件史泄漏根因）。
#[derive(Clone)]
pub struct TclTable<'a, K: Copy = &'a str, S: AsRef<str> + PartialEq = &'a str> {
    /// 桶头：条目下标 + 1（0 = 空桶）。
    buckets: Vec<u32>,
    /// 条目表（追加式——`next` 链接承载桶内序；下标即身份）。载荷
    /// `K` 随键重排（tcl_order_payload 的重排域——array get 批径把
    /// (键, Var) 对整列直排，免 80k 重探测）。
    entries: Vec<TclEntry<'a, K, S>>,
    rebuild: u64,
    /// The entries in the table — counted as they come, not by walking
    /// every bucket on each insert, which made building a table quadratic.
    count: u64,
    /// 空闲槽（增量面：删除摘链后的条目槽回收复用；重放面恒空——
    /// 追加式条目序即插入序，重放调用方依赖 entries 逐位确定性）。
    free: Vec<u32>,
}

#[derive(Clone)]
struct TclEntry<'a, K: Copy, S: AsRef<str> + PartialEq> {
    key: S,
    payload: K,
    /// 链内下一条目 + 1；0 = 链尾。
    next: u32,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a, K: Copy, S: AsRef<str> + PartialEq> TclTable<'a, K, S> {
    pub fn new() -> Self {
        Self {
            buckets: vec![0; 4],
            entries: Vec::new(),
            rebuild: 12,
            count: 0,
            free: Vec::new(),
        }
    }

    /// Insert in insertion order.  A key the table already holds is one
    /// that was deleted and made again: it takes a new place at the head
    /// of its bucket, as in Tcl, and the table is no fuller than before.
    fn insert(&mut self, key: &'a str, payload: K)
    where
        S: From<&'a str>,
    {
        self.insert_common(key, payload, true);
    }

    /// 真实表语义的查找或插入（增量漏斗用，B1 止血）：在席键 = 保位
    /// 不重挂（tclsh Tcl_FindHashEntry 找到即返回，迭代序不变）；
    /// 缺席 = 头插 + 里程碑检查。
    pub fn insert_find(&mut self, key: &str, payload: K)
    where
        S: for<'b> From<&'b str>,
    {
        self.insert_common(key, payload, false);
    }

    fn insert_common<'k>(&mut self, key: &'k str, payload: K, replace: bool)
    where
        S: From<&'k str>,
    {
        let size = self.buckets.len();
        let idx = (tcl_hash(key) & (size as u64 - 1)) as usize;
        let mut cur = self.buckets[idx];
        let mut prev: u32 = 0;
        while cur != 0 {
            let e = &self.entries[(cur - 1) as usize];
            if e.key.as_ref() == key {
                if !replace {
                    return;
                }
                let next = e.next;
                if prev == 0 {
                    self.buckets[idx] = next;
                } else {
                    self.entries[(prev - 1) as usize].next = next;
                }
                break;
            }
            prev = cur;
            cur = e.next;
        }
        if cur == 0 {
            self.count += 1;
        }
        let entry = TclEntry {
            key: S::from(key),
            payload,
            next: self.buckets[idx],
            _marker: std::marker::PhantomData,
        };
        self.link_entry(idx, entry);
    }

    mut_methods! {
        fn link_entry(s, idx: usize, entry: TclEntry<'a, K, S>) -> () {
            if let Some(slot) = s.free.pop() {
                s.entries[slot as usize] = entry;
                s.buckets[idx] = slot + 1;
            } else {
                s.entries.push(entry);
                s.buckets[idx] = s.entries.len() as u32;
            }
            if s.count >= s.rebuild {
                s.rebuild_tbl(s.buckets.len() as u64);
            }
        }
    }

    // tclHash.c RebuildTable：旧桶 0..N、各链头→尾遍历，逐条目重哈希
    // 头插新表（×4）。条目在 `entries` 里原地不动，只重挂 `next` 链。
    mut_methods! {
        /// tclHash.c RebuildTable：旧桶 0..N、各链头→尾遍历，逐条目重哈希
        /// 头插新表（×4）。条目在 `entries` 里原地不动，只重挂 `next` 链。
        fn rebuild_tbl(s, old_size: u64) -> () {
            let new_size = (old_size * 4) as usize;
            let mut fresh: Vec<u32> = vec![0; new_size];
            for b in 0..old_size as usize {
                let mut cur = s.buckets[b];
                while cur != 0 {
                    let e = &s.entries[(cur - 1) as usize];
                    let (key_hash, next) = (tcl_hash(e.key.as_ref()), e.next);
                    let nidx = (key_hash & (new_size as u64 - 1)) as usize;
                    s.entries[(cur - 1) as usize].next = fresh[nidx];
                    fresh[nidx] = cur;
                    cur = next;
                }
            }
            s.buckets = fresh;
            s.rebuild *= 4;
        }
    }

    #[inline]
    fn each_entry<'s>(&'s self, mut f: impl FnMut(&'s S, K)) {
        for &head in &self.buckets {
            let mut cur = head;
            while cur != 0 {
                let e = &self.entries[(cur - 1) as usize];
                f(&e.key, e.payload);
                cur = e.next;
            }
        }
    }
    ref_methods! {
        /// 迭代序：桶 0..N，各链头→尾（载荷随键重排）。
        fn iteration_order(s) -> Vec<K> {
            let mut out = Vec::with_capacity(s.count as usize);
            s.each_entry(|_, payload| out.push(payload));
            out
        }
    }

    // 各桶链长（`dict info` 统计域——平链形逐链走长度）。
    ref_methods! {
        /// 各桶链长（`dict info` 统计域——平链形逐链走长度）。
        fn bucket_chains(s) -> impl Iterator<Item = u64> + '_ {
            s.buckets.iter().map(|&head| {
                let mut len = 0u64;
                let mut cur = head;
                while cur != 0 {
                    len += 1;
                    cur = s.entries[(cur - 1) as usize].next;
                }
                len
            })
        }
    }

    // tclHash.c Tcl_DeleteHashEntry：摘链 + 计数回落。条目槽仍在
    // `entries`（追加式）但不可达——迭代与 rebuild 只走链，死键不再
    // 参与后续 rebuild 的重挂链，而它存活期间的计数曾推过里程碑。
    mut_methods! {
        /// tclHash.c Tcl_DeleteHashEntry：摘链 + 计数回落。条目槽仍在
        /// `entries`（追加式）但不可达——迭代与 rebuild 只走链，死键不再
        /// 参与后续 rebuild 的重挂链，而它存活期间的计数曾推过里程碑。
        pub fn delete(s, key: &str) -> () {
            let size = s.buckets.len();
            let idx = (tcl_hash(key) & (size as u64 - 1)) as usize;
            let mut cur = s.buckets[idx];
            let mut prev: u32 = 0;
            while cur != 0 {
                let e = &s.entries[(cur - 1) as usize];
                if e.key.as_ref() == key {
                    let next = e.next;
                    if prev == 0 {
                        s.buckets[idx] = next;
                    } else {
                        s.entries[(prev - 1) as usize].next = next;
                    }
                    s.count -= 1;
                    s.free.push(cur - 1);
                    return;
                }
                prev = cur;
                cur = e.next;
            }
        }
    }

    // 迭代序（owned 面：键借用形——消费方在借用域内过滤/克隆）。
    ref_methods! {
        /// 迭代序（owned 面：键借用形——消费方在借用域内过滤/克隆）。
        pub fn iteration_order_keys(s) -> Vec<&str> {
            let mut out = Vec::with_capacity(s.count as usize);
            s.each_entry(|key, _| out.push(key.as_ref()));
            out
        }
    }
}

/// Replay the Tcl hash-table mechanics over `keys` in insertion order and
/// return them in iteration order — the same strings, borrowed.  Keys must
/// be live (callers filter deleted entries first), each once per
/// (re)creation: a key that appears again was deleted in between, and
/// takes a new place.
pub fn tcl_order<'a>(keys: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let items: Vec<&'a str> = keys.into_iter().collect();
    tcl_order_payload(&items, |k| *k)
}

/// arr-list 批：同 [`tcl_order`] 的重放，但载荷 `K` 随键重排（调用方
/// 免去重排后的二次查找/重探测——array get 批径把 (键, 值格) 对整列
/// 直排）。
pub fn tcl_order_payload<'a, K: Copy>(items: &[K], key_of: impl Fn(&K) -> &'a str) -> Vec<K> {
    let mut t = TclTable::<'a, K, &'a str>::new();
    items.iter().for_each(|i| t.insert(key_of(i), *i));
    t.iteration_order()
}

/// Bucket statistics for `dict info`: `(numBuckets, histogram, avg search
/// distance)`.  The histogram counts buckets by chain length (10+ collapsed),
/// as in tclsh's `Tcl_HashStats`.
impl Default for TclTableOwned {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for TclTableOwned {
    ref_methods! {
        fn fmt(s, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("TclTableOwned")
                .field("count", &s.count)
                .field("buckets", &s.buckets.len())
                .finish()
        }
    }
}

/// 增量面（ARCH-TODO B1 止血）：owned 键 + 空闲槽复用的 Tcl 力学表
/// ——`::oo` 子表（OoState::oo_ns_table）的存储本体。插入用
/// [`TclTable::insert_find`]（真实表语义：在席键保位）、删除回收槽位
/// ——内存以「峰值活键 + 槽位下标」为界（churn 面零增长）。
pub type TclTableOwned = TclTable<'static, (), String>;

pub fn tcl_table_stats(keys: &[String]) -> (u64, [u64; 11], f64) {
    let mut table = TclTable::<'_, &str, &str>::new();
    for key in keys {
        table.insert(key.as_str(), key.as_str());
    }
    let (mut hist, mut entries, mut distance) = ([0u64; 11], 0u64, 0u64);
    for len in table.bucket_chains() {
        hist[len.min(10) as usize] += 1;
        for i in 1..=len {
            distance += i;
        }
        entries += len;
    }
    let avg = if entries > 0 {
        distance as f64 / entries as f64
    } else {
        0.0
    };
    (table.buckets.len() as u64, hist, avg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::fn_rows;

    const ORACLE_PAIRS: &str = include_str!("../../data/tclhash_oracle_pairs.txt");

    #[test]
    fn matches_tclsh_array_names_order() -> () {
        for line in ORACLE_PAIRS.lines() {
            let (input, expected) = line.split_once('|').unwrap();
            let keys: Vec<&str> = input.split_whitespace().collect();
            assert_eq!(
                tcl_order(keys.iter().copied()).join(" "),
                expected,
                "input: {input}"
            );
        }
    }

    #[test]
    fn dict_info_buckets_match_tclsh() -> () {
        let keys: Vec<String> = (1..=12).map(|i| format!("k{i}")).collect();
        let (buckets, hist, avg) = tcl_table_stats(&keys);
        assert_eq!((buckets, hist[0], hist[1], hist[2]), (16, 7, 6, 3));
        assert!((avg - 1.25).abs() < 1e-9);
    }
}
