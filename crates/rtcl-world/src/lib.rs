//! rtcl-world — wasm-world primitives for rtcl.
//!
//! Four layers, matching the design note `specs/WASM-WORLD-2026-12.md`:
//!
//! 1. [`package`]: a deterministic stored ZIP package (`rtcl.package`
//!    manifest + Tcl scripts + separately built wasm modules), plus
//!    integrity checks.
//! 2. [`debug`]: wasm section inspection/stripping and the `rtcl.debug`
//!    source map custom section used by both the `rtcl-pkg` tool and
//!    `rtcl-jit` bundles.
//! 3. [`epoch`]: Smalltalk-style module generations. Every module version
//!    carries an epoch; swaps are staged then committed atomically, old
//!    in-flight calls finish on their captured generation, and retired
//!    versions are reaped once quiescent.
//! 4. [`world`] / [`snapshot`]: an isolated Tcl world (own interpreter,
//!    virtual clock, captured console, module registry) with portable
//!    state snapshots, restore and fork.

pub mod debug;
pub mod epoch;
pub mod package;
#[cfg(feature = "interp")]
pub mod snapshot;
#[cfg(feature = "interp")]
pub mod world;

/// Unified error for the native world/tooling layer. Kept small (String)
/// because this crate is cold-path host tooling, not the interpreter hot path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldError(pub String);

impl WorldError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

impl std::fmt::Display for WorldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for WorldError {}

impl From<std::io::Error> for WorldError {
    fn from(e: std::io::Error) -> Self {
        Self(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, WorldError>;

/// FNV-1a 64-bit content hash (hex form). Matches JS `fnv1a64Hex` in
/// `www/world.js` so package integrity can be checked on both sides.
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn fnv1a64_hex(bytes: &[u8]) -> String {
    format!("{:016x}", fnv1a64(bytes))
}

/// CRC-32 (IEEE 802.3, reflected polynomial) used by the stored ZIP reader
/// and writer. Kept local so the crate has no third-party dependencies.
pub fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in bytes {
        let mut c = (crc ^ u32::from(b)) & 0xff;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            };
        }
        crc = (crc >> 8) ^ c;
    }
    !crc
}
