//! Value type for rtcl - implements "everything is a string" philosophy
//!
//! Tcl values can have an internal representation for efficiency
//! while still being representable as strings.
//!
//! # Memory model
//!
//! Values are reference-counted (`VPtr`, a hand-rolled `Rc<ValueInner>`)
//! with copy-on-write semantics, mirroring jimtcl's `refCount` /
//! `Jim_DuplicateObj()` model.
//!
//! - `Value::clone()` is O(1) — simply increments the reference count.
//! - Mutation (e.g. list append) goes through copy-on-write
//!   (`Value::heap_make_mut`), which deep-copies only when the value is
//!   shared (reference count > 1).
//! - The boxes come from a thread-local free list (jimtcl's free-list
//!   pointers, which the original Rust port dropped in favour of the
//!   allocator): a value whose last reference dies pushes its box back,
//!   and the next value to be born reuses it.  After the interpreter's
//!   working set is warm, per-value malloc/free traffic — the allocator
//!   share the fib/fe_bench profiles kept showing — goes away; the
//!   PAYLOADS (string buffers, list/dict vecs) are still dropped and
//!   re-allocated normally.
//! - Structured data (lists, dicts) are cached inside `InternalRep` to
//!   avoid repeated string parse / serialize round-trips.
//! - The string representation is lazily generated: after mutating the
//!   internal representation, the string is invalidated and only
//!   regenerated when `as_str()` is called.

use crate::interp::varmap::FxHashedMap;
use core::fmt;
use core::mem::MaybeUninit;
use core::str::FromStr;
use std::cell::{Cell, UnsafeCell};
use std::marker::PhantomData;
use std::ops::Deref;
use std::ptr::NonNull;
use std::rc::Rc;

use indexmap::IndexMap;
use num_bigint::BigInt;
use num_traits::ToPrimitive as _;

// ── dict-key hashing ───────────────────────────────────────────
// Unkeyed multiply-mix hasher for dict keys — the same shape and
// rationale as the interpreter's variable tables (rtcl-core's
// interp/varmap.rs: ~2ns vs ~20ns per short-key probe; tclsh hashes
// script-provided dict keys unkeyed too).  Neither dict variant's
// ITERATION order depends on it: `Ordered` keeps insertion order,
// `Unordered`'s order was never specified.  Duplicated here because
// the dependency edge runs rtcl-core -> rtcl-vm.
const FX_SEED: u64 = 0x517c_c1b7_2722_0a95;

/// Implementation detail of [`DictMap`]: unkeyed multiply-mix hasher.
/// Exposed only because it parameterizes `DictMap`'s map types; do not
/// rely on its exact hash values.
#[derive(Default, Clone)]
pub struct FxHasher {
    hash: u64,
}

impl FxHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(FX_SEED);
    }
}

// Only `write` + `write_u8` are exercised (`Hash for str` decomposes to
// those) — same note as varmap.rs.
//
// Unlike the variable tables, dicts grow to 100k+ script-chosen keys, and
// hashbrown picks the bucket from the LOW bits of the finished hash.  A
// raw multiply-mix leaves those low bits dependent only on the first ~2
// bytes (a shared prefix like "key<i>" makes every key congruent mod the
// table mask — 300k inserts into one probe chain, quadratic).  `finish`
// therefore runs murmur3's fmix64 avalanche over the accumulated word:
// a bijection (distinct keys stay distinct) whose low bits depend on ALL
// input bytes.  ~2 multiplies — still far below SipHash.
impl core::hash::Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        let mut x = self.hash;
        x ^= x >> 33;
        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
        x ^= x >> 33;
        x = x.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        x ^= x >> 33;
        x
    }

    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<8>();
        for c in chunks {
            self.add(u64::from_le_bytes(*c));
        }
        if !rem.is_empty() {
            let mut buf = [0u8; 8];
            buf[..rem.len()].copy_from_slice(rem);
            self.add(u64::from_le_bytes(buf));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(i as u64);
    }
}

type FastBuild = std::hash::BuildHasherDefault<FxHasher>;
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
type FastIndexMap = IndexMap<String, Value, FastBuild>;
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
type FastHashMap = FxHashedMap<String, Value>;

/// 9.1 lazy arithmetic series (lseq): keeps the abstract parameters so
/// `lindex`/`llength` on huge series do not materialize.  `start/step`
/// are used when `is_double` is false; otherwise the rounded double form.
#[derive(Debug, Clone, Copy)]
pub struct SeriesRep {
    pub is_double: bool,
    pub start: i64,
    pub step: i64,
    pub dstart: f64,
    pub dstep: f64,
    pub len: i64,
    pub precision: u32,
}

impl SeriesRep {
    pub fn element(&self, i: i64) -> Value {
        if self.is_double {
            let d = if i == 0 {
                self.dstart
            } else {
                self.dstart + (i as f64) * self.dstep
            };
            let d = if self.precision == 0 {
                d
            } else {
                let scale = 10f64.powi(self.precision as i32);
                (d * scale).round() / scale
            };
            Value::from_float(d)
        } else {
            Value::from_int(self.start.wrapping_add(i.wrapping_mul(self.step)))
        }
    }

    /// Sub-series `first..=last` (already clamped by the caller).
    pub fn slice(&self, first: i64, last: i64) -> SeriesRep {
        let len = (last - first + 1).max(0);
        if self.is_double {
            SeriesRep {
                is_double: true,
                start: 0,
                step: 1,
                dstart: self.dstart + (first as f64) * self.dstep,
                dstep: self.dstep,
                len,
                precision: self.precision,
            }
        } else {
            SeriesRep {
                is_double: false,
                start: self.start.wrapping_add(first.wrapping_mul(self.step)),
                step: self.step,
                dstart: 0.0,
                dstep: 1.0,
                len,
                precision: 0,
            }
        }
    }

    /// Full reversed series (a negative-step series, no materialization).
    pub fn reverse(&self) -> SeriesRep {
        if self.len <= 0 {
            return *self;
        }
        if self.is_double {
            // oracle TclArithSeriesObjReverse：新 start = ArithSeriesEndDbl
            // = ArithRound(dstart + (len-1)*dstep, precision)——reverse 前
            // 先按 precision 取整（lseq 1.1 29.9 0.3 → 首元 29.9 而非
            // 29.899999999999999 的浮点和）。
            let d = self.dstart + ((self.len - 1) as f64) * self.dstep;
            let d = if self.precision == 0 {
                d
            } else {
                let scale = 10f64.powi(self.precision as i32);
                (d * scale).round() / scale
            };
            SeriesRep {
                is_double: true,
                start: 0,
                step: 1,
                dstart: d,
                dstep: -self.dstep,
                len: self.len,
                precision: self.precision,
            }
        } else {
            SeriesRep {
                is_double: false,
                start: self
                    .start
                    .wrapping_add((self.len - 1).wrapping_mul(self.step)),
                step: self.step.wrapping_neg(),
                dstart: 0.0,
                dstep: 1.0,
                len: self.len,
                precision: 0,
            }
        }
    }
}

const SERIES_MATERIALIZE_MAX: i64 = 536_870_909;

/// One piece of a lazy concatenation: an arithmetic series or a literal
/// value run (used by linsert/lreplace on huge series).
#[derive(Debug, Clone)]
pub enum ListSegment {
    Series(SeriesRep),
    Values(Vec<Value>),
}

impl ListSegment {
    fn len(&self) -> usize {
        match self {
            ListSegment::Series(s) => usize::try_from(s.len.max(0)).unwrap_or(usize::MAX),
            ListSegment::Values(v) => v.len(),
        }
    }

    fn get(&self, i: usize) -> Option<Value> {
        match self {
            ListSegment::Series(s) => {
                let i = i as i64;
                if i < s.len {
                    Some(s.element(i))
                } else {
                    None
                }
            }
            ListSegment::Values(v) => v.get(i).cloned(),
        }
    }

    fn values(&self) -> Vec<Value> {
        match self {
            ListSegment::Series(s) => series_values(s),
            ListSegment::Values(v) => v.clone(),
        }
    }
}

/// A lazy concatenation of segments (prefix + inserted/replacement run +
/// suffix).  Used only when the result is too large to materialize.
#[derive(Debug)]
pub struct ConcatRep {
    pub segs: Vec<ListSegment>,
    pub len: usize,
}

impl ConcatRep {
    pub fn get(&self, mut i: usize) -> Option<Value> {
        for seg in &self.segs {
            let n = seg.len();
            if i < n {
                return seg.get(i);
            }
            i -= n;
        }
        None
    }

    pub fn to_values(&self) -> Vec<Value> {
        let mut out = Vec::with_capacity(self.len);
        for seg in &self.segs {
            out.extend(seg.values());
        }
        out
    }

    /// Slice `first..=last` (clamped) into a new ConcatRep.
    pub fn slice(&self, first: usize, last: usize) -> ConcatRep {
        let end = (last + 1).min(self.len);
        let mut out: Vec<ListSegment> = Vec::new();
        let mut pos = 0usize;
        for seg in &self.segs {
            let n = seg.len();
            let lo = first.max(pos);
            let hi = end.min(pos + n);
            if lo < hi {
                let a = lo - pos;
                let b = hi - pos;
                match seg {
                    ListSegment::Series(s) => {
                        out.push(ListSegment::Series(s.slice(a as i64, b as i64 - 1)));
                    }
                    ListSegment::Values(v) => {
                        out.push(ListSegment::Values(v[a..b].to_vec()));
                    }
                }
            }
            pos += n;
            if pos >= end {
                break;
            }
        }
        let len = end.saturating_sub(first);
        ConcatRep { segs: out, len }
    }

    pub fn reverse(&self) -> ConcatRep {
        let mut segs: Vec<ListSegment> = Vec::new();
        for seg in self.segs.iter().rev() {
            match seg {
                ListSegment::Series(s) => segs.push(ListSegment::Series(s.reverse())),
                ListSegment::Values(v) => {
                    let mut r = v.clone();
                    r.reverse();
                    segs.push(ListSegment::Values(r));
                }
            }
        }
        ConcatRep {
            segs,
            len: self.len,
        }
    }
}

fn series_values(s: &SeriesRep) -> Vec<Value> {
    let n = s.len.max(0) as usize;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(s.element(i as i64));
    }
    out
}

/// Internal representation of a value.
///
/// Mirrors jimtcl's `internalRep` union — a cached typed view of the
/// underlying string value.
#[derive(Debug)]
pub enum InternalRep {
    /// Integer representation
    Int(i64),
    /// 任意精度整数（D5）：i63 立即数与 i64 堆 Int 装不下的精确值。
    /// `Rc` 让 Clone 摊薄为引用计数加一——bignum 值在列表/字典克隆与
    /// 栈搬运间转手是常态，深拷 BigInt 的位数开销只配留给真正的运算。
    /// 字符串形态（canonical 十进制）仍惰性按需生成。
    Big(Rc<BigInt>),
    /// Floating point representation
    Float(f64),
    /// Boolean representation
    Bool(bool),
    /// Cached list of values (avoids re-parsing the string)
    // perf-lint:expect(PERF002, reason = "Value enum layout is engineered to pointer width (cache-line packing, assert_cache_line_packed) — Box keeps the List variant at 16B; inlining Vec would bloat every Value by 16B")
    List(Box<Vec<Value>>),
    /// Cached dict — supports both ordered (insertion-order) and unordered modes.
    Dict(Box<DictMap>),
    /// 宿主字符串池索引（lazy-string §6）
    HostStr(u32),
    /// 9.1 lazy arithmetic series (see [`SeriesRep`]).
    Series(Box<SeriesRep>),
    /// Lazy concatenation of series/value runs (linsert/lreplace).
    Concat(Rc<ConcatRep>),
    /// No internal representation yet
    None,
}

impl Clone for InternalRep {
    fn clone(&self) -> Self {
        match self {
            InternalRep::Int(n) => InternalRep::Int(*n),
            // Rc 份额复制：引用计数加一，位数不拷。
            InternalRep::Big(b) => InternalRep::Big(Rc::clone(b)),
            InternalRep::Float(n) => InternalRep::Float(*n),
            InternalRep::Bool(b) => InternalRep::Bool(*b),
            InternalRep::List(v) => InternalRep::List(v.clone()),
            InternalRep::Dict(m) => InternalRep::Dict(m.clone()),
            InternalRep::Series(s) => InternalRep::Series(s.clone()),
            InternalRep::Concat(c) => InternalRep::Concat(Rc::clone(c)),
            InternalRep::None => InternalRep::None,
            InternalRep::HostStr(idx) => {
                crate::host_string::with_backing(|b| b.acquire(*idx));
                InternalRep::HostStr(*idx)
            }
        }
    }
}

impl Drop for InternalRep {
    fn drop(&mut self) {
        if let InternalRep::HostStr(idx) = self {
            // 值回收（VPtr 末主 drop_in_place）或 rep 覆写（set_int_rep
            // 等赋值丢弃旧 rep）都汇到这里——即状态机的 ──mutation──→
            // NativeOnly 转移，池引用归还。
            crate::host_string::with_backing(|b| b.release(*idx));
        }
    }
}

// ── DictMap ────────────────────────────────────────────────────

/// Dictionary map supporting both ordered (insertion-order) and unordered modes.
///
/// - `Ordered`: backed by `IndexMap`, preserves insertion order (standard Tcl dict semantics)
/// - `Unordered`: backed by `HashMap`, no order guarantee (faster for large dicts)
#[derive(Debug, Clone)]
pub enum DictMap {
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    Ordered(FastIndexMap),
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    Unordered(FastHashMap),
}

impl Default for DictMap {
    fn default() -> Self {
        DictMap::Ordered(FastIndexMap::default())
    }
}

impl DictMap {
    pub fn ordered() -> Self {
        DictMap::Ordered(FastIndexMap::default())
    }
    pub fn unordered() -> Self {
        DictMap::Unordered(FastHashMap::default())
    }

    pub fn ordered_with_capacity(cap: usize) -> Self {
        DictMap::Ordered(FastIndexMap::with_capacity_and_hasher(
            cap,
            FastBuild::default(),
        ))
    }
    pub fn unordered_with_capacity(cap: usize) -> Self {
        DictMap::Unordered(FastHashMap::with_capacity_and_hasher(
            cap,
            Default::default(),
        ))
    }

    pub fn is_ordered(&self) -> bool {
        matches!(self, DictMap::Ordered(_))
    }

    /// Build a new DictMap with the given ordering mode from an iterator.
    pub fn from_iter_with_order<I>(ordered: bool, iter: I) -> Self
    where
        I: IntoIterator<Item = (String, Value)>,
    {
        if ordered {
            DictMap::Ordered(iter.into_iter().collect())
        } else {
            DictMap::Unordered(iter.into_iter().collect())
        }
    }

    /// Create an empty DictMap matching the ordering mode of `self`.
    pub fn empty_like(&self, capacity: usize) -> Self {
        if self.is_ordered() {
            DictMap::ordered_with_capacity(capacity)
        } else {
            DictMap::unordered_with_capacity(capacity)
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            DictMap::Ordered(m) => m.get(key),
            DictMap::Unordered(m) => m.get(key),
        }
    }

    /// Mutable access to one entry — the nested `dict set` fast path's
    /// in-place walk needs `&mut Value` handles held by the parent map
    /// (child COW through `as_dict_mut` then lands in the same entry).
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            DictMap::Ordered(m) => m.get_mut(key),
            DictMap::Unordered(m) => m.get_mut(key),
        }
    }

    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        match self {
            DictMap::Ordered(m) => m.insert(key, value),
            DictMap::Unordered(m) => m.insert(key, value),
        }
    }

    /// Remove a key (preserves order for ordered maps).
    pub fn shift_remove(&mut self, key: &str) -> Option<Value> {
        match self {
            DictMap::Ordered(m) => m.shift_remove(key),
            DictMap::Unordered(m) => m.remove(key),
        }
    }

    pub fn contains_key(&self, key: &str) -> bool {
        match self {
            DictMap::Ordered(m) => m.contains_key(key),
            DictMap::Unordered(m) => m.contains_key(key),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            DictMap::Ordered(m) => m.len(),
            DictMap::Unordered(m) => m.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            DictMap::Ordered(m) => m.is_empty(),
            DictMap::Unordered(m) => m.is_empty(),
        }
    }

    pub fn keys(&self) -> DictKeys<'_> {
        match self {
            DictMap::Ordered(m) => DictKeys::Ordered(m.keys()),
            DictMap::Unordered(m) => DictKeys::Unordered(m.keys()),
        }
    }

    pub fn values(&self) -> DictValues<'_> {
        match self {
            DictMap::Ordered(m) => DictValues::Ordered(m.values()),
            DictMap::Unordered(m) => DictValues::Unordered(m.values()),
        }
    }

    pub fn iter(&self) -> DictIter<'_> {
        match self {
            DictMap::Ordered(m) => DictIter::Ordered(m.iter()),
            DictMap::Unordered(m) => DictIter::Unordered(m.iter()),
        }
    }
}

impl Extend<(String, Value)> for DictMap {
    fn extend<I: IntoIterator<Item = (String, Value)>>(&mut self, iter: I) {
        match self {
            DictMap::Ordered(m) => m.extend(iter),
            DictMap::Unordered(m) => m.extend(iter),
        }
    }
}

impl IntoIterator for DictMap {
    type Item = (String, Value);
    type IntoIter = DictIntoIter;
    fn into_iter(self) -> Self::IntoIter {
        match self {
            DictMap::Ordered(m) => DictIntoIter::Ordered(m.into_iter()),
            DictMap::Unordered(m) => DictIntoIter::Unordered(m.into_iter()),
        }
    }
}

impl<'a> IntoIterator for &'a DictMap {
    type Item = (&'a String, &'a Value);
    type IntoIter = DictIter<'a>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

// ── Iterator types ─────────────────────────────────────────────

pub enum DictIter<'a> {
    Ordered(indexmap::map::Iter<'a, String, Value>),
    Unordered(std::collections::hash_map::Iter<'a, String, Value>),
}
impl<'a> Iterator for DictIter<'a> {
    type Item = (&'a String, &'a Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            DictIter::Ordered(i) => i.next(),
            DictIter::Unordered(i) => i.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            DictIter::Ordered(i) => i.size_hint(),
            DictIter::Unordered(i) => i.size_hint(),
        }
    }
}

pub enum DictIntoIter {
    Ordered(indexmap::map::IntoIter<String, Value>),
    Unordered(std::collections::hash_map::IntoIter<String, Value>),
}
impl Iterator for DictIntoIter {
    type Item = (String, Value);
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            DictIntoIter::Ordered(i) => i.next(),
            DictIntoIter::Unordered(i) => i.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            DictIntoIter::Ordered(i) => i.size_hint(),
            DictIntoIter::Unordered(i) => i.size_hint(),
        }
    }
}

pub enum DictKeys<'a> {
    Ordered(indexmap::map::Keys<'a, String, Value>),
    Unordered(std::collections::hash_map::Keys<'a, String, Value>),
}
impl<'a> Iterator for DictKeys<'a> {
    type Item = &'a String;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            DictKeys::Ordered(i) => i.next(),
            DictKeys::Unordered(i) => i.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            DictKeys::Ordered(i) => i.size_hint(),
            DictKeys::Unordered(i) => i.size_hint(),
        }
    }
}

pub enum DictValues<'a> {
    Ordered(indexmap::map::Values<'a, String, Value>),
    Unordered(std::collections::hash_map::Values<'a, String, Value>),
}
impl<'a> Iterator for DictValues<'a> {
    type Item = &'a Value;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            DictValues::Ordered(i) => i.next(),
            DictValues::Unordered(i) => i.next(),
        }
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            DictValues::Ordered(i) => i.size_hint(),
            DictValues::Unordered(i) => i.size_hint(),
        }
    }
}

// ── D4：字符串 rep = 字节 + 惰性 char_len ─────────────────────

/// Sentinel of [`HeapStrBuf::char_len`]: "not computed yet".
const CHAR_LEN_UNKNOWN: usize = usize::MAX;

#[inline]
pub(crate) fn char_len_of(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.len() - count_continuations(s.as_bytes())
    }
}

pub(crate) fn count_continuations(bytes: &[u8]) -> usize {
    const HI: u64 = 0x8080_8080_8080_8080;
    const LO: u64 = 0x0101_0101_0101_0101;
    const TOP2: u64 = 0xC0C0_C0C0_C0C0_C0C0;
    let (chunks, rem) = bytes.as_chunks::<8>();
    let mut cont = 0usize;
    for &c in chunks {
        let word = u64::from_le_bytes(c);
        let w = (word ^ HI) & TOP2;
        cont += ((w.wrapping_sub(LO)) & !w & HI).count_ones() as usize;
    }
    for &b in rem {
        cont += ((b & 0xC0) == 0x80) as usize;
    }
    cont
}

#[inline]
fn d4_selfcheck(v: &Value, cached: usize) {
    if cfg!(debug_assertions) {
        let fresh = char_len_of(v.as_str());
        assert_eq!(
            fresh, cached,
            "D4 char_len 缓存与重算不一致（缓存失效漏网）"
        );
    }
}

/// Maximum inline string length in the 32B ValueInner box (Delta-32 layout).
pub(crate) const INLINE_STR_MAX: usize = 16;
const STR_TAG_HEAP: u8 = 0xFE;
/// offset+len 子串视图（P3 表示层共享）：str_data 16B = [`ViewStr`]。
/// 与内联长度 0..=16、`STR_TAG_HEAP`（0xFE）、`STR_TAG_UNINIT`（0xFF）
/// 三态并立的第四态——字节借用自共享冻结缓冲（[`FrozenStrBuf`]），
/// 修改面（append 等）物化落独占（写时物化）。
const STR_TAG_VIEW: u8 = 0xFD;
const STR_TAG_UNINIT: u8 = 0xFF;
const INLINE_CL_UNKNOWN: u8 = 0xFF;
const RC_IMMORTAL: u32 = u32::MAX;

/// TIP #280 flags stored in the existing 1-byte padding slot of `ValueInner`
/// (zero size increase, single-byte check on hot paths).
const TIP280_HAS_CL: u8 = 1 << 0;
const TIP280_HAS_LA: u8 = 1 << 1;
const TIP280_CANONICAL_LIST: u8 = 1 << 2;
/// path 内部表示位（tip280_flags 空闲 bit6——bit0-2 TIP280、bit3
/// string-type、bit4 no-str-rep）：fs 面命令把 path 实参转成 path 对象
/// （tclPathObj.c SetFsPathFromAny 对位）——representation 报
/// "value is a path"，`file join` 头词用其 norm 形（fileSystem.test
/// 13.x/1.52 oracle 钉形 2026-12-14）。
const PATH_REP_FLAG: u8 = 1 << 6;
/// tclStringObj.c 的 SetStringFromAny 位（Tcl 9.1 `tclStringType`）：
/// char 级操作把主体转成 string 型（string-4.16 机制族，oracle 钉形
/// 2026-12-13——string index/length/range/first/last/wordend/wordstart/
/// reverse/map/replace/is*/append、带 match 变量/-inline/-indices 的
/// regexp 都置位；match/trim 族/case 族/split/equal/compare/expr eq/
/// format/scan/无变量 regexp 不置位）。
const REP_FLAG_STRING_TYPE: u8 = 1 << 3;
/// 区载荷 ownership 位（mem_epoch 区批，specs/region-arena-census.md
/// §5.1 方案③）：tip280_flags 空闲 bit5——箱载荷（str_tag == HEAP 的
/// `HeapStrBuf`）指向 mem_epoch 区内存时置位。判别成本 = 1 字节测；
/// 位随箱走，`Clone for ValueInner` 的 flags 掩码（`& TIP280_CANONICAL_LIST`）
/// 天然把克隆清位（克隆臂 heap_str_clone 恒堆 = 克隆即提升）。
/// debug 交叉验证 = region::region_ptr_live（census §5.1 方案②区间判别）。
const REGION_PAYLOAD: u8 = 1 << 5;
/// `obj->bytes == NULL` 位（无字节表示态）：regexp match 变量、string
/// map 结果等以 unicode 路径构造的值在 oracle 里尚无字节表示——
/// `tcl::unsupported::representation` 报 "no string representation"。
/// 字节级读（compare/equal/trim 族/case 族/encoding convertto/binary
/// 编解码）落地清位；char 级读（index/length/range/first/match）不清。
const REP_FLAG_NO_STR_REP: u8 = 1 << 4;

thread_local! {
    /// TIP #280 (`lineCLPtr` in `tclObj.c`): maps `ValueInner` heap address to
    /// sorted byte offsets where `\<newline><ws>` was collapsed to `' '`.
    /// Only touched when `ValueInner::tip280_flags & TIP280_HAS_CL != 0`.
    static LINE_CL_MAP: std::cell::RefCell<FxHashedMap<usize, Rc<[u32]>>> =
        std::cell::RefCell::new(FxHashedMap::default());
}

#[inline(never)]
fn cl_map_insert(addr: usize, cl: Rc<[u32]>) {
    let _ = LINE_CL_MAP.try_with(|m| {
        m.borrow_mut().insert(addr, cl);
    });
}

#[inline(never)]
fn cl_map_get(addr: usize) -> Option<Rc<[u32]>> {
    LINE_CL_MAP
        .try_with(|m| m.borrow().get(&addr).cloned())
        .ok()
        .flatten()
}

#[inline(never)]
fn cl_map_remove(addr: usize) {
    let _ = LINE_CL_MAP.try_with(|m| {
        m.borrow_mut().remove(&addr);
    });
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepTag {
    None = 0,
    Int = 1,
    Float = 2,
    Bool = 3,
    List = 4,      // rep_payload = *mut Vec<Value> (Box::into_raw)
    Dict = 5,      // rep_payload = *mut DictMap (Box::into_raw)
    Series = 6,    // rep_payload = *mut SeriesRep (Box::into_raw)
    Big = 7,       // rep_payload = *const BigInt (Rc::into_raw)
    Concat = 8,    // rep_payload = *const ConcatRep (Rc::into_raw)
    HostStr = 9,   // rep_payload = idx as u64
    Bytes = 10,    // rep_payload = *mut Vec<u8> (Box::into_raw) — 字节数组
    PathNorm = 11, // rep_payload = *mut String（path 表示的 norm 形）
    RawStr = 12,   // rep_payload = *mut Vec<u8> — 含原始（可非法 UTF-8）字节的字符串
}

/// Single-allocation variable-length heap string buffer (>16B strings).
/// Memory layout: `[HeapStrBuf header (24B on 64-bit) | cap UTF-8 bytes]`.
#[repr(C)]
struct HeapStrBuf {
    len: usize,
    cap: usize,
    char_len: Cell<usize>,
}

#[inline]
fn heap_str_layout(cap: usize) -> std::alloc::Layout {
    let size = std::mem::size_of::<HeapStrBuf>()
        .checked_add(cap)
        .expect("HeapStrBuf size overflow");
    std::alloc::Layout::from_size_align(size, std::mem::align_of::<HeapStrBuf>())
        .expect("HeapStrBuf layout")
}

#[inline]
unsafe fn heap_str_data_ptr(h: *mut HeapStrBuf) -> *mut u8 {
    h.add(1).cast::<u8>()
}

#[inline]
unsafe fn heap_str_as_bytes<'a>(h: *const HeapStrBuf) -> &'a [u8] {
    let data = h.add(1).cast::<u8>();
    std::slice::from_raw_parts(data, (*h).len)
}

#[inline]
fn heap_str_alloc(bytes: &[u8]) -> *mut HeapStrBuf {
    let cap = bytes.len();
    let layout = heap_str_layout(cap);
    unsafe {
        let raw = std::alloc::alloc(layout);
        if raw.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        let h = raw.cast::<HeapStrBuf>();
        std::ptr::write(
            h,
            HeapStrBuf {
                len: bytes.len(),
                cap,
                char_len: Cell::new(CHAR_LEN_UNKNOWN),
            },
        );
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), heap_str_data_ptr(h), bytes.len());
        h
    }
}

