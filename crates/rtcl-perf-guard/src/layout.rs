//! Compile-time cache-line alignment and stack-size layout assertions.

use core::ops::{Deref, DerefMut};

/// Target L1 cache line size in bytes (x86_64 / aarch64 / common wasm hosts).
pub const CACHE_LINE_SIZE: usize = 64;

/// Recommended ceiling for small stack-resident / inline data objects (1 cache line).
pub const STACK_SMALL_MAX: usize = 64;

/// Rust Performance Book threshold above which copies lower to `memcpy` (2 cache lines).
pub const STACK_COPY_MAX: usize = 128;

/// Wrapper guaranteeing 64-byte cache-line alignment for hot structures,
/// slab headers, freelist heads, and VM state blocks.
#[repr(C, align(64))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CacheLineAligned<T>(pub T);

impl<T> CacheLineAligned<T> {
    #[inline]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    #[inline]
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> Deref for CacheLineAligned<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> DerefMut for CacheLineAligned<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Compile-time check that a hot structure is aligned to a 64-byte cache line
/// (`#[repr(align(64))]` or wrapped in `CacheLineAligned<T>`).
///
/// Optionally enforces an upper bound on `size_of::<T>()`.
///
/// ```rust
/// use rtcl_perf_guard::assert_cache_line_aligned;
///
/// #[repr(C, align(64))]
/// struct HotHeader {
///     pc: u32,
///     sp: u32,
///     epoch: u64,
/// }
///
/// assert_cache_line_aligned!(HotHeader);
/// assert_cache_line_aligned!(HotHeader, max_size = 64);
/// ```
///
/// Unaligned hot structs fail to compile:
///
/// ```compile_fail
/// use rtcl_perf_guard::assert_cache_line_aligned;
///
/// #[repr(C)]
/// struct UnalignedHot {
///     pc: u32,
///     sp: u32,
/// }
///
/// assert_cache_line_aligned!(UnalignedHot);
/// ```
#[macro_export]
macro_rules! assert_cache_line_aligned {
    ($ty:ty) => {
        const _: () = {
            assert!(
                ::core::mem::align_of::<$ty>() >= $crate::CACHE_LINE_SIZE,
                "hot type must be cache-line aligned (add #[repr(align(64))] or wrap in CacheLineAligned)"
            );
            assert!(
                ::core::mem::align_of::<$ty>() % $crate::CACHE_LINE_SIZE == 0,
                "hot type alignment must be a multiple of 64-byte cache line"
            );
        };
    };
    ($ty:ty, max_size = $max:expr) => {
        const _: () = {
            assert!(
                ::core::mem::align_of::<$ty>() >= $crate::CACHE_LINE_SIZE,
                "hot type must be cache-line aligned (add #[repr(align(64))] or wrap in CacheLineAligned)"
            );
            assert!(
                ::core::mem::align_of::<$ty>() % $crate::CACHE_LINE_SIZE == 0,
                "hot type alignment must be a multiple of 64-byte cache line"
            );
            assert!(
                ::core::mem::size_of::<$ty>() <= $max,
                "hot type exceeded max_size budget"
            );
        };
    };
}

/// Compile-time check for dense sub-cache-line types (e.g. `Value` = 8B, `OpCode` = 16B,
/// 32B half-cache-line heap box) stored in arrays, arenas, or freelists.
///
/// Verifies:
/// 1. `size_of::<T>() == exact_size`
/// 2. `exact_size` evenly divides 64B (`64 % exact_size == 0`, so contiguous arrays never straddle lines)
/// 3. `align_of::<T>() >= exact_size` (even standalone allocations cannot straddle a cache line)
///
/// A 24-byte type (does not divide 64B) fails to compile:
///
/// ```compile_fail
/// use rtcl_perf_guard::assert_cache_line_packed;
///
/// #[repr(C)]
/// struct Bad24([u64; 3]);
/// assert_cache_line_packed!(Bad24, exact_size = 24);
/// ```
#[macro_export]
macro_rules! assert_cache_line_packed {
    ($ty:ty, exact_size = $sz:expr) => {
        const _: () = {
            const SZ: usize = $sz;
            assert!(SZ > 0 && SZ <= $crate::CACHE_LINE_SIZE, "packed size must be in 1..=64");
            assert!(
                $crate::CACHE_LINE_SIZE % SZ == 0,
                "packed type size must evenly divide 64-byte cache line (8, 16, 32, or 64)"
            );
            assert!(
                ::core::mem::size_of::<$ty>() == SZ,
                "packed type size drifted from exact_size"
            );
            assert!(
                ::core::mem::align_of::<$ty>() >= SZ,
                "packed type alignment must be >= exact_size to prevent cache-line straddling"
            );
        };
    };
}

/// Explicitly documented variant of [`assert_cache_line_packed!`] for sub-aligned
/// half/quarter-cache-line types (for example `ValueInner`: 32B exact size, 8B align)
/// where upgrading alignment to `exact_size` is deferred or intentionally omitted.
///
/// Requires a non-empty `reason` string so the relaxation remains auditable.
#[macro_export]
macro_rules! assert_cache_line_packed_relaxed {
    ($ty:ty, exact_size = $sz:expr, min_align = $align:expr, reason = $reason:literal) => {
        const _: () = {
            const SZ: usize = $sz;
            const MIN_A: usize = $align;
            const _REASON: &str = $reason;
            assert!(!_REASON.is_empty(), "relaxation reason must be non-empty");
            assert!(SZ > 0 && SZ <= $crate::CACHE_LINE_SIZE, "packed size must be in 1..=64");
            assert!(
                $crate::CACHE_LINE_SIZE % SZ == 0,
                "packed type size must evenly divide 64-byte cache line"
            );
            assert!(
                ::core::mem::size_of::<$ty>() == SZ,
                "packed type size drifted from exact_size"
            );
            assert!(
                ::core::mem::align_of::<$ty>() >= MIN_A,
                "packed type alignment dropped below min_align"
            );
        };
    };
}

/// Compile-time check that a small data object stays compact enough for stack / inline
/// storage (default budget: 64 bytes = 1 cache line).
///
/// Oversized types fail to compile:
///
/// ```compile_fail
/// use rtcl_perf_guard::assert_stack_object;
///
/// struct TooBig([u8; 128]);
/// assert_stack_object!(TooBig);
/// ```
#[macro_export]
macro_rules! assert_stack_object {
    ($ty:ty) => {
        $crate::assert_stack_object!($ty, max_size = $crate::STACK_SMALL_MAX);
    };
    ($ty:ty, max_size = $max:expr) => {
        const _: () = {
            assert!(
                ::core::mem::size_of::<$ty>() <= $max,
                "small stack object exceeded stack size budget (shrink fields or box rare cold arms)"
            );
        };
    };
}

/// Compile-time check that an element stored in bulk inside an Arena/Pool remains compact.
#[macro_export]
macro_rules! assert_arena_item {
    ($ty:ty) => {
        $crate::assert_arena_item!($ty, max_size = $crate::STACK_SMALL_MAX);
    };
    ($ty:ty, max_size = $max:expr) => {
        const _: () = {
            assert!(
                ::core::mem::size_of::<$ty>() > 0,
                "zero-sized types do not need arena storage"
            );
            assert!(
                ::core::mem::size_of::<$ty>() <= $max,
                "arena item exceeded compact size budget"
            );
        };
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C, align(64))]
    struct AlignedHot {
        a: u64,
        b: u64,
    }

    #[repr(transparent)]
    struct Handle8(u64);

    #[repr(C, align(32))]
    struct HalfLine32([u64; 4]);

    #[repr(C)]
    struct Relaxed32([u64; 4]);

    assert_cache_line_aligned!(AlignedHot, max_size = 64);
    assert_cache_line_aligned!(CacheLineAligned<u64>, max_size = 64);
    assert_cache_line_packed!(Handle8, exact_size = 8);
    assert_cache_line_packed!(HalfLine32, exact_size = 32);
    assert_cache_line_packed_relaxed!(
        Relaxed32,
        exact_size = 32,
        min_align = 8,
        reason = "mirrors current ValueInner 32B/8B layout"
    );
    assert_stack_object!(Handle8);
    assert_arena_item!(HalfLine32, max_size = 32);

    #[test]
    fn cache_line_wrapper_deref() {
        let mut x = CacheLineAligned::new(42u64);
        assert_eq!(*x, 42);
        *x = 99;
        assert_eq!(x.into_inner(), 99);
    }
}
