//! classic proc 池（wasmi）：池命中完整重置 + 冷实例化 + run 解码。
//! 池 key 三元组（interp 指针, proc 体 Rc 指针, epoch）——redefine 换
//! Rc + epoch 变化双重防陈旧命中。

use crate::classic::{pool_key as make_key, take_pooled, PoolKey};
use crate::emit;
use crate::exec::Host;
use rtcl_core::value::Value;
use rtcl_core::Interp;
use rtcl_ir::ByteCode;
use std::rc::Rc;

thread_local! {
    /// wasmi **编译产物**缓存 + **Engine 单例**（Module/Linker 绑
    /// Engine——每次 default() 让缓存跨引擎失效）。Store/Host/Instance
    /// **每次新建**：wasmi Store 复用有状态残留（同 Store 第二次 run
    /// 提前 OK 退出——defarg 双调用实证），正确性优先。
    static WASMI_MODULES: std::cell::RefCell<
        std::collections::HashMap<PoolKey, wasmi::Module>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
    pub(crate) static WASMI_ENGINE: std::cell::OnceCell<wasmi::Engine> = const { std::cell::OnceCell::new() };
    /// Store/Instance **池**（key 三元组）：复用免 instantiate——状态
    /// 残留由 **完整重置**（globals + memory cache 区 + host 状态）修复。
    static PROC_POOL: std::cell::RefCell<
        Vec<(
            PoolKey,
            wasmi::Store<Host>,
            wasmi::Instance,
            wasmi::TypedFunc<(), i32>,
        )>,
    > = const { std::cell::RefCell::new(Vec::new()) };
}

/// Evict entries for a retired proc body (ByteCode pointer component).
pub(crate) fn retire_bytecode(ptr: usize) {
    WASMI_MODULES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.retain(|k, _| k.1 != ptr);
        }
    });
    PROC_POOL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.retain(|(k, ..)| k.1 != ptr);
        }
    });
}

/// Drop cached wasmi modules/pool entries belonging to a dead Interp.
pub(crate) fn teardown_interp(ptr: usize) {
    WASMI_MODULES.with(|m| {
        if let Ok(mut m) = m.try_borrow_mut() {
            m.retain(|k, _| k.0 != ptr);
        }
    });
    PROC_POOL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            p.retain(|(k, ..)| k.0 != ptr);
        }
    });
}

pub(crate) fn execute_proc_pooled(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
) -> Option<rtcl_core::Result<Value>> {
    let pool_key = make_key(interp, bc);
    let (_, mut store, instance, run) = PROC_POOL.with(|p| take_pooled(p, pool_key, |e| e.0))?;
    store.data_mut().reset_for_reuse();
    Some(run_and_decode(interp, bc, store, instance, run, pool_key))
}

/// run + 结果解码 + 还池（池快路径与冷路径共用）。
fn run_and_decode(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
    mut store: wasmi::Store<Host>,
    instance: wasmi::Instance,
    run: wasmi::TypedFunc<(), i32>,
    pool_key: PoolKey,
) -> rtcl_core::Result<Value> {
    let watermark = store.data().arena_len();

    // run 句柄随池条目缓存——免每调用的字符串导出查找（fib 差分
    // 实证 ~0.1µs/调用）。
    // ⑧ 重入哨兵：run 窗口内 wasm32 宿主的重入求值被明确拒绝。
    rtcl_vm::interp::set_jit_call_in_flight(true);
    let rc = run.call(&mut store, ()).unwrap_or_else(|trap| {
        rtcl_vm::interp::set_jit_call_in_flight(false);
        panic!("jit proc: wasm trap: {trap:?}")
    });
    rtcl_vm::interp::set_jit_call_in_flight(false);
    store.data_mut().arena_truncate(watermark);

    // 读取结果 → Store/Instance 还池。
    let mut result = store.data_mut().result.take();
    let pending_exit = store.data_mut().pending_exit.take();
    let pending = store.data_mut().pending.take();
    let stale_site = store.data_mut().stale_site;
    PROC_POOL.with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            if p.len() >= 64 {
                p.clear();
            }
            p.push((pool_key, store, instance, run));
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
        "jit proc: stale epoch at non-boundary",
        "jit proc: failed without pending error",
    )
}

/// 冷路径：建 Store/Host/Instance 入池后执行。
pub(crate) fn execute_proc(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
    module: &emit::Module,
) -> rtcl_core::Result<Value> {
    use wasmi::{Engine, Module, Store};

    let epoch0 = interp.tier1_epoch() as i64;
    let pool_key = make_key(interp, bc);

    // Engine 单例 + Module 编译缓存（key 三元组）。
    let engine = WASMI_ENGINE.with(|e| e.get_or_init(Engine::default).clone());
    let wmodule = WASMI_MODULES.with(|m| {
        if let Ok(m) = m.try_borrow() {
            if let Some(w) = m.get(&pool_key) {
                return w.clone();
            }
        }
        let w = match Module::new(&engine, &module.bytes[..]) {
            Ok(m) => m,
            Err(e) => {
                if std::env::var_os("JIT_DM").is_some() {
                    std::fs::write("/tmp/jitdbg/dm.wasm", &module.bytes[..]).ok();
                }
                panic!("jit proc: module: {e:?}");
            }
        };
        if let Ok(mut m) = m.try_borrow_mut() {
            if m.len() >= 64 {
                m.clear();
            }
            m.insert(pool_key, w.clone());
        }
        w
    });
    let (_, mut store, instance, run) = match PROC_POOL.with(|p| take_pooled(p, pool_key, |e| e.0))
    {
        Some(entry) => entry,
        None => {
            let mut host = Host::new(interp as *mut Interp, crate::exec::arena_of(bc), bc, module);
            host.proc_ctx = true;
            let mut store = Store::new(&engine, host);
            let inst = crate::exec::wasmi_abi_linker(&mut store, epoch0)
                .instantiate_and_start(&mut store, &wmodule)
                .unwrap_or_else(|e| panic!("jit proc: instantiate failed: {e}"));
            let runf = inst
                .get_typed_func::<(), i32>(&store, "run")
                .expect("run export");
            (pool_key, store, inst, runf)
        }
    };
    store.data_mut().reset_for_reuse();
    run_and_decode(interp, bc, store, instance, run, pool_key)
}
