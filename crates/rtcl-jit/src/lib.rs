//! rtcl-jit — compile rtcl ByteCode to WebAssembly modules（ABI v2.1，
//! 设计文档 `docs/JIT-WASM-GC.md` §3）。
//!
//! JIT is ByteCode's second consumer (rtcl-core's `vm_exec` is the first):
//! it takes a [`rtcl_ir::ByteCode`] produced by `rtcl-parser`'s compiler and
//! emits a small self-contained wasm module per compilation unit
//! (Mono jiterpreter model).  M1' architecture:
//!
//! - **值表示 = tagged i64**（与宿主 `Value` 8 字节形状同构，§2 三原则）:
//!   bit0=1 → i63 立即数；bit0=0 → 宿主 arena 句柄；bits==2 → 错误哨兵。
//! - **ABI v2.1**（§3 全文见 [`abi`]）：宿主 import `rtcl`（函数 +
//!   fuel/epoch/caching 可变 global）；`run() -> i32` 返回 Tcl result
//!   code（STALE=5 = epoch 失效）。
//! - **Int 快车道**（§4）：比较免 untag、add/sub 内联+范围检查、mul 高
//!   32 位检查、div/mod 全走宿主、位运算内联；守卫失败调 `binary_op`
//!   宿主兜底（shimmer/bignum/报错全在宿主）。
//! - **fuel/epoch imported mutable globals**（§3）：循环回边 fuel 自减、
//!   入口+回边 epoch 比对——`while {1} {}` 类死循环受步数预算约束。
//! - **nanopass 管线**（§7.3）：`pass::` 下 L0→L1→L2→L3→L4 的单职责
//!   pass 链，每 pass 可 golden 测试，`check::` 为逐层校验器。
//! - **回退两粒度**（§2）：编译拒绝（整单元留解释器）vs 守卫回退
//!   （运行时调宿主 full-semantics import 继续）。
//!
//! Platform: the emitter is pure Rust and compiles everywhere.  Engines are
//! feature-gated — `jit-wasm` (js-sys), `jit-native` (wasmtime), `jit-exec`
//! (wasmi in-process executor + `jitsh` binary).  wasip1 / embedded no_std
//! never JIT.
//!
//! 运行时 JIT 平台边界（HANDOFF §3 / specs/JIT-SINGLE-PATH-WASM-ONLY-2026-12.md）：
//! 只有 wasm 目标可以编译并执行 guest wasm（`wasm-host` / `jit-wasm`）。
//! native 只允许构建 wasm 产物的 AOT 面（`aot` / `aot-core`），以及显式的
//! dev/oracle 执行体（`jit-exec` / `jit-native`，jitsh/judge/bench）。误配
//! 在编译期直接报错，不做运行期静默回退。
// M2 seam：proc-body 钩子拿 &mut Interp，而 wasmi/wasmtime 的 Store
// 要求 Host 拥有其数据——Host 改持 *mut Interp（单线程同步执行期间
// 调用方借用天然有效，钩子返回后指针即弃）。deny 允许模块级 allow
// 收窄 unsafe 的范围（forbid 无法被覆盖）。
#![deny(unsafe_code)]

#[cfg(all(feature = "jit-wasm", not(target_family = "wasm")))]
compile_error!("jit-wasm 仅用于 wasm 目标（运行时 JIT 平台边界）");
#[cfg(all(feature = "wasm-host", not(target_family = "wasm")))]
compile_error!("wasm-host 仅用于 wasm 目标（运行时 JIT 平台边界）");

/// 环境开关读取（wasm32/wasm64 安全）：std::env 在 wasm32-unknown-unknown 上
/// 直接 panic（unsupported）——wasm 构建恒 false（宿主可经 JS/WASI 侧的
/// 其它通道配置）。
pub(crate) fn env_enabled(name: &str) -> bool {
    #[cfg(target_family = "wasm")]
    {
        let _ = name;
        false
    }
    #[cfg(not(target_family = "wasm"))]
    {
        #[expect(
            clippy::disallowed_methods,
            reason = "宿主边界开关：进程生命周期内 OnceLock 只读一次，非热路径"
        )]
        let v = std::env::var_os(name);
        v.is_some()
    }
}

