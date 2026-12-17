//! 进程级标准库编译快照（ARCH-TODO F1 余项）——boot 预置层的求值结果
//! 进程级物化一次，跨 Interp 复用。
//!
//! 机制（rtcl-jit `c556df3e` stdlib 预编译快照的解释器同构）：预置窗口
//! （[`Interp::in_rt_prelude`]——`load_stdlib`/`load_ui` 的求值期）内编
//! 译出的**单元字节码**与 **proc 体字节码**进程级存底一份；此后每个新
//! Interp 的 boot 求值按内容指纹直取共享产物——跳过 parse + compile，
//! 逐 Interp 只重放**执行**（proc 注册、变量/命名空间副作用落各自的
//! 表——实例隔离语义不变，快照内容物对执行期只读）。
//!
//! 保真论证（逐字节行为不变）：执行的 op 序列与首 Interp 逐字相同（同
//! 一份 ByteCode），副作用由执行在**新 Interp 的状态**上重新发生——
//! `tcl_platform`/`auto_path`/unknown/`::tcl::mathop` 导入/package
//! indices/history 全部按原序重放，没有「定义清单」的捕获完备性风险
//! （路线 (a) 的最稳形态：复用编译产物、重放求值，而非克隆状态）。
//!
//! 复用门（全满足才查/存，任一不满足走常规编译——正确性优先；全
//! O(1) 探测，见 [`Interp::boot_snapshot_eligible`]）：
//! - 预置窗口（`in_rt_prelude`）：快照面 = 标准库预置层，用户脚本永不
//!   进出快照（内存面以预置层为界）；
//! - 字节码未诊断旁路（`vm_diag_mode` = RTCL_NO_BYTECODE）；
//! - 形状指纹固定：`tier1_epoch == 0`（M3 单源纪律：一切 Tier1 遮蔽
//!   登记——proc 定义/rename 双键/alias/hide/import/ensemble/清扫——
//!   都 bump epoch，故新 Interp 的 epoch 0 ⟹ 无遮蔽、无 rename-away
//!   缺名；条目自身恒带 epoch 0 戳，世界漂移先关门）+ `exec_traces`
//!   空（trace_mode 编译形不参与）——编译输出是键文本的纯函数；
//! - JIT 定义点钩子未注册（wasm jit）：共享单元的 `serial`/`jit_skip`
//!   位是单元身份态，JIT 在席时不共享（native 无钩子恒走快照）。
//!
//! 承载形态：`thread_local!` + `RefCell`（Rc 世界，解释器单线程；
//! error.rs 同款）。快照条目进程级驻留（预置层字节码以标准库体积为
//! 界，量级 ~数百 KB），即进程的既定语义（oracle zipfs 内嵌同形）。

use std::cell::RefCell;
use std::rc::Rc;

use rtcl_parser::ByteCode;

use crate::interp::varmap::FxHashedMap as HashMap;

/// 单元快照：预置窗口 eval 的顶层/嵌套单元（init.tcl、history.tcl、
/// zipfs_procs.tcl、rtcl_ext.tcl、auto_path 片段、namespace eval 体…）
/// ——键 = 脚本文本（内容指纹；RTCL_TCL_LIBRARY 覆盖目录内容不同即
/// 键不同，无串扰），值 = 编译产物。
type UnitMap = HashMap<Rc<str>, Rc<ByteCode>>;

/// proc 体快照：键 = (参数表规范文本, 体文本)——`compile_proc_body`
/// 输入的完整指纹（槽布局由参数表决定，ops 由体文本决定）。
type ProcBodyMap = HashMap<(Rc<str>, Rc<str>), Rc<ByteCode>>;

/// 条目上限（保险丝：预置窗口的正常内容 ~百条；溢出即停止新增——
/// 永不清除已存条目，快照面单调）。
const SNAPSHOT_MAX_ENTRIES: usize = 4096;

thread_local! {
    static UNITS: RefCell<UnitMap> = RefCell::new(HashMap::default());
    static PROC_BODIES: RefCell<ProcBodyMap> = RefCell::new(HashMap::default());
}

