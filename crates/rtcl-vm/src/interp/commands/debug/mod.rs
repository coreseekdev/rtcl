//! Debug / introspection **command view** layer.
//!
//! Core interpreter records debug registers (`interp/debug.rs`); this module
//! only parses command arguments and renders/updates them through the
//! `DebugView` read API and `DebugState` registration API.

pub mod info;
pub mod trace;