/// C2d 尾调用开关：native 默认随 RTCL_JIT_TAIL 环境变量；wasm 轨默认
/// 关（env 不可达），经 `::rtcl::jit tail on|off` 运行时切换。原子读
/// 进发射门（每单元发射期一次，非热路径）。
static TAIL_ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 尾调用发射门（RTCL_JIT_TAIL / ::rtcl::jit tail）。
pub(crate) fn tail_enabled() -> bool {
    #[cfg(target_family = "wasm")]
    {
        TAIL_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
    }
    #[cfg(not(target_family = "wasm"))]
    {
        static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // 进程级一次性开关读取（OnceLock 缓存）——非热路径 env 查找。
        #[expect(
            clippy::disallowed_methods,
            reason = "进程级一次性开关读取（OnceLock 缓存）——非热路径 env 查找"
        )]
        let tail_env = std::env::var_os("RTCL_JIT_TAIL").is_some();
        *V.get_or_init(|| tail_env) || TAIL_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// `::rtcl::jit tail on|off` 运行时切换（wasm 轨唯一开启途径）。
pub fn jit_tail_set(v: bool) {
    TAIL_ENABLED.store(v, std::sync::atomic::Ordering::Relaxed);
}

/// 环境门控的开发者诊断输出统一出口（JIT_L3 / JIT_FT / RTCL_JIT_PASS_TIMING
/// 等——全部 read-once 缓存、绝不进每 op 路径）。集中一处挂 strict clippy
/// 豁免（eprintln 全局 stderr 锁按规约只在宿主边界出现）。
pub(crate) fn diag_line(msg: &str) {
    #[cfg(not(target_family = "wasm"))]
    {
        #[expect(
            clippy::disallowed_macros,
            reason = "env 门控开发者诊断：read-once 开关 + 冷路径，非热路径输出"
        )]
        {
            eprintln!("{msg}");
        }
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = msg;
    }
}

/// wasm 目标策略（「接近即保留」）：解释器自身跑在宿主 wasm 引擎
/// 里（每 op 一次 wasm 间接分派），而 JIT 产物由宿主引擎原生编译
/// ——基线对比从 native 的「jit vs 原生解释器」变为「jit vs wasm 化
/// 解释器」，native 实测的平价/小亏形状在 wasm 上反超。
pub(crate) fn aggressive_tier() -> bool {
    if cfg!(target_family = "wasm") {
        return true;
    }
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| env_value("RTCL_JIT_AGGRESSIVE").as_deref() == Some("1"))
}

/// 同上：带值的 env 读取（wasm 恒 None）。
pub(crate) fn env_value(name: &str) -> Option<String> {
    #[cfg(target_family = "wasm")]
    {
        let _ = name;
        None
    }
    #[cfg(not(target_family = "wasm"))]
    {
        #[expect(
            clippy::disallowed_methods,
            reason = "宿主边界开关：进程生命周期内 OnceLock 只读一次，非热路径"
        )]
        let v = std::env::var(name);
        v.ok()
    }
}

pub mod abi;
#[cfg(any(feature = "aot", feature = "aot-core"))]
pub mod aot;
pub mod bundle;
pub mod check;
pub mod cost;
pub mod ir;
pub mod pass;

pub mod emit;
pub mod engine;

#[cfg(any(
    feature = "aot",
    feature = "aot-core",
    feature = "jit-exec",
    feature = "wasm-host"
))]
mod proc_source;

#[cfg(feature = "wasm-host")]
#[allow(unsafe_code)]
pub mod wasm_abi;
#[cfg(feature = "wasm-host")]
#[allow(unsafe_code)]
pub mod wasm_host;

#[cfg(any(feature = "jit-exec", feature = "wasm-host"))]
mod ops_shared;

#[cfg(feature = "jit-exec")]
pub mod exec;
#[cfg(feature = "jit-exec")]
pub mod host;

#[cfg(feature = "jit-exec")]
pub(crate) mod classic;
#[cfg(feature = "jit-exec")]
pub(crate) mod fast;
#[cfg(feature = "jit-exec")]
// fast-tier 驱动持 *mut Interp（单线程作用域借用，与 exec.rs 同一安全
// 论证）——crate 级 deny(unsafe_code) 在此放开。
#[allow(unsafe_code)]
pub mod proc_exec;

#[cfg(all(feature = "jit-exec", feature = "jit-native"))]
pub mod exec_wasmtime;

/// Shorthand for the emitter's rejection type.
pub use emit::Unsupported;