use crate::types::plain_fns;

plain_fns! {
    /// JIT 定义点钩子在席？（vm_exec 的 OnceLock 静态）——在席即整层旁路。
    pub(crate) fn jit_precompile_hook_registered() -> bool { super::vm_exec::proc_precompile_hook_registered() }
}

macro_rules! snapshot_lookup {
    ($cell:ident, $key:expr, $epoch:ident) => {
        $cell.with(|m| {
            let m = m.borrow();
            let code = m.get($key)?;
            (!code.fallback && code.epoch == $epoch).then(|| Rc::clone(code))
        })
    };
}
macro_rules! snapshot_insert {
    ($cell:ident, $key:expr, $code:ident) => {
        if $code.fallback {
            return;
        }
        $cell.with(|m| {
            let mut m = m.borrow_mut();
            if m.len() >= SNAPSHOT_MAX_ENTRIES || m.contains_key(&$key) {
                return;
            }
            m.insert($key, Rc::clone($code));
        });
    };
}

// 单元快照查取：命中即返回共享产物（消费门——fallback 单元与 epoch
// 失配的不给：与 per-Interp `bytecode_cache` 命中门同构，调用方据此
// 判 Some = 可直接执行）。
plain_fns! {
    /// 单元快照查取：命中即返回共享产物（消费门——fallback 单元与 epoch
    /// 失配的不给：与 per-Interp `bytecode_cache` 命中门同构，调用方据此
    /// 判 Some = 可直接执行）。
    pub(crate) fn unit_lookup(script: &str, cur_epoch: u64) -> Option<Rc<ByteCode>> { snapshot_lookup!(UNITS, script, cur_epoch) }
}

// 单元快照存底（调用方已过复用门；fallback 单元不存）。
plain_fns! {
    /// 单元快照存底（调用方已过复用门；fallback 单元不存）。
    pub(crate) fn unit_insert(code: &Rc<ByteCode>) -> () { snapshot_insert!(UNITS, Rc::clone(&code.source), code); }
}

// proc 体快照查取（`params_key` = 参数表规范文本——调用方由
// `parse_param_specs` 产物构造，`proc_params_key`）。
plain_fns! {
    /// proc 体快照查取（`params_key` = 参数表规范文本——调用方由
    /// `parse_param_specs` 产物构造，`proc_params_key`）。
    pub(crate) fn proc_body_lookup(params_key: &str, body: &str, cur_epoch: u64) -> Option<Rc<ByteCode>> { snapshot_lookup!(PROC_BODIES, &(Rc::from(params_key), Rc::from(body)), cur_epoch) }
}

// proc 体快照存底。
plain_fns! {
    /// proc 体快照存底。
    pub(crate) fn proc_body_insert(params_key: &str, body: &str, code: &Rc<ByteCode>) -> () { snapshot_insert!(PROC_BODIES, (Rc::from(params_key), Rc::from(body)), code); }
}

// 参数表规范键（`compile_proc_body` 的 `params` 输入的规范文本）：
// `name` / `name=default` 以 `\u{1f}` 连接——分隔符不可出现在名字/
// 默认值文本的规范形态歧义中（列表结构已由 strict_list/参数规范
// 解析定形）。
plain_fns! {
    /// 参数表规范键（`compile_proc_body` 的 `params` 输入的规范文本）：
    /// `name` / `name=default` 以 `\u{1f}` 连接——分隔符不可出现在名字/
    /// 默认值文本的规范形态歧义中（列表结构已由 strict_list/参数规范
    /// 解析定形）。
    pub(crate) fn proc_params_key(params: &[(String, Option<String>)]) -> String { params.iter().map(|(n, d)| d.as_ref().map_or_else(|| n.clone(), |d| format!("{n}={d}"))).collect::<Vec<_>>().join("\u{1f}") }
}

#[cfg(test)]
#[cfg(feature = "tcl-stdlib")]
#[path = "boot_snapshot_tests.rs"]
mod tests;
