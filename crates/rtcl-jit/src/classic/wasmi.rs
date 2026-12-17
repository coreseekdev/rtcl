//! classic proc 池（wasmi）：池命中完整重置 + 冷实例化 + run 解码。
//! 池 key 三元组（interp 指针, proc 体 Rc 指针, epoch）——redefine 换
//! Rc + epoch 变化双重防陈旧命中。

use crate::abi::code;
use crate::classic::PoolKey;
use crate::emit;
use crate::exec::Host;
use rtcl_core::value::Value;
use rtcl_core::{Error, Interp};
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
    WASMI_MODULES.with(|m| m.borrow_mut().retain(|k, _| k.1 != ptr));
    PROC_POOL.with(|p| p.borrow_mut().retain(|(k, ..)| k.1 != ptr));
}

/// Drop cached wasmi modules/pool entries belonging to a dead Interp.
pub(crate) fn teardown_interp(ptr: usize) {
    WASMI_MODULES.with(|m| m.borrow_mut().retain(|k, _| k.0 != ptr));
    PROC_POOL.with(|p| p.borrow_mut().retain(|(k, ..)| k.0 != ptr));
}

/// 池 key 的 epoch 分量（redefine 换 Rc + epoch 变化——双重防陈旧）。
pub(crate) fn code_epoch_key(bc: &ByteCode) -> u64 {
    bc.epoch
}

pub(crate) fn execute_proc_pooled(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
) -> Option<rtcl_core::Result<Value>> {
    let pool_key = (
        interp as *mut Interp as usize,
        Rc::as_ptr(bc) as usize,
        code_epoch_key(bc),
        bc.serial,
    );
    let pooled = PROC_POOL.with(|p| {
        let mut p = p.borrow_mut();
        p.iter()
            .position(|(k, ..)| *k == pool_key)
            .map(|pos| p.remove(pos))
    })?;
    let (_, mut store, instance, run) = pooled;
    pool_reset(&mut store);
    Some(run_and_decode(interp, bc, store, instance, run, pool_key))
}

/// 池命中重置（裁剪版）。语义依据：
/// - **fuel 免 set**：fuel 只在回边扣减、耗尽 refuel——剩余预算让下一
///   调用更晚触发 refuel，语义无害（charge_step 的步数预算才是防线）。
/// - **epoch 免 set**：池 key 含 epoch 且入口门刚比对过 code.epoch ==
///   interp.tier1_epoch()——global 里就是同值。
/// - **caching 必设 1**：cache 区（VALUES/STATE）清零后重新武装。
/// - **memory 清零裁剪到实际 extent**：只清 [0, 512+vars)（VALUES
///   槽 + STATE 字节；vars 数 emit 期随池条目存档）——SCRATCH 区
///   先写后读无跨调用语义。1024B→~513B（fib 1 变量）。
/// 池命中重置（wasm 序言承担 cache 清零 + caching=1——每 var 2 条
/// store ~2ns vs 宿主 memory.write ~80ns；fuel/epoch 免 set 依据见
/// run_and_decode 注释）。宿主侧只剩 host 状态清理。
fn pool_reset(store: &mut wasmi::Store<Host>) {
    store.data_mut().reset_for_reuse();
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
        let mut p = p.borrow_mut();
        if p.len() >= 64 {
            p.clear();
        }
        p.push((pool_key, store, instance, run));
    });

    match rc {
        code::OK => Ok(result.unwrap_or_else(Value::empty)),
        code::RETURN => Err(Error::ret(result)),
        code::BREAK => Err(Error::brk()),
        code::CONTINUE => Err(Error::cont()),
        // ④ 中途 bump：从 bump 命令的下一条顶层命令树走查重分派
        //(proc 语境的帧/命名空间/行号已由 call_proc 就位——上下文
        // 保持由 eval_commands_from 保证）。非边界 bump 维持错误现状。
        code::STALE => {
            let r = stale_site.and_then(|site| interp.jit_redispatch_after(bc, site));
            match r {
                Some((true, res)) => res,
                Some((false, _)) => Ok(result.take().unwrap_or_else(Value::empty)),
                None => Err(Error::Msg("jit proc: stale epoch at non-boundary".into())),
            }
        }
        code::EXIT => Err(Error::exit(Some(pending_exit.unwrap_or(0)))),
        _ => match pending {
            Some(p) => Err(p.err),
            None => Err(Error::Msg("jit proc: failed without pending error".into())),
        },
    }
}

/// 冷路径：建 Store/Host/Instance 入池后执行。
pub(crate) fn execute_proc(
    interp: &mut Interp,
    bc: &Rc<ByteCode>,
    module: &emit::Module,
) -> rtcl_core::Result<Value> {
    use wasmi::{Engine, Module, Store};

    let epoch0 = interp.tier1_epoch() as i64;
    // key 三元组：interp 指针 + **proc 体 Rc 指针** + epoch——只有
    // epoch 会让不同 proc（同 interp 同 epoch）撞 key（B 的调用命中
    // A 的 Store/Instance——judge gen_oo/gen_proc 大面积回归的根因）。
    let pool_key = (
        interp as *mut Interp as usize,
        Rc::as_ptr(bc) as usize,
        code_epoch_key(bc),
        bc.serial,
    );

    // Engine 单例 + Module 编译缓存（key 三元组）。
    let engine = WASMI_ENGINE.with(|e| e.get_or_init(Engine::default).clone());
    let wmodule = WASMI_MODULES.with(|m| {
        let mut m = m.borrow_mut();
        if let Some(w) = m.get(&pool_key) {
            return w.clone();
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
        if m.len() >= 64 {
            m.clear();
        }
        m.insert(pool_key, w.clone());
        w
    });
    // 池条目只在冷路径创建（池快路径未命中）——取走即可（position
    // 恒 miss，remove 兜底防御重复）。
    let pooled = PROC_POOL.with(|p| {
        let mut p = p.borrow_mut();
        p.iter()
            .position(|(k, ..)| *k == pool_key)
            .map(|pos| p.remove(pos))
    });
    let (_, mut store, instance, run) = match pooled {
        Some(entry) => entry,
        None => {
            let mut host = Host::new(interp as *mut Interp, crate::exec::arena_of(bc), bc, module);
            host.proc_ctx = true;
            let mut store = Store::new(&engine, host);
            let inst = register_and_instantiate(&mut store, epoch0, &wmodule);
            let runf = inst
                .get_typed_func::<(), i32>(&store, "run")
                .expect("run export");
            (pool_key, store, inst, runf)
        }
    };
    pool_reset(&mut store);
    run_and_decode(interp, bc, store, instance, run, pool_key)
}

/// imports 注册 + 实例化（proc 语境；与 exec.rs 同款宿主闭包）。
fn register_and_instantiate(
    store: &mut wasmi::Store<Host>,
    epoch0: i64,
    wmodule: &wasmi::Module,
) -> wasmi::Instance {
    let linker = crate::exec::wasmi_abi_linker(store, epoch0);
    linker
        .instantiate_and_start(store, wmodule)
        .unwrap_or_else(|e| panic!("jit proc: instantiate failed: {e}"))
}

// ── wasmtime proc 路径（阶段 3：Cranelift + 池化冲 1×）────────────────