#[inline]
fn heap_str_alloc_pair(a: &[u8], b: &[u8]) -> *mut HeapStrBuf {
    let total = a
        .len()
        .checked_add(b.len())
        .expect("string length overflow");
    let layout = heap_str_layout(total);
    unsafe {
        let raw = std::alloc::alloc(layout);
        if raw.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        let h = raw.cast::<HeapStrBuf>();
        std::ptr::write(
            h,
            HeapStrBuf {
                len: total,
                cap: total,
                char_len: Cell::new(CHAR_LEN_UNKNOWN),
            },
        );
        let dst = heap_str_data_ptr(h);
        std::ptr::copy_nonoverlapping(a.as_ptr(), dst, a.len());
        std::ptr::copy_nonoverlapping(b.as_ptr(), dst.add(a.len()), b.len());
        h
    }
}

/// 区档串缓冲构造（mem_epoch 窄区首期形，census §5.1 先决形）：头与
/// `HeapStrBuf` 同布局（24B，cap==len 精确窗——区缓冲不可变，append
/// 面经 [`Value::heap_make_mut`] 的提升闸先换堆档），字节落 mem_epoch
/// 区 bump；整区回卷统一回收（Drop 对区箱不 free——`drop_last_owner`
/// 的区臂）。`None` = 无活动区帧 / Err 冻结 / 越限 / 区块耗尽——调用
/// 方回退堆档（区是优化不是正确性依赖，census §5.3）。
#[inline]
fn region_str_alloc(bytes: &[u8]) -> Option<*mut HeapStrBuf> {
    let size = std::mem::size_of::<HeapStrBuf>()
        .checked_add(bytes.len())
        .expect("string length overflow");
    let p = crate::region::region_alloc_bytes(size, std::mem::align_of::<HeapStrBuf>())?;
    let h = p.as_ptr().cast::<HeapStrBuf>();
    unsafe {
        std::ptr::write(
            h,
            HeapStrBuf {
                len: bytes.len(),
                cap: bytes.len(),
                char_len: Cell::new(CHAR_LEN_UNKNOWN),
            },
        );
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), heap_str_data_ptr(h), bytes.len());
        debug_assert!(crate::region::region_ptr_live(
            heap_str_data_ptr(h),
            bytes.len()
        ));
    }
    Some(h)
}

/// 区档对拼缓冲（[`Value::concat`] 的 >16B 臂——census A2 `v$i` 插值
/// 主形态）：精确 total 窗一次写两段，同 [`region_str_alloc`] 的回退律。
#[inline]
fn region_str_alloc_pair(a: &[u8], b: &[u8]) -> Option<*mut HeapStrBuf> {
    let total = a
        .len()
        .checked_add(b.len())
        .expect("string length overflow");
    let size = std::mem::size_of::<HeapStrBuf>()
        .checked_add(total)
        .expect("string length overflow");
    let p = crate::region::region_alloc_bytes(size, std::mem::align_of::<HeapStrBuf>())?;
    let h = p.as_ptr().cast::<HeapStrBuf>();
    unsafe {
        std::ptr::write(
            h,
            HeapStrBuf {
                len: total,
                cap: total,
                char_len: Cell::new(CHAR_LEN_UNKNOWN),
            },
        );
        let dst = heap_str_data_ptr(h);
        std::ptr::copy_nonoverlapping(a.as_ptr(), dst, a.len());
        std::ptr::copy_nonoverlapping(b.as_ptr(), dst.add(a.len()), b.len());
        debug_assert!(crate::region::region_ptr_live(dst, total));
    }
    Some(h)
}

/// Panic-safe guard for a freshly allocated `HeapStrBuf` while assembling
/// multi-part concatenations.
struct HeapStrGuard(*mut HeapStrBuf);

impl HeapStrGuard {
    #[inline]
    fn into_raw(self) -> *mut HeapStrBuf {
        let me = core::mem::ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for HeapStrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { heap_str_dealloc(self.0) };
        }
    }
}

#[inline]
unsafe fn heap_str_dealloc(h: *mut HeapStrBuf) {
    let cap = (*h).cap;
    std::alloc::dealloc(h.cast::<u8>(), heap_str_layout(cap));
}

#[inline]
unsafe fn heap_str_clone(h: *const HeapStrBuf) -> *mut HeapStrBuf {
    let bytes = heap_str_as_bytes(h);
    let cloned = heap_str_alloc(bytes);
    (*cloned).char_len.set((*h).char_len.get());
    cloned
}

unsafe fn heap_str_append(mut h: *mut HeapStrBuf, text: &str) -> *mut HeapStrBuf {
    let add = text.len();
    if add == 0 {
        return h;
    }
    let old_len = (*h).len;
    let old_cap = (*h).cap;
    let new_len = old_len.checked_add(add).expect("string length overflow");
    if new_len > old_cap {
        let new_cap = new_len.max(old_cap.saturating_mul(2)).max(32);
        let old_layout = heap_str_layout(old_cap);
        let new_layout = heap_str_layout(new_cap);
        let raw = std::alloc::realloc(h.cast::<u8>(), old_layout, new_layout.size());
        if raw.is_null() {
            std::alloc::handle_alloc_error(new_layout);
        }
        h = raw.cast::<HeapStrBuf>();
        (*h).cap = new_cap;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), heap_str_data_ptr(h).add(old_len), add);
    (*h).len = new_len;
    let cl = (*h).char_len.get();
    if cl != CHAR_LEN_UNKNOWN {
        (*h).char_len.set(cl + char_len_of(text));
    }
    h
}

// ── 冻结共享缓冲 + 子串视图（P3 表示层共享） ───────────────────
//
// tclStringObj.c 共享模型的对位补充：`HeapStrBuf` 是**独占可变**的串
// 缓冲（amortized append 会 realloc），视图不能指它；共享字节面用独立
// 的**不可变引用计数**缓冲 [`FrozenStrBuf`]。两种缓冲 24B 头同构：
//
// ```text
// HeapStrBuf  { len: usize, cap: usize, char_len: Cell }   独占可变
// FrozenStrBuf { rc: u32(+对齐垫), len: usize, char_len: Cell } 共享不可变
// ```
//
// `cap == len`（from_str/init_str_bytes 的精确分配——未 append 过）时
// 冻结 = **原地**头字段 reinterpret：len 槽改写 {rc=1, pad=0}、cap 槽
// 语义转为 len（数值不变）、char_len 槽原值保留、数据区一字节不动。
// 释放布局 size（头 + len）与原分配（头 + cap）相同。零分配零拷贝；
// 任何 outstanding `&str` 借用指向同一分配的同一字节，保持有效。
//
// `cap != len`（append 过的缓冲）不冻结（父保持 Heap 态）——子串走
// 拷贝回落（今日行为），避免「冻结需重分配 → outstanding 借用悬挂」。
//
// 引用计数 = 手写 `Cell<u32>`（与 [`VPtr`] 同形同律：单线程 !Send、
// `RC_IMMORTAL` 饱和不增不减）。

/// 共享冻结串缓冲（不可变；rc 归零释放）。pub(crate)——句柄三元组
/// 跨漏斗签名（`shared_parts`/`view_from_parts`）。
///
/// 无显式 `_pad`：rc(u32) 后由 usize 对齐自然垫到 len——64 位下垫 4B
/// （头 24B）、32 位下不垫（头 12B）——两宽度都与 HeapStrBuf
/// {len, cap, char_len}（3×usize）**同构**（原地冻结 reinterpret 的
/// 前提；wasm32 布局修复 2026-12-15，N2×P3 合流暴露）。
#[repr(C)]
pub(crate) struct FrozenStrBuf {
    rc: Cell<u32>,
    /// 字节长度（也是释放布局 size 的组成：alloc = 头 + len）。
    len: usize,
    char_len: Cell<usize>,
    // data: [u8] 紧随头后（头 = 3×usize，与 HeapStrBuf 同构——原地
    // 转换的前提；64 位下 rc 后的 4B 对齐垫永不读）。
}

const _: () = assert!(std::mem::size_of::<FrozenStrBuf>() == std::mem::size_of::<HeapStrBuf>());
const _: () = assert!(std::mem::align_of::<FrozenStrBuf>() == std::mem::align_of::<HeapStrBuf>());
const _: () = assert!(std::mem::size_of::<HeapStrBuf>() == 3 * std::mem::size_of::<usize>());

/// 子串视图三元组（str_data 16B 载荷）：父冻结缓冲指针 + 字节区间。
#[repr(C)]
struct ViewStr {
    parent: *const FrozenStrBuf,
    /// 视图起点的父缓冲字节偏移。
    off: u32,
    /// 视图字节长度。
    len: u32,
}

const _: () = assert!(std::mem::size_of::<ViewStr>() <= INLINE_STR_MAX);
const _: () = assert!(std::mem::offset_of!(ViewStr, parent) == 0);
// off/len 紧随指针宽度排布（64 位 8/12、32 位 4/8）——关系形断言
// （写读全走 repr(C) 字段面 write_unaligned/read_unaligned，偏移漂移
// 由本断言守，不假设具体值）。
const _: () =
    assert!(std::mem::offset_of!(ViewStr, off) == std::mem::size_of::<*const FrozenStrBuf>());
const _: () = assert!(std::mem::offset_of!(ViewStr, len) == std::mem::offset_of!(ViewStr, off) + 4);

#[inline]
fn frozen_layout(len: usize) -> std::alloc::Layout {
    let size = std::mem::size_of::<FrozenStrBuf>()
        .checked_add(len)
        .expect("FrozenStrBuf size overflow");
    std::alloc::Layout::from_size_align(size, std::mem::align_of::<FrozenStrBuf>())
        .expect("FrozenStrBuf layout")
}

/// # Safety
/// `f` 必须指向活缓冲；返回数据区起点（头后第一字节）。
#[inline]
unsafe fn frozen_data_ptr(f: *mut FrozenStrBuf) -> *mut u8 {
    f.add(1).cast::<u8>()
}

/// # Safety
/// `f` 必须指向活缓冲。
#[inline]
unsafe fn frozen_as_bytes<'a>(f: *const FrozenStrBuf) -> &'a [u8] {
    let data = (f as *mut FrozenStrBuf).add(1).cast::<u8>();
    std::slice::from_raw_parts(data, (*f).len)
}

/// 分配冻结缓冲头（rc=0 = 无自有持有者——子视图各持一处引用、末子
/// 释放；split 多片形的「冻结拷贝」用。字节由调用方拷入）。
#[inline]
fn frozen_from_bytes_rc(len: usize) -> *mut FrozenStrBuf {
    let layout = frozen_layout(len);
    unsafe {
        let raw = std::alloc::alloc(layout);
        if raw.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        let f = raw.cast::<FrozenStrBuf>();
        std::ptr::write(
            f,
            FrozenStrBuf {
                rc: Cell::new(0),
                len,
                char_len: Cell::new(CHAR_LEN_UNKNOWN),
            },
        );
        f
    }
}

/// # Safety
/// `f` 必须指向活缓冲（调用方持有引用）。
#[inline]
unsafe fn frozen_rc_inc(f: *const FrozenStrBuf) {
    let n = (*f).rc.get();
    if n != RC_IMMORTAL {
        (*f).rc.set(n + 1);
    }
}

/// # Safety
/// `f` 必须指向活缓冲且调用方放弃一处引用；归零释放。
#[inline]
unsafe fn frozen_rc_dec(f: *const FrozenStrBuf) {
    let n = (*f).rc.get();
    if n == RC_IMMORTAL {
        return;
    }
    if n > 1 {
        (*f).rc.set(n - 1);
        return;
    }
    std::alloc::dealloc(f as *mut u8, frozen_layout((*f).len));
}

/// 32-byte dual-representation ValueInner (Delta-32 layout):
/// - Dual representation preserved (`str_data` + `rep_payload` orthogonal)
/// - <=16B strings stored inline inside `str_data` (zero secondary malloc)
/// - >16B strings stored in single-allocation `HeapStrBuf` (O(1) amortized append + D4 char_len)
/// - Exact 32 bytes (half cache line), 8-byte aligned on 64-bit and wasm32.
#[repr(C)]
struct ValueInner {
    rc: Cell<u32>,
    rep_tag: RepTag,
    str_tag: Cell<u8>,
    inline_cl: Cell<u8>,
    /// TIP #280 metadata flags (`TIP280_HAS_CL | TIP280_HAS_LA`); occupies
    /// the former `_pad` byte so `ValueInner` stays exactly 32 bytes.
    tip280_flags: Cell<u8>,
    rep_payload: u64,
    str_data: UnsafeCell<MaybeUninit<[u8; INLINE_STR_MAX]>>,
}

const _: () = assert!(std::mem::size_of::<Value>() == 8);
const _: () = assert!(std::mem::size_of::<ValueInner>() == 32);
const _: () = assert!(std::mem::align_of::<ValueInner>() == 8);
const _: () = assert!(std::mem::size_of::<*mut HeapStrBuf>() <= INLINE_STR_MAX);
const _: () = assert!(std::mem::size_of::<HeapStrBuf>() == 3 * std::mem::size_of::<usize>());
const _: () = assert!(std::mem::align_of::<HeapStrBuf>() == std::mem::align_of::<usize>());
const _: () = assert!(std::mem::size_of::<HeapStrBuf>() % std::mem::align_of::<HeapStrBuf>() == 0);
const _: () = assert!(std::mem::offset_of!(ValueInner, str_data) == 16);
const _: () = assert!(
    std::mem::offset_of!(ValueInner, str_data) % std::mem::align_of::<*mut HeapStrBuf>() == 0
);

impl fmt::Debug for ValueInner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValueInner")
            .field("rc", &self.rc.get())
            .field("rep_tag", &self.rep_tag)
            .field("str_tag", &self.str_tag.get())
            .finish()
    }
}

impl ValueInner {
    #[inline]
    fn new_lazy(rep_tag: RepTag, rep_payload: u64) -> Self {
        let flags = if rep_tag == RepTag::List {
            TIP280_CANONICAL_LIST
        } else {
            0
        };
        ValueInner {
            rc: Cell::new(1),
            rep_tag,
            str_tag: Cell::new(STR_TAG_UNINIT),
            inline_cl: Cell::new(INLINE_CL_UNKNOWN),
            tip280_flags: Cell::new(flags),
            rep_payload,
            str_data: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// Construct a `ValueInner` from valid UTF-8 `bytes` without zero-filling
    /// unused tail bytes of the 16-byte inline buffer.
    #[inline]
    fn new_with_bytes(bytes: &[u8], rep_tag: RepTag, rep_payload: u64) -> Self {
        let mut data = MaybeUninit::<[u8; INLINE_STR_MAX]>::uninit();
        let str_tag = if bytes.len() <= INLINE_STR_MAX {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    data.as_mut_ptr().cast::<u8>(),
                    bytes.len(),
                );
            }
            bytes.len() as u8
        } else {
            let h = heap_str_alloc(bytes);
            unsafe {
                std::ptr::write_unaligned(data.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
            }
            STR_TAG_HEAP
        };
        ValueInner {
            rc: Cell::new(1),
            rep_tag,
            str_tag: Cell::new(str_tag),
            inline_cl: Cell::new(INLINE_CL_UNKNOWN),
            tip280_flags: Cell::new(0),
            rep_payload,
            str_data: UnsafeCell::new(data),
        }
    }

    #[inline]
    fn new_with_str(s: &str, rep_tag: RepTag, rep_payload: u64) -> Self {
        Self::new_with_bytes(s.as_bytes(), rep_tag, rep_payload)
    }

    /// 区档新鲜串构造（归区面专用——census §1.2 分配点清单的分派体内
    /// 暂态/结果串；调用点见 [`Value::from_str_fresh`]）。>16B 先试区档
    /// bump，命中则箱置 [`REGION_PAYLOAD`] 位（判别位语义 =「本箱载荷
    /// 指向 mem_epoch 区内存」）；未命中回退堆档。≤16B 恒内联（字节
    /// 压根不进区）。默认构造 [`Self::new_with_bytes`] 保持纯堆——
    /// const pool / syms / 注册面等长寿构造零区污染风险（census R7）。
    #[inline]
    fn new_with_bytes_fresh(bytes: &[u8], rep_tag: RepTag, rep_payload: u64) -> Self {
        let mut data = MaybeUninit::<[u8; INLINE_STR_MAX]>::uninit();
        let mut flags = 0u8;
        let str_tag = if bytes.len() <= INLINE_STR_MAX {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    bytes.as_ptr(),
                    data.as_mut_ptr().cast::<u8>(),
                    bytes.len(),
                );
            }
            bytes.len() as u8
        } else if let Some(h) = region_str_alloc(bytes) {
            flags = REGION_PAYLOAD;
            unsafe {
                std::ptr::write_unaligned(data.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
            }
            STR_TAG_HEAP
        } else {
            let h = heap_str_alloc(bytes);
            unsafe {
                std::ptr::write_unaligned(data.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
            }
            STR_TAG_HEAP
        };
        ValueInner {
            rc: Cell::new(1),
            rep_tag,
            str_tag: Cell::new(str_tag),
            inline_cl: Cell::new(INLINE_CL_UNKNOWN),
            tip280_flags: Cell::new(flags),
            rep_payload,
            str_data: UnsafeCell::new(data),
        }
    }

    /// 以既有**堆**缓冲头为串面构造（区载荷提升用——`promote_region_box`
    /// 的精确堆分配拷出落点）。调用方保证 `h` 恒堆。
    #[inline]
    unsafe fn new_with_heap_buf(h: *mut HeapStrBuf) -> Self {
        let mut data = MaybeUninit::<[u8; INLINE_STR_MAX]>::uninit();
        std::ptr::write_unaligned(data.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
        ValueInner {
            rc: Cell::new(1),
            rep_tag: RepTag::None,
            str_tag: Cell::new(STR_TAG_HEAP),
            inline_cl: Cell::new(INLINE_CL_UNKNOWN),
            tip280_flags: Cell::new(0),
            rep_payload: 0,
            str_data: UnsafeCell::new(data),
        }
    }

    #[inline]
    unsafe fn heap_str_ptr(&self) -> *mut HeapStrBuf {
        std::ptr::read_unaligned(self.str_data.get().cast::<*mut HeapStrBuf>())
    }

    #[inline]
    unsafe fn set_heap_str_ptr(&self, h: *mut HeapStrBuf) {
        std::ptr::write_unaligned(self.str_data.get().cast::<*mut HeapStrBuf>(), h);
    }

    /// 视图三元组读（str_tag == [`STR_TAG_VIEW`] 前置）。
    #[inline]
    unsafe fn view_triple(&self) -> (*const FrozenStrBuf, u32, u32) {
        let v = std::ptr::read_unaligned(self.str_data.get().cast::<ViewStr>());
        (v.parent, v.off, v.len)
    }

    /// 视图三元组写（str_tag == [`STR_TAG_VIEW`] 前置）。
    #[inline]
    unsafe fn set_view_triple(&self, parent: *const FrozenStrBuf, off: u32, len: u32) {
        std::ptr::write_unaligned(
            self.str_data.get().cast::<ViewStr>(),
            ViewStr { parent, off, len },
        );
    }

    /// 视图物化（写时物化的落点）：视图字节拷出为带 growth room 的
    /// 独占堆缓冲，父 rc -1，str_tag → [`STR_TAG_HEAP`]。
    ///
    /// # Safety
    /// str_tag 必须 == [`STR_TAG_VIEW`]；本箱须独占（调用方先过
    /// `heap_make_mut` 的 COW 闸）。冷径（每箱至多一次）。
    #[cold]
    #[inline(never)]
    unsafe fn materialize_view_str(&mut self) {
        debug_assert!(self.str_tag.get() == STR_TAG_VIEW);
        let (p, off, len) = self.view_triple();
        let bytes = &frozen_as_bytes(p)[off as usize..off as usize + len as usize];
        let old_cl = self.inline_cl.get();
        let cap = bytes.len().next_power_of_two().max(32);
        let layout = heap_str_layout(cap);
        let raw = std::alloc::alloc(layout);
        if raw.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        let h = raw.cast::<HeapStrBuf>();
        std::ptr::write(
            h,
            HeapStrBuf {
                len: bytes.len(),
                cap,
                char_len: Cell::new(if old_cl != INLINE_CL_UNKNOWN {
                    old_cl as usize
                } else {
                    CHAR_LEN_UNKNOWN
                }),
            },
        );
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), heap_str_data_ptr(h), bytes.len());
        self.set_heap_str_ptr(h);
        self.str_tag.set(STR_TAG_HEAP);
        // inline_cl 复位：其缓存语义是「内联/视图字节」的 char_len——物化
        // 后走堆串头缓存（char_len 已随 old_cl 迁入 header）；残留的视图
        // 缓存会在本箱再冻结时被误读（fresh/cached 漂移——D4 自检钉形）。
        self.inline_cl.set(INLINE_CL_UNKNOWN);
        frozen_rc_dec(p);
    }

    #[inline]
    fn has_str(&self) -> bool {
        self.str_tag.get() != STR_TAG_UNINIT
    }

    #[inline]
    fn get_str_bytes(&self) -> Option<&[u8]> {
        let tag = self.str_tag.get();
        if tag <= INLINE_STR_MAX as u8 {
            Some(unsafe {
                std::slice::from_raw_parts(self.str_data.get().cast::<u8>(), tag as usize)
            })
        } else if tag == STR_TAG_HEAP {
            Some(unsafe { heap_str_as_bytes(self.heap_str_ptr()) })
        } else if tag == STR_TAG_VIEW {
            Some(unsafe { self.view_str_bytes() })
        } else {
            None
        }
    }

    /// 视图字节读（冷臂——VIEW 是少数态；热函数体内只留 tag 判别）。
    /// 字节借用自父冻结缓冲；父 rc 由本箱持有——箱存活即父存活，返回
    /// 切片的生命周期与内联/堆串同律（随 &self）。
    #[cold]
    #[inline(never)]
    unsafe fn view_str_bytes(&self) -> &[u8] {
        let (p, off, len) = self.view_triple();
        let data = frozen_as_bytes(p);
        let o = off as usize;
        let l = len as usize;
        debug_assert!(o + l <= data.len(), "视图越界（构造不变式破坏）");
        data.get_unchecked(o..o + l)
    }

    /// One-way idempotent string materialization (equivalent to OnceCell::get_or_init).
    /// Must only be called when `self.str_tag.get() == STR_TAG_UNINIT`.
    #[inline]
    unsafe fn init_str_bytes(&self, bytes: &[u8]) -> &str {
        if self.rep_tag == RepTag::List {
            let f = self.tip280_flags.get();
            if f & TIP280_CANONICAL_LIST == 0 {
                self.tip280_flags.set(f | TIP280_CANONICAL_LIST);
            }
        }
        if bytes.len() <= INLINE_STR_MAX {
            let dst = self.str_data.get().cast::<u8>();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            self.inline_cl.set(INLINE_CL_UNKNOWN);
            self.str_tag.set(bytes.len() as u8);
            core::str::from_utf8_unchecked(std::slice::from_raw_parts(dst, bytes.len()))
        } else {
            let h = heap_str_alloc(bytes);
            self.set_heap_str_ptr(h);
            self.str_tag.set(STR_TAG_HEAP);
            core::str::from_utf8_unchecked(heap_str_as_bytes(h))
        }
    }

    #[inline]
    fn invalidate_str(&mut self) {
        if self.str_tag.get() == STR_TAG_HEAP {
            unsafe { heap_str_dealloc(self.heap_str_ptr()) };
        } else if self.str_tag.get() == STR_TAG_VIEW {
            // 放弃父冻结缓冲的一处引用（子元素视图各自持引用，父串
            // 生命周期由全体引用共同钉住）。冷臂。
            unsafe { self.release_view_parent() };
        }
        self.str_tag.set(STR_TAG_UNINIT);
        self.inline_cl.set(INLINE_CL_UNKNOWN);
        let flags = self.tip280_flags.get();
        if flags != 0 {
            if flags & TIP280_HAS_CL != 0 {
                cl_map_remove(self as *const ValueInner as usize);
            }
            self.tip280_flags.set(0);
        }
    }

    /// 视图父引用释放（冷臂）。
    #[cold]
    #[inline(never)]
    unsafe fn release_view_parent(&self) {
        let (p, _, _) = self.view_triple();
        frozen_rc_dec(p);
    }

    /// 视图箱 COW 克隆（冷臂）：父 rc +1、三元组复制。
    #[cold]
    #[inline(never)]
    unsafe fn clone_view_into(&self, str_data: &mut MaybeUninit<[u8; INLINE_STR_MAX]>) {
        let (p, off, len) = self.view_triple();
        frozen_rc_inc(p);
        std::ptr::write_unaligned(
            str_data.as_mut_ptr().cast::<ViewStr>(),
            ViewStr {
                parent: p,
                off,
                len,
            },
        );
    }

    /// 视图 char_len（冷臂）：inline_cl 字节作子串缓存（<255）；全量
    /// 视图直读/写父冻结头缓存（与堆串同律）。
    #[cold]
    #[inline(never)]
    unsafe fn char_len_view(&self) -> usize {
        let cached = self.inline_cl.get();
        if cached != INLINE_CL_UNKNOWN {
            return cached as usize;
        }
        let (p, off, len) = self.view_triple();
        let data = frozen_as_bytes(p);
        let s = core::str::from_utf8_unchecked(&data[off as usize..off as usize + len as usize]);
        let full = off == 0 && len as usize == data.len();
        let n = if full {
            let cl = (*p).char_len.get();
            if cl != CHAR_LEN_UNKNOWN {
                cl
            } else {
                let n = char_len_of(s);
                (*p).char_len.set(n);
                n
            }
        } else {
            char_len_of(s)
        };
        if n < 255 {
            self.inline_cl.set(n as u8);
        }
        n
    }

