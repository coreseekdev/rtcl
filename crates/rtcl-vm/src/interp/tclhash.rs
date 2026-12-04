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

/// `TclHashStringKey` — multiply by 9, add byte, over UTF-8 bytes.
pub(crate) fn tcl_hash(key: &str) -> u64 {
    let bytes = key.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let mut result = bytes[0] as u64;
    for &b in &bytes[1..] {
        // C's unsigned arithmetic wraps past 9^21: so does this (a plain
        // `+` would panic on a key of 22 characters in a debug build).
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
struct TclTable<'a, K: Copy = &'a str> {
    /// 桶头：条目下标 + 1（0 = 空桶）。
    buckets: Vec<u32>,
    /// 条目表（追加式——`next` 链接承载桶内序；下标即身份）。载荷
    /// `K` 随键重排（tcl_order_payload 的重排域——array get 批径把
    /// (键, Var) 对整列直排，免 80k 重探测）。
    entries: Vec<TclEntry<'a, K>>,
    rebuild: u64,
    /// The entries in the table — counted as they come, not by walking
    /// every bucket on each insert, which made building a table quadratic.
    count: u64,
}

struct TclEntry<'a, K: Copy = &'a str> {
    key: &'a str,
    payload: K,
    /// 链内下一条目 + 1；0 = 链尾。
    next: u32,
}

impl<'a, K: Copy> TclTable<'a, K> {
    fn new() -> Self {
        Self { buckets: vec![0; 4], entries: Vec::new(), rebuild: 12, count: 0 }
    }

    /// Insert in insertion order.  A key the table already holds is one
    /// that was deleted and made again (the callers pass each key once
    /// per (re)creation — a plain re-set never reaches a table): it takes
    /// a new place at the head of its bucket, as in Tcl, and the table is
    /// no fuller than before, so the rebuild threshold is not consulted.
    fn insert(&mut self, key: &'a str, payload: K) {
        let size = self.buckets.len();
        let idx = (tcl_hash(key) & (size as u64 - 1)) as usize;
        // 链内查重（在席 = 删后重建键——摘链后头插，同 Vec 形的
        // remove + insert(0)）。
        let mut cur = self.buckets[idx];
        let mut prev: u32 = 0;
        while cur != 0 {
            let e = &self.entries[(cur - 1) as usize];
            if e.key == key {
                break;
            }
            prev = cur;
            cur = e.next;
        }
        if cur != 0 {
            let next = self.entries[(cur - 1) as usize].next;
            if prev == 0 {
                self.buckets[idx] = next;
            } else {
                self.entries[(prev - 1) as usize].next = next;
            }
        } else {
            self.count += 1;
        }
        let head = self.buckets[idx];
        self.entries.push(TclEntry { key, payload, next: head });
        self.buckets[idx] = self.entries.len() as u32;
        if self.count >= self.rebuild {
            self.rebuild(size as u64);
        }
    }

    /// tclHash.c RebuildTable：旧桶 0..N、各链头→尾遍历，逐条目重哈希
    /// 头插新表（×4）。条目在 `entries` 里原地不动，只重挂 `next` 链。
    fn rebuild(&mut self, old_size: u64) {
        let new_size = (old_size * 4) as usize;
        let mut fresh: Vec<u32> = vec![0; new_size];
        for b in 0..old_size as usize {
            let mut cur = self.buckets[b];
            while cur != 0 {
                let (key, next) = {
                    let e = &self.entries[(cur - 1) as usize];
                    (e.key, e.next)
                };
                let nidx = (tcl_hash(key) & (new_size as u64 - 1)) as usize;
                self.entries[(cur - 1) as usize].next = fresh[nidx];
                fresh[nidx] = cur;
                cur = next;
            }
        }
        self.buckets = fresh;
        self.rebuild *= 4;
    }

    /// 迭代序：桶 0..N，各链头→尾（载荷随键重排）。
    fn iteration_order(&self) -> Vec<K> {
        let mut out = Vec::with_capacity(self.count as usize);
        for &head in &self.buckets {
            let mut cur = head;
            while cur != 0 {
                let e = &self.entries[(cur - 1) as usize];
                out.push(e.payload);
                cur = e.next;
            }
        }
        out
    }

    /// 各桶链长（`dict info` 统计域——平链形逐链走长度）。
    fn bucket_chains(&self) -> impl Iterator<Item = u64> + '_ {
        self.buckets.iter().map(|&head| {
            let mut len = 0u64;
            let mut cur = head;
            while cur != 0 {
                len += 1;
                cur = self.entries[(cur - 1) as usize].next;
            }
            len
        })
    }

    /// tclHash.c Tcl_DeleteHashEntry：摘链 + 计数回落。条目槽仍在
    /// `entries`（追加式）但不可达——迭代与 rebuild 只走链，死键不再
    /// 参与后续 rebuild 的重挂链，而它存活期间的计数曾推过里程碑。
    fn delete(&mut self, key: &str) {
        let size = self.buckets.len();
        let idx = (tcl_hash(key) & (size as u64 - 1)) as usize;
        let mut cur = self.buckets[idx];
        let mut prev: u32 = 0;
        while cur != 0 {
            let e = &self.entries[(cur - 1) as usize];
            if e.key == key {
                let next = e.next;
                if prev == 0 {
                    self.buckets[idx] = next;
                } else {
                    self.entries[(prev - 1) as usize].next = next;
                }
                self.count -= 1;
                return;
            }
            prev = cur;
            cur = e.next;
        }
    }
}

/// Replay the Tcl hash-table mechanics over `keys` in insertion order and
/// return them in iteration order — the same strings, borrowed.  Keys must
/// be live (callers filter deleted entries first), each once per
/// (re)creation: a key that appears again was deleted in between, and
/// takes a new place.
pub(crate) fn tcl_order<'a>(keys: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let items: Vec<&'a str> = keys.into_iter().collect();
    tcl_order_payload(&items, |k| *k)
}

