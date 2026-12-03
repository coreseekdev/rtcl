//! Zero-`Rc<str>`, zero-`Box::leak` string interner backed by a single contiguous byte buffer.
//!
//! Every interned string is stored once in `bytes: Vec<u8>`, referenced by an 8-byte
//! `(off: u32, len: u32)` span and addressed externally via a 4-byte `SymId` (`NonZeroU32`).
//! The lookup index is an inline open-addressed FxHash table (`Vec<u32>`, 0 = empty),
//! avoiding both `std::collections::HashMap` (SipHash) and per-bucket `Vec<u32>` allocations.
//! All memory is released automatically when `StringArena` drops.

use alloc::vec;
use alloc::vec::Vec;
use core::num::NonZeroU32;

/// 4-byte interned symbol handle (`Option<SymId>` is also 4 bytes via niche optimization).
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymId(NonZeroU32);

const _: () = assert!(core::mem::size_of::<SymId>() == 4);
const _: () = assert!(core::mem::size_of::<Option<SymId>>() == 4);

impl SymId {
    #[inline]
    fn from_index(idx: usize) -> Self {
        let raw = u32::try_from(idx)
            .ok()
            .and_then(|n| n.checked_add(1))
            .and_then(NonZeroU32::new)
            .expect("StringArena symbol count overflowed u32::MAX - 1");
        Self(raw)
    }

    #[inline]
    pub const fn index(self) -> usize {
        (self.0.get() - 1) as usize
    }

    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.0.get()
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct StrSpan {
    off: u32,
    len: u32,
}

const _: () = assert!(core::mem::size_of::<StrSpan>() == 8);

/// Contiguous, drop-freed string interner for interpreter identifiers
/// (namespaces, commands, classes, methods, variable names).
#[repr(C, align(64))]
pub struct StringArena {
    bytes: Vec<u8>,
    spans: Vec<StrSpan>,
    /// Power-of-two open-addressed table storing 1-based `SymId` raw values (0 = empty).
    buckets: Vec<u32>,
}

impl Default for StringArena {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl StringArena {
    #[inline]
    pub const fn new() -> Self {
        Self {
            bytes: Vec::new(),
            spans: Vec::new(),
            buckets: Vec::new(),
        }
    }

    pub fn with_capacity(strings: usize, total_bytes: usize) -> Self {
        let bucket_cap = if strings == 0 {
            0
        } else {
            (strings.saturating_mul(2)).next_power_of_two().max(16)
        };
        Self {
            bytes: Vec::with_capacity(total_bytes),
            spans: Vec::with_capacity(strings),
            buckets: vec![0; bucket_cap],
        }
    }