    #[inline]
    fn drop_rep(&mut self) {
        unsafe {
            match self.rep_tag {
                RepTag::List => drop(Box::from_raw(self.rep_payload as *mut Vec<Value>)),
                RepTag::Dict => drop(Box::from_raw(self.rep_payload as *mut DictMap)),
                RepTag::Series => drop(Box::from_raw(self.rep_payload as *mut SeriesRep)),
                RepTag::Big => drop(Rc::from_raw(self.rep_payload as *const BigInt)),
                RepTag::Concat => drop(Rc::from_raw(self.rep_payload as *const ConcatRep)),
                RepTag::HostStr => {
                    crate::host_string::with_backing(|b| b.release(self.rep_payload as u32));
                }
                RepTag::Bytes | RepTag::RawStr => {
                    drop(Box::from_raw(self.rep_payload as *mut Vec<u8>))
                }
                RepTag::PathNorm => drop(Box::from_raw(self.rep_payload as *mut String)),
                RepTag::None | RepTag::Int | RepTag::Float | RepTag::Bool => {}
            }
        }
        self.rep_tag = RepTag::None;
        self.rep_payload = 0;
    }

    /// 区箱回收臂（`drop_last_owner` / `promote_region_box` 共用）：
    /// rep 载荷照常 drop（恒堆——归区构造只产 `RepTag::None`；直改 rep
    /// 的 `mark_path_with_norm` 装堆 `String`），串面跳过 free（区内存
    /// 随整区回卷消亡——`invalidate_str` 的 `heap_str_dealloc` 对区指针
    /// 是灾难）。TIP280 cl 表按箱地址键——HAS_CL 时照常摘除（箱体复用
    /// 后地址可能撞旧键，R2 纪律）。
    #[inline]
    unsafe fn drop_rep_keep_str(&mut self) {
        match self.rep_tag {
            RepTag::List => drop(Box::from_raw(self.rep_payload as *mut Vec<Value>)),
            RepTag::Dict => drop(Box::from_raw(self.rep_payload as *mut DictMap)),
            RepTag::Series => drop(Box::from_raw(self.rep_payload as *mut SeriesRep)),
            RepTag::Big => drop(Rc::from_raw(self.rep_payload as *const BigInt)),
            RepTag::Concat => drop(Rc::from_raw(self.rep_payload as *const ConcatRep)),
            RepTag::HostStr => {
                crate::host_string::with_backing(|b| b.release(self.rep_payload as u32));
            }
            RepTag::Bytes | RepTag::RawStr => drop(Box::from_raw(self.rep_payload as *mut Vec<u8>)),
            RepTag::PathNorm => drop(Box::from_raw(self.rep_payload as *mut String)),
            RepTag::None | RepTag::Int | RepTag::Float | RepTag::Bool => {}
        }
        self.rep_tag = RepTag::None;
        self.rep_payload = 0;
        // 区指针不再可解引用：串面置 UNINIT（箱体入 FREELIST 后由
        // VPtr::new 整体覆写，此处仅为防御性中和）。
        self.str_tag.set(STR_TAG_UNINIT);
        let flags = self.tip280_flags.get();
        if flags & TIP280_HAS_CL != 0 {
            cl_map_remove(self as *const ValueInner as usize);
        }
        self.tip280_flags.set(0);
    }

    #[inline]
    fn set_rep(&mut self, tag: RepTag, payload: u64) {
        self.drop_rep();
        self.rep_tag = tag;
        self.rep_payload = payload;
    }

    #[inline]
    unsafe fn list_ref(&self) -> &[Value] {
        &*(self.rep_payload as *const Vec<Value>)
    }

    #[inline]
    unsafe fn list_mut(&mut self) -> &mut Vec<Value> {
        &mut *(self.rep_payload as *mut Vec<Value>)
    }

    #[inline]
    unsafe fn dict_ref(&self) -> &DictMap {
        &*(self.rep_payload as *const DictMap)
    }

    #[inline]
    unsafe fn dict_mut(&mut self) -> &mut DictMap {
        &mut *(self.rep_payload as *mut DictMap)
    }

    #[inline]
    unsafe fn series_ref(&self) -> &SeriesRep {
        &*(self.rep_payload as *const SeriesRep)
    }

    #[inline]
    unsafe fn big_ref(&self) -> &BigInt {
        &*(self.rep_payload as *const BigInt)
    }

    #[inline]
    unsafe fn concat_ref(&self) -> &ConcatRep {
        &*(self.rep_payload as *const ConcatRep)
    }
}

impl Drop for ValueInner {
    fn drop(&mut self) {
        self.invalidate_str();
        self.drop_rep();
    }
}

/// 字节拼接的单段追加：byte-array 取原始字节，普通值取串表示字节
/// （整数先按十进制渲染——与 concat_values 的快路径同口径）。
fn push_value_raw_bytes(out: &mut Vec<u8>, v: &Value) {
    if v.is_imm() {
        let mut buf = [MaybeUninit::<u8>::uninit(); 20];
        out.extend_from_slice(format_int_into(v.imm(), &mut buf));
    } else if let Some(b) = v.bytes_rep() {
        out.extend_from_slice(b);
    } else {
        out.extend_from_slice(v.as_str().as_bytes());
    }
}

impl Clone for ValueInner {
    fn clone(&self) -> Self {
        let str_tag = self.str_tag.get();
        let mut str_data = MaybeUninit::<[u8; INLINE_STR_MAX]>::uninit();
        let inline_cl = self.inline_cl.get();
        if str_tag <= INLINE_STR_MAX as u8 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.str_data.get().cast::<u8>(),
                    str_data.as_mut_ptr().cast::<u8>(),
                    str_tag as usize,
                );
            }
        } else if str_tag == STR_TAG_HEAP {
            unsafe {
                let h = heap_str_clone(self.heap_str_ptr());
                std::ptr::write_unaligned(str_data.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
            }
        } else if str_tag == STR_TAG_VIEW {
            // COW 深拷贝的视图臂：父 rc +1、三元组原样复制（字节共享
            // ——与堆串臂的字节拷贝不同，这正是视图的收益本体）。冷臂。
            unsafe { self.clone_view_into(&mut str_data) };
        }
        let rep_payload = unsafe {
            match self.rep_tag {
                RepTag::None | RepTag::Int | RepTag::Float | RepTag::Bool => self.rep_payload,
                RepTag::List => Box::into_raw(Box::new(self.list_ref().to_vec())) as u64,
                RepTag::Dict => Box::into_raw(Box::new(self.dict_ref().clone())) as u64,
                RepTag::Series => Box::into_raw(Box::new(*self.series_ref())) as u64,
                RepTag::Big => {
                    Rc::increment_strong_count(self.rep_payload as *const BigInt);
                    self.rep_payload
                }
                RepTag::Concat => {
                    Rc::increment_strong_count(self.rep_payload as *const ConcatRep);
                    self.rep_payload
                }
                RepTag::HostStr => {
                    crate::host_string::with_backing(|b| b.acquire(self.rep_payload as u32));
                    self.rep_payload
                }
                RepTag::Bytes | RepTag::RawStr => {
                    let v = &*(self.rep_payload as *const Vec<u8>);
                    Box::into_raw(Box::new(v.clone())) as u64
                }
                RepTag::PathNorm => {
                    let v = &*(self.rep_payload as *const String);
                    Box::into_raw(Box::new(v.clone())) as u64
                }
            }
        };
        ValueInner {
            rc: Cell::new(1),
            rep_tag: self.rep_tag,
            str_tag: Cell::new(str_tag),
            inline_cl: Cell::new(inline_cl),
            tip280_flags: Cell::new(self.tip280_flags.get() & TIP280_CANONICAL_LIST),
            rep_payload,
            str_data: UnsafeCell::new(str_data),
        }
    }
}

// ── the recycled reference-counted box ────────────────────────

/// Recycled-box reference-counted pointer to a [`ValueInner`] — a
/// hand-rolled `Rc` whose dead boxes go to a thread-local free list
/// instead of the allocator (jimtcl's free-list pointers).  The pointer
/// is the SAME 8 bytes an `Rc` was, so [`Value`]'s layout is unchanged;
/// `clone`/`drop` reproduce the `Rc` semantics exactly, and `Deref`
/// keeps every accessor working
/// unchanged.  Deliberately `!Send`/`!Sync` (as `Rc` was): a value never
/// crosses threads.
struct VPtr(NonNull<ValueInner>);

/// Recycled-box cap.  Beyond this the box is genuinely freed; 8192
/// boxes ≈ 0.6MB of hot ValueInner memory on native.  On wasm32 linear
/// memory never shrinks and cross-type pinning keeps recycled boxes out
/// of dlmalloc, so tighten to 2048 (~88KiB including pointer table).
#[cfg(target_arch = "wasm32")]
const FREELIST_CAP: usize = 2048;
#[cfg(not(target_arch = "wasm32"))]
const FREELIST_CAP: usize = 8192;

struct FreeList(std::cell::RefCell<Vec<NonNull<ValueInner>>>);

impl Drop for FreeList {
    /// Thread exit: the recycled boxes are bare allocations (their payloads
    /// were already dropped on recycle).  Returning them to the allocator
    /// avoids leaking up to FREELIST_CAP boxes per thread.
    fn drop(&mut self) {
        for p in self.0.borrow_mut().drain(..) {
            unsafe {
                std::alloc::dealloc(
                    p.as_ptr().cast::<u8>(),
                    std::alloc::Layout::new::<ValueInner>(),
                );
            }
        }
    }
}

thread_local! {
    static FREELIST: FreeList = const { FreeList(std::cell::RefCell::new(Vec::new())) };
}

impl VPtr {
    fn new(inner: ValueInner) -> VPtr {
        let recycled = FREELIST.try_with(|fl| fl.0.borrow_mut().pop());
        match recycled {
            Ok(Some(ptr)) => {
                // The box's payload was dropped when it was recycled; the
                // memory itself is still a live allocation.
                unsafe { std::ptr::write(ptr.as_ptr(), inner) };
                VPtr(ptr)
            }
            // SAFETY: Box::into_raw always yields a non-null heap pointer;
            // freed via Box::from_raw or recycled via FREELIST on refcount 0.
            _ => VPtr(unsafe { NonNull::new_unchecked(Box::into_raw(Box::new(inner))) }),
        }
    }
}

impl Clone for VPtr {
    fn clone(&self) -> Self {
        unsafe {
            let p = self.0.as_ptr();
            let n = (*p).rc.get();
            if n != RC_IMMORTAL {
                (*p).rc.set(n + 1);
            }
        }
        VPtr(self.0)
    }
}

impl Drop for VPtr {
    fn drop(&mut self) {
        unsafe {
            let p = self.0.as_ptr();
            let n = (*p).rc.get();
            if n == RC_IMMORTAL {
                return;
            }
            if n > 1 {
                (*p).rc.set(n - 1);
                return;
            }
            // Last owner: free the payload (string buffer, list/dict
            // vecs), then recycle the box itself.
            std::ptr::drop_in_place(p);
            let pushed = FREELIST.try_with(|fl| {
                let mut fl = fl.0.borrow_mut();
                if fl.len() < FREELIST_CAP {
                    fl.push(self.0);
                    true
                } else {
                    false
                }
            });
            if pushed != Ok(true) {
                std::alloc::dealloc(p.cast::<u8>(), std::alloc::Layout::new::<ValueInner>());
            }
        }
    }
}

impl Deref for VPtr {
    type Target = ValueInner;
    fn deref(&self) -> &ValueInner {
        unsafe { self.0.as_ref() }
    }
}

impl fmt::Debug for VPtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (**self).fmt(f)
    }
}

/// A Tcl value - "everything is a string"
///
/// Cloning a `Value` is **O(1)** — for the common case it is not even
/// a refcount: the word is a tagged repr, low bit set = an **immediate
/// integer** (`i63`, `[-2^62, 2^62)` — clone is a copy, drop is
/// nothing, as_int is an untag, from_int never allocates; the
/// full-i64 extremes fall back to a heap box with the Int rep).  Low
/// bit clear = a heap box (recycled `VPtr`), refcounted with COW.
///
/// The one interior transition is *materialization*: an immediate
/// whose string is first demanded upgrades itself to a heap box
/// through the `Cell` and returns the borrow into that box — one-way
/// and idempotent, so a `&str` from `as_str` stays valid for `&self`'s
/// lifetime (clones bump the box's count; every other `&self` method
/// is read-only).  `PhantomData<*mut _>` keeps `Value` !Send/!Sync,
/// the same auto-trait surface `Rc` had.
pub struct Value {
    bits: Cell<u64>,
    _not_send: PhantomData<*mut ValueInner>,
}

impl Value {
    /// The unset-slot sentinel: bits == 0 is unreachable for valid values
    /// (immediates have bit0 set; heap pointers are non-null), giving
    /// `slots: Vec<Value>` an 8-byte element with an in-band "unset"
    /// state — half the memory traffic of `Vec<Option<Value>>`.
    ///
    /// A constructor fn rather than a `const` on purpose: `Value` wraps a
    /// `Cell`, so an interior-mutable `const UNSET` would read as shared
    /// mutable state.  It never is — a const inlines a fresh copy per use
    /// and `Value` is !Send/!Sync — and the fn makes that fresh-copy-per-use
    /// semantics explicit (there is no canonical UNSET instance to mutate).
    #[inline]
    #[must_use]
    pub const fn unset() -> Value {
        Value {
            bits: Cell::new(0),
            _not_send: PhantomData,
        }
    }

    #[inline]
    pub fn is_unset(&self) -> bool {
        self.bits.get() == 0
    }

    /// path 内部表示位（见 [`PATH_REP_FLAG`]）——只对堆值有意义；
    /// immediate 值恒无 path 表示。
    #[inline]
    pub fn has_path_rep(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let p = self.heap_ptr();
        unsafe { (*p).tip280_flags.get() & PATH_REP_FLAG != 0 }
    }

    /// 置 path 内部表示位（共享堆盒就地置位——Tcl 的对象级转换对一切
    /// 持有者同见）。
    #[inline]
    pub fn mark_path_rep(&self) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            let f = (*p).tip280_flags.get();
            (*p).tip280_flags.set(f | PATH_REP_FLAG);
        }
    }

    /// path 表示 + **norm 形**（`file normalize $x` 对实参对象的就地
    /// 转换：对象持归一串，可见 string 不变——oracle rep2 钉形；
    /// `file join` 头词由此用 norm）。共享堆盒就地写 rep 槽（单线程
    /// 解释器；str_tag/str_data 同款内变风格）。
    pub fn mark_path_with_norm(&self, norm: &str) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            let f = (*p).tip280_flags.get();
            (*p).tip280_flags.set(f | PATH_REP_FLAG);
            if (*p).rep_tag == RepTag::None {
                (*p).rep_tag = RepTag::PathNorm;
                (*p).rep_payload = Box::into_raw(Box::new(norm.to_string())) as u64;
            } else if (*p).rep_tag == RepTag::PathNorm {
                let s = &mut *((*p).rep_payload as *mut String);
                *s = norm.to_string();
            }
        }
    }

    /// path 表示的 norm 形（无 path 表示或未持 norm = None）。
    #[inline]
    pub fn path_norm(&self) -> Option<String> {
        if self.is_imm() || self.is_unset() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::PathNorm {
            unsafe { Some((&*(inner.rep_payload as *const String)).clone()) }
        } else {
            None
        }
    }

    /// Address of the heap box for this value (Tcl_Obj* shape for
    /// `::tcl::unsupported::representation`); immediate values fall back
    /// to the wrapper's own address.
    pub fn obj_pointer_addr(&self) -> usize {
        if self.is_imm() || self.is_unset() {
            self as *const _ as usize
        } else {
            self.heap_ptr() as usize
        }
    }

    /// Current reference count of the value's shared box (Tcl's
    /// Tcl_Obj refCount view).  Immediate values are singletons.
    pub fn ref_count(&self) -> i64 {
        if self.is_imm() || self.is_unset() {
            return 1;
        }
        unsafe {
            let n = (*self.heap_ptr()).rc.get();
            if n == RC_IMMORTAL {
                2
            } else {
                n as i64
            }
        }
    }

    #[inline]
    pub fn is_imm(&self) -> bool {
        self.bits.get() & 1 == 1
    }
    #[inline]
    pub fn imm(&self) -> i64 {
        (self.bits.get() as i64) >> 1
    }
    #[inline]
    pub fn from_imm(n: i64) -> Value {
        Value::with_bits(((n as u64) << 1) | 1)
    }
    #[inline]
    pub(crate) fn set_imm(&self, n: i64) {
        self.bits.set(((n as u64) << 1) | 1);
    }
    /// 键零拷贝快径（perf2 批）：立即数直读；堆箱 Int rep 同值（δ 单枚举
    /// 布局下 rep_payload 即 i64）。
    #[inline]
    pub(crate) fn as_imm_i64(&self) -> Option<i64> {
        if self.is_imm() {
            return Some(self.imm());
        }
        if !self.is_unset() {
            let inner = unsafe { self.heap_inner() };
            if inner.rep_tag == RepTag::Int {
                return Some(inner.rep_payload as i64);
            }
        }
        None
    }
    /// 帧槽 incr 快径：已 imm 且幅度安全 → 就地写回；堆箱 Int rep
    /// （字面量 shimmer/incr 产物）→ 槽换立即数（替换句柄，正确释放/减计
    /// 旧箱引用——共享时为 COW 语义，其他持有者不受影响）。这样
    /// `set i 0; for ... {incr i}` 在首轮转换后每轮走 imm 槽快径
    ///（与撤 PushInt 前等价）。
    #[inline]
    pub(crate) fn try_set_imm_i64(&mut self, n: i64) -> bool {
        if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&n) {
            if self.is_imm() {
                self.set_imm(n);
                return true;
            }
            if !self.is_unset() {
                let inner = unsafe { self.heap_inner() };
                if inner.rep_tag == RepTag::Int {
                    *self = Value::from_imm(n);
                    return true;
                }
            }
        }
        false
    }
    /// 已物化字符串快读（str_tag 命中直返字节；未物化回落全路径物化）。
    pub(crate) fn as_materialized_str(&self) -> &str {
        #[cold]
        #[inline(never)]
        fn fallback(v: &Value) -> &str {
            v.as_str()
        }
        debug_assert!(!self.is_imm() && !self.is_unset());
        let inner = unsafe { self.heap_inner() };
        match inner.get_str_bytes() {
            Some(b) => unsafe { core::str::from_utf8_unchecked(b) },
            None => fallback(self),
        }
    }
    /// # Safety
    /// `bits` must be a heap repr (low bit clear) from a live box.
    #[inline]
    unsafe fn heap_inner(&self) -> &ValueInner {
        &*(self.bits.get() as *const ValueInner)
    }
    #[inline]
    fn heap_ptr(&self) -> *mut ValueInner {
        self.bits.get() as *mut ValueInner
    }
    #[inline]
    fn with_bits(bits: u64) -> Value {
        Value {
            bits: Cell::new(bits),
            _not_send: PhantomData,
        }
    }
    /// The heap COW path shared by the mutators: deep-copy when shared.
    ///
    /// 区批（mem_epoch）：本入口是**全部变异面的收口**——区缓冲不可变
    /// （精确窗，append 面无 realloc 空间），进本函数的区箱先提升换堆
    /// 档（幂等，一次位测），此后 append/realloc/set_rep 全在堆上。
    #[inline]
    fn heap_make_mut(&mut self) -> &mut ValueInner {
        if self.is_region_payload() {
            unsafe { self.promote_region_box() };
        }
        let p = self.heap_ptr();
        unsafe {
            let n = (*p).rc.get();
            if n > 1 {
                let cloned = (*p).clone(); // payload deep-copy, rc starts at 1
                let fresh = core::mem::ManuallyDrop::new(VPtr::new(cloned));
                let new_bits = fresh.0.as_ptr();
                if n != RC_IMMORTAL {
                    (*p).rc.set(n - 1);
                }
                self.bits.set(new_bits as u64);
                &mut *new_bits
            } else {
                &mut *p
            }
        }
    }
    /// Take ownership of a freshly built heap box as a heap `Value`.
    #[inline]
    fn from_vptr(v: VPtr) -> Value {
        let v = core::mem::ManuallyDrop::new(v);
        Value::with_bits(v.0.as_ptr() as u64)
    }
    /// A heap `Value` sharing `other`'s box (refcount bump).
    #[inline]
    fn from_heap_clone(other: &VPtr) -> Value {
        unsafe {
            let p = other.0.as_ptr();
            let n = (*p).rc.get();
            if n != RC_IMMORTAL {
                (*p).rc.set(n + 1);
            }
        }
        Value::with_bits(other.0.as_ptr() as u64)
    }
}

impl Clone for Value {
    #[inline]
    fn clone(&self) -> Self {
        let bits = self.bits.get();
        if bits & 1 == 1 || bits == 0 {
            return Value::with_bits(bits);
        }
        unsafe {
            let p = bits as *mut ValueInner;
            let n = (*p).rc.get();
            if n != RC_IMMORTAL {
                (*p).rc.set(n + 1);
            }
        }
        Value::with_bits(bits)
    }
}

impl Drop for Value {
    #[inline]
    fn drop(&mut self) {
        let bits = self.bits.get();
        if bits & 1 == 1 || bits == 0 {
            return;
        }
        unsafe {
            let p = bits as *mut ValueInner;
            let n = (*p).rc.get();
            if n == RC_IMMORTAL {
                return;
            }
            if n > 1 {
                (*p).rc.set(n - 1);
                return;
            }
        }
        self.drop_last_owner();
    }
}

impl Value {
    /// The last-owner arm of [`Drop`], outlined: free the payload (string
    /// buffer, list/dict vecs), then recycle the box itself.
    ///
    /// Teardown recurses natively while the nesting is shallow — that is
    /// the fast path for the usual wide lists and costs no extra memory —
    /// and switches to the iterative form ([`dismantle`]) past
    /// [`DROP_RECURSION_LIMIT`] levels: the recursive glue nests once per
    /// level, and 160,000 levels of `set l [list $l]` followed by
    /// `unset l` ran the native stack out (tclsh frees a million).
    #[inline(never)]
    fn drop_last_owner(&mut self) {
        let bits = self.bits.get();
        if bits & 1 == 1 || bits == 0 {
            // Defensive: only reached with a heap box (the inline tier
            // returns first); kept so the outlined arm is self-contained.
            return;
        }
        unsafe {
            let p = bits as *mut ValueInner;
            // `try_with`: at thread exit the counter is gone, and nothing
            // may recurse then either.
            let deep = DROP_DEPTH
                .try_with(|d| {
                    let depth = d.get();
                    if depth >= DROP_RECURSION_LIMIT {
                        true
                    } else {
                        d.set(depth + 1);
                        false
                    }
                })
                .unwrap_or(true);
            if !deep {
                if (*p).tip280_flags.get() & REGION_PAYLOAD != 0 {
                    // 区载荷：串面不 free（区内存随整区回卷消亡——
                    // invalidate_str 的 heap_str_dealloc 对区指针是灾难）；
                    // rep 面/箱体照常（I1 箱恒堆，地址可复用——LINE_CL
                    // 摘除走 drop_rep_keep_str）。
                    (*p).drop_rep_keep_str();
                    let _ = DROP_DEPTH.try_with(|d| d.set(d.get() - 1));
                    recycle(p);
                    return;
                }
                std::ptr::drop_in_place(p);
                let _ = DROP_DEPTH.try_with(|d| d.set(d.get() - 1));
                recycle(p);
                return;
            }
            let mut work: Vec<Value> = Vec::new();
            dismantle(p, &mut work);
            while let Some(child) = work.pop() {
                // Neutralize the handle first: its box is about to be
                // recycled, and the handle's own Drop must not touch it.
                let cb = child.bits.replace(0);
                if cb & 1 == 1 || cb == 0 {
                    continue;
                }
                let q = cb as *mut ValueInner;
                let n = (*q).rc.get();
                if n == RC_IMMORTAL {
                    continue;
                }
                if n > 1 {
                    (*q).rc.set(n - 1);
                    continue;
                }
                dismantle(q, &mut work);
            }
        }
    }
}

thread_local! {
    /// Native depth of the recursive teardown in progress on this thread.
    static DROP_DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Native recursion allowed during teardown before the children start
/// going to the work vector (see [`Value::drop_last_owner`]).
const DROP_RECURSION_LIMIT: usize = 64;

/// Return a dead box whose payload is already dropped to the free list,
/// or to the allocator when the list is full (or already torn down at
/// thread exit).
unsafe fn recycle(p: *mut ValueInner) {
    let pushed = FREELIST.try_with(|fl| {
        let mut fl = fl.0.borrow_mut();
        if fl.len() < FREELIST_CAP {
            fl.push(NonNull::new_unchecked(p));
            true
        } else {
            false
        }
    });
    if pushed != Ok(true) {
        // Freelist full — or already torn down at thread exit
        // (try_with fails there): free the BOX for real. The payload was
        // already dropped above, so this must be a bare dealloc —
        // `drop(Box::from_raw(p))` would run drop_in_place a SECOND time
        // (the double-free the gen_dict corpus once caught at the
        // freelist-cap threshold).
        std::alloc::dealloc(p.cast::<u8>(), std::alloc::Layout::new::<ValueInner>());
    }
}

/// The last owner of the box at `p` lets go, without recursing: move the
/// box's list elements and dict values to `work` (the caller then gives
/// each of them the same treatment), drop what is left of the payload,
/// and recycle the box.
///
/// # Safety
/// `p` is a live box whose refcount is 1; nobody else holds it.
unsafe fn dismantle(p: *mut ValueInner, work: &mut Vec<Value>) {
    match (*p).rep_tag {
        RepTag::List => work.append(&mut std::mem::take((*p).list_mut())),
        RepTag::Dict => match std::mem::take((*p).dict_mut()) {
            DictMap::Ordered(m) => work.extend(m.into_iter().map(|(_, v)| v)),
            DictMap::Unordered(m) => work.extend(m.into_iter().map(|(_, v)| v)),
        },
        _ => {}
    }
    if (*p).tip280_flags.get() & REGION_PAYLOAD != 0 {
        // 区载荷（深拆臂）：串面不 free（随整区回卷消亡），rep/箱体照常。
        (*p).drop_rep_keep_str();
    } else {
        std::ptr::drop_in_place(p);
    }
    recycle(p);
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_imm() {
            return write!(f, "Value(imm {})", self.imm());
        }
        f.debug_struct("Value").finish_non_exhaustive()
    }
}