/// arr-list 批：同 [`tcl_order`] 的重放，但载荷 `K` 随键重排（调用方
/// 免去重排后的二次查找/重探测——array get 批径把 (键, 值格) 对整列
/// 直排）。
pub(crate) fn tcl_order_payload<'a, K: Copy>(items: &[K], key_of: impl Fn(&K) -> &'a str) -> Vec<K> {
    let mut table = TclTable::new();
    for item in items {
        table.insert(key_of(item), *item);
    }
    table.iteration_order()
}

/// 事件史重放：`(true, key)` = 插入、`(false, key)` = 删除，按序处理，
/// 返回活键的迭代序。
///
/// [`tcl_order`] 的 live-only 重放有个结构性盲区（audit oo4 x2 钉形）：
/// 真实表的删除是**原位摘链**（其余键的链序不变），死键存活期间仍计入
/// rebuild 里程碑（计数在删除点回落）——只重放活键会把里程碑移位、整表
/// 洗牌（dd1 destroy 快照钉形：oracle 保序去一，rtcl 全表重排）。事件史
/// 重放逐条复刻：插入头插 + 里程碑检查（`count >= rebuildSize`），删除
/// 摘链减计数——活键链序与真实表逐位一致。
pub(crate) fn tcl_order_events<'a>(events: &[(bool, &'a str)]) -> Vec<&'a str> {
    let mut table = TclTable::new();
    for &(insert, key) in events {
        if insert {
            table.insert(key, key);
        } else {
            table.delete(key);
        }
    }
    table.iteration_order()
}

/// Bucket statistics for `dict info`: `(numBuckets, histogram, avg search
/// distance)`.  The histogram counts buckets by chain length (10+ collapsed),
/// as in tclsh's `Tcl_HashStats`.
pub(crate) fn tcl_table_stats(keys: &[String]) -> (u64, [u64; 11], f64) {
    let mut table = TclTable::new();
    for key in keys {
        table.insert(key.as_str(), key.as_str());
    }
    let mut hist = [0u64; 11];
    let mut entries = 0u64;
    let mut distance = 0u64;
    for len in table.bucket_chains() {
        hist[len.min(10) as usize] += 1;
        for i in 1..=len {
            distance += i;
        }
        entries += len;
    }
    let avg = if entries > 0 { distance as f64 / entries as f64 } else { 0.0 };
    (table.buckets.len() as u64, hist, avg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oracle_pairs() -> Vec<(&'static str, &'static str)> {
        // (insertion sequence, tclsh 8.6.17 `array names` output)
        vec![
            ("b a c z y", "y a z b c"),
            ("a b c d e", "d e a b c"),
            (
                "one two three four five six seven eight nine ten",
                "six four three eight seven nine five two one ten",
            ),
            (
                "q w e r t y u i o p a s d f g h j k l z x c v b n m",
                "p q a b r c s d t e u v f g w x h y i z j k l m n o",
            ),
            (
                "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen",
                "three fifteen seven one two thirteen four eleven fourteen eight five nine six ten twelve",
            ),
            (
                "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi",
                "xi delta nu gamma zeta iota kappa alpha theta lambda epsilon eta mu beta",
            ),
        ]
    }

    #[test]
    fn matches_tclsh_array_names_order() {
        for (input, expected) in oracle_pairs() {
            let keys: Vec<String> = input.split_whitespace().map(String::from).collect();
            let got = tcl_order(keys.iter().map(|k| k.as_str())).join(" ");
            assert_eq!(got, expected, "input: {input}");
        }
    }

    #[test]
    fn dict_info_buckets_match_tclsh() {
        // tclsh: dict info [dict create k1 1 ... k12 12] → 16 buckets,
        // 7 empty / 6 with one / 3 with two entries.
        let keys: Vec<String> =
            (1..=12).map(|i| format!("k{i}")).collect();
        let (buckets, hist, avg) = tcl_table_stats(&keys);
        assert_eq!(buckets, 16);
        assert_eq!(hist[0], 7);
        assert_eq!(hist[1], 6);
        assert_eq!(hist[2], 3);
        assert!((avg - 1.25).abs() < 1e-9);
    }
}
