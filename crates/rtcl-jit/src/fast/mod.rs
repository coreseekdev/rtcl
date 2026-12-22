//! fast-tier 子系统（Lane A P1）：shared（引擎无关逻辑层）+ wasmi/wt
//! 两引擎驱动。语义修复单点落地于 shared（p05/dirty/sync/kind5 教训）。

pub(crate) mod shared;
pub(crate) mod wasmi;
// wasmtime 驱动（feature jit-native）：jit-exec-only 构建（jitsh/wasmi）
// 不编入，否则 use wasmtime 在无该依赖时失败。
#[cfg(feature = "jit-native")]
pub(crate) mod wt;

use rtcl_core::Interp;
use rtcl_ir::ByteCode;
use std::rc::Rc;

thread_local! {
    /// fast 调用窗口标志：execute_fast 的 tf.call 期间为真——此时
    /// resolve 分派支的嵌套 exec_proc_body **不得**再进 execute_fast
    ///（FAST_STORE 的 RefCell 已被外层持有，双重借用 panic；u1/t5 冷
    /// callee 实证）。嵌套走常规池（冷路径，一次性——cmd_cache 变热
    /// 后 resolve 走 fast_ensure+exec 支，不经 hook）。
    static FAST_IN_CALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// fast 负缓存（1 项零借用直查 + 有界集合）：未过 fast_gate 或 emit
    /// 拒绝的 proc 体记一次 (Rc ptr, epoch, serial)，后续调用直退回
    /// 解释器——免每调用重查 PROC_MODULES + Rc 克隆/析构。proc 重定义
    /// （新 ByteCode + retire_fast_reject）或 epoch 变化（新 epoch）
    /// 天然失效。
    static LAST_FAST_REJECT: std::cell::Cell<(usize, u64, u64)> =
        const { std::cell::Cell::new((0, 0, 0)) };
    static HAS_FAST_REJECTS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAST_REJECTS: std::cell::RefCell<std::collections::HashSet<(usize, u64, u64)>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

/// 快查是否已被 fast 负缓存命中（1 项零借用优先）。
#[inline]
pub(crate) fn is_fast_rejected(key: (usize, u64, u64)) -> bool {
    if LAST_FAST_REJECT.with(|c| c.get() == key) {
        return true;
    }
    if !HAS_FAST_REJECTS.with(|c| c.get()) {
        return false;
    }
    let hit = FAST_REJECTS.with(|s| {
        s.try_borrow().ok().is_some_and(|s| s.contains(&key))
    });
    if hit {
        LAST_FAST_REJECT.with(|c| c.set(key));
    }
    hit
}

/// 记入 fast 负缓存（上限 1024，与 PROC_MODULES 同口径）。
pub(crate) fn record_fast_reject(key: (usize, u64, u64)) {
    LAST_FAST_REJECT.with(|c| c.set(key));
    HAS_FAST_REJECTS.with(|c| c.set(true));
    FAST_REJECTS.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            if s.len() >= 1024 {
                s.clear();
            }
            s.insert(key);
        }
    });
}

/// ByteCode 退役时剔除其 fast 负缓存条目。
pub(crate) fn retire_fast_reject(ptr: usize) {
    LAST_FAST_REJECT.with(|c| {
        if c.get().0 == ptr {
            c.set((0, 0, 0));
        }
    });
    if HAS_FAST_REJECTS.with(|c| c.get()) {
        FAST_REJECTS.with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                s.retain(|k| k.0 != ptr);
                if s.is_empty() {
                    HAS_FAST_REJECTS.with(|c| c.set(false));
                }
            }
        });
    }
}

/// Interp 销毁时清空线程级 fast 负缓存。
pub(crate) fn clear_fast_rejects() {
    LAST_FAST_REJECT.with(|c| c.set((0, 0, 0)));
    HAS_FAST_REJECTS.with(|c| c.set(false));
    FAST_REJECTS.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut() {
            s.clear();
        }
    });
}

/// 当前是否处于 fast 调用窗口。
pub(crate) fn fast_in_call() -> bool {
    FAST_IN_CALL.with(|f| f.get())
}

/// fast 调用窗口标志设置（wasmi/wasmtime 驱动共用同一线程本地）。
pub(crate) fn set_fast_in_call(v: bool) {
    FAST_IN_CALL.with(|f| f.set(v))
}

/// 顶层单元的 fast 执行（C4）：引擎分派 + JitRun 映射。None → classic
/// 回落（fast 初始化失败/引擎不可用）。
#[cfg(feature = "jit-native")]
pub(crate) fn execute_fast_top(
    interp: &mut Interp,
    bc: &ByteCode,
    module: &crate::emit::Module,
    meta: crate::emit::FastMeta,
    engine: crate::exec::EngineKind,
) -> Option<crate::exec::JitRun> {
    let bc_rc = Rc::new(bc.clone());
    if engine == crate::exec::EngineKind::Wasmtime {
        return wt::execute_fast_top_wt(interp, &bc_rc, module, meta);
    }
    wasmi::execute_fast_top_wasmi(interp, &bc_rc, module, meta)
}

#[cfg(not(feature = "jit-native"))]
pub(crate) fn execute_fast_top(
    interp: &mut Interp,
    bc: &ByteCode,
    module: &crate::emit::Module,
    meta: crate::emit::FastMeta,
) -> Option<crate::exec::JitRun> {
    let bc_rc = Rc::new(bc.clone());
    wasmi::execute_fast_top_wasmi(interp, &bc_rc, module, meta)
}