// ── Cached singletons ──────────────────────────────────────────
//
// The VM's hottest paths (`PushEmpty`, `PushBool`) create the same values
// millions of times.  By caching them as thread-local `Rc` singletons we
// eliminate per-use `Rc::new` + `OnceCell::from` overhead — `Value::clone()`
// becomes a simple reference-count increment.

thread_local! {
    static CACHED_EMPTY: VPtr = VPtr::new(ValueInner::new_with_str("", RepTag::None, 0));

    static CACHED_BOOL_TRUE: VPtr = VPtr::new(ValueInner::new_with_str("1", RepTag::Bool, 1));

    static CACHED_BOOL_FALSE: VPtr = VPtr::new(ValueInner::new_with_str("0", RepTag::Bool, 0));
}

/// 空值共享单例的箱指针（[`Value::empty()`] / PushEmpty 恒共享此箱）。
/// oracle 侧每个空串字面量是**独立对象**（无全局空单例）——rtcl 单例
/// 是实现快径，落 rep 类内部表示即永久污染进程内全部空值（未解析的
/// "" 误报 list 型，oracle 报 pure string）。install_list_rep 借此跳过。
fn cached_empty_bits() -> u64 {
    CACHED_EMPTY.with(|c| c.0.as_ptr() as u64)
}

impl Default for Value {
    fn default() -> Self {
        Self::empty()
    }
}

impl Value {
    /// Create an empty value
    pub fn empty() -> Self {
        CACHED_EMPTY.with(Value::from_heap_clone)
    }