    /// Intern `s` and return its 4-byte `SymId`.
    /// Existing symbols incur zero allocation and return the same `SymId`.
    pub fn intern(&mut self, s: &str) -> SymId {
        let hash = fx_hash_bytes(s.as_bytes());
        if !self.buckets.is_empty() {
            let mask = self.buckets.len() - 1;
            let mut slot = (hash as usize) & mask;
            loop {
                let entry = self.buckets[slot];
                if entry == 0 {
                    break;
                }
                let id = SymId(NonZeroU32::new(entry).expect("non-zero bucket entry"));
                if self.get(id) == s {
                    return id;
                }
                slot = (slot + 1) & mask;
            }
        }

        // Grow table when load factor would exceed ~70%.
        if self.buckets.is_empty() || (self.spans.len() + 1) * 10 >= self.buckets.len() * 7 {
            let new_cap = if self.buckets.is_empty() {
                32
            } else {
                self.buckets.len() * 2
            };
            self.rehash(new_cap);
        }

        let off = u32::try_from(self.bytes.len()).expect("StringArena byte buffer > 4GiB");
        let len = u32::try_from(s.len()).expect("single interned string > 4GiB");
        self.bytes.extend_from_slice(s.as_bytes());
        let idx = self.spans.len();
        self.spans.push(StrSpan { off, len });
        let id = SymId::from_index(idx);

        let mask = self.buckets.len() - 1;
        let mut slot = (hash as usize) & mask;
        while self.buckets[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        self.buckets[slot] = id.as_u32();
        id
    }

    /// Lookup `s` without allocating or mutating the arena.
    pub fn lookup(&self, s: &str) -> Option<SymId> {
        if self.buckets.is_empty() {
            return None;
        }
        let mask = self.buckets.len() - 1;
        let mut slot = (fx_hash_bytes(s.as_bytes()) as usize) & mask;
        loop {
            let entry = self.buckets[slot];
            if entry == 0 {
                return None;
            }
            let id = SymId(NonZeroU32::new(entry)?);
            if self.get(id) == s {
                return Some(id);
            }
            slot = (slot + 1) & mask;
        }
    }

    /// Resolve a `SymId` back to its UTF-8 string slice in O(1).
    #[inline]
    pub fn get(&self, id: SymId) -> &str {
        let span = self.spans[id.index()];
        let start = span.off as usize;
        let end = start + span.len as usize;
        // Safety: only valid UTF-8 `&str` slices are ever appended to `self.bytes`.
        core::str::from_utf8(&self.bytes[start..end]).expect("StringArena contains valid UTF-8")
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    #[inline]
    pub fn bytes_used(&self) -> usize {
        self.bytes.len()
    }

    pub fn clear(&mut self) {
        self.bytes.clear();
        self.spans.clear();
        self.buckets.fill(0);
    }

    fn rehash(&mut self, new_cap: usize) {
        debug_assert!(new_cap.is_power_of_two());
        let mut new_buckets = vec![0u32; new_cap];
        let mask = new_cap - 1;
        for (idx, span) in self.spans.iter().enumerate() {
            let start = span.off as usize;
            let end = start + span.len as usize;
            let hash = fx_hash_bytes(&self.bytes[start..end]);
            let mut slot = (hash as usize) & mask;
            while new_buckets[slot] != 0 {
                slot = (slot + 1) & mask;
            }
            new_buckets[slot] = (idx as u32) + 1;
        }
        self.buckets = new_buckets;
    }
}

/// Fast non-cryptographic FxHash over byte slices (no SipHash overhead).
#[inline]
fn fx_hash_bytes(mut bytes: &[u8]) -> u64 {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let mut hash: u64 = 0;
    while bytes.len() >= 8 {
        let word = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[8..];
    }
    if bytes.len() >= 4 {
        let word = u64::from(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        hash = (hash.rotate_left(5) ^ word).wrapping_mul(K);
        bytes = &bytes[4..];
    }
    for &b in bytes {
        hash = (hash.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assert_cache_line_aligned;

    assert_cache_line_aligned!(StringArena);

    #[test]
    fn intern_dedup_and_lookup() {
        let mut arena = StringArena::new();
        let a = arena.intern("::oo::class");
        let b = arena.intern("::oo::object");
        let a2 = arena.intern("::oo::class");
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_eq!(arena.get(a), "::oo::class");
        assert_eq!(arena.get(b), "::oo::object");
        assert_eq!(arena.lookup("::oo::object"), Some(b));
        assert_eq!(arena.lookup("::missing"), None);
        assert_eq!(arena.len(), 2);
    }

    #[test]
    fn intern_many_triggers_rehash() {
        let mut arena = StringArena::new();
        let mut ids = Vec::with_capacity(256);
        for i in 0..256u32 {
            let s = alloc::format!("::ns::sym_{i}");
            ids.push(arena.intern(&s));
        }
        for (i, &id) in ids.iter().enumerate() {
            let s = alloc::format!("::ns::sym_{i}");
            assert_eq!(arena.get(id), s);
            assert_eq!(arena.lookup(&s), Some(id));
        }
    }
}
