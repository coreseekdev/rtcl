//! Contiguous, leak-free Arena / Pool containers with 4-byte `NonZeroU32` handles.
//!
//! Designed to replace scattered per-object heap allocations (`Vec<Box<T>>`, `Vec<Rc<T>>`,
//! `Map<K, Box<V>>`) with cache-friendly contiguous memory that frees in O(1) when the
//! owning `Interp` / subsystem drops.

use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;
use core::hash::{Hash, Hasher};
use core::marker::PhantomData;
use core::num::NonZeroU32;

/// 4-byte typed index handle into a [`DenseArena`] or [`PoolArena`].
///
/// Uses `NonZeroU32` so `Option<Handle<T>>` also occupies exactly 4 bytes (niche optimization).
#[repr(transparent)]
pub struct Handle<T> {
    raw: NonZeroU32,
    _marker: PhantomData<fn() -> T>,
}

const _: () = assert!(core::mem::size_of::<Handle<u8>>() == 4);
const _: () = assert!(core::mem::size_of::<Option<Handle<u8>>>() == 4);

impl<T> Handle<T> {
    #[inline]
    fn from_index(idx: usize) -> Self {
        let one_based = u32::try_from(idx)
            .ok()
            .and_then(|n| n.checked_add(1))
            .and_then(NonZeroU32::new)
            .expect("arena capacity overflowed u32::MAX - 1");
        Self {
            raw: one_based,
            _marker: PhantomData,
        }
    }

    #[inline]
    pub const fn index(self) -> usize {
        (self.raw.get() - 1) as usize
    }

    #[inline]
    pub const fn as_u32(self) -> u32 {
        self.raw.get()
    }
}

impl<T> Clone for Handle<T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Handle<T> {}

impl<T> PartialEq for Handle<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl<T> Eq for Handle<T> {}

impl<T> PartialOrd for Handle<T> {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Handle<T> {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        self.raw.cmp(&other.raw)
    }
}

impl<T> Hash for Handle<T> {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl<T> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Handle").field(&self.raw.get()).finish()
    }
}

/// Append-only contiguous arena for bulk small objects that share a lifetime
/// (e.g. AST nodes, IR blocks, compiled literals).
#[repr(C, align(64))]
#[derive(Debug)]
pub struct DenseArena<T> {
    items: Vec<T>,
}

impl<T> Default for DenseArena<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T> DenseArena<T> {
    #[inline]
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            items: Vec::with_capacity(cap),
        }
    }

    #[inline]
    pub fn alloc(&mut self, value: T) -> Handle<T> {
        let idx = self.items.len();
        self.items.push(value);
        Handle::from_index(idx)
    }

    #[inline]
    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        self.items.get(handle.index())
    }

    #[inline]
    pub fn get_mut(&mut self, handle: Handle<T>) -> Option<&mut T> {
        self.items.get_mut(handle.index())
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.items.clear();
    }

    #[inline]
    pub fn as_slice(&self) -> &[T] {
        &self.items
    }
}

enum PoolSlot<T> {
    Occupied(T),
    Vacant { next_free: Option<u32> },
}

/// Recyclable contiguous object pool (freelist-backed arena) for bulk small objects
/// that are frequently created and destroyed (e.g. OO objects, channels, call metadata).
///
/// Frees all backing memory cleanly on `Drop`; zero per-object `malloc`/`free`.
#[repr(C, align(64))]
pub struct PoolArena<T> {
    slots: Vec<PoolSlot<T>>,
    free_head: Option<u32>,
    live: usize,
}

impl<T> Default for PoolArena<T> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<T> PoolArena<T> {
    #[inline]
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free_head: None,
            live: 0,
        }
    }

    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            slots: Vec::with_capacity(cap),
            free_head: None,
            live: 0,
        }
    }

    #[inline]
    pub fn alloc(&mut self, value: T) -> Handle<T> {
        self.live += 1;
        if let Some(idx) = self.free_head {
            let slot = &mut self.slots[idx as usize];
            let next = match *slot {
                PoolSlot::Vacant { next_free } => next_free,
                PoolSlot::Occupied(_) => unreachable!("corrupted PoolArena freelist"),
            };
            self.free_head = next;
            *slot = PoolSlot::Occupied(value);
            Handle::from_index(idx as usize)
        } else {
            let idx = self.slots.len();
            self.slots.push(PoolSlot::Occupied(value));
            Handle::from_index(idx)
        }
    }

    #[inline]
    pub fn free(&mut self, handle: Handle<T>) -> Option<T> {
        let idx = handle.index();
        let slot = self.slots.get_mut(idx)?;
        if matches!(slot, PoolSlot::Vacant { .. }) {
            return None;
        }
        let prev = core::mem::replace(
            slot,
            PoolSlot::Vacant {
                next_free: self.free_head,
            },
        );
        self.free_head = Some(idx as u32);
        self.live -= 1;
        match prev {
            PoolSlot::Occupied(v) => Some(v),
            PoolSlot::Vacant { .. } => unreachable!(),
        }
    }

    #[inline]
    pub fn get(&self, handle: Handle<T>) -> Option<&T> {
        match self.slots.get(handle.index())? {
            PoolSlot::Occupied(v) => Some(v),
            PoolSlot::Vacant { .. } => None,
        }
    }

    #[inline]
    pub fn get_mut(&mut self, handle: Handle<T>) -> Option<&mut T> {
        match self.slots.get_mut(handle.index())? {
            PoolSlot::Occupied(v) => Some(v),
            PoolSlot::Vacant { .. } => None,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.live
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    #[inline]
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    #[inline]
    pub fn clear(&mut self) {
        self.slots.clear();
        self.free_head = None;
        self.live = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assert_cache_line_aligned;

    assert_cache_line_aligned!(DenseArena<u64>);
    assert_cache_line_aligned!(PoolArena<u64>);

    #[test]
    fn dense_arena_basic() {
        let mut a = DenseArena::with_capacity(8);
        let h1 = a.alloc(10u32);
        let h2 = a.alloc(20u32);
        assert_eq!(a.get(h1), Some(&10));
        assert_eq!(a.get(h2), Some(&20));
        assert_eq!(a.len(), 2);
    }

    #[test]
    fn pool_arena_recycles_slots() {
        let mut p = PoolArena::with_capacity(4);
        let h1 = p.alloc(100u32);
        let h2 = p.alloc(200u32);
        assert_eq!(p.free(h1), Some(100));
        assert_eq!(p.get(h1), None);
        assert_eq!(p.len(), 1);
        let h3 = p.alloc(300u32);
        assert_eq!(h3.index(), h1.index());
        assert_eq!(p.get(h3), Some(&300));
        assert_eq!(p.get(h2), Some(&200));
        assert_eq!(p.len(), 2);
    }
}