    /// Create a value from a string
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        Value::from_vptr(VPtr::new(ValueInner::new_with_str(s, RepTag::None, 0)))
    }

    /// 区档新鲜串构造（mem_epoch 窄区首期形——census §1.2 归区面）。
    /// 语义与 [`Self::from_str`] 逐字节一致（行为面零变化）；差别仅在
    /// 分配层：>16B 新鲜字节缓冲落 mem_epoch 区 bump（结果在分派漏斗
    /// `funnel_settle` 的 Ok 臂提升回堆）。仅用于**分派体内**的新鲜
    /// 暂态/结果串（生命周期 ≤ 当轮分派 + 漏斗提升点）；长寿构造
    /// （const pool / syms / 注册面 / 缓存单例）必须走 [`Self::from_str`]
    /// ——census R7（新代码把区档串塞进池 = 最可能的静默错误）。
    #[inline]
    pub fn from_str_fresh(s: &str) -> Self {
        Value::from_vptr(VPtr::new(ValueInner::new_with_bytes_fresh(
            s.as_bytes(),
            RepTag::None,
            0,
        )))
    }

    /// 区档新鲜串构造（`String` 拥有形——同 [`Self::from_str_fresh`]）。
    #[inline]
    pub fn from_string_fresh(s: String) -> Self {
        Value::from_str_fresh(&s)
    }

    /// ownership 位判别（census §5.1 方案③）：本箱载荷是否指向
    /// mem_epoch 区内存。imm/unset 恒否；1 字节测。
    #[inline]
    pub(crate) fn is_region_payload(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        unsafe { self.heap_inner().tip280_flags.get() & REGION_PAYLOAD != 0 }
    }

    /// 区载荷提升（copy-out，幂等）：>16B 区缓冲 → 精确堆分配 + 字节
    /// 拷贝 + 句柄换位。imm / ≤16B 内联 / 视图 / 堆形态零成本穿透（一
    /// 次位测）。提升咽喉（census §4.1 六族）共用本入口：结果漏斗
    /// （`region::funnel_settle` Ok 臂）、变量写守卫族、容器插入族、
    /// 键收编、level0、coro park。
    ///
    /// 语义：本句柄换指到新堆箱；旧区箱若仍被其他句柄共享（区内共享
    /// ——I2 照常记账），其字节随出生区回卷消亡，那些句柄必须同样经
    /// 提升咽喉消费（区箱不得跨区存活——不变式）。
    #[inline]
    pub(crate) fn promote_if_region(&mut self) {
        if self.is_region_payload() {
            unsafe { self.promote_region_box() };
        }
    }

    /// 区箱提升的冷径本体：`#[cold]`/`#[inline(never)]`——提升咽喉的
    /// 热路径只留一次位测。
    #[cold]
    #[inline(never)]
    unsafe fn promote_region_box(&mut self) {
        let p = self.heap_ptr();
        let h = (*p).heap_str_ptr();
        let bytes = heap_str_as_bytes(h);
        debug_assert!(
            crate::region::region_ptr_live(bytes.as_ptr(), bytes.len()),
            "REGION_PAYLOAD 位 1 但指针不在活区窗口（判别位/区间交叉验证失败）"
        );
        debug_assert!(
            (*p).str_tag.get() == STR_TAG_HEAP,
            "区载荷位只在 STR_TAG_HEAP 箱上置位"
        );
        // 精确堆分配拷出（借用在此结束），char_len 缓存随迁（D4）。
        // 行为位随迁（区批行为面零变化的关键）：string-type / no-str-rep
        // / path / TIP280 位全部带上（仅清 REGION_PAYLOAD 位）；PathNorm
        // rep（mark_path_with_norm 直改面——堆 String）整体迁入新箱，
        // 旧箱 rep 置 None 防双 drop。
        let flags = (*p).tip280_flags.get() & !REGION_PAYLOAD;
        let mut path_norm_payload: u64 = 0;
        if (*p).rep_tag == RepTag::PathNorm {
            path_norm_payload = (*p).rep_payload;
            (*p).rep_tag = RepTag::None;
            (*p).rep_payload = 0;
        }
        let fresh = heap_str_alloc(bytes);
        (*fresh).char_len.set((*h).char_len.get());
        let mut inner = ValueInner::new_with_heap_buf(fresh);
        if path_norm_payload != 0 {
            inner.rep_tag = RepTag::PathNorm;
            inner.rep_payload = path_norm_payload;
        }
        inner.tip280_flags.set(flags);
        let v = Value::from_vptr(VPtr::new(inner));
        let new_bits = {
            let m = core::mem::ManuallyDrop::new(v);
            m.bits.get()
        };
        // 旧箱照常记账（I2 区箱 rc 照常）：rc>1 = 区内共享——减计留箱
        // （其余句柄随区消亡，须经咽喉消费）；rc==1 = 最后句柄——箱体
        // 照常回收（I1 箱恒堆），仅跳过串面 free（drop_rep_keep_str）。
        let n = (*p).rc.get();
        if n > 1 {
            (*p).rc.set(n - 1);
        } else {
            (*p).drop_rep_keep_str();
            recycle(p);
        }
        self.bits.set(new_bits);
    }

    /// Create a value from an owned string
    #[allow(clippy::should_implement_trait)]
    pub fn from_string(s: String) -> Self {
        Value::from_str(&s)
    }

    /// 从**原始字节**建值（Tcl_Obj 的 byte-array rep 对位）。
    ///
    /// 字符串表示 = 逐字节 Latin-1 出字（每字节 b → 字符 U+00b）——
    /// 与既有「通道读入 b as char」及 Tcl 的字节数组比较语义一致；
    /// 原始字节另存于 `RepTag::Bytes`，供 `bytes_rep()` 消费（写 utf-8
    /// 通道时按原始字节校验、binary 面直取）。
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        // ByteArray 串表示 = 逐字节 Latin-1（oracle 实跑钉形 2026-12-14：
        // binary format H* 5AE080 的 string index 1 = U+00E0、index 2 =
        // U+0080——byte array 串面每字节一字；lenient 面只归
        // [`Self::from_string_bytes`]（testbytestring 同位））。
        // 纯 bytearray 位：oracle 侧 obj->bytes == NULL（representation
        // 报 no string representation；字节级读经 materialize_str_rep
        // 清位——string_rep_purity91 律），2026-12-15 钉形。
        let s: String = bytes.iter().map(|&b| b as char).collect();
        let mut v = Value::from_str(&s);
        let inner = v.heap_make_mut();
        inner.set_rep(RepTag::Bytes, Box::into_raw(Box::new(bytes)) as u64);
        v.mark_no_str_rep();
        v
    }

    /// 字节串构造（lenient 串表示版）：字节作为 **Tcl 字符串的原始
    /// UTF-8 载荷**（testbytestring 同位——tclTest.c 造的是带非法
    /// UTF-8 的字符串对象，读面走 Tcl_UtfToUniChar 宽容律：合法序列
    /// 按码点、裸尾字节 0x80-0x9F = cp1252、非法/截断字节自表；
    /// encoding-24.17 钉形 Z\xE0\x80 → Z à €）。字节级读
    /// （[`Self::bytes_rep`]）仍取原始字节——两表示并存同 oracle 的
    /// 双 rep 律。eq/utf 面同走此串形（utf.test 1.x/10.x 钉形与
    /// encoding-24.17 的宽容律同表——N3 内联解码器的 latin1 尾字节
    /// 律与此冲突，取 N2 的 cp1252 形为准）。
    pub fn from_string_bytes(bytes: Vec<u8>) -> Self {
        let s = bytes_to_tcl_string(&bytes);
        let mut v = Value::from_str(&s);
        let inner = v.heap_make_mut();
        inner.set_rep(RepTag::RawStr, Box::into_raw(Box::new(bytes)) as u64);
        v.mark_no_str_rep();
        v
    }

    /// 是否为字节数组表示（原始字节可经 [`Self::bytes_rep`] 取得）。
    #[inline]
    pub fn has_bytes_rep(&self) -> bool {
        !self.is_imm()
            && unsafe { matches!(self.heap_inner().rep_tag, RepTag::Bytes | RepTag::RawStr) }
    }

    /// 字节数组表示的原始字节；普通字符串 → None。
    pub fn bytes_rep(&self) -> Option<&[u8]> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if matches!(inner.rep_tag, RepTag::Bytes | RepTag::RawStr) {
            Some(unsafe { &*(inner.rep_payload as *const Vec<u8>) })
        } else {
            None
        }
    }

    /// Raw invalid-UTF-8 string payload (testbytestring result); pure
    /// bytearray values use their Latin-1 string representation on writes.
    pub(crate) fn raw_str_bytes(&self) -> Option<&[u8]> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::RawStr {
            Some(unsafe { &*(inner.rep_payload as *const Vec<u8>) })
        } else {
            None
        }
    }

    /// bytearray 内部表示双词（`::tcl::unsupported::representation`
    /// 渲染用——oracle twoPtrValue 形 `internal representation
    /// 0xP1:0xP2`：词 1 = 字节载荷盒指针，词 2 = 值箱指针；指针值
    /// 非确定，套件/探针按子串或词形为门）。非 Bytes 值 → (0, 0)。
    pub(crate) fn bytes_rep_words(&self) -> (u64, u64) {
        if self.is_imm() || self.is_unset() {
            return (0, 0);
        }
        let inner = unsafe { self.heap_inner() };
        if matches!(inner.rep_tag, RepTag::Bytes | RepTag::RawStr) {
            (inner.rep_payload, self.bits.get())
        } else {
            (0, 0)
        }
    }

    /// Concatenate a slice of values directly into a Delta-32 `Value` without
    /// intermediate `String` allocations or immediate-integer heap upgrades.
    ///
    /// - 0 parts → cached empty value (0 allocs)
    /// - 2 parts (dominant `v$i` / `k$i` interpolation shape) → single-pass
    ///   exact-size write into inline `str_data` (≤16B) or exact `HeapStrBuf`
    /// - N parts → inline assembly into `MaybeUninit<[u8; 16]>`, spilling to
    ///   `HeapStrBuf` only when total bytes exceed 16.
    pub fn concat_values(parts: &[Value]) -> Self {
        // 字节面（Tcl_ConcatObj）：任一部分是 byte-array rep 时按原始
        // 字节拼接（Bytes → 原始字节；字符串 → 其 UTF-8 串表示字节），
        // 结果仍是字节数组——io-60.1 的 `ABC[testbytestring \xE2]`
        // 在拼接后保留 E2 的字节身份。
        if parts.iter().any(|v| v.has_bytes_rep()) {
            let any_raw_str = parts
                .iter()
                .any(|v| !v.is_imm() && unsafe { v.heap_inner().rep_tag == RepTag::RawStr });
            // Tcl_AppendLimitedToObj: appending bytes that start with a
            // continuation byte forces the accumulated string to its
            // Unicode rep, so each part is decoded separately instead of
            // coalescing across the boundary (`[testbytestring \xC0]` +
            // `[testbytestring \x80]` is two chars, not one NUL).
            let mut out: Vec<u8> = Vec::new();
            let mut unicode: Option<String> = None;
            for v in parts {
                let mut tmp: Vec<u8> = Vec::new();
                let pbytes: &[u8] = if let Some(b) = v.bytes_rep() {
                    b
                } else if v.is_imm() {
                    let mut buf = [MaybeUninit::<u8>::uninit(); 20];
                    tmp.extend_from_slice(format_int_into(v.imm(), &mut buf));
                    &tmp
                } else {
                    v.as_str().as_bytes()
                };
                if let Some(u) = unicode.as_mut() {
                    u.push_str(&bytes_to_tcl_string(pbytes));
                } else if !out.is_empty() && !pbytes.is_empty() && (pbytes[0] & 0xC0) == 0x80 {
                    let mut u = bytes_to_tcl_string(&out);
                    u.push_str(&bytes_to_tcl_string(pbytes));
                    unicode = Some(u);
                    out.clear();
                } else {
                    out.extend_from_slice(pbytes);
                }
            }
            if let Some(u) = unicode {
                return Value::from_str(&u);
            }
            return if any_raw_str {
                Value::from_string_bytes(out)
            } else {
                Value::from_bytes(out)
            };
        }
        match parts {
            [] => Value::empty(),
            [only] => {
                if only.is_imm() {
                    let mut int_buf = [MaybeUninit::<u8>::uninit(); 20];
                    let bytes = format_int_into(only.imm(), &mut int_buf);
                    Value::from_vptr(VPtr::new(ValueInner::new_with_bytes(
                        bytes,
                        RepTag::None,
                        0,
                    )))
                } else {
                    Value::from_str(only.as_str())
                }
            }
            [a, b] => a.concat(b),
            _ => {
                let mut inline = MaybeUninit::<[u8; INLINE_STR_MAX]>::uninit();
                let mut len = 0usize;
                let mut heap: Option<HeapStrGuard> = None;
                for v in parts {
                    let mut int_buf = [MaybeUninit::<u8>::uninit(); 20];
                    let bytes: &[u8] = if v.is_imm() {
                        format_int_into(v.imm(), &mut int_buf)
                    } else {
                        v.as_str().as_bytes()
                    };
                    if bytes.is_empty() {
                        continue;
                    }
                    if let Some(ref mut guard) = heap {
                        unsafe {
                            let s = core::str::from_utf8_unchecked(bytes);
                            guard.0 = heap_str_append(guard.0, s);
                        }
                    } else {
                        let new_len = len + bytes.len();
                        if new_len <= INLINE_STR_MAX {
                            unsafe {
                                std::ptr::copy_nonoverlapping(
                                    bytes.as_ptr(),
                                    inline.as_mut_ptr().cast::<u8>().add(len),
                                    bytes.len(),
                                );
                            }
                            len = new_len;
                        } else {
                            let cap = new_len.next_power_of_two().max(32);
                            let layout = heap_str_layout(cap);
                            unsafe {
                                let raw = std::alloc::alloc(layout);
                                if raw.is_null() {
                                    std::alloc::handle_alloc_error(layout);
                                }
                                let h = raw.cast::<HeapStrBuf>();
                                std::ptr::write(
                                    h,
                                    HeapStrBuf {
                                        len: new_len,
                                        cap,
                                        char_len: Cell::new(CHAR_LEN_UNKNOWN),
                                    },
                                );
                                let dst = heap_str_data_ptr(h);
                                if len > 0 {
                                    std::ptr::copy_nonoverlapping(
                                        inline.as_ptr().cast::<u8>(),
                                        dst,
                                        len,
                                    );
                                }
                                std::ptr::copy_nonoverlapping(
                                    bytes.as_ptr(),
                                    dst.add(len),
                                    bytes.len(),
                                );
                                heap = Some(HeapStrGuard(h));
                            }
                        }
                    }
                }
                let str_tag = if let Some(guard) = heap {
                    let h = guard.into_raw();
                    unsafe {
                        std::ptr::write_unaligned(inline.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
                    }
                    STR_TAG_HEAP
                } else {
                    len as u8
                };
                Value::from_vptr(VPtr::new(ValueInner {
                    rc: Cell::new(1),
                    rep_tag: RepTag::None,
                    str_tag: Cell::new(str_tag),
                    inline_cl: Cell::new(INLINE_CL_UNKNOWN),
                    tip280_flags: Cell::new(0),
                    rep_payload: 0,
                    str_data: UnsafeCell::new(inline),
                }))
            }
        }
    }

    /// Create a value from an integer
    pub fn from_int(n: i64) -> Self {
        if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&n) {
            return Value::from_imm(n);
        }
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::Int, n as u64)))
    }

    /// Create a value from an arbitrary-precision integer (D5).
    pub fn from_bigint(b: BigInt) -> Self {
        if let Some(n) = b.to_i64() {
            return Value::from_int(n);
        }
        let raw = Rc::into_raw(Rc::new(b)) as u64;
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::Big, raw)))
    }

    #[inline]
    pub fn as_big(&self) -> Option<&BigInt> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Big {
            Some(unsafe { inner.big_ref() })
        } else {
            None
        }
    }

    /// Create a value from a float
    pub fn from_float(n: f64) -> Self {
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::Float, n.to_bits())))
    }

    /// Create a value from a boolean
    pub fn from_bool(b: bool) -> Self {
        if b {
            CACHED_BOOL_TRUE.with(Value::from_heap_clone)
        } else {
            CACHED_BOOL_FALSE.with(Value::from_heap_clone)
        }
    }

    pub fn from_list_cached(items: Vec<Value>) -> Self {
        // mem_epoch 容器插入咽喉（census §4.1 族 3——Vec<Value> 的唯一
        // 构造收口）：长寿容器插入逐元素判别，区箱提升（幂等位测——
        // 全堆态列表零额外成本；clone 臂本就产堆箱）。
        let mut items = items;
        for v in items.iter_mut() {
            v.promote_if_region();
        }
        let raw = Box::into_raw(Box::new(items)) as u64;
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::List, raw)))
    }

    pub fn from_dict_cached(entries: DictMap) -> Self {
        // mem_epoch 容器插入咽喉（census §4.1 族 3——DictMap 的唯一构造
        // 收口）：同 from_list_cached（dict_set_nested 的递归重建也落
        // 本收口，整棵子树一次覆盖）。
        let mut entries = entries;
        match &mut entries {
            DictMap::Ordered(m) => {
                for (_, v) in m.iter_mut() {
                    v.promote_if_region();
                }
            }
            DictMap::Unordered(m) => {
                for (_, v) in m.iter_mut() {
                    v.promote_if_region();
                }
            }
        }
        let raw = Box::into_raw(Box::new(entries)) as u64;
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::Dict, raw)))
    }

    pub fn from_dict_pairs(pairs: &[(Value, Value)]) -> Self {
        let mut map = FastIndexMap::with_capacity_and_hasher(pairs.len(), FastBuild::default());
        for (k, v) in pairs {
            map.insert(k.as_str().to_string(), v.clone());
        }
        Self::from_dict_cached(DictMap::Ordered(map))
    }

    pub fn from_list(items: &[Value]) -> Self {
        Self::from_list_cached(items.to_vec())
    }

    /// Build a lazy arithmetic series (lseq's abstract representation).
    pub fn from_series(s: SeriesRep) -> Self {
        let raw = Box::into_raw(Box::new(s)) as u64;
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::Series, raw)))
    }

    /// Borrow the arithmetic-series parameters, if this value has that rep.
    pub fn series(&self) -> Option<SeriesRep> {
        if self.is_imm() || self.is_unset() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Series {
            Some(*unsafe { inner.series_ref() })
        } else {
            None
        }
    }

    /// representation 调试面：Series rep 的载荷指针位（oracle 报
    /// `internal representation 0x…:0x0` 双词形——指针值非确定，套件与
    /// 探针只取词 3 的类型词）。
    pub(crate) fn series_payload_bits(&self) -> u64 {
        if self.is_imm() || self.is_unset() {
            return 0;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Series {
            (unsafe { inner.series_ref() }) as *const SeriesRep as u64
        } else {
            0
        }
    }

    /// Build a lazy concatenation of segments.
    pub fn from_concat(segs: Vec<ListSegment>) -> Self {
        // mem_epoch 容器插入咽喉（census §4.1 族 3）：Concat rep 是 Rc
        // 共享长寿面——segment Values 逐个判别提升（linsert/lreplace 的
        // 实参 Vec 直移臂在此收口；lazy_slice_segs 臂产堆箱零成本穿透）。
        let mut segs = segs;
        for seg in segs.iter_mut() {
            if let ListSegment::Values(vs) = seg {
                for v in vs.iter_mut() {
                    v.promote_if_region();
                }
            }
        }
        let len = segs.iter().map(ListSegment::len).sum();
        let raw = Rc::into_raw(Rc::new(ConcatRep { segs, len })) as u64;
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::Concat, raw)))
    }

    /// Borrow the lazy concat representation, if present.
    pub fn concat_rep(&self) -> Option<&ConcatRep> {
        if self.is_imm() || self.is_unset() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Concat {
            Some(unsafe { inner.concat_ref() })
        } else {
            None
        }
    }

    /// Length of a lazy list view (series or concat), if this value has one.
    pub fn lazy_len(&self) -> Option<usize> {
        if let Some(s) = self.series() {
            return Some(usize::try_from(s.len.max(0)).unwrap_or(usize::MAX));
        }
        self.concat_rep().map(|c| c.len)
    }

    /// Indexed read from a lazy list view.
    pub fn lazy_get(&self, i: usize) -> Option<Value> {
        if let Some(s) = self.series() {
            let i = i as i64;
            return if i < s.len { Some(s.element(i)) } else { None };
        }
        self.concat_rep().and_then(|c| c.get(i))
    }

    /// Slice a lazy view into concat segments (`first..=last`).
    pub fn lazy_slice_segs(&self, first: usize, last: usize) -> Option<Vec<ListSegment>> {
        if let Some(s) = self.series() {
            let last = last.min(
                usize::try_from(s.len.max(0))
                    .unwrap_or(usize::MAX)
                    .saturating_sub(1),
            );
            if first > last {
                return Some(Vec::new());
            }
            return Some(vec![ListSegment::Series(
                s.slice(first as i64, last as i64),
            )]);
        }
        self.concat_rep().map(|c| c.slice(first, last).segs)
    }

    /// Reversed segments of a lazy view.
    pub fn lazy_reverse_segs(&self) -> Option<Vec<ListSegment>> {
        if let Some(s) = self.series() {
            return Some(vec![ListSegment::Series(s.reverse())]);
        }
        self.concat_rep().map(|c| c.reverse().segs)
    }

    // ── lazy-string（§6）：宿主字符串池三态 ─────────────────────

    /// JsOnly 构造（lazy-string §6）：包一个宿主字符串池句柄为值。
    ///
    /// 字节 cell 保持空——首次字节级语义才经 `as_str` choke point 物化
    /// （JsOnly → Dual）。`idx` 必须是**本调用新近取得的所有权**（backing
    /// 的 `insert`/`concat` 返回值，或显式 `acquire` 后移交）：构造以 1 池
    /// 引用起算。无背板注册时宿主侧根本拿不到 idx，此构造器不会被触达。
    pub fn from_host_str(idx: u32) -> Self {
        Value::from_vptr(VPtr::new(ValueInner::new_lazy(RepTag::HostStr, idx as u64)))
    }

    #[inline]
    pub fn host_str_handle(&self) -> Option<u32> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::HostStr {
            Some(inner.rep_payload as u32)
        } else {
            None
        }
    }

    pub fn to_host_str(&mut self) -> Option<u32> {
        if let Some(idx) = self.host_str_handle() {
            return Some(idx);
        }
        let bytes = self.as_str();
        let idx = crate::host_string::with_backing(|b| b.insert(bytes.as_bytes()))?;
        let inner = self.heap_make_mut();
        inner.set_rep(RepTag::HostStr, idx as u64);
        Some(idx)
    }

    // ── Accessors ──────────────────────────────────────────────

    pub fn as_str(&self) -> &str {
        if self.is_imm() {
            let n = self.imm();
            let mut buf = [MaybeUninit::<u8>::uninit(); 20];
            let bytes = format_int_into(n, &mut buf);
            let fresh = core::mem::ManuallyDrop::new(VPtr::new(ValueInner::new_with_bytes(
                bytes,
                RepTag::Int,
                n as u64,
            )));
            self.bits.set(fresh.0.as_ptr() as u64);
        }
        let inner = unsafe { self.heap_inner() };
        if let Some(bytes) = inner.get_str_bytes() {
            return unsafe { core::str::from_utf8_unchecked(bytes) };
        }
        unsafe {
            match inner.rep_tag {
                RepTag::List => {
                    let items = inner.list_ref();
                    materialize_below(items.iter());
                    let s = serialize_list(items);
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::Dict => {
                    let map = inner.dict_ref();
                    materialize_below(map.values());
                    let s = serialize_dict(map);
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::Int => {
                    let mut buf = [MaybeUninit::<u8>::uninit(); 20];
                    let bytes = format_int_into(inner.rep_payload as i64, &mut buf);
                    inner.init_str_bytes(bytes)
                }
                RepTag::Big => {
                    let s = inner.big_ref().to_string();
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::Float => {
                    let s = format_float(f64::from_bits(inner.rep_payload));
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::Bool => {
                    let b = inner.rep_payload != 0;
                    inner.init_str_bytes(if b { b"1" } else { b"0" })
                }
                RepTag::HostStr => {
                    let idx = inner.rep_payload as u32;
                    let bytes =
                        crate::host_string::with_backing(|b| b.to_bytes(idx)).unwrap_or_default();
                    inner.init_str_bytes(&bytes)
                }
                RepTag::Series => {
                    let items = series_values(inner.series_ref());
                    materialize_below(items.iter());
                    let s = serialize_list(&items);
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::Concat => {
                    let items = inner.concat_ref().to_values();
                    materialize_below(items.iter());
                    let s = serialize_list(&items);
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::Bytes => {
                    // 正常路径 str rep 在 from_bytes/from_string_bytes
                    // 已装；此处兜底重算（逐字节 Latin-1——byte array
                    // 串面律；lenient 面归 RawStr 的预装）。
                    let bytes = &*(inner.rep_payload as *const Vec<u8>);
                    let s: String = bytes.iter().map(|&b| b as char).collect();
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::RawStr => {
                    let bytes = &*(inner.rep_payload as *const Vec<u8>);
                    let s = bytes_to_tcl_string(bytes);
                    inner.init_str_bytes(s.as_bytes())
                }
                RepTag::None => inner.init_str_bytes(b""),
                // path 表示：字符串面 = 已物化的 string（PathNorm 只在
                // string 值上置位；norm 在 rep_payload 另存）。
                RepTag::PathNorm => inner.init_str_bytes(b""),
            }
        }
    }

    pub fn char_len(&self) -> usize {
        if self.is_imm() {
            return self.as_str().len();
        }
        if self.is_unset() {
            return 0;
        }
        let inner = unsafe { self.heap_inner() };
        let tag = inner.str_tag.get();
        if tag <= INLINE_STR_MAX as u8 {
            let cached = inner.inline_cl.get();
            if cached != INLINE_CL_UNKNOWN {
                let n = cached as usize;
                d4_selfcheck(self, n);
                return n;
            }
            let s = unsafe {
                core::str::from_utf8_unchecked(std::slice::from_raw_parts(
                    inner.str_data.get().cast::<u8>(),
                    tag as usize,
                ))
            };
            let n = char_len_of(s);
            inner.inline_cl.set(n as u8);
            d4_selfcheck(self, n);
            return n;
        }
        if tag == STR_TAG_VIEW {
            let n = unsafe { inner.char_len_view() };
            d4_selfcheck(self, n);
            return n;
        }
        if tag == STR_TAG_HEAP {
            let h = unsafe { inner.heap_str_ptr() };
            let cached = unsafe { (*h).char_len.get() };
            if cached != CHAR_LEN_UNKNOWN {
                d4_selfcheck(self, cached);
                return cached;
            }
            let s = unsafe { core::str::from_utf8_unchecked(heap_str_as_bytes(h)) };
            let n = char_len_of(s);
            unsafe { (*h).char_len.set(n) };
            d4_selfcheck(self, n);
            return n;
        }
        // Uninit: materialize first, then store in whichever tier it landed on.
        let s = self.as_str();
        let n = char_len_of(s);
        let new_tag = inner.str_tag.get();
        if new_tag <= INLINE_STR_MAX as u8 {
            inner.inline_cl.set(n as u8);
        } else if new_tag == STR_TAG_HEAP {
            unsafe { (*inner.heap_str_ptr()).char_len.set(n) };
        }
        d4_selfcheck(self, n);
        n
    }

    /// TIP #280: stable heap-box identity (`ValueInner` address) matching
    /// Tcl's `Tcl_Obj *` pointer identity; `None` for immediates/unset/immortal.
    #[inline]
    pub(crate) fn obj_id(&self) -> Option<usize> {
        if self.is_imm() || self.is_unset() {
            return None;
        }
        let p = self.heap_ptr();
        unsafe {
            if (*p).rc.get() == RC_IMMORTAL {
                None
            } else {
                Some(p as usize)
            }
        }
    }

    /// TIP #280: attach continuation-line byte offsets (`ContLineLoc`) to this
    /// value. No-op for immediates, immortals, or empty slices.
    #[inline]
    pub(crate) fn set_cl(&self, cl: Rc<[u32]>) {
        if cl.is_empty() {
            return;
        }
        let Some(id) = self.obj_id() else {
            return;
        };
        let p = id as *const ValueInner;
        unsafe {
            let f = (*p).tip280_flags.get();
            (*p).tip280_flags.set(f | TIP280_HAS_CL);
        }
        cl_map_insert(id, cl);
    }

    /// TIP #280 (`TclContinuationsGet`): fetch continuation-line offsets for
    /// this value. Fast path (99.99% of values): 1-byte flag check, no map lookup.
    #[inline]
    pub(crate) fn cl_locs(&self) -> Option<Rc<[u32]>> {
        if self.is_imm() || self.is_unset() {
            return None;
        }
        let p = self.heap_ptr();
        unsafe {
            if ((*p).tip280_flags.get() & TIP280_HAS_CL) == 0 {
                return None;
            }
        }
        cl_map_get(p as usize)
    }

    /// TIP #280 (`TclContinuationsCopy`): copy continuation-line offsets from
    /// `origin` to `self` when duplicating or rebuilding a value (e.g. `append`).
    #[inline]
    #[allow(dead_code)]
    pub(crate) fn copy_cl_from(&self, origin: &Value) {
        if let Some(cl) = origin.cl_locs() {
            self.set_cl(cl);
        }
    }

    /// TIP #280: mark/query/clear literal-argument provenance flag (`lineLAPtr`).
    #[inline]
    pub(crate) fn mark_la(&self) {
        if let Some(id) = self.obj_id() {
            let p = id as *const ValueInner;
            unsafe {
                let f = (*p).tip280_flags.get();
                (*p).tip280_flags.set(f | TIP280_HAS_LA);
            }
        }
    }

    #[inline]
    #[allow(dead_code)]
    pub(crate) fn clear_la(&self) {
        if let Some(id) = self.obj_id() {
            let p = id as *const ValueInner;
            unsafe {
                let f = (*p).tip280_flags.get();
                if f & TIP280_HAS_LA != 0 {
                    (*p).tip280_flags.set(f & !TIP280_HAS_LA);
                }
            }
        }
    }

    #[inline]
    pub(crate) fn has_la(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let p = self.heap_ptr();
        unsafe { ((*p).tip280_flags.get() & TIP280_HAS_LA) != 0 }
    }

    /// True if this value already has a materialized string representation
    /// (canonical lists built via `list` start without a string rep — Tcl
    /// `TclArgumentGet` skips pure lists / no-string-rep objects).
    #[inline]
    pub(crate) fn has_str_rep(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        unsafe { (*self.heap_ptr()).has_str() }
    }

    // ── rep 纯度面（tclStringObj.c SetStringFromAny / obj->bytes 位，
    //    string-4.16 机制族；状态语义见 REP_FLAG_* 常量注）──────────

    /// 主体已被 char 级操作转成 string 型（`tclStringType`）。
    #[inline]
    pub fn is_string_typed(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let p = self.heap_ptr();
        unsafe { ((*p).tip280_flags.get() & REP_FLAG_STRING_TYPE) != 0 }
    }

    /// 置 string 型位（共享值上直接置——Tcl 对共享 obj 的类型转换同
    /// 律，shimmer 可见于字面量常量表）。
    #[inline]
    pub fn mark_string_type(&self) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            let f = (*p).tip280_flags.get();
            if f & REP_FLAG_STRING_TYPE == 0 {
                (*p).tip280_flags.set(f | REP_FLAG_STRING_TYPE);
            }
        }
    }

    /// SetStringFromAny 对应物（tclStringObj.c Tcl_GetCharLength:381 →
    /// SetStringFromAny）：char 级操作（string index/length/range/
    /// reverse/wordend/wordstart/first/last/map/replace）把**非 string
    /// 内部表示**的整对象转成 string 型——串表示物化、旧内部表示销毁
    /// （list/dict/series/concat/int/big/float/path 载荷释放，rep_tag
    /// → None）、string 型位置位、path 位清。oracle 逐面钉形
    /// （2026-12-15，string_shimmer91）：list/dict/int/float/path →
    /// "value is a string ... string representation"；纯 bytearray
    /// （TclIsPureByteArray）例外不 shimmer；已 string 内部表示
    /// （None/HostStr）仅置型位不落地（pin4/pin5 既有律）。就地写
    /// 共享对象（oracle shimmer 对共享 obj 同律——list→string 可见于
    /// 所有持者）。
    #[inline]
    pub fn set_string_from_any(&self) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            match (*p).rep_tag {
                RepTag::None | RepTag::HostStr => self.mark_string_type(),
                // TclIsPureByteArray 例外（不 shimmer——长度走字节面）。
                RepTag::Bytes | RepTag::RawStr => {}
                _ => {
                    // 串表示物化（非串内部表示 → str_data），随后销毁
                    // 旧内部表示（drop_rep 只动 rep 载荷，不触 str_data）。
                    let _ = self.as_str();
                    (&mut *p).drop_rep();
                    let f = (*p).tip280_flags.get();
                    (*p).tip280_flags
                        .set((f & !PATH_REP_FLAG) | REP_FLAG_STRING_TYPE);
                }
            }
        }
    }

    /// 无字节表示态（oracle `obj->bytes == NULL`）。
    #[inline]
    pub fn lacks_str_rep(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let p = self.heap_ptr();
        unsafe { ((*p).tip280_flags.get() & REP_FLAG_NO_STR_REP) != 0 }
    }

    /// 以「string 型 + 无字节表示」建值（oracle 里 regexp match 变量、
    /// string map 结果的构造位：unicode 路径产出的新 obj，bytes 尚未
    /// 生成）。数据仍存 `str_data`（rtcl 的唯一字符存储），本位只登记
    /// oracle 的生命周期视图；字节级读经 [`Value::materialize_str_rep`]
    /// 清位。
    #[inline]
    pub fn new_string_no_rep(s: &str) -> Self {
        let v = Value::from_str(s);
        v.mark_string_type();
        v.mark_no_str_rep();
        v
    }

    /// 置无字节表示位（`new_string_no_rep` 的拆分形，给在既有值上打
    /// 标的调用点用）。
    #[inline]
    pub(crate) fn mark_no_str_rep(&self) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            let f = (*p).tip280_flags.get();
            if f & REP_FLAG_NO_STR_REP == 0 {
                (*p).tip280_flags.set(f | REP_FLAG_NO_STR_REP);
            }
        }
    }

    /// 字节表示落地：oracle 的字节级读（TclGetString 族——compare/
    /// equal/trim 族/case 族/encoding convertto/binary 编解码）在
    /// bytes==NULL 的 obj 上生成字节表示。由字节级命令显式调用；
    /// **不**挂在 `as_str`（char 级读——index/length/range/first/
    /// match——在 oracle 里不落地，pin4/pin5 钉形）。
    #[inline]
    pub fn materialize_str_rep(&self) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            let f = (*p).tip280_flags.get();
            if f & REP_FLAG_NO_STR_REP != 0 {
                (*p).tip280_flags.set(f & !REP_FLAG_NO_STR_REP);
            }
        }
    }

    /// tclListObj.c:2045 的 `listObj->bytes == &tclEmptyString` 对位：
    /// 未解析（rep [`RepTag::None`]）且字节表示为空串。llength 的空串
    /// 快径（oracle 2026-12-15 钉形：`llength ""` 不转 list——其他 list
    /// 族命令无此快径、照常转）。无字节表示态（bytes == NULL 位在席）
    /// 不命中——oracle 该形走 SetListFromAny（少见面，不在快径律内）。
    pub(crate) fn is_unparsed_empty_str(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag != RepTag::None {
            return false;
        }
        if inner.tip280_flags.get() & REP_FLAG_NO_STR_REP != 0 {
            return false;
        }
        matches!(inner.get_str_bytes(), Some(b) if b.is_empty())
    }

    /// 串精确空性免物化判定（比较族空操作数快径的判定位，expr-52.1
    /// 律——oracle 2026-12-15：expr eq/rel 对 canonical list 主体 × 空
    /// 串操作数不落地串表示）。Some(b) = `as_str()` 必为空/非空；
    /// None = 不能廉价判定（Series/Concat 惰性面、PathNorm 异形）——
    /// 调用方回落物化路径（行为与改前一致）。
    pub(crate) fn str_empty_nonmaterializing(&self) -> Option<bool> {
        if self.is_imm() {
            return Some(false); // imm int 渲染恒非空（"0" 起）
        }
        if self.is_unset() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if let Some(bytes) = inner.get_str_bytes() {
            return Some(bytes.is_empty());
        }
        match inner.rep_tag {
            RepTag::None => Some(true),
            RepTag::List => Some(unsafe { inner.list_ref() }.is_empty()),
            RepTag::Dict => Some(unsafe { inner.dict_ref() }.is_empty()),
            RepTag::Int | RepTag::Big | RepTag::Float => Some(false),
            RepTag::Bytes | RepTag::RawStr => {
                let b = unsafe { &*(inner.rep_payload as *const Vec<u8>) };
                Some(b.is_empty())
            }
            RepTag::HostStr => {
                crate::host_string::with_backing(|b| b.is_empty(inner.rep_payload as u32))
            }
            // Series/Concat/PathNorm：惰性/异形，物化判定归调用方回落。
            _ => None,
        }
    }

    /// True when this value is a canonical Tcl list (built from list ops,
    /// matching Tcl 9.1 `TclListObjIsCanonical`).
    #[inline]
    pub(crate) fn is_canonical_list(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let p = self.heap_ptr();
        unsafe {
            (*p).rep_tag == RepTag::List
                && (!(*p).has_str() || ((*p).tip280_flags.get() & TIP280_CANONICAL_LIST) != 0)
        }
    }

    /// If this value is a canonical list, clone its element `Value` handles
    /// directly without stringification (preserves element `ValueInner`
    /// identities, `line_la` entries, and `cl_locs` across `eval`/`uplevel`).
    #[inline]
    pub(crate) fn canonical_list_elems(&self) -> Option<Vec<Value>> {
        if !self.is_canonical_list() {
            return None;
        }
        unsafe { Some((*self.heap_ptr()).list_ref().to_vec()) }
    }

    /// TclListObjLength 的无串物化判定面（oracle TclNRUplevelObjCmd
    /// 单参快捷分支：`!TclHasStringRep(objv[1]) && objc == 2` 时取
    /// TclListObjLength 看是否 >1）。仅对无串表示的内部列表族 rep
    /// 返回元素数；不触发生成 string rep。
    #[inline]
    pub(crate) fn list_length_no_string(&self) -> Option<usize> {
        if self.is_imm() || self.is_unset() || self.has_str_rep() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::List => Some(unsafe { inner.list_ref() }.len()),
            RepTag::Dict => Some(unsafe { inner.dict_ref() }.len() * 2),
            RepTag::Series => {
                let s = unsafe { inner.series_ref() };
                if s.len >= 0 {
                    Some(s.len as usize)
                } else {
                    None
                }
            }
            RepTag::Concat => Some(unsafe { inner.concat_ref() }.to_values().len()),
            _ => None,
        }
    }

    pub(crate) fn append_str_in_place(&mut self, text: &str) -> bool {
        if self.is_imm() {
            return false;
        }
        // TIP #280 (`tclVar.c:1928` / info-30.18): `append` preserves existing
        // prefix continuation-line offsets across COW, while dropping primary
        // literal-argument provenance (`TIP280_HAS_LA`) once bytes are added.
        let old_cl = self.cl_locs();
        let inner = self.heap_make_mut();
        if inner.rep_tag != RepTag::None {
            return false;
        }
        if !text.is_empty() {
            let f = inner.tip280_flags.get();
            if f & TIP280_HAS_LA != 0 {
                inner.tip280_flags.set(f & !TIP280_HAS_LA);
            }
        }
        if let Some(cl) = old_cl {
            let f = inner.tip280_flags.get();
            if f & TIP280_HAS_CL == 0 {
                inner.tip280_flags.set(f | TIP280_HAS_CL);
                cl_map_insert(inner as *const ValueInner as usize, cl);
            }
        }
        let tag = inner.str_tag.get();
        if tag == STR_TAG_VIEW {
            // 视图是共享不可变面——追加 = 物化落独占（拷出视图字节为
            // 带 growth room 的堆缓冲），随后走堆串追加快径。
            unsafe { inner.materialize_view_str() };
        }
        let tag = inner.str_tag.get();
        let add = text.len();
        if tag == STR_TAG_UNINIT {
            unsafe {
                let _ = inner.init_str_bytes(text.as_bytes());
            }
            return true;
        }
        if tag <= INLINE_STR_MAX as u8 {
            let old_len = tag as usize;
            let new_len = old_len + add;
            if new_len <= INLINE_STR_MAX {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        text.as_ptr(),
                        inner.str_data.get().cast::<u8>().add(old_len),
                        add,
                    );
                }
                inner.str_tag.set(new_len as u8);
                let cl = inner.inline_cl.get();
                if cl != INLINE_CL_UNKNOWN {
                    inner.inline_cl.set(cl + char_len_of(text) as u8);
                }
                return true;
            }
            // Promote inline -> HeapStrBuf with growth room (amortized O(1)).
            let old_cl = inner.inline_cl.get();
            let cap = new_len.next_power_of_two().max(32);
            let layout = heap_str_layout(cap);
            unsafe {
                let raw = std::alloc::alloc(layout);
                if raw.is_null() {
                    std::alloc::handle_alloc_error(layout);
                }
                let h = raw.cast::<HeapStrBuf>();
                let new_cl = if old_cl != INLINE_CL_UNKNOWN {
                    old_cl as usize + char_len_of(text)
                } else {
                    CHAR_LEN_UNKNOWN
                };
                std::ptr::write(
                    h,
                    HeapStrBuf {
                        len: new_len,
                        cap,
                        char_len: Cell::new(new_cl),
                    },
                );
                let dst = heap_str_data_ptr(h);
                std::ptr::copy_nonoverlapping(inner.str_data.get().cast::<u8>(), dst, old_len);
                std::ptr::copy_nonoverlapping(text.as_ptr(), dst.add(old_len), add);
                inner.set_heap_str_ptr(h);
                inner.str_tag.set(STR_TAG_HEAP);
                inner.inline_cl.set(INLINE_CL_UNKNOWN);
            }
            return true;
        }
        // Already STR_TAG_HEAP
        unsafe {
            let h = heap_str_append(inner.heap_str_ptr(), text);
            inner.set_heap_str_ptr(h);
        }
        true
    }

    /// Ensure the string representation is materialized.
    /// With `OnceCell`, `as_str()` auto-materializes, so this is now a convenience.
    pub fn ensure_string(&mut self) {
        let _ = self.as_str();
    }

    // ── 子串视图（P3 表示层共享） ──────────────────────────────

    /// 冻结字符串态为可共享形：堆串（`cap == len` 的精确缓冲）**原地**
    /// 转 `[`STR_TAG_VIEW`]` 全量视图（字节区不动、零分配）；已是视图
    /// 直通。内联/未物化串返回 false（子串走拷贝——内联子串本就 ≤16B
    /// 零载荷分配）；append 过的缓冲（`cap != len`）不冻结——重分配会
    /// 悬挂 outstanding `&str` 借用，回落拷贝形。
    ///
    /// `&self` 内部转变（与 `as_str` 的 imm 物化、`mark_path_with_norm`
    /// 的共享箱 rep 写同族）：只改写本箱字符串态，字节面逐字节不变，
    /// 一切持有者可见的串内容相同。冷径（每父至多一次）。
    #[cold]
    #[inline(never)]
    pub(crate) fn freeze_str_for_view(&self) -> bool {
        if self.is_imm() || self.is_unset() {
            return false;
        }
        let p = self.heap_ptr();
        unsafe {
            let inner = &*p;
            match inner.str_tag.get() {
                STR_TAG_VIEW => true,
                STR_TAG_HEAP => {
                    let mut h = inner.heap_str_ptr();
                    if inner.tip280_flags.get() & REGION_PAYLOAD != 0 {
                        // census I3 / §5.2.1：区源**不得原地冻结**（冻结
                        // 后父 rc 由堆侧 frozen_rc_inc/dec 记账——区内存
                        // 的 rc 槽会随整区回卷消亡，dec 即悬垂）。先拷出
                        // 精确堆缓冲（冻结是低频写面入口，冷成本可接受）
                        // 再冻结；本箱换指堆缓冲、清位——父 rc 自此只在
                        // 堆对象间流转，与区回收解耦。其余共享句柄保持
                        // 区箱（随出生区回卷消亡，须经提升咽喉消费）。
                        let bytes = heap_str_as_bytes(h);
                        let fresh = heap_str_alloc(bytes);
                        (*fresh).char_len.set((*h).char_len.get());
                        inner.set_heap_str_ptr(fresh);
                        inner
                            .tip280_flags
                            .set(inner.tip280_flags.get() & !REGION_PAYLOAD);
                        h = fresh;
                    }
                    if (*h).cap != (*h).len {
                        return false;
                    }
                    // 原地冻结：头字段 reinterpret（见 FrozenStrBuf 块注），
                    // char_len 槽（D4 缓存）原值保留——全量视图 char_len
                    // 直读它，缓存不丢。len 先读（len 槽即将被 rc
                    // 覆写——rc 恰占 Heap.len 槽宽：64 位槽 8B 中 rc 写
                    // 前 4B、余 4B 为对齐垫永不读；32 位槽 4B = rc 整
                    // 槽）；Frozen.len 槽 = Heap.cap 槽（同位同值）。
                    let full_len = (*h).len;
                    let f = h.cast::<FrozenStrBuf>();
                    (*f).rc.set(1);
                    inner.set_view_triple(f, 0, full_len as u32);
                    inner.str_tag.set(STR_TAG_VIEW);
                    // inline_cl 复位（防线）：堆串态的 inline_cl 本应恒
                    // UNKNOWN（缓存走 header）——冻结后视图态读它，任何
                    // 残留都会被误当作视图 char_len 缓存。
                    inner.inline_cl.set(INLINE_CL_UNKNOWN);
                    true
                }
                // 内联（≤16B）：子串 ≤16B 走内联拷贝零载荷分配，无视图收益。
                // UNINIT：无字节（调用方先 as_str 物化——str_view_of 已保证）。
                _ => false,
            }
        }
    }

    /// 子串视图构造：字节区间 `[start, end)`（须为 char 边界；调用方
    /// 契约）。父串可共享（堆精确缓冲原地冻结 / 已冻结）时零拷贝共享
    /// 父缓冲；否则回落 `from_str` 拷贝（今日行为——字节相同）。
    ///
    /// 空/倒序区间 → `from_str("")`（与今日 `from_str(空切片)` 同形：
    /// 独立空箱，不换共享空单例）。imm/未物化先经 `as_str` 物化。
    #[must_use]
    pub(crate) fn str_view_of(&self, start: usize, end: usize) -> Value {
        if end <= start {
            // 空/倒序区间 = 今日 from_str(空切片) 同形（独立空箱）。
            return Value::from_str("");
        }
        let s = self.as_str();
        // ≤16B 子串走内联拷贝（零载荷分配 + 盒内字节局域性——视图的
        // 父缓冲指针追逐对短片是净亏；视图收益面 = >16B 的堆载荷拷贝
        // 消除）。imm/未物化同回落（bytes = as_str 渲染）。
        if end - start <= INLINE_STR_MAX || self.is_imm() || self.is_unset() {
            return Value::from_str(&s[start..end]);
        }
        if self.freeze_str_for_view() {
            let inner = unsafe { self.heap_inner() };
            let (parent, off0, plen) = unsafe { inner.view_triple() };
            // start/end 相对**父视图字节**（s = as_str = 父视图切片）；
            // 子绝对偏移 = off0 + start（父不变式 off0 + plen ≤ 缓冲长
            // 保证组合后仍在界内）。
            debug_assert!(end <= plen as usize, "视图区间越父界（构造不变式）");
            Value::from_view_triple(parent, off0 + start as u32, (end - start) as u32)
        } else {
            Value::from_str(&s[start..end])
        }
    }

    /// 已冻结父上的区间视图（`parse_elements_viewed` 专用——父冻结状态
    /// 已由漏斗保证，不重复冻结）。start/end 相对父**视图字节**。≤16B
    /// 片走内联拷贝（str_view_of 同截断：短片的视图指针追逐是净亏，
    /// find_element 的 String 临时消除与片长无关——两收益独立）。
    #[must_use]
    pub(crate) fn view_on_frozen(&self, start: usize, end: usize) -> Value {
        debug_assert!(!self.is_imm() && !self.is_unset());
        let inner = unsafe { self.heap_inner() };
        debug_assert!(inner.str_tag.get() == STR_TAG_VIEW);
        let (parent, off0, plen) = unsafe { inner.view_triple() };
        debug_assert!(end <= plen as usize, "视图区间越父界（相对父视图字节）");
        if start >= end {
            return Value::from_str("");
        }
        if end - start <= INLINE_STR_MAX {
            let s = self.as_str();
            return Value::from_str(&s[start..end]);
        }
        Value::from_view_triple(parent, off0 + start as u32, (end - start) as u32)
    }

    /// 可共享字节面句柄（多片形——split——的共享前置）：视图/精确堆串
    /// 返回冻结三元组（精确串原地冻结）；**append 过的缓冲**（cap !=
    /// len，不可原地冻结——重分配悬挂 outstanding 借用）返回 rc=0 冻结
    /// 拷贝三元组——1 次整串拷贝替代 N 次片拷贝，子视图各持引用、末子
    /// 释放。内联/imm/unset 返回 None（片 ≤16B 走内联拷贝零载荷分配，
    /// 无共享收益）。
    #[must_use]
    #[cold]
    #[inline(never)]
    pub(crate) fn shared_parts(&self) -> Option<(*const FrozenStrBuf, u32, u32)> {
        if self.is_imm() || self.is_unset() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        match inner.str_tag.get() {
            STR_TAG_VIEW => Some(unsafe { inner.view_triple() }),
            STR_TAG_HEAP => {
                let h = unsafe { inner.heap_str_ptr() };
                if unsafe { (*h).cap == (*h).len } {
                    self.freeze_str_for_view();
                    Some(unsafe { inner.view_triple() })
                } else {
                    let bytes = unsafe { heap_str_as_bytes(h) };
                    let f = frozen_from_bytes_rc(bytes.len());
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            bytes.as_ptr(),
                            frozen_data_ptr(f),
                            bytes.len(),
                        );
                    }
                    Some((f, 0, bytes.len() as u32))
                }
            }
            _ => None,
        }
    }

    /// 共享句柄上的区间视图（[`Value::shared_parts`] 配对；start/end 相
    /// 对 parts 的 len）。start ≥ end 返回 `from_str("")`（今日空切片
    /// 同形——不占用共享引用）。≤16B 片走内联拷贝（str_view_of 同截断
    /// ——split 的冻结拷贝只在出现 >16B 片时有净收益）。
    #[must_use]
    pub(crate) fn view_from_parts(
        parts: (*const FrozenStrBuf, u32, u32),
        start: usize,
        end: usize,
    ) -> Value {
        let (parent, off0, plen) = parts;
        debug_assert!(end <= plen as usize, "视图区间越共享面界");
        if start >= end {
            return Value::from_str("");
        }
        if end - start <= INLINE_STR_MAX {
            // 内联回落需父字节——共享面可能是不属本箱的冻结拷贝，从
            // parts 缓冲直读（指针来自 shared_parts，仍存活）。
            let data = unsafe { frozen_as_bytes(parent) };
            let o = (off0 + start as u32) as usize;
            let z = (off0 + end as u32) as usize;
            return Value::from_str(unsafe { core::str::from_utf8_unchecked(&data[o..z]) });
        }
        Value::from_view_triple(parent, off0 + start as u32, (end - start) as u32)
    }

    /// 从视图三元组直构新箱（rep None、tip280 标志不带、inline_cl 未知
    /// ——子串 char_len 缓存按需建）。新箱持父缓冲**一处引用**（rc +1
    /// ——构造即持有，与堆串箱持自身缓冲、HostStr 箱持池槽同律）。
    #[inline]
    fn from_view_triple(parent: *const FrozenStrBuf, off: u32, len: u32) -> Value {
        let inner = ValueInner::new_lazy(RepTag::None, 0);
        unsafe {
            frozen_rc_inc(parent);
            inner.set_view_triple(parent, off, len);
        }
        inner.str_tag.set(STR_TAG_VIEW);
        Value::from_vptr(VPtr::new(inner))
    }

    /// Get the string representation, materializing it if needed.
    /// Now simply delegates to `as_str()` since `OnceCell` handles lazy init.
    pub fn to_str(&self) -> std::borrow::Cow<'_, str> {
        std::borrow::Cow::Borrowed(self.as_str())
    }

    /// Try to get as integer
    ///
    /// The Int/Bool arms are `#[inline]` (every compiled loop condition and
    /// `incr` lands here); the string-rep arm is outlined so call sites
    /// don't carry the radix parser's code.
    #[inline]
    pub fn as_int(&self) -> Option<i64> {
        if self.is_imm() {
            return Some(self.imm());
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::Int => Some(inner.rep_payload as i64),
            RepTag::Big => None,
            RepTag::Bool => Some((inner.rep_payload != 0) as i64),
            _ => self.as_int_from_string(),
        }
    }

    /// tclsh `TclGetWideIntFromObj`'s out-of-range face: the text parses
    /// as an integer but does not fit an i64 ("ARITH IOVERFLOW"), as
    /// opposed to a value that isn't an integer at all.
    pub fn is_out_of_wide_integer(&self) -> bool {
        if self.as_int().is_some() {
            return false;
        }
        matches!(
            crate::types::bignum::parse_int(self.to_str().trim()),
            Some(crate::types::bignum::IntRep::Big(_))
        )
    }

    #[inline(never)]
    fn as_int_from_string(&self) -> Option<i64> {
        let n = match crate::types::bignum::parse_int(self.to_str().trim())? {
            crate::types::bignum::IntRep::I64(i) => i,
            crate::types::bignum::IntRep::Big(_) => return None,
        };
        self.cache_int_rep(n);
        Some(n)
    }

    /// TclParseNumber 成功路径的 int 内部表示缓存（tclObj.c
    /// SetIntFromAny 对应物）：串型对象转 int 后双表示并存——串表示
    /// **保留**（oracle "internal representation 0x..:0x0, string
    /// representation \"123\""），后续数值读 O(1)。只在纯串 rep
    /// （None）上落缓存；列表/dict/bytes 等既有内部表示不动。
    #[inline]
    fn cache_int_rep(&self, n: i64) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            if (*p).rep_tag != RepTag::None {
                return;
            }
            // 串表示已由调用方物化（as_str）——清 no-string-rep 位
            // （oracle `regexp {\d+} 123 m; expr {$m+0}` 后
            // representation 报 string representation "123"，
            // SetIntFromAny 落 int rep 同时补字节）。
            let f = (*p).tip280_flags.get();
            if f & REP_FLAG_NO_STR_REP != 0 {
                (*p).tip280_flags.set(f & !REP_FLAG_NO_STR_REP);
            }
            (*p).rep_tag = RepTag::Int;
            (*p).rep_payload = n as u64;
        }
    }

    #[inline]
    pub fn as_float(&self) -> Option<f64> {
        if self.is_imm() {
            return Some(self.imm() as f64);
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::Float => Some(f64::from_bits(inner.rep_payload)),
            RepTag::Int => Some((inner.rep_payload as i64) as f64),
            RepTag::Big => Some(crate::types::bignum::to_f64(unsafe { inner.big_ref() })),
            RepTag::Bool => Some(u8::from(inner.rep_payload != 0) as f64),
            _ => self.as_float_from_string(),
        }
    }

    #[inline(never)]
    fn as_float_from_string(&self) -> Option<f64> {
        let s = self.to_str();
        let s = s.trim();
        // TclParseNumber：NaN(<hex>) 十六进制 payload（tclStrToD.c
        // sNANPAREN/sNANHEX：1..13 位十六进制，期间允许空白，payload 取
        // 低 51 位 OR (0x7FF8 << 48)|sign——binary-63.3/63.4）。
        if let Some(f) = Self::parse_nan_payload(s) {
            self.cache_float_rep(f);
            return Some(f);
        }
        let f = match s.to_ascii_lowercase().as_str() {
            "inf" | "infinity" => f64::INFINITY,
            "-inf" | "-infinity" => f64::NEG_INFINITY,
            "nan" => f64::NAN,
            _ => {
                if let Some(f) = crate::types::bignum::parse_float_str(s) {
                    f
                } else {
                    f64::from_str(s).ok()?
                }
            }
        };
        self.cache_float_rep(f);
        Some(f)
    }

    /// double 内部表示缓存（SetDoubleFromAny 对应物，同 cache_int_rep
    /// 律：串表示保留）。
    #[inline]
    fn cache_float_rep(&self, f: f64) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            if (*p).rep_tag != RepTag::None {
                return;
            }
            let fl = (*p).tip280_flags.get();
            if fl & REP_FLAG_NO_STR_REP != 0 {
                (*p).tip280_flags.set(fl & !REP_FLAG_NO_STR_REP);
            }
            (*p).rep_tag = RepTag::Float;
            (*p).rep_payload = f.to_bits();
        }
    }

    /// `NaN(hexpayload)` 解析（tclStrToD.c sNAN 状态机）：可选符号 +
    /// 大小写不敏感 NaN + 括号内 1..13 位十六进制（允许空白）+ `)`；其余
    /// 形态 None（NaN() / 14 位 / 非法字符 / 未闭合）。
    fn parse_nan_payload(s: &str) -> Option<f64> {
        let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
            (true, r)
        } else if let Some(r) = s.strip_prefix('+') {
            (false, r)
        } else {
            (false, s)
        };
        let b = rest.as_bytes();
        if b.len() < 4 || !b[..3].eq_ignore_ascii_case(b"nan") || b[3] != b'(' {
            return None;
        }
        let mut i = 4usize;
        let mut digits = 0usize;
        let mut val: u64 = 0;
        while i < b.len() {
            let c = b[i];
            if c == b')' {
                if digits == 0 || !rest[i + 1..].trim().is_empty() {
                    return None;
                }
                let mask = (1u64 << 51) - 1;
                let start = if neg { 0x8000 | 0x7FF8 } else { 0x7FF8 };
                let bits = (start << 48) | (val & mask);
                return Some(f64::from_bits(bits));
            }
            if c.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return None,
            };
            if digits >= 13 {
                return None;
            }
            val = (val << 4) | d as u64;
            digits += 1;
            i += 1;
        }
        None
    }

    pub fn as_float_rep(&self) -> Option<f64> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Float {
            Some(f64::from_bits(inner.rep_payload))
        } else {
            None
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        if self.is_imm() {
            return Some(self.imm() != 0);
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Bool {
            return Some(inner.rep_payload != 0);
        }
        if let Some(i) = self.as_int() {
            return Some(i != 0);
        }
        if let Some(f) = self.as_float() {
            return if f.is_nan() { None } else { Some(f != 0.0) };
        }
        let s = self.to_str();
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        let lower = s.to_ascii_lowercase();
        let mut candidates = ["true", "false", "yes", "no", "on", "off"]
            .iter()
            .filter(|word| word.starts_with(lower.as_str()));
        let first = *candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        Some(matches!(first, "true" | "yes" | "on"))
    }

    pub fn as_list(&self) -> Option<Vec<Value>> {
        if self.is_imm() {
            return parse_elements_viewed(self, false).ok();
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::List => Some(unsafe { inner.list_ref() }.to_vec()),
            RepTag::Dict => {
                let map = unsafe { inner.dict_ref() };
                Some(
                    map.iter()
                        .flat_map(|(k, v)| [Value::from_str(k), v.clone()])
                        .collect(),
                )
            }
            RepTag::Series => {
                let s = unsafe { inner.series_ref() };
                if s.len >= 0 && s.len <= SERIES_MATERIALIZE_MAX {
                    Some(series_values(s))
                } else {
                    None
                }
            }
            RepTag::Concat => Some(unsafe { inner.concat_ref() }.to_values()),
            _ => {
                let items = parse_elements_viewed(self, false).ok()?;
                self.install_list_rep(&items);
                Some(items)
            }
        }
    }

    pub fn as_list_strict(&self) -> std::result::Result<Vec<Value>, ListParseError> {
        if self.is_imm() {
            return parse_elements_viewed(self, false);
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::List => Ok(unsafe { inner.list_ref() }.to_vec()),
            RepTag::Dict => {
                let map = unsafe { inner.dict_ref() };
                Ok(map
                    .iter()
                    .flat_map(|(k, v)| [Value::from_str(k), v.clone()])
                    .collect())
            }
            RepTag::Series => {
                let s = unsafe { inner.series_ref() };
                if s.len >= 0 && s.len <= SERIES_MATERIALIZE_MAX {
                    Ok(series_values(s))
                } else {
                    Err(ListParseError {
                        message: "max length of a Tcl list exceeded".to_string(),
                        code: "TCL MEMORY",
                    })
                }
            }
            RepTag::Concat => Ok(unsafe { inner.concat_ref() }.to_values()),
            _ => {
                let items = parse_elements_viewed(self, false)?;
                self.install_list_rep(&items);
                Ok(items)
            }
        }
    }

    /// string→list 反向 shimmer 的落箱步（SetListFromAny 对应物——
    /// tclListObj.c SetListFromAny）：list 族读命令（lindex/llength/
    /// lrange/lassign/lreplace/lsort/lsearch/linsert/foreach/join/lmap/
    /// string is list/{*} 展开/binary format 实参）把**纯 string 主体**
    /// 解析成功后整对象就地落 List 内部表示。oracle 律（2026-12-15
    /// 逐面钉形，rep_shimmer_tails91）：
    /// - 旧 string 表示**保留**（源码注 "old string representation NOT
    ///   to be invalidated"）→ "value is a list ... string
    ///   representation \"...\""；非规范串读回仍原样（canonize 面）；
    /// - 无字节表示态（regexp match 变量）落 rep 时字节落地（清
    ///   [`REP_FLAG_NO_STR_REP`]）→ oracle 报 string representation "ll"；
    /// - 共享对象就地写（oracle shimmer 同律——读命令不经 dup，共享箱
    ///   逐面可见）；imm/unset 无对象身份——跳过（对象模型面分歧，
    ///   报告记录）；
    /// - 仅 [`RepTag::None`] 落箱：Dict→list 反向面 oracle 为异形
    ///   （无串 dict 直转、有串按串解析）、Series/Concat 归 lseq 批、
    ///   Bytes 的 SetListFromAny 面本批不动——均记录不修；
    /// - 区箱：`parse_elements_viewed` 的冻结预放已把 REGION_PAYLOAD
    ///   拷出堆缓冲并清位（freeze_str_for_view 区臂），落箱时恒为
    ///   堆冻结形态——List 载荷恒堆分配（census I1-I6 兼容）；视图态
    ///   （STR_TAG_VIEW）串面三元组原样（父 rc 照旧），与 oracle
    ///   「bytes 保留」律一致；
    /// - 落箱后非 canonical（有串在、无 CANONICAL 位）——
    ///   `is_canonical_list` 为假，element 身份快径不触发，行为面
    ///   与改前一致。
    fn install_list_rep(&self, elems: &[Value]) {
        if self.is_imm() || self.is_unset() {
            return;
        }
        // 空值单例不落箱（见 cached_empty_bits 注）：oracle 对空串的
        // shimmer 面（lindex/lrange/... "list-withrep"）就此记录为单例
        // 实现差异——rtcl 空值恒 pure string（llength 有快径同律）。
        if self.bits.get() == cached_empty_bits() {
            return;
        }
        let p = self.heap_ptr();
        unsafe {
            if (*p).rep_tag != RepTag::None {
                return;
            }
            let f = (*p).tip280_flags.get();
            if f & REP_FLAG_NO_STR_REP != 0 {
                (*p).tip280_flags.set(f & !REP_FLAG_NO_STR_REP);
            }
            (*p).rep_tag = RepTag::List;
            (*p).rep_payload = Box::into_raw(Box::new(elems.to_vec())) as u64;
        }
    }

    pub fn as_dict_ref(&self) -> Option<&DictMap> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::Dict {
            Some(unsafe { inner.dict_ref() })
        } else {
            None
        }
    }

    pub fn as_dict_mut(&mut self) -> Option<&mut DictMap> {
        if self.is_imm() {
            return None;
        }
        if unsafe { self.heap_inner() }.rep_tag != RepTag::Dict {
            return None;
        }
        let inner = self.heap_make_mut();
        inner.invalidate_str();
        Some(unsafe { inner.dict_mut() })
    }

    pub fn as_list_mut(&mut self) -> Option<&mut Vec<Value>> {
        if self.is_imm() {
            return None;
        }
        if unsafe { self.heap_inner() }.rep_tag != RepTag::List {
            return None;
        }
        let inner = self.heap_make_mut();
        inner.invalidate_str();
        Some(unsafe { inner.list_mut() })
    }

    pub fn set_int_rep(&mut self, n: i64) {
        if self.is_imm() {
            if ((i64::MIN >> 1)..=(i64::MAX >> 1)).contains(&n) {
                self.set_imm(n);
                return;
            }
            *self = Value::from_int(n);
            return;
        }
        let inner = self.heap_make_mut();
        inner.set_rep(RepTag::Int, n as u64);
        inner.invalidate_str();
    }

    /// Do both handles point at the same `ValueInner` allocation?
    ///
    /// Pointer identity, not string equality — the loop-body memo keys on
    /// "is this the exact script Value the interpreter handed out last
    /// time".  Clones share the allocation and still compare equal; a
    /// value rebuilt from text compares different even when the text
    /// matches, so a stale memo can never be hit through a look-alike.
    pub fn same_allocation(&self, other: &Value) -> bool {
        self.bits.get() == other.bits.get()
    }

    /// 独占字符串 → `Rc<str>` 移交（元素键面：tcl 的 objv 零拷贝共享
    /// 形——键表保留计算所得对象本身，不再复制渲染一遍）。
    ///
    /// 值持**唯一堆串**（堆箱 rc==1、rep None、字节已物化且落在堆缓冲
    /// ——长度超内联上限，即「无内联表示」）时：字节缓冲整体取出
    /// （`OnceCell::take`——堆缓冲按 `SmallVec::into_vec` 移交，无二次
    /// 拷贝），转 `Rc::from(String)`；值的旧箱随 `self` 落空壳回收，
    /// 死串不滞留。其余形态（立即数、共享箱、非串 rep、内联短串——
    /// 字节嵌在 ValueInner 箱体里，没有可移动的堆分配）回退
    /// `Rc::from(as_str())` 拷贝。
    ///
    /// std 约束（诚实注）：`Rc<str>` 的引用计数头部必须前缀于字节，
    /// stable 没有裸缓冲采纳入口（`From<String> for Rc<str>` 文档明言
    /// copies）——「移交」省掉的是中间串的滞留（值侧缓冲即时归还），
    /// RcBox 那一次分配与字节拷贝两形态都在。短键（≤23 字节——脚本
    /// 元素键的主形态）恒走拷贝回退；键侧分配的真收口在 vararena 的
    /// 键比较/索引实现（`land_element_kv` 单探测直落 + `key_eq` 内联
    /// 比较 + 槽哈希缓存），见 interp/vararena.rs。
    #[cfg(test)]
    pub fn into_key_rc(self) -> Rc<str> {
        Rc::from(self.as_str())
    }

    /// Parse or return a dict as an owned DictMap.
    pub fn as_dict(&self) -> Option<DictMap> {
        if self.is_imm() {
            let list = parse_elements_viewed(self, true).ok()?;
            if list.len() % 2 != 0 {
                return None;
            }
            let mut map = DictMap::ordered_with_capacity(list.len() / 2);
            for c in list.chunks(2) {
                map.insert(c[0].as_str().to_string(), c[1].clone());
            }
            return Some(map);
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::Dict => Some(unsafe { inner.dict_ref() }.clone()),
            RepTag::List => {
                let items = unsafe { inner.list_ref() };
                if items.len() % 2 != 0 {
                    return None;
                }
                let mut map = DictMap::ordered_with_capacity(items.len() / 2);
                for c in items.chunks(2) {
                    map.insert(c[0].as_str().to_string(), c[1].clone());
                }
                Some(map)
            }
            _ => {
                let list = parse_elements_viewed(self, true).ok()?;
                if list.len() % 2 != 0 {
                    return None;
                }
                let mut map = DictMap::ordered_with_capacity(list.len() / 2);
                for c in list.chunks(2) {
                    map.insert(c[0].as_str().to_string(), c[1].clone());
                }
                Some(map)
            }
        }
    }

    /// Borrow the dict without cloning when the internal rep is already Dict.
    /// Returns `Cow::Borrowed` for zero-copy access, `Cow::Owned` when parsing is needed.
    pub fn as_dict_cow(&self) -> Option<std::borrow::Cow<'_, DictMap>> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::Dict => Some(std::borrow::Cow::Borrowed(unsafe { inner.dict_ref() })),
            RepTag::List => {
                let items = unsafe { inner.list_ref() };
                if items.len() % 2 != 0 {
                    return None;
                }
                let mut map = DictMap::ordered_with_capacity(items.len() / 2);
                for c in items.chunks(2) {
                    map.insert(c[0].as_str().to_string(), c[1].clone());
                }
                Some(std::borrow::Cow::Owned(map))
            }
            _ => {
                let list = parse_elements_viewed(self, true).ok()?;
                if list.len() % 2 != 0 {
                    return None;
                }
                let mut map = DictMap::ordered_with_capacity(list.len() / 2);
                for c in list.chunks(2) {
                    map.insert(c[0].as_str().to_string(), c[1].clone());
                }
                Some(std::borrow::Cow::Owned(map))
            }
        }
    }

    /// Check if the value is empty
    pub fn is_empty(&self) -> bool {
        if self.is_imm() {
            return false;
        }
        let inner = unsafe { self.heap_inner() };
        if let Some(bytes) = inner.get_str_bytes() {
            bytes.is_empty()
        } else {
            match inner.rep_tag {
                RepTag::List => unsafe { inner.list_ref() }.is_empty(),
                RepTag::Dict => unsafe { inner.dict_ref() }.is_empty(),
                RepTag::None => true,
                RepTag::HostStr => {
                    crate::host_string::with_backing(|b| b.is_empty(inner.rep_payload as u32))
                        .unwrap_or(true)
                }
                _ => false,
            }
        }
    }

    /// Get the length of the string representation
    pub fn len(&self) -> usize {
        let s = self.to_str();
        s.len()
    }

    /// Check if the value is a valid number
    pub fn is_number(&self) -> bool {
        self.as_int().is_some() || self.as_float().is_some()
    }

    /// Concatenate two values as strings without intermediate `String`
    /// allocation or immediate-integer heap upgrades.
    #[inline]
    pub fn concat(&self, other: &Value) -> Value {
        if self.has_bytes_rep() || other.has_bytes_rep() {
            let mut out: Vec<u8> = Vec::new();
            push_value_raw_bytes(&mut out, self);
            push_value_raw_bytes(&mut out, other);
            return Value::from_bytes(out);
        }
        let mut int_a = [MaybeUninit::<u8>::uninit(); 20];
        let mut int_b = [MaybeUninit::<u8>::uninit(); 20];
        let a: &[u8] = if self.is_imm() {
            format_int_into(self.imm(), &mut int_a)
        } else {
            self.as_str().as_bytes()
        };
        let b: &[u8] = if other.is_imm() {
            format_int_into(other.imm(), &mut int_b)
        } else {
            other.as_str().as_bytes()
        };
        let mut inline = MaybeUninit::<[u8; INLINE_STR_MAX]>::uninit();
        let total = a.len() + b.len();
        let mut flags = 0u8;
        let str_tag = if total <= INLINE_STR_MAX {
            unsafe {
                let dst = inline.as_mut_ptr().cast::<u8>();
                std::ptr::copy_nonoverlapping(a.as_ptr(), dst, a.len());
                std::ptr::copy_nonoverlapping(b.as_ptr(), dst.add(a.len()), b.len());
            }
            total as u8
        } else {
            // 区档优先（census A2 归区面——`v$i` 插值主形态）：>16B 新鲜
            // 对拼缓冲先试区 bump，未命中回退堆档。
            let h = match region_str_alloc_pair(a, b) {
                Some(h) => {
                    flags = REGION_PAYLOAD;
                    h
                }
                None => heap_str_alloc_pair(a, b),
            };
            unsafe {
                std::ptr::write_unaligned(inline.as_mut_ptr().cast::<*mut HeapStrBuf>(), h);
            }
            STR_TAG_HEAP
        };
        Value::from_vptr(VPtr::new(ValueInner {
            rc: Cell::new(1),
            rep_tag: RepTag::None,
            str_tag: Cell::new(str_tag),
            inline_cl: Cell::new(INLINE_CL_UNKNOWN),
            tip280_flags: Cell::new(flags),
            rep_payload: 0,
            str_data: UnsafeCell::new(inline),
        }))
    }

    /// Compare two values
    pub fn compare(&self, other: &Value) -> core::cmp::Ordering {
        let a = self.to_str();
        let b = other.to_str();
        a.cmp(&b)
    }

    /// Compare two values numerically if possible
    pub fn compare_numeric(&self, other: &Value) -> Option<core::cmp::Ordering> {
        match (self.as_float(), other.as_float()) {
            (Some(a), Some(b)) => Some(a.partial_cmp(&b)?),
            _ => None,
        }
    }

    /// Check if the value is true (for conditionals)
    pub fn is_true(&self) -> bool {
        self.as_bool().unwrap_or_else(|| !self.is_empty())
    }

    // ── Type introspection (mirrors jimtcl's typePtr) ──────────

    /// Return the name of the current internal representation type.
    ///
    /// Mirrors jimtcl's `typePtr->name` — answers "what type **is** this
    /// value right now?" without triggering any conversion.
    ///
    /// Possible return values: `"string"`, `"int"`, `"float"`, `"bool"`,
    /// `"list"`, `"dict"`.
    pub fn type_name(&self) -> &'static str {
        if self.is_imm() {
            return "int";
        }
        let inner = unsafe { self.heap_inner() };
        match inner.rep_tag {
            RepTag::None | RepTag::HostStr => "string",
            RepTag::Int | RepTag::Big => "int",
            RepTag::Float => "float",
            RepTag::Bool => "bool",
            RepTag::List | RepTag::Series | RepTag::Concat => "list",
            RepTag::Dict => "dict",
            RepTag::Bytes => "bytearray",
            RepTag::RawStr => "string",
            // path 表示（tclPathObj.c fsPathType）——字符串行为面同 string。
            RepTag::PathNorm => "string",
        }
    }

    pub fn as_list_ref(&self) -> Option<&[Value]> {
        if self.is_imm() {
            return None;
        }
        let inner = unsafe { self.heap_inner() };
        if inner.rep_tag == RepTag::List {
            Some(unsafe { inner.list_ref() })
        } else {
            None
        }
    }

    // ── Rc / COW helpers ───────────────────────────────────────

    /// Returns `true` if this value is shared (reference count > 1).
    ///
    /// Equivalent to jimtcl's `Jim_IsShared()`.
    pub fn is_shared(&self) -> bool {
        !self.is_imm() && unsafe { self.heap_inner().rc.get() > 1 }
    }

    /// If this value is a heap box with `rc > 1`, returns its raw pointer bits;
    /// otherwise `0` (unset, immediate, or uniquely owned `rc == 1`).
    #[inline]
    pub(crate) fn shared_heap_bits(&self) -> u64 {
        let b = self.bits.get();
        if b != 0 && (b & 1) == 0 && unsafe { self.heap_inner().rc.get() > 1 } {
            b
        } else {
            0
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.to_str();
        write!(f, "{}", s)
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::from_str(s)
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::from_string(s)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Value::from_int(n)
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Value::from_int(n as i64)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::from_bool(b)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Value::from_float(n)
    }
}

