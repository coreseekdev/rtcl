//! Variable-table maps with a tclsh-style fast hash.
//!
//! The interpreter's hot path resolves variable names through several hash
//! probes per command — `get_var`'s locals probe plus the array-set probe,
//! `set_var`'s upvar/array/write triple — which with std's SipHash-1-3
//! default costs ~20ns per short-name probe (~100ns of pure hashing per
//! `incr`).  tclsh's variable tables hash names with an *unkeyed* Jenkins
//! one-at-a-time hash: script-provided names are the same trust level tclsh
//! gives them, and the var tables are small enough that a weak hash's
//! collision behaviour is irrelevant.  [`VarHasher`] is that trade — a
//! multiply-mix (Fx-style) hash over the name bytes, ~2ns per probe.
//!
//! Only the variable tables (globals / locals / their array-name sets /
//! upvar links) use it; keyed tables that face untrusted-bytes-shaped input
//! keep std's SipHash.

// ---------------------------------------------------------------------------
// Hasher
// ---------------------------------------------------------------------------

mod fx {
    use crate::types::{mut_methods, ref_methods};
    use std::hash::Hasher;
    use std::sync::OnceLock;

    /// FxHash's mixing constant.
    const SEED: u64 = 0x517c_c1b7_2722_0a95;

    // Per-process random seed (S39，审计：无密钥哈希可预构造冲突键).
    // std 的 RandomState 每**实例**持一对随机 SipHash 键——对固定消息
    // 求一次 finish 即得到进程内一次性的伪随机值，不引入任何依赖。
    // 同进程内所有表同种子（序确定性保持，双引擎/sweep 一致）；跨进
    // 程不可预测，预构造的冲突键不再跨运行成立。迭代序已实证不承载
    // 输出（P6 的 fmix64 换序后 judge/probes/sweep 全绿）。
    fn process_seed() -> u64 {
        static SEED: OnceLock<u64> = OnceLock::new();
        *SEED.get_or_init(|| {
            use std::hash::{BuildHasher, Hash, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            0x7274_636c_5f73_3339_u64.hash(&mut h);
            let a = h.finish();
            a.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        })
    }

    /// Unkeyed multiply-mix hasher for short string keys.
    #[derive(Clone)]
    pub struct VarHasher {
        hash: u64,
        seed: u64,
    }

    impl Default for VarHasher {
        fn default() -> Self {
            Self {
                hash: 0,
                seed: process_seed(),
            }
        }
    }

    impl VarHasher {
        mut_methods! {
            #[inline]
            fn add(s, word: u64) -> () {
                s.hash = (s.hash.rotate_left(5) ^ word).wrapping_mul(SEED);
            }
        }
    }

    // Only `write`

    // Only `write` + `write_u8` are exercised: `Hash for str` is
    // `write(bytes)` followed by a `write_u8(0xff)` terminator (the same
    // shape `write_str`'s default decomposes into).
    impl Hasher for VarHasher {
        ref_methods! {
            #[inline]
            fn finish(s) -> u64 {
                let mut x = s.hash ^ s.seed;
                x ^= x >> 33;
                x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
                x ^= x >> 33;
                x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
                x ^= x >> 33;
                x
            }
        }
        mut_methods! {
            fn write(s, bytes: &[u8]) -> () {
                let (chunks, rem) = bytes.as_chunks::<8>();
                for c in chunks {
                    s.add(u64::from_le_bytes(*c));
                }
                if !rem.is_empty() {
                    let mut tail = 0u64;
                    for (i, &b) in rem.iter().enumerate() {
                        tail |= (b as u64) << (8 * i);
                    }
                    s.add(tail);
                }
            }
            #[inline]
            fn write_u8(s, i: u8) -> () {
                s.add(i as u64);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Map aliases
// ---------------------------------------------------------------------------

pub(crate) use fx::VarHasher;

/// 基础表 + 小增量的共享映射（启动蓝本共享）：`snapshot()` 把当前
/// 内容冻结为共享只读 base 并清空 delta；之后父/子解释器的新增/覆盖/
/// 删除只落各自的小 delta（不整表 COW 拷贝），读取先 delta 后 base，
/// `delta[None]` 为删除墓碑。用于 command_meta/command_categories 等
/// 启动后只追加少量条的冷表。
use std::rc::Rc;

pub struct OverlayMap<V> {
    base: Rc<FxHashedMap<String, V>>,
    delta: FxHashedMap<String, Option<V>>,
}

impl<V> Clone for OverlayMap<V>
where
    V: Clone,
{
    fn clone(&self) -> Self {
        Self {
            base: Rc::clone(&self.base),
            delta: self.delta.clone(),
        }
    }
}
impl<V> Default for OverlayMap<V> {
    fn default() -> Self {
        Self {
            base: Rc::new(FxHashedMap::default()),
            delta: FxHashedMap::default(),
        }
    }
}
impl<V: Clone> OverlayMap<V> {
    pub fn snapshot(&mut self) -> Self {
        if self.delta.is_empty() {
            return self.clone();
        }
        let cap = self.base.len() + self.delta.len();
        let mut merged: FxHashedMap<String, V> =
            FxHashedMap::with_capacity_and_hasher(cap, Default::default());
        for (k, v) in self.base.iter() {
            merged.insert(k.clone(), v.clone());
        }
        for (k, v) in self.delta.drain() {
            match v {
                Some(v) => {
                    merged.insert(k, v);
                }
                None => {
                    merged.remove(&k);
                }
            }
        }
        self.base = Rc::new(merged);
        // 丢弃旧 delta 底表容量（clear 会保留已分配桶表——启动期大
        // 表会因此双份常驻）。
        self.delta = FxHashedMap::default();
        self.clone()
    }
    pub fn get(&self, key: &str) -> Option<&V> {
        match self.delta.get(key) {
            Some(v) => v.as_ref(),
            None => self.base.get(key),
        }
    }
    pub fn get_or_default_mut(&mut self, key: &str) -> &mut V
    where
        V: Default,
    {
        if !self.delta.contains_key(key) {
            let v = self.base.get(key).cloned().unwrap_or_default();
            self.delta.insert(key.to_string(), Some(v));
        }
        match self.delta.get_mut(key) {
            Some(Some(v)) => v,
            _ => unreachable!("just inserted"),
        }
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        if !self.delta.contains_key(key) {
            let v = self.base.get(key)?.clone();
            self.delta.insert(key.to_string(), Some(v));
        }
        self.delta.get_mut(key).and_then(|v| v.as_mut())
    }
    pub fn insert(&mut self, key: String, value: V) -> Option<V> {
        let prev = self.get(&key).cloned();
        self.delta.insert(key, Some(value));
        prev
    }
    pub fn remove(&mut self, key: &str) -> Option<V> {
        let prev = self.get(key)?.clone();
        if self.base.contains_key(key) {
            self.delta.insert(key.to_string(), None);
        } else {
            self.delta.remove(key);
        }
        Some(prev)
    }
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &V)> + '_ {
        let delta = &self.delta;
        self.base
            .iter()
            .filter(move |(k, _)| !delta.contains_key(*k))
            .chain(
                delta
                    .iter()
                    .filter_map(|(k, v)| v.as_ref().map(|val| (k, val))),
            )
    }
    pub fn keys(&self) -> impl Iterator<Item = &String> + '_ {
        self.iter().map(|(k, _)| k)
    }
    pub fn len(&self) -> usize {
        self.iter().count()
    }
    pub fn clear(&mut self) {
        self.base = Rc::new(FxHashedMap::default());
        self.delta = FxHashedMap::default();
    }
    pub fn retain<F: FnMut(&String, &V) -> bool>(&mut self, mut f: F) {
        let base_removed: Vec<String> = self
            .base
            .iter()
            .filter(|(k, v)| !self.delta.contains_key(*k) && !f(k, v))
            .map(|(k, _)| k.clone())
            .collect();
        for k in base_removed {
            self.delta.insert(k, None);
        }
        let dkeys: Vec<String> = self.delta.keys().cloned().collect();
        for k in dkeys {
            let keep = match self.delta.get(&k) {
                Some(Some(v)) => f(&k, v),
                _ => false,
            };
            if !keep {
                if self.base.contains_key(&k) {
                    self.delta.insert(k, None);
                } else {
                    self.delta.remove(&k);
                }
            }
        }
    }
}

/// SymId 键版本 OverlayMap（命令元数据/类别等冷表）：键 4 字节且与
/// interner 去重，值/快照语义与 [`OverlayMap`] 同（base 共享 + 小 delta）。
pub struct SymOverlayMap<V> {
    base: Rc<FxHashedMap<perf_guard::SymId, V>>,
    delta: FxHashedMap<perf_guard::SymId, Option<V>>,
}

impl<V> Clone for SymOverlayMap<V>
where
    V: Clone,
{
    fn clone(&self) -> Self {
        Self {
            base: Rc::clone(&self.base),
            delta: self.delta.clone(),
        }
    }
}
impl<V> Default for SymOverlayMap<V> {
    fn default() -> Self {
        Self {
            base: Rc::new(FxHashedMap::default()),
            delta: FxHashedMap::default(),
        }
    }
}
impl<V: Clone> SymOverlayMap<V> {
    pub fn snapshot(&mut self) -> Self {
        if self.delta.is_empty() {
            return self.clone();
        }
        let cap = self.base.len() + self.delta.len();
        let mut merged: FxHashedMap<perf_guard::SymId, V> =
            FxHashedMap::with_capacity_and_hasher(cap, Default::default());
        for (k, v) in self.base.iter() {
            merged.insert(*k, v.clone());
        }
        for (k, v) in self.delta.drain() {
            match v {
                Some(v) => {
                    merged.insert(k, v);
                }
                None => {
                    merged.remove(&k);
                }
            }
        }
        self.base = Rc::new(merged);
        self.delta = FxHashedMap::default();
        self.clone()
    }
    pub fn get(&self, key: perf_guard::SymId) -> Option<&V> {
        match self.delta.get(&key) {
            Some(v) => v.as_ref(),
            None => self.base.get(&key),
        }
    }
    pub fn get_mut(&mut self, key: perf_guard::SymId) -> Option<&mut V> {
        if !self.delta.contains_key(&key) {
            let v = self.base.get(&key)?.clone();
            self.delta.insert(key, Some(v));
        }
        self.delta.get_mut(&key).and_then(|v| v.as_mut())
    }
    pub fn insert(&mut self, key: perf_guard::SymId, value: V) -> Option<V> {
        let prev = self.get(key).cloned();
        self.delta.insert(key, Some(value));
        prev
    }
    pub fn remove(&mut self, key: perf_guard::SymId) -> Option<V> {
        let prev = self.get(key)?.clone();
        if self.base.contains_key(&key) {
            self.delta.insert(key, None);
        } else {
            self.delta.remove(&key);
        }
        Some(prev)
    }
    pub fn clear(&mut self) {
        self.base = Rc::new(FxHashedMap::default());
        self.delta = FxHashedMap::default();
    }
}

pub type VarMap<V> = std::collections::HashMap<String, V, std::hash::BuildHasherDefault<VarHasher>>;

/// Generic Fx-hashed map: same unkeyed fast hash, any key/value.  For
/// interpreter-side hot tables whose keys are interpreter-shaped
/// (script text, names) — std's SipHash cost ~20ns/probe vs ~2ns.
pub type FxHashedMap<K, V> =
    std::collections::HashMap<K, V, std::hash::BuildHasherDefault<VarHasher>>;

/// Generic Fx-hashed set: same unkeyed fast hash, any key.
pub type FxHashedSet<K> = std::collections::HashSet<K, std::hash::BuildHasherDefault<VarHasher>>;

pub type VarSet = std::collections::HashSet<String, std::hash::BuildHasherDefault<VarHasher>>;

#[inline]
pub fn fx_map_with_cap<K, V>(cap: usize) -> FxHashedMap<K, V> {
    FxHashedMap::with_capacity_and_hasher(cap, Default::default())
}

#[inline]
pub fn fx_set_with_cap<K>(cap: usize) -> FxHashedSet<K> {
    FxHashedSet::with_capacity_and_hasher(cap, Default::default())
}

/// The embedded (no_std) build keeps ordered maps — no hasher machinery.

#[cfg(test)]
mod tests {
    use crate::types::fn_rows;
    const NAMES: [&str; 10] = [
        "i",
        "n",
        "sum",
        "x",
        "accumulator",
        "a",
        "ab",
        "abc",
        "abcd",
        "abcdefghij",
    ];

    #[test]
    fn map_round_trips_short_names() -> () {
        let mut m = super::VarMap::default();
        for n in NAMES {
            m.insert(n.to_string(), n.len() as i64);
        }
        for n in NAMES {
            assert_eq!(m.get(n), Some(&(n.len() as i64)), "{n}");
        }
        assert_eq!(m.get("missing"), None);
    }

    #[test]
    fn prefix_names_dont_collide_badly() -> () {
        let mut m = super::VarMap::default();
        for i in 0..64 {
            let n = "v".repeat(i);
            m.insert(n.clone(), i as i64);
            assert_eq!(m.get(&n), Some(&(i as i64)), "{n:?}");
        }
    }

    #[test]
    fn set_insert_remove() -> () {
        let mut s = super::VarSet::default();
        s.insert("arr".to_string());
        assert!(s.contains("arr"));
        s.remove("arr");
        assert!(!s.contains("arr"));
    }
}
