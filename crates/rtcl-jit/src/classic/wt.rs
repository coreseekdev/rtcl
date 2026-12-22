//! classic proc 池（wasmtime）：Cranelift 模块缓存 + Store/Instance
//! 池 + 池命中完整重置。

/// (fuel, epoch, caching) global 句柄三元组（池命中重置用）。
#[cfg(feature = "jit-native")]
type WtGlobals = (wasmtime::Global, wasmtime::Global, wasmtime::Global);
/// wasmtime 池条目：key + Store + Instance + global 句柄 + run 句柄 +
/// cache 区 extent（512+vars）。
#[cfg(feature = "jit-native")]
type WtPoolEntry = (
    PoolKey,
    wasmtime::Store<Host>,
    wasmtime::Instance,
    WtGlobals,
    wasmtime::TypedFunc<(), i32>,
);

use crate::classic::{pool_key as make_key, take_pooled, PoolKey};
use crate::emit;
use crate::exec::Host;
use rtcl_core::value::Value;
use rtcl_core::Interp;
use rtcl_ir::ByteCode;
use std::rc::Rc;

thread_local! {
    /// Cranelift Module 缓存（key 同 wasmi 池：interp / body / epoch /
    /// serial）。
    #[cfg(feature = "jit-native")]
    static WT_MODULES: std::cell::RefCell<
        std::collections::HashMap<PoolKey, wasmtime::Module>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    /// wasmtime Store+Instance+globals 池（key 三元组；上限 64）。globals
    /// 句柄随池条目保存——池命中必须**完整重置**（fuel=0 / epoch=本代 /
    /// caching=1 + 清 memory 缓存区 + reset_for_reuse），与 wasmi 路径
    /// 同款；只做 reset_for_reuse 会把上一调用的 epoch/caching/缓存值
    /// 带进来（catch_error 差分实证：第二调用读到空变量值）。
    #[cfg(feature = "jit-native")]
    static WT_POOL: std::cell::RefCell<Vec<WtPoolEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Evict entries for a retired proc body.
#[cfg(feature = "jit-native")]
pub(crate) fn retire_bytecode(ptr: usize) {
    WT_MODULES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.retain(|k, _| k.1 != ptr);
        }
    });
    WT_POOL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.retain(|(k, ..)| k.1 != ptr);
        }
    });
}

#[cfg(not(feature = "jit-native"))]
pub(crate) fn retire_bytecode(_ptr: usize) {}

/// Drop cached wasmtime modules/pool entries belonging to a dead Interp.
#[cfg(feature = "jit-native")]
pub(crate) fn teardown_interp(ptr: usize) {
    WT_MODULES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.retain(|k, _| k.0 != ptr);
        }
    });
    WT_POOL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.retain(|(k, ..)| k.0 != ptr);
        }
    });
}

#[cfg(not(feature = "jit-native"))]
pub(crate) fn teardown_interp(_ptr: usize) {}

/// 池快路径（wasmtime）：仅命中时执行——免模块查找（同 wasmi 池优先）。
#[cfg(feature = "jit-native")]
pub(crate) fn execute_proc_wasmtime_pooled(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
) -> Option<rtcl_core::Result<Value>> {
    let pool_key = make_key(interp, bc);
    let (_, mut store, instance, globals, run) =
        WT_POOL.with(|p| take_pooled(p, pool_key, |e| e.0))?;
    store.data_mut().reset_for_reuse();
    Some(run_and_decode_wt(
        interp, bc, store, instance, globals, run, pool_key,
    ))
}

/// run + 结果解码 + 还池（wasmtime；池快路径与冷路径共用）。
#[cfg(feature = "jit-native")]
#[allow(clippy::too_many_arguments)]
fn run_and_decode_wt(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
    mut store: wasmtime::Store<Host>,
    instance: wasmtime::Instance,
    globals: WtGlobals,
    run: wasmtime::TypedFunc<(), i32>,
    pool_key: PoolKey,
) -> rtcl_core::Result<Value> {
    let watermark = store.data().arena_len();

    rtcl_vm::interp::set_jit_call_in_flight(true);
    let rc = run.call(&mut store, ()).expect("jit proc wt: run");
    rtcl_vm::interp::set_jit_call_in_flight(false);
    store.data_mut().arena_truncate(watermark);

    let mut result = store.data_mut().result.take();
    let pending_exit = store.data_mut().pending_exit.take();
    let pending = store.data_mut().pending.take();
    let stale_site = store.data_mut().stale_site;
    WT_POOL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            if p.len() >= 64 {
                p.clear();
            }
            p.push((pool_key, store, instance, globals, run));
        }
    });

    crate::host::decode_proc_rc(
        interp,
        bc,
        rc,
        result.take(),
        pending,
        pending_exit,
        stale_site,
        "jit proc wt: stale epoch at non-boundary",
        "jit proc wt: failed without pending",
    )
}

/// 冷路径（wasmtime）：建 Store/Host/Instance 入池后执行。
#[cfg(feature = "jit-native")]
pub(crate) fn execute_proc_wasmtime(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
    module: &emit::Module,
) -> rtcl_core::Result<Value> {
    use wasmtime::Store;

    let epoch0 = interp.tier1_epoch() as i64;
    let pool_key = make_key(interp, bc);
    let mut host = Host::new(interp as *mut Interp, crate::exec::arena_of(bc), bc, module);
    host.proc_ctx = true;
    let engine = crate::exec_wasmtime::wt_engine();
    let wmodule = WT_MODULES.with(|m| {
        if let Ok(m) = m.try_borrow() {
            if let Some(w) = m.get(&pool_key) {
                return w.clone();
            }
        }
        let w = wasmtime::Module::new(&engine, &module.bytes[..]).expect("jit proc wt: module");
        if let Ok(mut m) = m.try_borrow_mut() {
            if m.len() >= 64 {
                m.clear();
            }
            m.insert(pool_key, w.clone());
        }
        w
    });
    let mut store = Store::new(&engine, host);
    let (instance, globals) =
        crate::exec_wasmtime::register_wasmtime_abi(&mut store, epoch0, &wmodule);
    let run = instance
        .get_typed_func(&mut store, "run")
        .expect("run export");
    store.data_mut().reset_for_reuse();
    run_and_decode_wt(interp, bc, store, instance, globals, run, pool_key)
}
