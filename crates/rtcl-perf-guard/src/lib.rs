//! Performance layout guards and zero-leak Arena primitives for `rtcl`.
//!
//! This crate is `#![no_std]` + `alloc` with zero external dependencies so it can be
//! used uniformly across native, embedded, and `wasm32-unknown-unknown` builds.
//!
//! # Pillars
//! 1. **Cache-Line Layout Guards** (`layout`): compile-time assertions ensuring hot
//!    structures are either 64-byte cache-line aligned (`#[repr(align(64))]`) or
//!    cleanly packed into sub-multiples of 64 bytes (8/16/32B) with no accidental bloat.
//! 2. **Stack-First Small Objects** (`layout`): compile-time size ceilings verifying
//!    small types remain cheap to keep on the stack / inline instead of heap-boxed.
//! 3. **Arena / Pool Memory Management** (`arena`, `string_arena`): contiguous,
//!    drop-freed pools returning 4-byte `NonZeroU32` handles (`Option<Handle<T>>` = 4B),
//!    replacing `Rc<str>`, `Vec<Box<T>>`, `Rc<RefCell<...>>`, and `Box::leak`.

#![no_std]

extern crate alloc;

pub mod arena;
pub mod layout;
pub mod string_arena;

pub use arena::{DenseArena, Handle, PoolArena};
pub use layout::{CacheLineAligned, CACHE_LINE_SIZE, STACK_COPY_MAX, STACK_SMALL_MAX};
pub use string_arena::{StringArena, SymId};