/// Serialize dict entries into a Tcl list string (key1 val1 key2 val2 ...).
/// Materialize the string of every list/dict value below `children`,
/// post-order, with an explicit stack, before the caller renders its own
/// level.
///
/// `serialize_list` calls `as_str` on each element, so an unmaterialized
/// nested list made that call recurse once per nesting level: about
/// 14,000 levels of `set l [list $l]` followed by `string length $l` ran
/// the native stack out (a wasm instance traps at ~5,000). When this
/// returns, every descendant's string cell is set and the caller's own
/// `as_str` renders exactly one level. Each level is visited once, the
/// same work the recursive form did.
fn materialize_below<'a>(children: impl Iterator<Item = &'a Value>) {
    let mut stack: Vec<Frame<'a>> = Vec::new();
    for child in children {
        if let Some(frame) = pending_frame(child) {
            stack.push(frame);
        }
    }
    while let Some(frame) = stack.last_mut() {
        let child = match frame.kids.next() {
            Some(child) => child,
            None => {
                // Its children are done: this renders one level.
                let done = stack.pop().expect("frame");
                let _ = done.owner.as_str();
                continue;
            }
        };
        if let Some(frame) = pending_frame(child) {
            stack.push(frame);
        }
    }
}

/// A value under materialization plus the iterator over its children.
struct Frame<'a> {
    owner: &'a Value,
    kids: Kids<'a>,
}

enum Kids<'a> {
    List(std::slice::Iter<'a, Value>),
    Dict(DictValues<'a>),
}

impl<'a> Iterator for Kids<'a> {
    type Item = &'a Value;
    fn next(&mut self) -> Option<&'a Value> {
        match self {
            Kids::List(i) => i.next(),
            Kids::Dict(i) => i.next(),
        }
    }
}

