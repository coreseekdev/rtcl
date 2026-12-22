//! classic 池子系统（Lane A P1——自 proc_exec.rs 迁出）：
//! emit 模块缓存（PROC_MODULES/compile_cached）+ wasmi/wasmtime 两个
//! classic proc 执行池。fast-tier 经 classic::compile_cached 取模块
//! 做 gate 判定（同一编译，零浪费）。

use crate::emit;
use crate::pass::EmitConfig;
use rtcl_ir::ByteCode;
use std::rc::Rc;

/// 池 key 四元组（interp 指针, proc 体 Rc 指针, epoch, serial）。
pub(crate) type PoolKey = (usize, usize, u64, u64);

pub(crate) fn code_key(bc: &Rc<ByteCode>) -> (usize, u64, u64) {
    (Rc::as_ptr(bc) as usize, bc.epoch, bc.serial)
}

pub(crate) fn pool_key(interp: &rtcl_core::Interp, bc: &Rc<ByteCode>) -> PoolKey {
    let (body, epoch, serial) = code_key(bc);
    (
        interp as *const rtcl_core::Interp as usize,
        body,
        epoch,
        serial,
    )
}

pub(crate) fn take_pooled<T>(
    pool: &std::cell::RefCell<Vec<T>>,
    key: PoolKey,
    key_of: impl Fn(&T) -> PoolKey,
) -> Option<T> {
    let mut p = pool.try_borrow_mut().ok()?;
    let pos = p.iter().position(|e| key_of(e) == key)?;
    Some(p.remove(pos))
}

thread_local! {
    /// proc 体的发射产物缓存（M4「定义即编译」的雏形）：key =
    /// (ByteCode 的 Rc 指针, epoch)——指针稳定性由 ProcDef.compiled 的
    /// 长期 Rc 保证；redefine 换新 Rc 且 epoch 变化，双重防陈旧命中。
    /// 值 = `Option<Rc<Module>>`：`None` 是编译拒绝的**负缓存**（M4——
    /// emit::compile 对固定输入是纯函数，拒绝是决定性的；缓存后调用
    /// 面不再每调用重跑一遍 emit 管线到拒绝点，拒绝 proc 调用时零
    /// 编译延迟）。上限 1024 条，超出全清（per-proc 模块 <4KB → 全
    /// 满 ~4MB 上界；stdlib 一次性加载的 proc 数量级数百，64 会把
    /// 定义点预填的条目在定义期就冲掉，M4 覆盖面归零）。
    static PROC_MODULES: std::cell::RefCell<
        std::collections::HashMap<(usize, u64, u64), Option<Rc<emit::Module>>>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Evict the emitted module for a retired compiled unit.
pub(crate) fn retire_bytecode(ptr: usize) {
    PROC_MODULES.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.retain(|k, _| k.0 != ptr);
        }
    });
}

/// Emitted-module cache keys carry no interpreter identity (they are
/// shared per thread), so a teardown clears the whole cache: entries can
/// keep Rc<emit::Module> and ByteCode-derived metadata alive after the
/// owning interpreter is gone.
pub(crate) fn teardown_interp(_ptr: usize) {
    PROC_MODULES.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            c.clear();
        }
    });
}

/// emit 编译缓存（key 二元组；未命中现编译）。M4：拒绝结果落负缓存
/// （`None` 条目）——emit 对固定输入决定性，重试只会重复同一拒绝；
/// 调用面的 `?` 传播语义不变（None = 留解释器），只是不再付重试成本。
pub(crate) fn compile_cached(code: &ByteCode, key: (usize, u64, u64)) -> Option<Rc<emit::Module>> {
    if let Some(hit) = PROC_MODULES.with(|c| {
        c.try_borrow()
            .ok()
            .and_then(|c| c.get(&key).cloned())
    }) {
        return hit;
    }
    // PR#2 融合超指令展开（BEGIN_CMD_PUSH_CONST / FOREACH_NEXT_CLOSE
    // / CMP_VI_JF …）——JIT 消费 unfused 规范形状（run_top_with
    // 同款）。编译期间不持有 PROC_MODULES 借用。
    let bc = code.unfused();
    let result = match emit::compile(&bc, &EmitConfig::default()) {
        Ok(mm) => {
            if let Some(p) = crate::env_value("RTCL_JIT_DUMP_PROC") {
                let _ = std::fs::write(&p, &mm.bytes);
            }
            Some(Rc::new(mm))
        }
        Err(_) => None,
    };
    PROC_MODULES.with(|c| {
        if let Ok(mut c) = c.try_borrow_mut() {
            if c.len() >= 1024 {
                c.clear();
            }
            c.insert(key, result.clone());
        }
    });
    result
}

pub(crate) mod wasmi;
#[cfg(feature = "jit-native")]
pub(crate) mod wt;