/// A list/dict value whose string is not built yet (it needs its children
/// first); anything else needs no frame.
fn pending_frame(v: &Value) -> Option<Frame<'_>> {
    if v.is_imm() || v.is_unset() {
        return None;
    }
    let inner = unsafe { v.heap_inner() };
    if inner.has_str() {
        return None;
    }
    match inner.rep_tag {
        RepTag::List => Some(Frame {
            owner: v,
            kids: Kids::List(unsafe { inner.list_ref() }.iter()),
        }),
        RepTag::Dict => Some(Frame {
            owner: v,
            kids: Kids::Dict(unsafe { inner.dict_ref() }.values()),
        }),
        _ => None,
    }
}

fn serialize_dict(map: &DictMap) -> String {
    let items: Vec<Value> = map
        .iter()
        .flat_map(|(k, v)| [Value::from_str(k), v.clone()])
        .collect();
    serialize_list(&items)
}

/// Serialize a slice of values into a Tcl list string.
///
/// This is a faithful port of Tcl 8.6's `TclScanElement` /
/// `TclConvertElement` / `Tcl_Merge` (generic/tclUtil.c, COMPAT=1): each
/// element is emitted verbatim, brace-quoted, or backslash-escaped
/// according to its contents; elements are joined with single spaces; a
/// leading `#` is quoted only for the first element.
fn serialize_list(items: &[Value]) -> String {
    let mut out: Vec<u8> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(b' ');
        }
        convert_element(&mut out, item.as_str().as_bytes(), i == 0);
    }
    // Safe: item strings are valid UTF-8, we only insert ASCII bytes and
    // never split a multi-byte sequence.
    String::from_utf8(out).unwrap_or_default()
}

/// Tcl's list whitespace: the only bytes that separate list elements.
pub fn is_tcl_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// 字节串 → Tcl 字符串表示（`Tcl_UtfToUniChar` 的宽容律逐字节移植——
/// tclUtf.c:451，N2/encoding 24.17 钉形 2026-12-14）：合法 UTF-8 序列
/// 按码点出字；裸尾字节 0x80-0x9F = cp1252 表字符；其余非法/截断字节
/// = 字节本身（U+00XX）。oracle 的 ByteArray 串表示生成同律。
pub fn bytes_to_tcl_string(bytes: &[u8]) -> String {
    // cp1252 表（tclUtf.c:444）：0x80-0x9F 的裸尾字节映射。
    const CP1252: [u16; 32] = [
        0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013,
        0x2014, 0x2DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
    ];
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0xC0 {
            // 合法单字节 + 裸尾字节：0x80-0x9F = cp1252，其余（0x00-0x7F、
            // 0xA0-0xBF）= 自身。
            if (0x80..0xA0).contains(&b) {
                out.push(char::from_u32(CP1252[(b - 0x80) as usize] as u32).unwrap_or('\u{FFFD}'));
            } else {
                out.push(b as char);
            }
            i += 1;
        } else if b < 0xE0 {
            // 双字节：C1 恒非法；尾字节非续 = 首字节自表；解码值 <0x80
            // （过长形）= 首字节自表（UNICODE_SELF = 0x80）。特例：
            // C0 80 = Tcl 9 的 Modified-UTF-8 NUL 承载形（内部嵌 NUL
            // 即此编码）——解码 U+0000（utf-1.2 钉形
            // `testbytestring \xC0\x80 eq "\x00"`，2026-12-15 N2×N3
            // 合流补臂）；其余过长双字节照自表。
            if b == 0xC0 && i + 1 < bytes.len() && bytes[i + 1] == 0x80 {
                out.push('\u{0000}');
                i += 2;
            } else if b != 0xC1
                && i + 1 < bytes.len()
                && (bytes[i + 1] & 0xC0) == 0x80
                && (((b & 0x1F) as u32) << 6) >= 0x80
            {
                let ch = (((b & 0x1F) as u32) << 6) | ((bytes[i + 1] & 0x3F) as u32);
                out.push(char::from_u32(ch).unwrap_or('\u{FFFD}'));
                i += 2;
            } else {
                out.push(b as char);
                i += 1;
            }
        } else if b < 0xF0 {
            // 三字节：解码值须 >0x7FF（过长形自表）。
            if i + 2 < bytes.len() && (bytes[i + 1] & 0xC0) == 0x80 && (bytes[i + 2] & 0xC0) == 0x80
            {
                let ch = ((b & 0x0F) as u32) << 12
                    | (((bytes[i + 1] & 0x3F) as u32) << 6)
                    | ((bytes[i + 2] & 0x3F) as u32);
                if ch > 0x7FF {
                    // 代理段（ED A0-ED BF）= Tcl 9 内部孤立代理承载面。
                    out.push(rtcl_unicode::surrogate_to_internal(ch));
                    i += 3;
                    continue;
                }
            }
            out.push(b as char);
            i += 1;
        } else if b < 0xF5 {
            // 四字节：解码值须 0x10000-0x10FFFF。
            if i + 3 < bytes.len()
                && (bytes[i + 1] & 0xC0) == 0x80
                && (bytes[i + 2] & 0xC0) == 0x80
                && (bytes[i + 3] & 0xC0) == 0x80
            {
                let ch = (((b & 0x07) as u32) << 18)
                    | (((bytes[i + 1] & 0x3F) as u32) << 12)
                    | (((bytes[i + 2] & 0x3F) as u32) << 6)
                    | ((bytes[i + 3] & 0x3F) as u32);
                if (0x10000..=0x10FFFF).contains(&ch) {
                    out.push(rtcl_unicode::surrogate_to_internal(ch));
                    i += 4;
                    continue;
                }
            }
            out.push(b as char);
            i += 1;
        } else {
            out.push(b as char);
            i += 1;
        }
    }
    out
}

/// How a list element must be quoted (mirrors Tcl's CONVERT_* flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConvMode {
    /// No quoting needed.
    None,
    /// Enclose in braces.
    Brace,
    /// Backslash-escape every special character (including braces).
    Escape,
    /// Backslash-escape specials except braces (historical Tcl mode used
    /// when quoting is needed solely due to `]` or `"`).
    Mask,
}

/// Port of Tcl's `TclScanElement`: decide how `s` must be quoted.
fn scan_element(s: &[u8]) -> ConvMode {
    if s.is_empty() {
        return ConvMode::Brace;
    }
    let mut forbid_none = false;
    let mut require_escape = false;
    let mut prefer_escape = false;
    let mut prefer_brace = false;
    let mut nesting: i64 = 0;

    if s[0] == b'{' || s[0] == b'"' {
        // Leading character would be misread as list syntax.
        forbid_none = true;
        prefer_brace = true;
    }

    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'{' => nesting += 1,
            b'}' => {
                nesting -= 1;
                if nesting < 0 {
                    require_escape = true;
                }
            }
            b']' | b'"' => {
                forbid_none = true;
                prefer_escape = true;
            }
            b'[' | b'$' | b';' => {
                forbid_none = true;
                prefer_brace = true;
            }
            b'\\' => {
                if i + 1 == s.len() {
                    // Final backslash cannot be brace-quoted.
                    require_escape = true;
                } else if s[i + 1] == b'\n' {
                    // Backslash-newline cannot be brace-quoted.
                    require_escape = true;
                    i += 1;
                } else if matches!(s[i + 1], b'{' | b'}' | b'\\') {
                    i += 1;
                }
                forbid_none = true;
                prefer_brace = true;
            }
            c if is_tcl_space(c) => {
                forbid_none = true;
                prefer_brace = true;
            }
            _ => {}
        }
        i += 1;
    }

    if nesting != 0 {
        require_escape = true;
    }
    if require_escape {
        ConvMode::Escape
    } else if forbid_none {
        if prefer_escape && !prefer_brace {
            ConvMode::Mask
        } else {
            ConvMode::Brace
        }
    } else {
        ConvMode::None
    }
}

/// Port of Tcl's `TclConvertElement`: append the list representation of
/// `s` to `out`. `quote_hash` mirrors `!TCL_DONT_QUOTE_HASH` (only true
/// for the first element of a list).
fn convert_element(out: &mut Vec<u8>, s: &[u8], quote_hash: bool) {
    if s.is_empty() {
        out.extend_from_slice(b"{}");
        return;
    }
    let mut mode = scan_element(s);
    let mut start = 0;
    if quote_hash && s[0] == b'#' {
        if mode == ConvMode::Escape {
            out.extend_from_slice(b"\\#");
            start = 1;
        } else {
            mode = ConvMode::Brace;
        }
    }
    match mode {
        ConvMode::None => out.extend_from_slice(&s[start..]),
        ConvMode::Brace => {
            out.push(b'{');
            out.extend_from_slice(&s[start..]);
            out.push(b'}');
        }
        ConvMode::Escape | ConvMode::Mask => {
            for &b in &s[start..] {
                match b {
                    b']' | b'[' | b'$' | b';' | b' ' | b'\\' | b'"' => {
                        out.push(b'\\');
                        out.push(b);
                    }
                    b'{' | b'}' => {
                        if mode == ConvMode::Escape {
                            out.push(b'\\');
                        }
                        out.push(b);
                    }
                    0x0c => out.extend_from_slice(b"\\f"),
                    b'\n' => out.extend_from_slice(b"\\n"),
                    b'\r' => out.extend_from_slice(b"\\r"),
                    b'\t' => out.extend_from_slice(b"\\t"),
                    0x0b => out.extend_from_slice(b"\\v"),
                    _ => out.push(b),
                }
            }
        }
    }
}

/// Check if a string needs braces for list representation
#[allow(dead_code)]
fn needs_braces(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    let mut brace_depth = 0i32;
    for c in s.chars() {
        match c {
            '{' => brace_depth += 1,
            '}' => {
                brace_depth -= 1;
                if brace_depth < 0 {
                    return true;
                }
            }
            ' ' | '\t' | '\n' | '\r' | ';' | '"' | '\\' | '[' | ']' | '$' => {
                return true;
            }
            _ => {}
        }
    }
    brace_depth != 0
}

/// Error produced when parsing a malformed Tcl list string.
///
/// `message` matches Tcl 8.6's error text (e.g. "unmatched open brace in
/// list"); `code` is the corresponding `::errorCode` value
/// (e.g. "TCL VALUE LIST BRACE").
#[derive(Debug, Clone)]
pub struct ListParseError {
    pub message: String,
    pub code: &'static str,
}

/// Parse a string as a Tcl list, reporting Tcl's error on malformed input.
///
/// This is a port of Tcl 8.6's `FindElement` (generic/tclUtil.c): elements
/// are separated by ASCII whitespace; braced elements keep their contents
/// verbatim (backslashes only affect brace counting); quoted and bare
/// elements undergo backslash substitution (`TclCopyAndCollapse`).
pub fn parse_list_full(s: &str) -> std::result::Result<Vec<Value>, ListParseError> {
    parse_elements(s, false)
}

/// TclParseNumber 的报错尾注（tclStrToD.c formaterr，9.1 钉形）：解析
/// 失败的值若「词元数上界估计 >1 且确为合法列表」→ `but got a list`
/// （`incr x {20 x}`、`format %d {1 2}`）；否则引原文——含尾部空白
/// 的单词串（`" x "` → `got " x "`）、含未闭合引号/括号的串
///（`isqrt({1 2 "})` → `got "1 2 \""`）。移植 tclUtil.c
/// TclMaxListLength（词元上界：首非空白 +1、每个空白游程 +1、尾空白
/// -1）+ Tcl_SplitList 合法性双闸。
pub fn value_report(expected: &str, s: &str) -> String {
    if max_list_length(s) > 1 && parse_list_full(s).is_ok() {
        format!("expected {} but got a list", expected)
    } else {
        format!("expected {} but got \"{}\"", expected, s)
    }
}

/// TclParseNumber/TclSetBooleanFromAny 的类型感知报错尾注（按 Value）：
/// `!bytes`（无串表示）→ `but got a list`；否则走 [`value_report`]
/// （TclStrToD.c formaterr 的 `!bytes || (MaxListLength>1 &&
/// SplitList==OK)` 双闸）。
pub(crate) fn expected_report(expected: &str, v: &Value) -> String {
    if v.lacks_str_rep() {
        format!("expected {} but got a list", expected)
    } else {
        value_report(expected, v.as_str())
    }
}

/// TclMaxListLength（tclUtil.c 421）：列表元素数的上界估计。
fn max_list_length(s: &str) -> usize {
    let b = s.as_bytes();
    if b.is_empty() {
        return 0;
    }
    // 首字符空白前没有元素。
    let mut count = if is_tcl_space(b[0]) { 0 } else { 1 };
    let mut i = 0;
    while i < b.len() {
        if is_tcl_space(b[i]) {
            // 每个空白游程是一个潜在分隔符。
            count += 1;
            while i < b.len() && is_tcl_space(b[i]) {
                i += 1;
            }
            if i >= b.len() {
                break;
            }
        }
        i += 1;
    }
    // 尾空白后面没有元素。
    if is_tcl_space(b[b.len() - 1]) {
        count -= 1;
    }
    count
}

/// Parse a string as a Tcl dictionary's element sequence, reporting Tcl's
/// dict-specific error texts and errorCodes. `tclDictObj.c` shares the
/// list element scanner but says "dict element in braces followed by ..."
/// and raises TCL VALUE DICTIONARY JUNK/BRACE/QUOTE.
pub fn parse_dict_full(s: &str) -> std::result::Result<Vec<Value>, ListParseError> {
    parse_elements(s, true)
}

fn parse_elements(s: &str, dict: bool) -> std::result::Result<Vec<Value>, ListParseError> {
    let b = s.as_bytes();
    let mut result = Vec::new();
    let mut i = 0;
    loop {
        while i < b.len() && is_tcl_space(b[i]) {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let (elem, next) = find_element(s, i, dict)?;
        result.push(match elem {
            ListElem::Range(a, z) => Value::from_str(&s[a..z]),
            ListElem::Owned(v) => Value::from_str(&v),
        });
        i = next;
    }
    Ok(result)
}

/// 值漏斗的视图化解析：`parent` 的字符串态先冻结为可共享形，逐元素
/// `find_element` 命中的**连续源字节区间**零拷贝成视图；反斜杠折叠面
/// （字节 ≠ 源区间）保持 `collapse` 拷贝（语义不变——折叠字节无法共享）。
/// 冻结不成立（内联父/append 过的缓冲）时整体回落 [`parse_elements`]
/// 拷贝路径（今日行为）。
fn parse_elements_viewed(
    parent: &Value,
    dict: bool,
) -> std::result::Result<Vec<Value>, ListParseError> {
    // 物化（imm → 箱的内部转变；未物化串 → init_str_bytes）。
    let _ = parent.as_str();
    if !parent.freeze_str_for_view() {
        let s = parent.as_str();
        return parse_elements(s, dict);
    }
    // 冻结后再取借用（原地冻结不搬字节——冻结前的旧借用亦有效，
    // 但这里显式重取，杜绝「fresh-copy 冻结」形态下的悬挂可能）。
    let s = parent.as_str();
    let b = s.as_bytes();
    let mut result = Vec::new();
    let mut i = 0;
    loop {
        while i < b.len() && is_tcl_space(b[i]) {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let (elem, next) = find_element(s, i, dict)?;
        result.push(match elem {
            ListElem::Range(a, z) => parent.view_on_frozen(a, z),
            ListElem::Owned(v) => Value::from_str(&v),
        });
        i = next;
    }
    Ok(result)
}

fn junk_error(s: &str, i: usize, kind: &str, dict: bool) -> ListParseError {
    // Tcl reports up to 20 bytes of the offending text.
    let b = s.as_bytes();
    let mut j = i;
    while j < b.len() && !is_tcl_space(b[j]) && j < i + 20 {
        j += 1;
    }
    while !s.is_char_boundary(j) {
        j -= 1;
    }
    let (what, code) = if dict {
        ("dict", "TCL VALUE DICTIONARY JUNK")
    } else {
        ("list", "TCL VALUE LIST JUNK")
    };
    ListParseError {
        message: format!(
            "{} element in {} followed by \"{}\" instead of space",
            what,
            kind,
            &s[i..j]
        ),
        code,
    }
}

/// `string is list/dict -failindex` 的首败偏移步进（tclCmdMZ.c
/// STR_IS_LIST :1877-1927 / STR_IS_DICT :1707-1745 源移植）：逐元素
/// `find_element` 前进；首败偏移 = 元素起点的**字符**数（:1918 前导
/// 空白再跳、:1922 Tcl_GetCharLength——\uABCD 算 1 字符，字节偏移会是
/// 4）。全部走通 = None。
pub(crate) fn list_first_element_fail_offset(s: &str, dict: bool) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        let mut j = i;
        while j < b.len() && is_tcl_space(b[j]) {
            j += 1;
        }
        if j >= b.len() {
            return None;
        }
        match find_element(s, j, dict) {
            Ok((_, next)) => i = next,
            Err(_) => return Some(s[..j].chars().count()),
        }
    }
    None
}

/// Locate the list element starting at byte `start` (which must not be
/// whitespace). Returns the element value and the position just past any
/// whitespace following the element.
/// 单个列表元素的产出形：`Range` = 源串上的**连续字节区间**（裸词/
/// 无反斜杠引号串/花括号内容——字节与源一致，可零拷贝视图化）；
/// `Owned` = 反斜杠折叠后的新字节（`collapse`——无法共享源字节）。
enum ListElem {
    Range(usize, usize),
    Owned(String),
}

fn find_element(
    s: &str,
    start: usize,
    dict: bool,
) -> std::result::Result<(ListElem, usize), ListParseError> {
    let b = s.as_bytes();
    let mut i = start;

    if b[i] == b'{' {
        // Braced element: contents are literal; backslashes only matter
        // for brace counting.
        i += 1;
        let elem_start = i;
        let mut depth = 1i32;
        while i < b.len() {
            match b[i] {
                b'{' => {
                    depth += 1;
                    i += 1;
                }
                b'}' => {
                    depth -= 1;
                    i += 1;
                    if depth == 0 {
                        if i >= b.len() || is_tcl_space(b[i]) {
                            let mut j = i;
                            while j < b.len() && is_tcl_space(b[j]) {
                                j += 1;
                            }
                            return Ok((ListElem::Range(elem_start, i - 1), j));
                        }
                        return Err(junk_error(s, i, "braces", dict));
                    }
                }
                b'\\' => {
                    let (n, _) = scan_backslash(s, i);
                    i += n;
                }
                _ => i += 1,
            }
        }
        return Err(if dict {
            ListParseError {
                message: "unmatched open brace in dict".to_string(),
                code: "TCL VALUE DICTIONARY BRACE",
            }
        } else {
            ListParseError {
                message: "unmatched open brace in list".to_string(),
                code: "TCL VALUE LIST BRACE",
            }
        });
    }

    if b[i] == b'"' {
        // Quoted element: backslash substitution applies.
        i += 1;
        let elem_start = i;
        let mut has_backslash = false;
        while i < b.len() {
            match b[i] {
                b'"' => {
                    let raw = &s[elem_start..i];
                    i += 1;
                    if i >= b.len() || is_tcl_space(b[i]) {
                        let mut j = i;
                        while j < b.len() && is_tcl_space(b[j]) {
                            j += 1;
                        }
                        let v = if has_backslash {
                            ListElem::Owned(collapse(raw))
                        } else {
                            ListElem::Range(elem_start, i - 1)
                        };
                        return Ok((v, j));
                    }
                    return Err(junk_error(s, i, "quotes", dict));
                }
                b'\\' => {
                    has_backslash = true;
                    let (n, _) = scan_backslash(s, i);
                    i += n;
                }
                _ => i += 1,
            }
        }
        return Err(if dict {
            ListParseError {
                message: "unmatched open quote in dict".to_string(),
                code: "TCL VALUE DICTIONARY QUOTE",
            }
        } else {
            ListParseError {
                message: "unmatched open quote in list".to_string(),
                code: "TCL VALUE LIST QUOTE",
            }
        });
    }

    // Bare element: ends at whitespace; backslash substitution applies.
    let elem_start = i;
    let mut has_backslash = false;
    while i < b.len() && !is_tcl_space(b[i]) {
        if b[i] == b'\\' {
            has_backslash = true;
            let (n, _) = scan_backslash(s, i);
            i += n;
        } else {
            i += 1;
        }
    }
    let v = if has_backslash {
        ListElem::Owned(collapse(&s[elem_start..i]))
    } else {
        ListElem::Range(elem_start, i)
    };
    Ok((v, i))
}

/// Substitute all backslash sequences in `s` (Tcl's `TclCopyAndCollapse`).
fn collapse(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' {
            let (n, rep) = scan_backslash(s, i);
            out.push_str(&rep);
            i += n;
        } else {
            let ch_len = utf8_len(b[i]);
            out.push_str(&s[i..i + ch_len]);
            i += ch_len;
        }
    }
    out
}

/// Length in bytes of the UTF-8 sequence starting with byte `b`.
fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >= 0xf0 {
        4
    } else if b >= 0xe0 {
        3
    } else {
        2
    }
}

/// Scan the backslash sequence starting at `s[i]` (which must be `\`),
/// following Tcl's `TclParseBackslash` rules. Returns the number of bytes
/// consumed (including the backslash) and the substituted text.
///
/// 解码本体 = `rtcl_parser::decode_backslash_chars_ex`（tclParse.c
/// 单源——rtcl-parser escape.rs；此前本函数的 \u 成对合并/孤立代理折叠
/// FFFD 与词解析器不一致，\U 溢出停位规则也分叉，2026-12-13 统一）。
/// `\`+换行续行单独走字节循环（空白游程无界，字符窗覆盖不了）。
fn scan_backslash(s: &str, i: usize) -> (usize, String) {
    let b = s.as_bytes();
    debug_assert!(b[i] == b'\\');
    if i + 1 >= b.len() {
        // Lone trailing backslash stays a backslash.
        return (1, "\\".to_string());
    }
    if b[i + 1] == b'\n' {
        // Backslash-newline and following spaces/tabs collapse to one space.
        let mut j = i + 2;
        while j < b.len() && (b[j] == b' ' || b[j] == b'\t') {
            j += 1;
        }
        return (j - i, " ".to_string());
    }
    let rest = &s[i + 1..];
    let mut buf = ['\0'; 10];
    let mut n = 0usize;
    for c in rest.chars() {
        if n >= buf.len() {
            break;
        }
        buf[n] = c;
        n += 1;
    }
    let (ch, used, _byte) = rtcl_parser::decode_backslash_chars_ex(&buf[..n]);
    // 字节推进 = 反斜杠 + 前 used 个字符的 UTF-8 宽度和。
    let mut adv = 1usize;
    for c in rest.chars().take(used) {
        adv += c.len_utf8();
    }
    (adv, ch.to_string())
}

/// Format an integer directly into an uninitialized 20-byte stack buffer,
/// returning the initialized ASCII decimal slice (valid UTF-8, handles `i64::MIN`).
#[inline]
fn format_int_into(n: i64, buf: &mut [MaybeUninit<u8>; 20]) -> &[u8] {
    // itoa 形十进制写出（t7 read-50k 剖析：core::fmt 装配族
    // format_inner/write/write_str ≈6% 热径——int 渲染走 as_str 物化或
    // concat_values 栈缓冲直写，零堆分配且不零填充前导未用字节）。
    let mut i = buf.len();
    let mut m = n.unsigned_abs();
    loop {
        i -= 1;
        buf[i].write(b'0' + (m % 10) as u8);
        m /= 10;
        if m == 0 {
            break;
        }
    }
    if n < 0 {
        i -= 1;
        buf[i].write(b'-');
    }
    // Safety: buf[i..] was just initialized with pure ASCII digits and optional '-'.
    unsafe { std::slice::from_raw_parts(buf.as_ptr().add(i).cast::<u8>(), buf.len() - i) }
}

/// Format a float for Tcl
fn format_float(n: f64) -> String {
    // tclsh renders non-finite floats as Inf / -Inf / NaN, not Rust's
    // lowercase "inf"/"NaN".
    if n.is_infinite() {
        return if n > 0.0 {
            "Inf".to_string()
        } else {
            "-Inf".to_string()
        };
    }
    if n.is_nan() {
        // 符号位跟随 + 载荷面（oracle 9.1 实跑钉形 2026-12-14，util-14.2
        // /controversialNaN）：载荷 = 尾码去 quiet 位（0x8000_0000_0000_0）
        // 的**小写十六进制**，非零 → "NaN(<hex>)"，零 → 裸 "NaN"；符号
        // 位（remquo 域错误的 NaN 在 tclsh 印作 "-NaN"）。
        let shown = n.to_bits() & 0x0007_FFFF_FFFF_FFFF;
        let sign = if n.is_sign_negative() { "-" } else { "" };
        return if shown != 0 {
            format!("{sign}NaN({shown:x})")
        } else {
            format!("{sign}NaN")
        };
    }
    // tclsh (8.6.17, verified): shortest round-trip digits, laid out in
    // fixed notation when the decimal exponent is in -4..=16, exponent
    // form otherwise ("1e+17", "1e-5" — exponent without leading zeros);
    // integral fixed values keep a trailing ".0".
    let e = format!("{:e}", n); // shortest repr, e.g. "-6.02e23"
    let (mant, exp_str) = e.split_once('e').unwrap();
    let exp: i32 = exp_str.parse().unwrap_or(0);
    let neg = mant.starts_with('-');
    let mant = mant.trim_start_matches('-');
    let mut digits: String = mant.chars().filter(|c| *c != '.').collect();
    while digits.len() > 1 && digits.ends_with('0') {
        digits.pop();
    }
    if digits.is_empty() {
        digits.push('0');
    }
    let mut body = String::new();
    if (-4..=16).contains(&exp) {
        let nd = digits.len() as i32;
        if exp >= nd - 1 {
            body.push_str(&digits);
            for _ in 0..(exp - (nd - 1)) {
                body.push('0');
            }
            body.push_str(".0");
        } else if exp >= 0 {
            body.push_str(&digits[..(exp + 1) as usize]);
            body.push('.');
            body.push_str(&digits[(exp + 1) as usize..]);
        } else {
            body.push_str("0.");
            for _ in 0..(-exp - 1) {
                body.push('0');
            }
            body.push_str(&digits);
        }
    } else {
        body.push_str(&digits[..1]);
        if digits.len() > 1 {
            body.push('.');
            body.push_str(&digits[1..]);
        }
        body.push('e');
        if exp < 0 {
            body.push('-');
        } else {
            body.push('+');
        }
        body.push_str(&exp.abs().to_string());
    }
    if neg {
        body.insert(0, '-');
    }
    body
}

/// Quote a string for safe use as a Tcl word in a command.
/// Uses braces when the string contains special chars.
pub fn tcl_quote(s: &str) -> String {
    // Use the same scanner as list serialization: a blind `{...}` wrapper
    // produces an unparsable element when `s` itself has unbalanced braces
    // (e.g. an errorInfo excerpt quoting `set z {`).  Tcl falls back to
    // backslash escaping in that case.
    let mut out: Vec<u8> = Vec::with_capacity(s.len() + 2);
    convert_element(&mut out, s.as_bytes(), true);
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Append the `Tcl_Quote` form of `s` to `out`, avoiding the intermediate
/// Vec/String allocation when the element needs no quoting.
pub(crate) fn append_tcl_quoted(out: &mut String, s: &str) {
    if s.is_empty() {
        out.push_str("{}");
        return;
    }
    if s.as_bytes()[0] != b'#' && matches!(scan_element(s.as_bytes()), ConvMode::None) {
        out.push_str(s);
        return;
    }
    out.push_str(&tcl_quote(s));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_layout_sizes() {
        use std::mem::{align_of, offset_of, size_of};
        assert_eq!(size_of::<Value>(), 8);
        assert_eq!(size_of::<ValueInner>(), 32);
        assert_eq!(align_of::<ValueInner>(), 8);
        assert_eq!(size_of::<HeapStrBuf>(), 3 * size_of::<usize>());
        assert_eq!(align_of::<HeapStrBuf>(), align_of::<usize>());
        assert_eq!(offset_of!(ValueInner, str_data), 16);
        assert_eq!(
            offset_of!(ValueInner, str_data) % align_of::<*mut HeapStrBuf>(),
            0
        );
        eprintln!(
            "DELTA-32: Value={}B ValueInner={}B(align={}) HeapStrBuf={}B(align={})",
            size_of::<Value>(),
            size_of::<ValueInner>(),
            align_of::<ValueInner>(),
            size_of::<HeapStrBuf>(),
            align_of::<HeapStrBuf>(),
        );
    }

    // ── P3 子串视图（offset+len 共享 + 写时物化） ──────────────

    /// 精确堆串（>16B、from_str 直构）冻结后 str_tag 萬 VIEW，自身
    /// as_str 字节不变；子视图字节与源切片一致。
    #[test]
    fn test_view_freeze_and_slice() {
        let src = "abcdefghijklmnopqrstuvwxyz012345"; // 32B 堆精确
        let v = Value::from_str(src);
        assert!(v.freeze_str_for_view(), "精确堆缓冲应原地冻结");
        // 冻结后父串字节不变。
        assert_eq!(v.as_str(), src);
        let sub = v.str_view_of(3, 11);
        assert_eq!(sub.as_str(), &src[3..11]);
        // 全量视图 char_len：全 ASCII 直读头缓存。
        assert_eq!(v.char_len(), src.len());
        // 视图 char_len：子串独立缓存。
        assert_eq!(sub.char_len(), 8);
    }

    /// 视图引用计数生命周期：父先亡，子视图仍活（rc 钉住父缓冲）；
    /// 全员退场后缓冲释放（无泄漏——释放面由 frozen_rc_dec 单点）。
    #[test]
    fn test_view_outlives_parent() {
        let src = "abcdefghijklmnopqrstuvwxyz012345";
        let sub = {
            let v = Value::from_str(src);
            let s = v.str_view_of(0, 10);
            assert_eq!(s.as_str(), &src[..10]);
            s // v 在此 drop——子视图应钉住冻结缓冲
        };
        assert_eq!(sub.as_str(), &src[..10]);
        // 同父多视图并存。
        let v2 = Value::from_str(src);
        let a = v2.str_view_of(1, 5);
        let b = v2.str_view_of(5, 9);
        assert_eq!(a.as_str(), &src[1..5]);
        assert_eq!(b.as_str(), &src[5..9]);
        drop(v2);
        assert_eq!(a.as_str(), "bcde");
        assert_eq!(b.as_str(), "fghi");
        drop((a, b, sub));
    }

    /// 写时物化：视图上 append 落独占拷贝（父与兄弟视图字节不变）。
    #[test]
    fn test_view_append_materializes() {
        let src = "abcdefghijklmnopqrstuvwxyz012345";
        let v = Value::from_str(src);
        let mut sub = v.str_view_of(3, 11);
        let sibling = v.str_view_of(3, 11);
        assert!(sub.append_str_in_place("-appended"));
        assert_eq!(sub.as_str(), "defghijk-appended");
        // 父与兄弟不受物化影响。
        assert_eq!(v.as_str(), src);
        assert_eq!(sibling.as_str(), "defghijk");
    }

    /// COW 克隆：视图箱 clone 父 rc +1，两侧独立可变（克隆侧 append
    /// 物化，原侧视图保持）。
    #[test]
    fn test_view_cow_clone() {
        let src = "abcdefghijklmnopqrstuvwxyz012345";
        let v = Value::from_str(src);
        let sub = v.str_view_of(0, 16);
        let cloned = sub.clone();
        assert_eq!(cloned.as_str(), sub.as_str());
        let mut owned = cloned;
        assert!(owned.append_str_in_place("!"));
        assert_eq!(owned.as_str(), format!("{}!", &src[..16]));
        assert_eq!(sub.as_str(), &src[..16]); // 原视图不受克隆侧物化影响
    }

    /// 不可冻结面回落拷贝：内联父（≤16B）与 append 过的缓冲（cap !=
    /// len）——str_view_of 字节正确、不冻结父。
    #[test]
    fn test_view_fallback_copies() {
        let inline = Value::from_str("short"); // ≤16B 内联
        assert!(!inline.freeze_str_for_view(), "内联父不冻结");
        let sub = inline.str_view_of(1, 3);
        assert_eq!(sub.as_str(), "ho");

        let mut grown = Value::from_str("abcdefghijklmnopqrstuvwxyz012345");
        assert!(grown.append_str_in_place("MORE")); // cap 增长 → cap != len
        assert!(!grown.freeze_str_for_view(), "append 过的缓冲不冻结");
        let gsub = grown.str_view_of(0, 4);
        assert_eq!(gsub.as_str(), "abcd");
    }

    /// 视图化列表解析：冻结父上解析出视图元素（字节与 from_str 拷贝
    /// 路径逐字节一致）；反斜杠元素走折叠拷贝；空串/花括号/引号同形。
    #[test]
    fn test_parse_viewed_elements() {
        let cases = [
            "a b c",
            "{a b} {c} x{y}z",
            "\"q s\" plain",
            "a\\tb c\\nd",
            "  lead trail  ",
            "你好 世界",
            "",
        ];
        for src in cases {
            let v = Value::from_str(src);
            let viewed = parse_elements_viewed(&v, false).unwrap();
            let owned = parse_list_full(src).unwrap();
            assert_eq!(viewed.len(), owned.len(), "元素数不一致: {src:?}");
            for (a, b) in viewed.iter().zip(owned.iter()) {
                assert_eq!(a.as_str(), b.as_str(), "元素字节不一致: {src:?}");
                assert_eq!(a.char_len(), b.char_len());
                assert_eq!(a.as_int(), b.as_int());
            }
        }
    }

    /// 视图元素的独立性：解析出的视图元素 append/变异不回写父串，
    /// 也不影响兄弟元素。
    #[test]
    fn test_parse_viewed_independence() {
        let src = "element_one element_two element_three_extra_long";
        let v = Value::from_str(src);
        let list = v.as_list().unwrap();
        assert_eq!(list.len(), 3);
        let mut e0 = list[0].clone();
        assert!(e0.append_str_in_place("!"));
        assert_eq!(e0.as_str(), "element_one!");
        assert_eq!(v.as_str(), src);
        assert_eq!(list[1].as_str(), "element_two");
        assert_eq!(list[2].as_str(), "element_three_extra_long");
    }

    /// 视图的视图：解析出的元素（子视图，off0 > 0）再作解析父——区间
    /// 组合（子绝对偏移 = 父 off0 + 区间）与断言口径（相对父视图字节）
    /// 的钉形。
    #[test]
    fn test_parse_viewed_nested() {
        let src = "{a b} {c d} tail_part_longer";
        let v = Value::from_str(src);
        let list = v.as_list().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].as_str(), "a b");
        let nested = list[0].as_list().unwrap();
        // 元素字节 = "a b"——再解析得两个元素（视图组合的正确钉形）。
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].as_str(), "a");
        assert_eq!(nested[1].as_str(), "b");
        let tail = list[2].str_view_of(0, 4);
        assert_eq!(tail.as_str(), "tail");
        // 父串与兄弟元素不受嵌套解析影响。
        assert_eq!(v.as_str(), src);
        assert_eq!(list[1].as_str(), "c d");
    }

    #[test]
    fn test_delta32_concat_values_and_format_int() {
        // 0 parts -> cached empty
        assert_eq!(Value::concat_values(&[]).as_str(), "");
        // 1 part -> imm does NOT upgrade original Value
        let imm = Value::from_int(42);
        assert!(imm.is_imm());
        let single = Value::concat_values(&[imm.clone()]);
        assert_eq!(single.as_str(), "42");
        assert!(imm.is_imm());

        // 2 parts -> dominant v$i shape (inline <= 16B) and imm untouched
        let prefix = Value::from_str("v");
        let idx = Value::from_int(159_999);
        let joined = Value::concat_values(&[prefix.clone(), idx.clone()]);
        assert_eq!(joined.as_str(), "v159999");
        assert_eq!(joined.char_len(), 7);
        assert!(idx.is_imm());

        // Exact 16B boundary vs 17B heap spill (2 parts)
        let b16 = Value::concat_values(&[Value::from_str("abcdefgh"), Value::from_str("12345678")]);
        assert_eq!(b16.as_str(), "abcdefgh12345678");
        assert_eq!(b16.char_len(), 16);
        let b17 =
            Value::concat_values(&[Value::from_str("abcdefgh"), Value::from_str("123456789")]);
        assert_eq!(b17.as_str(), "abcdefgh123456789");
        assert_eq!(b17.char_len(), 17);

        // Multi-part (>=3): inline, spill, and repeated heap append
        let m_inline = Value::concat_values(&[
            Value::from_str("a"),
            Value::from_int(-99),
            Value::from_str("z"),
        ]);
        assert_eq!(m_inline.as_str(), "a-99z");
        let m_heap = Value::concat_values(&[
            Value::from_str("prefix_"),
            Value::from_int(12345),
            Value::from_str("_middle_"),
            Value::from_str("你好世界_tail_0123456789"),
        ]);
        assert_eq!(
            m_heap.as_str(),
            "prefix_12345_middle_你好世界_tail_0123456789"
        );
        assert_eq!(
            m_heap.char_len(),
            "prefix_12345_middle_你好世界_tail_0123456789"
                .chars()
                .count()
        );

        // Extreme i64 values (heap Int rep, 20 bytes for i64::MIN)
        let vmin = Value::from_int(i64::MIN);
        assert!(!vmin.is_imm());
        assert_eq!(vmin.as_str(), "-9223372036854775808");
        assert_eq!(vmin.as_int(), Some(i64::MIN));
        let vmax = Value::from_int(i64::MAX);
        assert!(!vmax.is_imm());
        assert_eq!(vmax.as_str(), "9223372036854775807");
        assert_eq!(vmax.as_int(), Some(i64::MAX));
    }

    #[test]
    fn test_delta32_dismantle_deep_and_freelist_recycle() {
        // Build nested list deeper than DROP_RECURSION_LIMIT (64) to exercise dismantle()
        let mut deep_list = Value::from_str("leaf_longer_than_16_bytes_for_heap_str");
        for i in 0..160 {
            deep_list = Value::from_list_cached(vec![deep_list, Value::from_int(i)]);
        }
        // Keep one shared clone mid-chain to exercise rc > 1 decrement inside dismantle
        let _shared = deep_list.clone();
        drop(deep_list);
        drop(_shared);

        // Deep nested dict (> 64 levels)
        let mut deep_dict = Value::from_str("dleaf");
        for _ in 0..96 {
            let mut m = DictMap::ordered();
            m.insert("k".to_string(), deep_dict);
            deep_dict = Value::from_dict_cached(m);
        }
        drop(deep_dict);

        // Exercise FREELIST pop/push + HeapStrBuf realloc/COW/clone
        let mut vals = Vec::with_capacity(64);
        for i in 0..64 {
            let mut v = Value::from_str("short");
            let c = v.clone();
            assert!(v.append_str_in_place(&format!("_grow_{}_0123456789abcdef", i)));
            assert!(v.append_str_in_place("_more_bytes_to_trigger_realloc_0123456789"));
            assert_eq!(c.as_str(), "short");
            assert_eq!(v.char_len(), v.as_str().chars().count());
            vals.push(v);
        }
        drop(vals);
        // Verify DROP_DEPTH was not leaked by deep dismantle
        DROP_DEPTH.with(|d| assert_eq!(d.get(), 0));
    }

    #[test]
    fn test_delta32_inline_heap_append_and_charlen() {
        // Inline boundary (0..=16) and heap promotion (>16)
        let mut v = Value::from_str("hello");
        assert_eq!(v.char_len(), 5);
        assert!(v.append_str_in_place(" world!")); // 12B, stays inline
        assert_eq!(v.as_str(), "hello world!");
        assert_eq!(v.char_len(), 12);
        assert!(v.append_str_in_place("1234")); // 16B exact boundary, stays inline
        assert_eq!(v.as_str(), "hello world!1234");
        assert_eq!(v.char_len(), 16);
        let shared = v.clone(); // COW test across promotion
        assert!(v.append_str_in_place("567890")); // 22B -> promotes to HeapStrBuf
        assert_eq!(v.as_str(), "hello world!1234567890");
        assert_eq!(v.char_len(), 22);
        assert_eq!(shared.as_str(), "hello world!1234");
        assert_eq!(shared.char_len(), 16);

        // Multi-byte UTF-8 inline & heap
        let mut u = Value::from_str("你好世界"); // 12B, 4 chars
        assert_eq!(u.char_len(), 4);
        assert!(u.append_str_in_place("测试字符")); // 24B, 8 chars -> HeapStrBuf
        assert_eq!(u.char_len(), 8);
        assert_eq!(u.as_str(), "你好世界测试字符");
    }

    #[test]
    fn test_delta32_miri_full_coverage() {
        // 1. UnsafeCell str_data three-state (Uninit -> Inline / Uninit -> Heap -> Uninit)
        //    under shared aliasing (rc == 2): clone A materializes, clone B reads.
        let mut m_small = DictMap::ordered();
        m_small.insert("a".to_string(), Value::from_int(1));
        let d_inline = Value::from_dict_cached(m_small);
        let d_inline_alias = d_inline.clone();
        assert_eq!(d_inline.as_str(), "a 1"); // Uninit -> Inline
        assert_eq!(d_inline_alias.as_str(), "a 1");
        assert_eq!(d_inline_alias.char_len(), 3);
        let mut d_inline_mut = d_inline;
        d_inline_mut
            .as_dict_mut()
            .unwrap()
            .insert("b".to_string(), Value::from_int(2));
        assert_eq!(d_inline_mut.as_str(), "a 1 b 2"); // COW + Uninit -> Inline
        assert_eq!(d_inline_alias.as_str(), "a 1");

        let mut m_big = DictMap::ordered();
        m_big.insert(
            "long_key_alpha".to_string(),
            Value::from_str("long_value_beta_12345"),
        );
        let mut d_heap = Value::from_dict_cached(m_big);
        let d_heap_alias = d_heap.clone();
        assert!(d_heap.as_str().len() > INLINE_STR_MAX); // Uninit -> Heap
        assert_eq!(d_heap.as_str(), d_heap_alias.as_str());
        assert_eq!(d_heap_alias.char_len(), d_heap.as_str().chars().count());
        drop(d_heap_alias);
        // Sole owner mutation invalidates HeapStrBuf (Heap -> Uninit) and re-materializes.
        d_heap
            .as_dict_mut()
            .unwrap()
            .insert("k2".to_string(), Value::from_str("v2"));
        assert!(d_heap.as_str().contains("k2 v2"));

        // Lazy Float / BigInt / List / Concat / Series materialization (Inline & Heap)
        let f = Value::from_float(3.5);
        let f2 = f.clone();
        assert_eq!(f.as_str(), "3.5");
        assert_eq!(f2.as_str(), "3.5");

        let big = Value::from_bigint(num_bigint::BigInt::from(10u64).pow(30));
        let big2 = big.clone();
        assert_eq!(big.as_str().len(), 31); // Uninit -> Heap
        assert_eq!(big2.as_str(), big.as_str());

        let mut l = Value::from_list_cached(vec![
            Value::from_str("elem_0123456789"),
            Value::from_str("elem_abcdefghij"),
        ]);
        assert!(l.as_str().len() > INLINE_STR_MAX);
        l.as_list_mut().unwrap().push(Value::from_int(7)); // Heap -> Uninit
        assert!(l.as_str().ends_with(" 7"));

        // Imm one-way upgrade & shared_heap_bits checks
        let unset = Value::unset();
        assert_eq!(unset.shared_heap_bits(), 0);
        let imm = Value::from_int(12345);
        assert_eq!(imm.shared_heap_bits(), 0);
        assert_eq!(imm.as_str(), "12345");
        assert_eq!(imm.as_imm_i64(), Some(12345));
        assert_eq!(imm.shared_heap_bits(), 0); // rc == 1
        let imm_clone = imm.clone();
        assert_ne!(imm.shared_heap_bits(), 0);
        assert_eq!(imm.shared_heap_bits(), imm_clone.shared_heap_bits());
        drop(imm_clone);

        // 2. HeapStrBuf alloc -> multi-realloc -> COW clone -> into_key_rc -> dealloc
        let mut h = Value::from_str("0123456789abcdef_initial_heap");
        assert_eq!(h.char_len(), 29);
        for step in 0..8 {
            assert!(h.append_str_in_place(&format!("_chunk{}_你好_0123456789", step)));
            assert_eq!(h.char_len(), h.as_str().chars().count());
        }
        let h_cow = h.clone();
        assert!(h.append_str_in_place("_forked_cow_tail")); // triggers heap_str_clone
        assert_ne!(h.as_str(), h_cow.as_str());
        assert_eq!(h.char_len(), h.as_str().chars().count());
        assert_eq!(h_cow.char_len(), h_cow.as_str().chars().count());
        let expected_h = h.as_str().to_string();
        let rc_key = h.into_key_rc(); // cap > len handover
        assert_eq!(&*rc_key, expected_h.as_str());
        drop(h_cow);

        // 3. FREELIST push-pop reuse across heterogeneous RepTags + thread-exit FreeList::drop
        let handle = std::thread::spawn(|| {
            for _ in 0..32 {
                let d = Value::from_dict_cached(DictMap::unordered());
                drop(d);
                let s = Value::from_str("heap_string_exceeding_16_bytes_for_reuse");
                drop(s);
                let l = Value::from_list_cached(vec![Value::from_int(1), Value::empty()]);
                drop(l);
                let b = Value::from_bigint(num_bigint::BigInt::from(1u64) << 100);
                let _ = b.as_str();
                drop(b);
            }
            // Exercise FREELIST_CAP overflow -> direct std::alloc::dealloc path
            let mut burst = Vec::with_capacity(FREELIST_CAP + 32);
            for i in 0..(FREELIST_CAP + 32) {
                burst.push(Value::from_str(if i % 2 == 0 {
                    "s"
                } else {
                    "longer_than_16_bytes_overflow"
                }));
            }
            drop(burst);
        });
        handle.join().unwrap();

        // 4. Deep dismantle (>64 levels) mixing List, Dict (Ordered + Unordered),
        //    materialized HeapStrBuf, RC_IMMORTAL (empty), and shared subtrees.
        let mut mixed = Value::from_str("deep_leaf_longer_than_16_bytes_heap");
        let mut kept_sub = Value::unset();
        for i in 0..96 {
            if i % 2 == 0 {
                let mut m = if i % 4 == 0 {
                    DictMap::ordered()
                } else {
                    DictMap::unordered()
                };
                m.insert("child".to_string(), mixed);
                m.insert("immortal".to_string(), Value::empty());
                mixed = Value::from_dict_cached(m);
            } else {
                mixed = Value::from_list_cached(vec![mixed, Value::from_int(i), Value::empty()]);
            }
            if i == 10 {
                let _ = mixed.as_str(); // materialize deep intermediate node
                kept_sub = mixed.clone();
            }
        }
        drop(mixed);
        assert!(!kept_sub.is_unset());
        drop(kept_sub);
        DROP_DEPTH.with(|d| assert_eq!(d.get(), 0));
    }

    #[test]
    fn test_value_from_str() {
        let v = Value::from_str("hello");
        assert_eq!(v.as_str(), "hello");
    }

    #[test]
    fn test_into_key_rc_handover_and_fallback() {
        // 长键（>内联上限）：独占堆串 → 缓冲整体转手为 Rc<str>。
        let long = "k".repeat(64);
        let v = Value::from_string(long.clone());
        let k = v.into_key_rc();
        assert_eq!(&*k, long.as_str());
        assert_eq!(std::rc::Rc::strong_count(&k), 1);

        // 短键（内联字节，无可移缓冲）：回退拷贝形，语义同值。
        let v = Value::from_str("k3");
        assert_eq!(&*v.into_key_rc(), "k3");

        // 共享箱（rc>1）：拷贝回退，原值不受影响。
        let v = Value::from_str("shared");
        let w = v.clone();
        let k = v.into_key_rc();
        assert_eq!(&*k, "shared");
        assert_eq!(w.as_str(), "shared");

        // 非串 rep（整数堆箱）：拷贝回退，按字符串形态。
        let v = Value::from_int(123456);
        assert_eq!(&*v.into_key_rc(), "123456");
    }

    #[test]
    fn test_value_from_int() {
        let v = Value::from_int(42);
        assert_eq!(v.as_str(), "42");
        assert_eq!(v.as_int(), Some(42));
    }

    #[test]
    fn test_value_from_bool() {
        let v = Value::from_bool(true);
        assert_eq!(v.as_str(), "1");
        assert_eq!(v.as_bool(), Some(true));
    }

    #[test]
    fn test_list_parsing() {
        let v = Value::from_str("a b c");
        let list = v.as_list().unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].as_str(), "a");
        assert_eq!(list[1].as_str(), "b");
        assert_eq!(list[2].as_str(), "c");
    }

    #[test]
    fn test_braced_list() {
        let v = Value::from_str("{a b} {c d}");
        let list = v.as_list().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].as_str(), "a b");
        assert_eq!(list[1].as_str(), "c d");
    }

    #[test]
    fn test_serialize_matches_tcl() {
        // Oracle outputs from tclsh 8.6.17 `list`.
        let cases: &[(&[&str], &str)] = &[
            (&["a}b"], "a\\}b"),
            (&["a{b"], "a\\{b"),
            (&["a{b}c"], "a{b}c"),
            (&["a{b}c{d"], "a\\{b\\}c\\{d"),
            (&["a b"], "{a b}"),
            (&["a\nb"], "{a\nb}"),
            (&[""], "{}"),
            (&["\\"], "\\\\"),
            (&["\\n"], "{\\n}"),
            (&["a\"b"], "a\\\"b"),
            (&["a]b"], "a\\]b"),
            (&["a[b"], "{a[b}"),
            (&["a$b"], "{a$b}"),
            (&["a;b"], "{a;b}"),
            (&["{"], "\\{"),
            (&["}"], "\\}"),
            (&["#foo"], "{#foo}"),
            (&["a", "#foo"], "a #foo"),
            (&["#", "#"], "{#} #"),
            (&["#{"], "\\#\\{"),
            (&["a", "#{"], "a #\\{"),
            (&["\""], "{\"}"),
            (&["a] b"], "{a] b}"),
            (&["{a}"], "{{a}}"),
            (&["a\x0bb"], "{a\x0bb}"),
        ];
        for (items, expected) in cases {
            let vals: Vec<Value> = items.iter().map(|s| Value::from_str(s)).collect();
            assert_eq!(serialize_list(&vals), *expected, "items: {:?}", items);
        }
    }

    #[test]
    fn test_list_round_trip() {
        let items = [
            "a}b", "{a}", "", "\\", "\\n", "a\nb", "\u{0}x", "#hash", "a\"b", " lead", "trail ",
            "x{y}z", "中", "\u{1} ",
        ];
        for item in items {
            let list = Value::from_list(&[Value::from_str(item)]);
            let parsed = list.as_list().unwrap();
            assert_eq!(parsed.len(), 1, "serialized: {}", list.as_str());
            assert_eq!(parsed[0].as_str(), item, "serialized: {}", list.as_str());
        }
    }

    #[test]
    fn test_parse_malformed_lists() {
        assert!(Value::from_str("{").as_list().is_none());
        assert!(Value::from_str("a {b").as_list().is_none());
        assert!(Value::from_str("\"abc").as_list().is_none());
        assert!(Value::from_str("{a}b").as_list().is_none());
        assert!(Value::from_str("\"a\"b").as_list().is_none());
        let err = Value::from_str("{").as_list_strict().unwrap_err();
        assert_eq!(err.message, "unmatched open brace in list");
        assert_eq!(err.code, "TCL VALUE LIST BRACE");
        let err = Value::from_str("\"a").as_list_strict().unwrap_err();
        assert_eq!(err.message, "unmatched open quote in list");
        let err = Value::from_str("{a}b").as_list_strict().unwrap_err();
        assert_eq!(
            err.message,
            "list element in braces followed by \"b\" instead of space"
        );
        assert_eq!(err.code, "TCL VALUE LIST JUNK");
    }

    #[test]
    fn test_parse_backslash_collapse() {
        let v = Value::from_str("a\\}b");
        let list = v.as_list().unwrap();
        assert_eq!(list[0].as_str(), "a}b");
        let v = Value::from_str("a\\nb");
        assert_eq!(v.as_list().unwrap()[0].as_str(), "a\nb");
        let v = Value::from_str("a\\x41b");
        assert_eq!(v.as_list().unwrap()[0].as_str(), "aAb");
        let v = Value::from_str("q\\q");
        assert_eq!(v.as_list().unwrap()[0].as_str(), "qq");
        // Trailing backslash in a bare element is kept.
        let v = Value::from_str("a\\");
        assert_eq!(v.as_list().unwrap()[0].as_str(), "a\\");
        // Backslash-newline folds to a single space.
        let v = Value::from_str("a\\\n  b");
        assert_eq!(v.as_list().unwrap()[0].as_str(), "a b");
    }

    #[test]
    fn test_parse_braced_literal_backslashes() {
        // Inside braces, backslashes are literal (only affect brace counting).
        let v = Value::from_str("{a\\}b}");
        let list = v.as_list().unwrap();
        assert_eq!(list[0].as_str(), "a\\}b");
        // `{\}` is an unmatched brace: the \} does not close the element.
        assert!(Value::from_str("{\\}").as_list().is_none());
    }
}
