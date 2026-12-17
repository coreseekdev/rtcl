//! Tcl interpreter — executes parsed commands.
//!
//! The interpreter is split into:
//! - This file: [`Interp`] struct definition and constructor
//! - [`registry`]: built-in command registration and CmdId dispatch
//! - [`vars`]: variable access methods
//! - [`eval`]: script evaluation and word expansion
//! - [`call`]: procedure calls and tail-call optimisation
//! - [`vm_bridge`]: [`VmContext`](crate::VmContext) implementation
//! - [`util`]: shared helpers (`split_array_ref`, `glob_match`)
//! - [`commands`] submodules: individual command implementations

macro_rules! short_unit_methods {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($($args:tt)*) { $($body:tt)* } )*) => {$(
        $(#[$meta])* $vis fn $name($($args)*) { $($body)* }
    )*};
}

macro_rules! short_ret_methods {
    ($( $(#[$meta:meta])* $vis:vis fn $name:ident($($args:tt)*) -> $ret:ty { $($body:tt)* } )*) => {$(
        $(#[$meta])* $vis fn $name($($args)*) -> $ret { $($body)* }
    )*};
}
macro_rules! fn_block {
    ($(
        $(#[$meta:meta])*
        $vis:vis fn $name:ident($($args:tt)*) -> $ret:ty $body:block
    )*) => {$(
        $(#[$meta])*
        $vis fn $name($($args)*) -> $ret $body
    )*};
}

/// Build a vector of expression pairs from compact data rows.
macro_rules! pairs {
    ($(($k:expr, $v:expr)),* $(,)?) => { vec![$(($k, $v)),*] };
}

/// Declare simple functions whose body is a single expression, one row each.
macro_rules! expr_fns {
    ($(
        $(#[$meta:meta])*
        $vis:vis fn $name:ident($($args:tt)*) -> $ret:ty = $body:expr;
    )*) => {$(
        $(#[$meta])*
        $vis fn $name($($args)*) -> $ret { $body }
    )*};
}
pub mod commands;
// unicode 表已抽独立 crate（rtcl-regexp-spencer 双端共用同一份 Tcl
// 分类/大小写表）——re-export 保持 crate::interp::unicode 路径不变。
pub use rtcl_unicode as unicode;
pub(crate) mod cmd_meta;
pub(crate) mod error_code;
mod error_state;
mod eval_site;
mod registry;
mod return_opts;
pub(crate) mod stdlib_data;
pub(crate) mod trace_invoke;
pub(crate) mod usage;
mod vars;
pub(crate) use error_state::ErrorState;
pub(crate) use return_opts::ReturnOptions;
pub(crate) mod boot_snapshot;
mod call;
pub(crate) mod eval;
/// E 批：线程级事件环路（队列 + 所有者句柄 + 分派单点——tclTimer.c
/// ThreadSpecificData / tclEvent.c Tcl_DoOneEvent 的机制对应物）。
pub(crate) mod eventloop;
#[cfg(feature = "test-support")]
pub(crate) mod test_support;
pub(crate) mod util;
pub(crate) mod varmap;
mod vm_bridge;
mod vm_exec;
// D1 变量表重写步骤 1（specs/ARCH-DESIGN-20261126.md D1）：基础设施先
// 落（本模块自带测试）；读写面接线在步骤 1 迁移提交接入——接线后该
// 模块顶部的 dead_code 暂免收窄到未接线句柄 API。
pub(crate) mod cmd_table;
/// P2 组件分解（specs/P2-INTERP-COMPONENTS.md）：Interp 单体字段的
/// 组件化载体——按勘定批次逐组件迁入。
pub(crate) mod components;
/// P2 目标形态 3：eval 上下文 RAII 守卫（原手工 save/restore 对的
/// 单点 Drop 收敛）。
pub(crate) mod ctx_guard;
pub(crate) mod dbgtrace;
pub(crate) mod tclhash;
pub(crate) mod tip280;
pub(crate) mod vararena;

// Re-export utilities so command modules can reach them via `super::super::glob_match`
pub(crate) use util::glob_match;
pub(crate) use varmap::VarMap;

pub use vm_exec::{
    add_interp_teardown_hook, set_bytecode_disabled, set_bytecode_retire_hook,
    set_interp_teardown_hook, set_proc_body_executor, set_proc_precompile_hook, ByteCodeRetireHook,
    InterpTeardownHook, ProcBodyExecutor, ProcPrecompileHook,
};

use crate::command::{CommandCategory, CommandFunc, CommandMeta};
use crate::value::Value;
use rtcl_parser::ByteCode;

use crate::interp::varmap::{FxHashedMap as HashMap, FxHashedSet};
use std::cell::Cell;
use std::rc::Rc;

/// A procedure definition.
#[derive(Debug, Clone)]
pub(crate) struct ProcDef {
    /// Shared behind `Rc<ProcDef>` and cloned per call site, so the heavy
    /// fields are `Rc` themselves — a call then bumps pointers instead of
    /// deep-copying the parameter list, the body text and the statics map
    /// (tclsh's proc record is likewise shared until redefined).
    pub params: Rc<[(String, Option<String>)]>,
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub body: Rc<str>,
    /// Static variables: persist across calls. Key = var name, value = current value.
    // perf-lint:expect(PERF006, reason = "proc statics store — make_mut write-back requires String keys")
    pub statics: Rc<HashMap<String, Value>>,
    /// Body compiled once at definition time (named `proc` only; apply
    /// lambdas and OO synthetics stay on the tree-walk, which their
    /// per-construction lifetime would otherwise recompile per call).
    /// `None` = the body does not parse (the tree-walk reproduces the
    /// parse error per call, exactly like an uncached parse).
    pub compiled: Option<Rc<ByteCode>>,
    /// X15/info-frame provenance: the file the body word was written in
    /// (`Some` only when the body word was a braced literal in an anchored
    /// script — a body built at runtime reports `type proc`, oracle UV
    /// 钉形).  `Rc<str>`: defs are cold, frames clone per call.
    pub src_file: Option<Rc<str>>,
    /// Absolute file line of the body's line 1 (0 = unanchored — frames
    /// render body-relative lines, oracle UV `line 1`).
    pub body_base: usize,
    /// apply 帧 `lambda` 键原文（整词元 `{params body}` 文本；named
    /// proc = None）。
    pub lambda_term: Option<Rc<str>>,
    /// OO method frame: `params[0]` is the synthetic invoked-method word
    /// (arity/usage/info level 0), not a Tcl variable — it is bound for
    /// positional accounting but hidden from `info vars`/`info locals`
    /// and never read as a local (oo-27.6/19/20).
    pub synthetic_method_param: bool,
    /// X15/info-30（oracle 续行律 2026-12-08）：编译体 = RAW 词内容
    /// （body = braced 字面量内文）——info body 渲染 = cooked 分离。
    pub body_braced: bool,
    /// Body 源锚是否来自**当前命令的词面字面体**（body_provenance path A
    /// ——直接 `proc x {} {}` / eval braced / tailcall 延续 caller 帧）；
    /// 经值转发（wrapper `proc $n $a $b` 的 line_la path B）为 false——
    /// getbytecode proc 的 initiallinenumber/sourcefile 依此（compile-18.28.*）。
    pub src_anchored: bool,
    /// TIP #280 invisible continuation-line offsets for `self.body` (`None`
    /// when body has no collapsed `\<newline>`s).
    #[allow(dead_code)]
    pub body_cl: Option<Rc<[u32]>>,
    /// TIP #280 pre-qualified `::name` for `info frame` `proc` key (`None`
    /// for `apply` lambdas) — avoids per-call `format!` + `Rc::from` malloc.
    pub qualified_name: Option<Rc<str>>,
}

/// A link from a local variable name to a variable in another scope.
#[derive(Debug, Clone)]
pub(crate) enum UpvarLink {
    /// Link to `globals[name]`.  `Rc<str>`: the canonical key is memoised
    /// in `var_link_cache` and handed to the frame's upvar map, slot
    /// `link_keys` and `globals` probes by refcount — a `variable` link
    /// installed on every method call allocated four strings here.
    Global(perf_guard::SymId),
    /// Link to `frames[frame_index].locals[name]`.
    Frame {
        frame_index: usize,
        var_name: perf_guard::SymId,
    },
    /// The link's target was destroyed by a `namespace delete` (or the
    /// containing array was unset) while the alias was live.  Reads keep
    /// working against the alias's seeded local copy; writes error
    /// (tclsh 8.6.17).  `array` distinguishes the two error messages.
    /// `was_global`: the target was a GLOBAL key (`::ns::v`/`g(e)`) —
    /// the read fallback may consult `globals[target]`; a frame-local
    /// dead target must NOT (a same-named global element would leak
    /// through an alias that never pointed at it — trv_p11 upvar-elem
    /// 的帧局部占位 `arr(1)` vs 全局 `arr(1)`).
    Dead {
        array: bool,
        was_global: bool,
        target: String,
    },
}

/// Frame upvar links.  `Rc<str>` keys: a prelinked method's link names
/// are memoised (`ProcMemo`) and re-inserted on every call, so the key is
/// a refcount bump rather than a fresh `String`.
pub(crate) type UpvarMap = varmap::FxHashedMap<perf_guard::SymId, UpvarLink>;

impl CallFrame {
    /// By-name upvar probe without interning: a never-interned name cannot
    /// hold a link (links are installed through interned keys), so
    /// `lookup → get` is exactly equivalent to a string-keyed probe.
    #[inline]
    pub(crate) fn upvar_get<'a>(
        &'a self,
        syms: &'a std::cell::RefCell<perf_guard::StringArena>,
        name: &str,
    ) -> Option<&'a UpvarLink> {
        let id = syms.borrow().lookup(name)?;
        self.upvars.get(&id)
    }

    #[inline]
    pub(crate) fn upvar_contains(
        &self,
        syms: &std::cell::RefCell<perf_guard::StringArena>,
        name: &str,
    ) -> bool {
        syms.borrow()
            .lookup(name)
            .is_some_and(|id| self.upvars.contains_key(&id))
    }
}

/// One OO-method `variable` prelink: the declared name plus the
/// once-ness flag of its namespace-set registration (the registering
/// namespace is the object's own, whose lifetime is the memo's — a
/// re-created namespace implies a retired chain memo).
#[derive(Debug)]
pub(crate) struct PrelinkEntry {
    pub(crate) name: perf_guard::SymId,
    /// `resolve_var_link`'s deterministic result — pure string math
    /// memoised by that call; precomputed with the prelink list so the
    /// per-call install skips the probe entirely.
    pub(crate) qualified: perf_guard::SymId,
    pub(crate) ns_part: perf_guard::SymId,
    pub(crate) registered: core::cell::Cell<bool>,
    /// The frame slot holding `name` in the linked body's compiled locals
    /// (precomputed with the list; the installing frame IS that body's, so
    /// the per-call link install skips the table scan).  `None` when the
    /// body has no slot for it (name-keyed frames fall back).
    pub(crate) slot: Option<u32>,
}

/// Instance-independent specification of one OO-method `variable` prelink:
/// computed once when the method's [`ProcDef`] compiles and shared across
/// all instances of the class (zero per-instance memory).
#[derive(Debug)]
pub(crate) struct MethodVarSpec {
    /// TIP 500 private variable: object-namespace key suffix
    /// `<epoch> : <name>` instead of the bare name.
    pub target: Option<perf_guard::SymId>,
    pub(crate) name: perf_guard::SymId,
    pub(crate) slot: Option<u32>,
    pub(crate) has_colons: bool,
}

/// One-shot OO method `variable` prelink handed from `oo.rs` to `call_proc`.
#[derive(Debug)]
pub(crate) enum FramePrelink {
    /// Hot-cache hit (repeated calls on the same instance): precomputed
    /// `PrelinkEntry` slice, zero allocations per call.
    Cached(Rc<[PrelinkEntry]>),
    /// Streaming/cold instance: instance namespace + shared method-level
    /// var specs, resolved on a stack buffer in `call_proc` (zero resident
    /// per-instance links cache overhead).
    Direct {
        ns_id: u32,
        specs: Rc<[MethodVarSpec]>,
    },
}

/// A live `namespace ensemble` — the ensemble command's dispatch table
/// (tclsh 8.6.17).  Keyed in `Interp::ensembles` by the ensemble's
/// registered command name (canonical, `::`-prefixed).
#[derive(Debug, Clone)]
pub(crate) struct EnsembleDef {
    /// Backing namespace the ensemble was created in (configure
    /// -namespace; subcommand implementations resolve here).
    pub namespace: String,
    /// `-map`: subcommand → implementation command prefix (the prefix's
    /// first word is qualified against the backing namespace at set time).
    pub map: Vec<(String, Vec<String>)>,
    /// Pre-built `Value` words parallel to `map` (`map_vals[i]` mirrors
    /// `map[i].1`): ensemble dispatch clones cached `Value` handles into a
    /// stack `SmallVec` instead of allocating `Vec<String>` + `Value::from_str`
    /// on every call.
    pub map_vals: Vec<Vec<Value>>,
    /// `-prefixes`: unique-prefix subcommand matching (default on).
    pub prefixes: bool,
    /// `-subcommands`: explicit candidate list overriding the namespace's
    /// exports (None = use the exports).
    pub subcommands: Option<Vec<String>>,
    /// `-unknown`: handler command prefix, stored as typed.
    pub unknown: Option<Vec<String>>,
    /// `-parameters` names — that many leading words are always consumed
    /// as parameter values and prepended to the impl's args.
    pub parameters: Vec<String>,
}

impl EnsembleDef {
    /// Update `-map` and rebuild the parallel cached `Value` prefix table.
    pub(crate) fn set_map(&mut self, map: Vec<(String, Vec<String>)>) {
        // tclsh 的 -map 是 **dict**：重复子命令键后者胜（位置保留首次
        // 插入序）——`{one x one y}` 的 `one` → y（namespace-42.10）。
        let mut merged: Vec<(String, Vec<String>)> = Vec::with_capacity(map.len());
        for (k, v) in map {
            if let Some(slot) = merged.iter_mut().find(|(mk, _)| *mk == k) {
                slot.1 = v;
            } else {
                merged.push((k, v));
            }
        }
        self.map_vals = merged
            .iter()
            .map(|(_, words)| words.iter().map(|w| Value::from_str(w.as_str())).collect())
            .collect();
        self.map = merged;
    }
}

/// The outcome of one command-name resolution (`dispatch_values`'s
/// procs/ensembles/builtins chain), memoised in [`Interp::cmd_cache`].
/// tclsh caches resolved `Command *` tokens at its call sites; rtcl
/// re-resolved per call, walking the full chain — including two
/// `format!("::{}", name)` probe keys — for every dispatched command
/// (stdlib's `::tcl::tm` ensemble means the engines' fast-path guards on
/// "no ensembles registered" never fired in a real session).  Holding the
/// fn pointer / `Rc<ProcDef>` is safe because every command-table mutation
/// bumps [`Interp::cmd_generation`], a mismatch being a miss.  Only the
/// proc-hit and builtin-hit outcomes are cached; ensemble/unknown/
/// unresolved names re-run the chain every time (they sit outside hot
/// loops, and their outcomes depend on maps worth keeping out of the
/// staleness audit).
#[derive(Debug, Clone, Copy)]
pub(crate) enum ResolvedCmd {
    /// A built-in won.  Which arm of the fallback chain found it doesn't
    /// matter — the cached outcome is "call this fn".
    Builtin(CommandFunc),
    /// A proc won, registered under `key` interned in [`Interp::syms`]
    /// (4-byte [`perf_guard::SymId`], zero `Rc<str>` refcount traffic).
    Proc(perf_guard::SymId),
    /// A namespace ensemble won, registered under `key` interned in [`Interp::syms`].
    Ensemble(perf_guard::SymId),
}

/// One [`Interp::cmd_cache`] entry: the target plus the command-table
/// generation it was resolved under.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CachedCmd {
    pub gen: u64,
    pub target: ResolvedCmd,
}

/// A borrowed-or-owned view of the invocation words of a call frame.
///
/// Tcl's CallFrame.objv points at the caller's objv array without taking
/// references; cloning each `Value` into a frame-owned Vec added a
/// refcount per argument on every call (observable via representation and
/// extra memory traffic).  A frame stores a borrowed pointer to the live
/// args slice while the call is synchronous and materializes owned
/// `Value`s only when the frame has to outlive the Rust call (coroutine
/// suspension).
#[derive(Debug, Default)]
pub(crate) struct Level0View {
    owned: Option<Vec<Value>>,
    ptr: *const Value,
    len: usize,
}

impl Clone for Level0View {
    fn clone(&self) -> Self {
        match &self.owned {
            Some(v) => Self::from_owned(v.clone()),
            None => Self {
                owned: None,
                ptr: self.ptr,
                len: self.len,
            },
        }
    }
}

impl Level0View {
    pub(crate) fn from_owned(v: Vec<Value>) -> Self {
        let len = v.len();
        Self {
            owned: Some(v),
            ptr: std::ptr::null(),
            len,
        }
    }
    /// Borrow `words` (caller guarantees they outlive the frame or the
    /// frame is materialized before the borrow ends).
    pub(crate) fn set_borrowed(&mut self, words: &[Value]) {
        self.owned = None;
        self.ptr = words.as_ptr();
        self.len = words.len();
    }
    pub(crate) fn clear(&mut self) {
        if let Some(v) = &mut self.owned {
            v.clear();
        }
        self.ptr = std::ptr::null();
        self.len = 0;
    }
    pub(crate) fn as_slice(&self) -> &[Value] {
        if let Some(v) = &self.owned {
            v.as_slice()
        } else if self.len == 0 {
            &[]
        } else {
            // SAFETY: borrowed words outlive the active frame; call_proc
            // materializes before returning through suspension.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }
    /// Convert a borrowed view to owned clones (safe to move into a
    /// coroutine record or outlive the caller's argument slice).
    pub(crate) fn materialize(&mut self) {
        if self.owned.is_none() && self.len != 0 {
            let words = unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec();
            self.len = words.len();
            self.owned = Some(words);
            self.ptr = std::ptr::null();
        }
    }
    pub(crate) fn as_mut_slice(&mut self) -> &mut [Value] {
        self.materialize();
        match &mut self.owned {
            Some(v) => v.as_mut_slice(),
            None => &mut [],
        }
    }
    short_ret_methods! {
        pub(crate) fn is_empty(&self) -> bool { self.len == 0 }
        pub(crate) fn first(&self) -> Option<&Value> { self.as_slice().first() }
    }
}

/// A procedure call frame.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallFrame {
    /// 帧变量表（D1 步骤 2，specs/ARCH-DESIGN-20261126.md D1）：名键面
    /// 的权威存储（`locals` 平表 + `array_locals` 位集 + `elem_counts`
    /// 计数三合一——镜像步骤 5 退役），形状 = 步骤 1 的
    /// [`vararena::VarTable`]（TableId::Frame(帧栈下标) 身份）。读路径
    /// 经 `vars.rs` 的 frame_local_* 咽喉。生命周期随帧：池化归还/
    /// 尾调重绑/trace 清场走 [`CallFrame::reset_var_state`]（表清空 +
    /// 代数递增——池化复用不冲突）；协程排水随帧整体进出 record（表
    /// 随帧）。插入序向量与 `locals_order` 日志同语义（日志为 T3 直
    /// 列的 release 重放源——步骤 5 记账保留）。
    pub vt: vararena::VarTable,
    /// Tcl hash-order log for this frame's var table (`info locals` /
    /// `info vars` in proc scope replay it; reset with the table on
    /// frame recycle so every call rebuilds it from param order).
    /// release 特性——T3 直列仍读它重放（链接条目只入日志
    /// frame_log_link 不入 vt；vt 插入序与日志序的等价由步骤 2-4 迁
    /// 移期对拍逐字节验证，重放源保留见 BASELINE 记账）。
    pub locals_order: Vec<String>,
    /// `const`-marked variable names in this frame (tclsh 9.1's
    /// VAR_CONSTANT flag, TIP 508-era).  `None` while the frame declares
    /// no constants — the write guards in `vars.rs` probe this first so
    /// const-free frames pay one branch.  Cleared in
    /// [`CallFrame::reset_var_state`].
    pub consts: Option<Vec<String>>,
    /// OO method frames: class/object-declared variables the prelink
    /// bound as `variable` links.  They are *context* variables (tclsh
    /// keeps them in the declaring class/object, not in the frame's
    /// local table), so `info consts` lists the ones whose object
    /// variable is a constant — until the body installs a user link of
    /// its own (`variable`/`global`/`upvar`), which shadows the context
    /// entry exactly as tclsh's local scan does.  Cleared with the frame.
    pub prelink_vars: Vec<String>,
    /// 帧内链接登记表（别名名 → 目标）。D1 步骤 5 决策：**保留**，不
    /// 收编 Var.link——链接名可无 vt 条目（link-only，T3 直列经
    /// locals_order 日志 + in_table 过滤列举）；三链接形含 Dead（惰性
    /// 目标探测即语义）；Frame 链接的跨帧句柄在池化重置下不稳定
    /// （代数守卫换不来 Dead 判定）。全部热径已有 is_empty 单分支守
    /// 卫，收编无可得收益、语义风险在字节级红线面。
    pub upvars: UpvarMap,
    /// Namespace the running proc was defined in (tclsh: `namespace current`
    /// inside the proc resolves here).  Variable *reads* do NOT fall back to
    /// this namespace — only locals, upvar/`variable` links, and `::`-qualified
    /// names are visible in a proc frame.  `Rc<str>` — written per call.
    pub ns: Option<perf_guard::SymId>,
    /// Namespace incarnation epoch captured when `ns` is assigned.
    pub ns_epoch: u64,
    /// Physical proc-frame meta (TIP 280) carried with the frame so a
    /// coroutine replay can restore `phys_call_frame` for its level.
    pub phys_proc: Option<Rc<str>>,
    pub phys_lambda: Option<Rc<str>>,
    /// X15/B 批（2026-12-08）：ns eval 真帧旗——uplevel/upvar 位置链
    /// **透明**（tclsh 的 varFrame ≠ call frame：uplevel 1 跳过、info
    /// level 计、info frame 计、变量解析走 ns_depth 交错门）。
    pub(crate) is_ns_frame: bool,
    /// TIP #280 unique frame identity (`> 0`; `0` is global/root frame).
    pub(crate) frame_id: u64,
    /// Namespace active at CALL time — the context of the caller's script
    /// (e.g. the body of a `namespace eval` this proc was invoked from).
    /// `uplevel` relative levels target this context when the caller is
    /// not a proc frame (tclsh 8.6.17).
    pub call_ns: Option<perf_guard::SymId>,
    /// Commands created by `local` — deleted when this frame exits.
    pub local_procs: Vec<String>,
    /// Scripts registered by `defer` — executed in reverse order on frame exit.
    pub deferred_scripts: Vec<String>,
    /// E2 slot-compiled locals: the frame's variable values by slot index
    /// (`None` = currently unset — a `set` target whose write was skipped
    /// by control flow).  Empty when the frame is not slot-compiled, or
    /// after it degraded back to the name-keyed store: slots and `locals`
    /// never hold the same name at once, they alias (every name-keyed
    /// read/write consults [`CallFrame::slot_index_of`] first, so
    /// uncompiled writers — foreach vars, `lappend`, `catch` results —
    /// observe and mutate the same variable the compiled ops touch).
    /// 8-byte elements: an unset slot is the `Value::unset()` sentinel
    /// (bits 0 — unreachable for real values), not an Option wrapper.
    pub slots: Vec<Value>,
    /// Parallel to `slots`: a slot whose storage moved to `locals` because
    /// an exceptional structure was installed on its NAME (an upvar /
    /// `global` / `variable` link — see
    /// [`Interp::degrade_frame_link`]).  Slot ops consult this one bool
    /// (an indexed read, no hashing) and defer to the name path, which
    /// resolves the link; every other slot keeps its compiled fast path,
    /// so a linked method variable no longer degrades the WHOLE frame to
    /// name-keyed lookups.
    pub slot_aliased: Vec<bool>,
    /// Frame-level short-circuit for the `slot_aliased` scan: true once
    /// ANY slot of this frame has been link-aliased (`upvar` / `global` /
    /// `variable`).  The hot slot ops test this one bool first — a frame
    /// that never saw a link (the overwhelmingly common case) skips the
    /// per-slot Vec<bool> probe entirely.  Cleared with `slot_aliased`.
    pub has_aliased: bool,
    /// Parallel to `slots`: for an aliased slot holding a GLOBAL link
    /// (`variable`/`global`/upvar-to-global), the canonical target key —
    /// slot ops resolve through ONE hash (`globals.get(key)`) instead of
    /// the name path's two (upvars probe + globals probe).  `None` for
    /// non-linked slots and for link kinds the direct path can't serve
    /// (frame-to-frame upvar, dead targets).
    pub link_keys: Vec<Option<perf_guard::SymId>>,
    /// Local name to hide from `info vars`/`info locals` (the synthetic
    /// method-name parameter of an OO method frame).
    pub hide_local: Option<perf_guard::SymId>,
    /// OO `next` frame: the next implementation runs at the caller
    /// method's Tcl level (tclOO InvokeNext); `info level` and `upvar`
    /// level numbering skip it (oo-7.6).
    pub level_transparent: bool,
    /// The compiled unit the slots belong to; its `locals()` table names
    /// slot i.  `Rc` — one bump per call, taken on degrade.
    pub slot_table: Option<Rc<ByteCode>>,
    /// The proc's compiled-locals table, in slot mode and out of it
    /// alike (it stays when the frame degrades).  It names the locals
    /// tclsh's compiler gave a slot in its compiledLocals array: their
    /// entry exists before the first `set` and after `unset`, and they
    /// are listed before the locals made at run time.  `Rc` — one bump
    /// per call.
    pub compiled: Option<Rc<ByteCode>>,
    /// Deferred `tailcall` command, armed by the `tailcall` builtin and
    /// fired at frame exit — kept on the frame (not just the completion
    /// error) so a `catch` consuming the completion still lets it fire,
    /// and a second `tailcall` overwrites it (tclsh tailcall-12.3).
    pub tailcall: Option<Vec<Value>>,
    /// `info level 0` for this frame: the invocation words as dispatched
    /// (as-typed command name + evaluated arguments).  Stored raw —
    /// rendering the list form cost an allocation + quoting walk per call
    /// that the ~never-asked `info level 0` doesn't justify (tclsh renders
    /// from the live argv on demand).  [`frame_level0`] renders it.
    /// A plain reused buffer: the frame pool carries the allocation across
    /// calls (cleared, not dropped — a proc call pays no Vec malloc for
    /// this), and emptiness doubles as "not a bound invocation" (a
    /// dispatched command always has at least its name word).
    pub level0: Level0View,
    /// How many `namespace eval`s were open when this frame was created —
    /// reconstructs the tclsh varFrame chain (proc frames and ns-eval
    /// scopes interleave) for `uplevel` level arithmetic.
    pub ns_depth: usize,
}

impl CallFrame {
    /// 帧名键面清空（D1 步骤 2）：`vt` 整表重置（代数逐槽递增——池化
    /// 复用旧句柄全灭）+ 插入日志清空。帧池归还、尾调重绑、trace 清
    /// 场三处共用。
    pub(crate) fn reset_var_state(&mut self) {
        self.vt.reset();
        self.locals_order.clear();
        self.prelink_vars.clear();
    }

    /// 刷新帧表的表身份（推栈点——池化帧可换帧栈深度复用；协程 resume
    /// 重推同款）。句柄产出据此携带当次栈位。
    pub(crate) fn bind_var_table(&mut self, frame_idx: usize) {
        self.vt
            .set_owner(vararena::TableId::Frame(frame_idx as u32));
    }

    /// Slot index of `name` in this frame's compiled locals table, when
    /// the frame is slot-compiled (`None` for name-keyed/degraded frames
    /// or table misses — the caller then takes its ordinary path).  A
    /// linear scan, like tclsh's compiledLocals lookup; tables are small
    /// (params + `set`/`incr` targets).
    pub(crate) fn slot_index_of(&self, name: &str) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        self.slot_table
            .as_ref()?
            .locals()
            .iter()
            .position(|n| n == name)
    }

    /// Is `name` one of the proc's compiled locals (see
    /// [`Self::compiled`])?  A linear scan, for the cold paths only.
    pub(crate) fn is_compiled_local(&self, name: &str) -> bool {
        self.compiled
            .as_ref()
            .is_some_and(|t| t.locals().iter().any(|l| l == name))
    }

    /// Current value of the named slot (`None` when unset or absent).
    pub(crate) fn slot_value(&self, name: &str) -> Option<&Value> {
        let i = self.slot_index_of(name)?;
        if self.has_aliased && self.slot_aliased.get(i).copied().unwrap_or(false) {
            return None;
        }
        let v = &self.slots[i];
        if v.is_unset() {
            return None;
        }
        Some(v)
    }
}

/// `info level 0` string for a frame: the invocation words, list-rendered
/// on demand from [`CallFrame::level0`].
pub(crate) fn frame_level0(frame: &CallFrame) -> String {
    if frame.level0.is_empty() {
        return String::new();
    }
    Value::from_list(frame.level0.as_slice())
        .as_str()
        .to_string()
}

/// One unit's per-call-site resolved-command token table (keyed by the
/// op index of the `Call`/`DynCall` op, sorted): shared through the pool
/// entry so one pool probe per `exec_bytecode` reaches every depth
/// executing the unit.
// perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
pub(crate) type CmdSites = Rc<core::cell::RefCell<Vec<(u32, CmdSite)>>>;

/// One loaded unit's pooled constants plus its call-site token table —
/// the pair [`Interp::const_pool_get`] hands the executor (a single pool
/// probe serves both halves, so they travel together).
// perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
pub(crate) type LoadedUnitParts = (Rc<[Value]>, CmdSites);

/// One [`Interp::const_pool`] entry: a compiled unit's string constants
/// pre-materialised as `Value`s (tclsh's literal table).  Holds the
/// `Rc<ByteCode>` keepalive so the address key stays valid for the
/// entry's lifetime.
pub(crate) struct ConstPoolEntry {
    /// The compiled unit the values belong to.  NOT dead code despite
    /// never being read: the pool is keyed by `Rc::as_ptr(code)`, so the
    /// entry must hold the unit alive or a freed unit's address could be
    /// reused by a new unit and served this stale entry's constants.
    #[allow(dead_code)]
    pub code: Rc<ByteCode>,
    /// `code.constants()` as `Value`s, in table order — one slice serves
    /// both `PushConst` (u16) and `PushConstWide` (u32), which index the
    /// same table.
    pub values: Rc<[Value]>,
    /// Per-call-site resolved-command tokens (tclsh caches a resolved
    /// `Command *` on its invoke instructions the same way): keyed by the
    /// op index of the `Call`/`DynCall` op, sorted.  Shared through the
    /// entry so one pool probe per `exec_bytecode` reaches both the
    /// constants and these — the executor pays no per-call hashing.
    // perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
    pub sites: CmdSites,
}

/// One call-site resolution token: the dispatch outcome a specific
/// compiled call op resolved to, valid while the command-table generation,
/// the invocation name, and the resolving namespace all hold (a
/// substituted command word or a namespace switch re-resolves).
#[derive(Debug, Clone)]
pub(crate) struct CmdSite {
    pub gen: u64,
    /// Invocation word this resolution answered (the op may see a
    /// different substituted name each execution).
    // perf-lint:expect(PERF001, reason = "per-command name identity (Prelink/Upvar) — 阶段 4 NameId 迁移候选")
    pub name: Rc<str>,
    /// Namespace the resolution ran under (`cmd_cache`'s outer key).
    pub ns: perf_guard::SymId,
    pub target: ResolvedCmd,
    /// The proc def when `target` is `Proc` — the token hands the def
    /// straight to `call_proc`, skipping the per-call `procs[key]`
    /// probe (fib profile: hash + key compare + find ≈ 14% of the
    /// whole bench).  Validity: every `procs` mutation bumps
    /// `cmd_generation` — INCLUDING the statics write-backs, which
    /// replace the map entry (bumped as of this token's introduction;
    /// that was the one unbumped mutation and the reason the def
    /// couldn't ride the token before).
    pub def: Option<Rc<ProcDef>>,
    /// The ensemble def when `target` is `Ensemble` — every ensemble
    /// mutation (`create`/`configure`/`rename`/`delete`/`hide`/`expose`)
    /// bumps `cmd_generation`, so a valid site token skips `ensembles[key]`
    /// completely.
    pub ens_def: Option<Rc<EnsembleDef>>,
}

/// One live `array startsearch` iteration over an array's element names.
/// A snapshot of the element set plus the array's mutation stamp: any
/// element added or removed (tclsh semantics) invalidates the search.
pub(crate) struct ArraySearch {
    /// Rendered identifier, e.g. `s-1-a` — includes the array name as given.
    pub rendered: String,
    /// Remaining element names, in snapshot order.
    pub elements: std::collections::VecDeque<String>,
    /// Snapshot of the array's stamp when the search started.
    pub stamp: u64,
}

/// Per-array search table: tclsh's monotonic search counter (reset when the
/// last search goes away) plus the live searches.
pub(crate) struct ArraySearchList {
    pub ctr: i64,
    pub active: Vec<ArraySearch>,
}

/// One registered `trace add variable` callback: canonical ops (sorted
/// array/read/unset/write) plus the script invoked with `name1 name2 op`
/// appended.  D1 步骤 4 起数据本体驻 [`vararena::TraceSet`]（挂 Var），
/// 本类型是记录形状。
#[derive(Clone, Debug)]
pub(crate) struct VarTrace {
    pub ops: Vec<String>,
    pub script: String,
}

/// One registered `trace add execution` callback: identity (tclsh's
/// TraceObservation record — `trace remove` matches the *registration*, so a
/// remove+re-add is a different record even if byte-identical), canonical ops
/// (sorted enter/leave/enterstep/leavestep) plus the script invoked with the
/// command text and op appended.
#[derive(Clone)]
pub(crate) struct ExecTrace {
    pub id: u64,
    pub ops: Vec<String>,
    pub script: String,
}

impl ExecTrace {
    pub(crate) fn has_step_op(&self) -> bool {
        self.ops
            .iter()
            .any(|o| o == "enterstep" || o == "leavestep")
    }
}

/// Enterstep bookkeeping for one dispatching command (see
/// [`Interp::exec_step_begin`], implemented in `commands::trace`).
pub(crate) struct ExecStepCtx {
    /// Resolved keys of EVERY traced proc on the stack (tclsh dynamic
    /// range, D-39④) with their enterstep-time record ids.
    pub steps: Vec<(String, Vec<u64>)>,
    /// The command's words, list-rendered (tclsh's substituted text).
    pub cmdtext: String,
    /// Handler 错误专帧文本（errframe 批）：`(enter/leave trace on
    /// "<frame_text>")` 的引述体——原词形 fire = 命令源码片段，ensstep
    /// 改写形 fire = 改写形文本（oracle 钉形 f2c/ens 段）。
    pub frame_text: String,
}

/// Tcl interpreter.
/// 顶层 slot 单元的槽缓存（C2'）：values 仅归**单元槽 op**读写；
/// 名路径（分派中的 set_var/get_var/…）只触全局。同步 = 边界
///（非纯 op 前）flush（set 槽 → 全局）+ invalidate（全槽 → unset，
/// 读回落全局拉新）。纯 op 循环零全局触达 = 提速来源。
pub(crate) struct TopSlots {
    pub names: Vec<String>,
    pub values: Vec<Value>,
    /// 名已数组化/链接（槽 op 回落名路径，is-array 错误归属全链）。
    pub aliased: Vec<bool>,
}

expr_fns! {
    /// The recursion/nesting limit a fresh interpreter starts with, sized
    /// for the stack the platform gives it. Exceeding it must be Tcl's
    /// catchable error, never a stack overflow (abort; on wasm a trap that
    /// leaves the instance unusable).
    ///
    /// - **native: 1000** (tclsh's `recursionlimit`). 999 levels need about
    ///   4MB whatever the shape — a plain call, an `apply` inside `catch`,
    ///   recursion inside `switch`, all the heavy constructs nested — so the
    ///   default 8MB main-thread stack carries a 2x margin. A thread with a
    ///   smaller stack needs [`Interp::set_max_call_depth`] (about 5000 bytes
    ///   a level).
    /// - **wasm32: 150.** The engine's stack is about 1MiB (V8 carries wasm
    ///   frames on the JS stack) and a level costs 1.4KB (a plain call, which
    ///   overflowed at 736) to 5.2KB (`apply` inside `catch`, which overflowed
    ///   at 200; measured in Node 22). With 1000 every recursion overflowed
    ///   the stack before the limit was reached.
    ///
    /// A depth count cannot see how heavy each level is; a host that knows
    /// its stack can set the limit to match.
    fn default_max_call_depth() -> usize =
        if cfg!(target_arch = "wasm32") { 150 } else { 1000 };
}

/// 当前栈地址探针（栈向下生长平台上即「栈深度」坐标）。
#[inline]
/// 当前线程的 TLS 哨兵地址：每线程唯一且线程内恒定（TLS 布局），
/// 作为零成本线程身份比对（stack_guard 异线程重锚检测热径用）。
pub(crate) fn tls_sentinel_addr() -> usize {
    thread_local! {
        static SENTINEL: u8 = 0;
    }
    SENTINEL.with(|p| std::ptr::from_ref(&*p) as usize)
}

pub(crate) fn stack_ptr() -> usize {
    let probe = 0u8;
    std::hint::black_box(&probe) as *const u8 as usize
}

/// 非站点调用（eval/命令面）的哨兵：变量读写走非站点提示路径。
pub(crate) const NO_VAR_SITE: u32 = u32::MAX;
/// 站点级基槽提示的直接映射路数（按执行点位 `pc` 取模）。
const BASE_SITE_WAYS: usize = 8;
const NO_SITE_HINT: (u32, u32) = (u32::MAX, 0);

/// One queued background error (`Tcl_BackgroundException`): the error message,
/// its `-errorinfo` chain at raise time, and the return-options dict handed to
/// the bgerror handler.
pub(crate) struct BackgroundError {
    pub(crate) msg: String,
    pub(crate) dump: String,
    pub(crate) options: Value,
}

macro_rules! interp_fields {
    ($(
        $(#[$meta:meta])*
        $vis:vis $name:ident : $ty:ty = $init:expr,
    )*) => {
        /// Tcl interpreter.
        pub struct Interp {
            $(
                $(#[$meta])*
                $vis $name: $ty,
            )*
        }
        impl Interp {
            #[allow(unused_doc_comments)]
            fn raw_interp() -> Self {
                Interp {
                    $( $(#[$meta])* $name: $init, )*
                }
            }
        }
    };
}

include!("../../data/interp_fields.inc");
/// E 批退役：TimedEvent 迁线程级队列（eventloop::OwnedEvent——事件
/// 携带所有者句柄）。
impl Default for Interp {
    short_ret_methods! {
        fn default() -> Self { Self::new() }
    }
}

impl Interp {
    /// Create a new interpreter sharing `oo_counter` with its parent tree
    /// (tclOO.c `tsdPtr->nsCount`: child interpreters advance the same
    /// `::oo::ObjN` / `creationid` sequence).
    pub(crate) fn new_with_oo_counter(oo_counter: Rc<Cell<usize>>) -> Self {
        let mut interp = Self::raw_interp();
        let _ = interp.syms.borrow_mut().intern("::");
        interp.oo = commands::oo::OoState::new_with_counter(oo_counter);
        let gauge_budget = if cfg!(target_arch = "wasm32") {
            448 * 1024
        } else {
            1024 * 1024
        };
        interp.limits = components::LimitState {
            max_call_depth: default_max_call_depth(),
            gauge_base: Cell::new(stack_ptr()),
            gauge_tls_addr: Cell::new(tls_sentinel_addr()),
            gauge_budget,
            no_limit_dbg: std::env::var_os("RTCL_NO_LIMITS").is_some(),
            steps: Rc::new(Cell::new(0)),
            ..Default::default()
        };
        interp
            .ns
            .namespaces
            .insert("::".to_string(), Default::default());
        interp.ns.ns_order.push("::".to_string());
        commands::oo::init(&mut interp);
        interp.resource_limits.cmd_granularity = 1;
        interp.resource_limits.time_granularity = 10;
        #[cfg(feature = "package")]
        {
            interp.pkg.package_prefer = if std::env::var_os("TCL_PKG_PREFER_LATEST").is_some() {
                "latest".to_string()
            } else {
                "stable".to_string()
            };
        }
        // 内建 provide（oracle 9.1.0 启动面，`package names` 6 项——
        // specs/package.allium PackageRequireTcl* 族 + TODO T10-5）。
        // FxHashedMap 无 From<[_; N]>，构造后插入。
        #[cfg(feature = "package")]
        for (n, v) in pairs! {
            ("Tcl", "9.1.0"), ("tcl", "9.1.0"), ("tcl::tommath", "9.1.0"),
            ("TclOO", "1.3.1"), ("tcl::oo", "1.3.1"), ("tcl::zlib", "2.0.1"),
        } {
            interp.pkg.packages.insert(n.to_string(), v.to_string());
        }
        // tclOO.c TclOOInit 的 initScript（oo-0.9 机制映射）：
        // `package ifneeded TclOO/tcl::oo 1.3.1 {# Already present, OK?}`
        // ——`package versions tcl::oo` 列 1.3.1 的出处（Tcl/tcl::
        // tommath 等纯 provide 包 versions 为空的同形差异由此而来）。
        #[cfg(feature = "package")]
        for name in ["TclOO", "tcl::oo"] {
            let entry = (
                "1.3.1".to_string(),
                "# Already present, OK?".to_string(),
                None,
            );
            interp
                .pkg
                .packages_ifneeded
                .insert(name.to_string(), vec![entry]);
        }
        interp.ensure_ns_path("::zlib");
        interp.register_builtins();
        interp.init_special_vars();
        // ARCH-TODO F2：装载失败回落「仅内建、无标准库」——错误记录
        // 在案（stdlib_load_error），不 panic（库 crate 构造函数无
        // panic 面）；「失败即拒绝」语义走 [`Interp::try_new`]。
        if let Err(e) = interp.load_stdlib() {
            interp.stdlib_load_error = Some(e.clone());
            #[expect(
                clippy::disallowed_methods,
                reason = "启动期一次性降级诊断（boot-time，进程级一次）"
            )]
            if std::env::var("RTCL_QUIET")
                .map(|v| v != "1" && !v.is_empty())
                .unwrap_or(true)
            {
                eprintln!(
                    "rtcl: stdlib load failed — continuing builtins-only: {e} (set RTCL_QUIET=1 to silence)"
                );
            }
        }
        // Seed the Tcl iteration-order logs AFTER stdlib: the canonical
        // tclsh surface (101 visible commands, startup globals) must
        // include the stdlib-defined init.tcl ports (unknown, auto_load,
        // history, …) at their tclsh registration positions.
        interp.seed_command_order();
        interp
    }

    /// Load the Tcl-level standard library (embedded at compile time).
    /// M4：加载期置 [`Interp::in_rt_prelude`]——预置层 proc 定义不触发
    /// JIT 定义点预编译（rumble 层口径，见字段注）。
    ///
    /// tcl-stdlib：vendored 9.1 库（init.tcl + history.tcl +
    /// zipfs_procs.tcl + auto_path/pkgIndex 惰性面——parray/word/tm/
    /// readfile 族经 tclIndex auto_load 首用即载）；数据源见
    /// [`Self::load_tcl_library`]（F2：默认内嵌 blob，env 只作显式
    /// 开发期覆盖）。
    ///
    /// ARCH-TODO F2（2026-12-06）：装载失败不再 panic（库 crate 构造
    /// 函数无 panic 面）——返回 Err。[`Self::new`] 回落「仅内建、无
    /// 标准库」并把错误记入 [`Self::stdlib_load_error`]；
    /// [`Self::try_new`] 把错误上抛给宿主。
    fn with_prelude<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.in_rt_prelude = true;
        let r = f(self);
        self.in_rt_prelude = false;
        r
    }

    fn load_stdlib(&mut self) -> Result<(), String> {
        self.with_prelude(Self::load_stdlib_inner)
    }

    fn load_stdlib_inner(&mut self) -> Result<(), String> {
        // ① 真实 Tcl 标准库（vendored，crates/rtcl-vm/tcl-stdlib/）。
        #[cfg(feature = "tcl-stdlib")]
        self.load_tcl_library()?;
        // ② rtcl 专属扩展层（throw/lambda/curry/function/ensemble/
        //    popen/{file copy}/{file delete force}/stackdump/errorInfo
        //    ——36 项裁定保留面中的脚本部分，见 rtcl_ext.tcl 头注）：
        //    feature "ext_rtcl"（ext = rtcl + jimtcl 并集，rtcl_std
        //    恒含）才载——Core Profile（wasm core 轨）不注册这批名字。
        //    与真实库无名字重叠，无让位。
        #[cfg(feature = "ext_rtcl")]
        {
            const RTCL_EXT_TCL: &str = include_str!(concat!(env!("OUT_DIR"), "/rtcl_ext.tcl"));
            if let Err(e) = self.eval(RTCL_EXT_TCL) {
                return Err(format!("rtcl_ext.tcl failed to load: {e}"));
            }
        }
        Ok(())
    }

    /// 带标准库装载结果上抛的构造入口（ARCH-TODO F2）：宿主要「失败
    /// 即拒绝」语义时用这个；[`Self::new`] 保留并回落「仅内建、无
    /// 标准库」（错误记入 [`Self::stdlib_load_error`]）。
    pub fn try_new() -> Result<Self, String> {
        let mut interp = Self::new();
        if let Some(e) = interp.stdlib_load_error.take() {
            return Err(e);
        }
        Ok(interp)
    }

    /// tcl-stdlib：装载 vendored 真实 Tcl 标准库脚本（ARCH-TODO F1/F2，
    /// 2026-12-06 重做；F1 余项同日——库数据 + boot 编译产物进程级只
    /// 物化一次，见 [`Self::boot_snapshot_eligible`] 与 boot_snapshot）。
    ///
    /// 数据源（F2 单源化）：默认 = **构建期内嵌 blob**（共享表
    /// `vendored_tcl_tree_shared`——BLOB 静态直切的 Rc 只读表，进程级
    /// 物化一次，每 Interp 挂载 = 引用计数一跳；测试的路径 = 发布二进制
    /// 的路径）；`RTCL_TCL_LIBRARY` 只作显式开发期覆盖（磁盘目录，每
    /// 目录进程级 walk 一次 `override_tree_shared`，Box::leak 物化为
    /// 'static 切片；覆盖生效打一条诊断，`RTCL_QUIET=1` 关）。
    /// 原「env → 构建期写死 CARGO_MANIFEST_DIR 源码检出路径 → blob」
    /// 三级回退退役——dev 机读源码目录、发布物读 blob 的双源分叉
    /// （ARCH-TODO F2 第 1 条）随之消除。
    ///
    /// oracle 面仿真（2026-12-04 zipfs 对齐裁定）：vendored 树整体
    /// mount 为 `//zipfs:/app/tcl_library`（oracle 的库 = zipfs 内嵌
    /// 同形），`::tcl_library`/`auto_path`/pkgconfig scriptdir 报
    /// zipfs 面；惰性面（tclIndex/pkgIndex/source/open）走 zipfs
    /// 路径解析。
    #[cfg(feature = "tcl-stdlib")]
    fn load_tcl_library(&mut self) -> Result<(), String> {
        use crate::interp::stdlib_data::{
            override_tree_shared, tcl_library_override, vendored_tcl_tree_shared,
        };
        // ① 文件表（F1 余项——库数据进程级只物化一次）：覆盖在席走磁盘
        //    （每目录进程级 walk 一次，stdlib_data::override_tree_shared），
        //    否则 vendored blob 共享表（vendored_tcl_tree_shared）。表
        //    内容物 = 'static 切片的 Rc 只读表——每 Interp 挂载 = 引用
        //    计数一跳，不再每 Interp 重建 844 键 BTreeMap（覆盖面也不再
        //    每 Interp 重读 844 文件）。卷间隔离不变（unmount = 丢引用）。
        let mut deterministic_key = true;
        let table = match tcl_library_override() {
            Some(d) => {
                deterministic_key = false;
                let t = override_tree_shared(&d)?;
                if t.is_empty() {
                    deterministic_key = true;
                    vendored_tcl_tree_shared()
                } else {
                    t
                }
            }
            None => vendored_tcl_tree_shared(),
        };
        if table.is_empty() {
            return Err("tcl stdlib unavailable: vendor crates/rtcl-vm/tcl-stdlib (or set RTCL_TCL_LIBRARY)".to_string());
        }
        // ②③ boot 载脚本先从表中取借用（值 = 'static 切片——拷出即
        //    脱离表借用）。字节面 UTF-8（vendored Tcl 源），借用直读。
        const ZTCL_LIBRARY: &str = "//zipfs:/app/tcl_library";
        let script = |name: &str| -> Result<&'static str, String> {
            let bytes = table
                .get(name)
                .ok_or_else(|| format!("vendored tcl stdlib missing {name}"))?;
            std::str::from_utf8(bytes).map_err(|_| format!("vendored {name} is not UTF-8"))
        };
        let init = script("init.tcl")?;
        let hist = script("history.tcl")?;
        let zipfs_procs = script("zipfs_procs.tcl").ok().or_else(|| {
            // Override library dirs lack this embedded script.
            vendored_tcl_tree_shared()
                .get("zipfs_procs.tcl")
                .copied()
                .and_then(|b| std::str::from_utf8(b).ok())
        });
        // ① zipfs 挂载：vendored 树打包成临时容器，挂载在 //zipfs:/app
        //    （tclsh 9.1 同布局：容器内含 tcl_library/...，根部条目是
        //    挂载点 //zipfs:/app）。
        if let Some((container_path, bytes)) =
            crate::interp::stdlib_data::tcl_library_container(&table, deterministic_key)
        {
            if let Err(e) =
                self.zipfs
                    .mount_archive(bytes, "//zipfs:/app", &container_path, None, true)
            {
                return Err(format!("zipfs stdlib mount failed: {}", e));
            }
        }
        // ② 真实 init.tcl：unknown/auto_*/tclLog(缺失才定义)/::tcl::Pkg/
        //    ::tcl::CopyDirectory + `package require -exact tcl 9.1.0`
        //    （内建 provide 见 package 初始化）。oracle Tcl_Init 在 source
        //    init.tcl **前**已设 tcl_library，并把 tcl_pkgPath 置空；init.tcl
        //    顶部的 tcl::InitAutoPath 据此构建 auto_path。
        let _ = self.set_var("::tcl_library", Value::from_str(ZTCL_LIBRARY));
        let _ = self.set_var("::tcl_pkgPath", Value::empty());
        self.eval_lib_script(init, "init.tcl")?;
        // ③ history.tcl：oracle stdin 语境同样 boot 载（`history add`
        //    自动装载）；-f 文件模式由 CLI 的 drop_stdin_history 摘除。
        self.eval_lib_script(hist, "history.tcl")?;
        // ③b zipfs_procs.tcl：tclZipfs.c findproc 内嵌串的 vendored
        //    物化（::tcl::zipfs::Find/find——oracle 在 ZipfsSetup 每
        //    interp eval 同文）。架构红线：脚本实现不得 Rust 重写，
        //    cmd_zipfs 的 find 臂委托到此。
        self.ensure_ns_path("::tcl::zipfs");
        if let Some(zp) = zipfs_procs {
            // Ensure `::tcl::zipfs` exists before defining `proc ::tcl::zipfs::Find`
            // (mirrors Tcl 9.1 `ZipfsSetup`, required once `cmd_proc` validates
            // parent namespace existence for `proc-1.2`).
            self.eval_lib_script(zp, "zipfs_procs.tcl")?;
        }
        // Linked variables from tclZipfs.c ZipfsSetup (unsafe interps only;
        // here the main interpreter is always unsafe).
        let _ = self.set_var("::tcl::zipfs::wrmax", Value::from_int(2_147_483_647));
        let _ = self.set_var(
            "::tcl::zipfs::fallbackEntryEncoding",
            Value::from_str("cp437"),
        );
        // ④ ::tcl_library / auto_path 由 init.tcl 顶部 `tcl::InitAutoPath`
        //    构建（tcl_library + dirname + exe parent/lib + tcl_pkgPath）；
        //    oracle 形：tcl_library = //zipfs:/app/tcl_library。若定制库的
        //    init.tcl 未调用 InitAutoPath，至少保证 ::auto_path 存在。
        if self.global_get("auto_path").is_none() {
            let _ = self.set_var(
                "::auto_path",
                Value::from_list(&[
                    Value::from_str(ZTCL_LIBRARY),
                    Value::from_str("//zipfs:/app"),
                ]),
            );
        }
        Ok(())
    }

    /// 库脚本装载：顶层 `return`/`break`/`continue` 完成码 = 正常完成
    /// （tclsh source 语义，history.tcl 的守卫形即靠它），真错误才上抛。
    #[cfg(feature = "tcl-stdlib")]
    fn eval_lib_script(&mut self, script: &str, what: &str) -> Result<(), String> {
        match self.eval(script) {
            Ok(_) => Ok(()),
            Err(e) if !self.err_is_error(&e) => Ok(()),
            Err(e) => Err(format!("{what}: {e}")),
        }
    }

    /// 加载 ui::* 词表层（契约见 docs/UI-DSL.md）。宿主须先注册 `_ui`
    /// 桥命令（wasm：JS op 汇聚点；原生测试：记录器）。词表命令在
    /// 调用时才解析 `_ui`，所以注册可以晚于加载。
    pub fn load_ui(&mut self) -> crate::error::Result<()> {
        const UI_TCL: &str = include_str!(concat!(env!("OUT_DIR"), "/ui.tcl"));
        // ui.tcl 同属预置层（见 in_rt_prelude 字段注）——同口径排除。
        self.with_prelude(|this| this.eval(UI_TCL).map(|_| ()))
    }

    fn eval_layer(&mut self, script: &str) -> crate::error::Result<()> {
        self.eval(script).map(|_| ())
    }

    /// 加载 http::* 词表层（数据通道的 wasm 客户端，docs/ROADMAP.md
    /// §3）。宿主须注册 `__rtcl_http` 桥（wasm：www/http-bridge.js 的
    /// fetch 实现；原生：暂无，本方法仅供 wasm 宿主显式调用）。同样
    /// 调用时才解析桥命令，注册可晚于加载。
    pub fn load_http(&mut self) -> crate::error::Result<()> {
        self.eval_layer(include_str!(concat!(env!("OUT_DIR"), "/http.tcl")))
    }

    /// 加载 log::* 词表层（内存 ring 事件存储 + 查询管道，
    /// docs/ROADMAP.md §3 起步版）。纯 Tcl，原生与 wasm 都可用。
    pub fn load_log(&mut self) -> crate::error::Result<()> {
        self.eval_layer(include_str!(concat!(env!("OUT_DIR"), "/log.tcl")))
    }

    /// 加载 rules::* 词表层（规则/告警引擎，docs/ROADMAP.md §3）。
    /// after 轮询驱动；wasm 主线程形态需要宿主心跳把到点的 after
    /// 事件泵出来（www/event-loop.js）。
    pub fn load_rules(&mut self) -> crate::error::Result<()> {
        self.eval_layer(include_str!(concat!(env!("OUT_DIR"), "/rules.tcl")))
    }

    /// Give a freshly built child interpreter what it starts with from
    /// its parent: the host services (the console, the clock) and the
    /// limits.  A child used to get the native ones — on a host that has
    /// no native clock (wasm) every `after`/`vwait`/`time` in it trapped
    /// and took the instance with it; with a host console its `puts`
    /// went nowhere — and no step budget, so `interp eval child {while
    /// {1} {}}` ran past the budget the host had armed.
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub(crate) fn inherit_from(&mut self, parent: &Interp) {
        self.zipfs = parent.zipfs.snapshot();
        self.zip_cwd = parent.zip_cwd.clone();
        self.host.console = Rc::clone(&parent.host.console);
        #[cfg(feature = "std")]
        {
            self.host.clock = Rc::clone(&parent.host.clock);
        }
        self.limits.steps = Rc::clone(&parent.limits.steps);
        self.limits.max_steps = parent.limits.max_steps;
        self.limits.max_call_depth = parent.limits.max_call_depth;
        // Native-stack gauge budget is a property of the hosting thread:
        // a fresh child must carry the parent's calibrated budget, or the
        // unknown-thread 1MB default trips ~3x earlier inside child eval.
        self.limits.gauge_budget = parent.limits.gauge_budget;
        self.raw_strings = parent.raw_strings;
    }

    /// A1 eval 步数预算：武装 `Some(n)` = 每次 eval 的命令步数上限，
    /// 超限抛 `ErrorCode::Timeout`；`None` = 不限（缺省）。武装即清零
    /// 计数——宿主每次顶层 eval 前武装一次，嵌套 eval/命令替换不重置
    ///（预算跨嵌套累计，防 `while {1} {eval {...}}` 绕过）。
    fn update_children(&mut self, mut f: impl FnMut(&mut Interp)) {
        #[cfg(feature = "std")]
        for child in self.sub.child_interps.values_mut().flatten() {
            f(child);
        }
        #[cfg(not(feature = "std"))]
        let _ = &mut f;
    }

    pub fn set_max_steps(&mut self, max: Option<u64>) {
        self.limits.steps.set(0);
        self.limits.max_steps = max;
        // The children share the counter; they get the new bound too.
        self.update_children(|child| child.limits.max_steps = max);
    }

    /// 递归/嵌套上限。同时约束 proc 递归（`call_depth`）与不经 proc
    /// 调用的脚本重入（[`Interp::nest_depth`]）。缺省值见
    /// [`default_max_call_depth`]；栈比缺省假设小的宿主（非主线程、
    /// 小栈的嵌入式线程）按栈预算下调，如
    /// `set_max_call_depth(stack_bytes / 5000)`。
    /// 设定原生栈量规字节预算（ARCH-DEPTH-ACCOUNTING §4.1）：宿主在
    /// 已知承载线程栈尺寸时设定（下限见 rtcl-cli 的 rlimit 收缩——
    /// 预算超出真实栈即量规永不先于溢出触发）。默认 1MB（未知线程
    /// 安全值）。向子 interp 传播（对照 [`Self::set_max_call_depth`]）；
    /// 重锚（异线程求值，见 gauge_thread）只换基不换预算——承载线程
    /// 栈更小时宿主须按承载线程校准。
    pub fn set_stack_budget(&mut self, bytes: usize) {
        self.limits.gauge_budget = bytes;
        self.update_children(|child| child.limits.gauge_budget = bytes);
    }

    pub fn set_max_call_depth(&mut self, max: usize) {
        self.limits.max_call_depth = max.max(1);
        // Children never get to recurse deeper than their parent.
        let max = self.limits.max_call_depth;
        self.update_children(|child| child.limits.max_call_depth = max);
    }

    /// Enable/disable the opt-in raw-string syntax (`"""..."""` /
    /// `"#""...""#"`).  Default false.  Clears this interpreter's parse /
    /// bytecode caches and propagates to existing child interpreters.
    pub fn set_raw_strings(&mut self, enabled: bool) {
        self.raw_strings = enabled;
        self.clear_raw_mode_caches();
        self.update_children(|child| child.set_raw_strings(enabled));
    }

    fn clear_raw_mode_caches(&mut self) {
        self.clear_compile_caches();
        self.cc.lambda_code_cache.clear();
        self.cc.lambda_code_cache_bytes = 0;
        self.cc.body_memo.clear();
        self.cc.stale_recompiles.clear();
        self.cc.expr_check_cache.clear();
        self.cc.expr_check_cache_bytes = 0;
    }

    #[inline]
    pub(crate) fn parse_options(&self) -> rtcl_parser::ParseOptions {
        rtcl_parser::ParseOptions {
            raw_strings: self.raw_strings,
        }
    }

    /// 进入一层脚本重入（见 [`Interp::nest_depth`]）。每个
    /// `enter_nested` 与同一路径上的 `leave_nested` 成对——中间的调用
    /// 以 `Result` 返回（含 Suspend/exit flow），计数随栈展开恢复。
    pub(crate) fn enter_nested(&mut self) -> std::result::Result<(), crate::error::Error> {
        // 独立 nest 门保留（步骤 6 后置回归批实证，b01/b02）：::unknown
        // 自引等重入面的原生栈消耗速率高于 sum 门（call+eval）的隐含
        // 预算——移除本门后 b01/b02 在层数门触发前栈溢出（abort）。
        // 求值层数记账的 oracle 对齐（eval-form 499 vs 333）另批处理，
        // 以「调 nest 门限」而非「删门」实现。
        if !self.limits.no_limit_dbg && self.limits.nest_depth >= self.limits.max_call_depth {
            return Err(crate::error::Error::recursion_limit());
        }
        self.limits.nest_depth += 1;
        Ok(())
    }

    /// Enter one command-invocation level (tclsh TclNREvalObjv's
    /// `numLevels++`; TclInterpReady's check turns it into the recursion
    /// error).  Compiled-inline ops do not pass here — the compiler
    /// shape decides, as in tclsh.
    pub(crate) fn enter_command_level(&mut self) -> std::result::Result<(), crate::error::Error> {
        if !self.limits.no_limit_dbg && self.num_levels >= self.limits.max_call_depth {
            return Err(crate::error::Error::recursion_limit());
        }
        self.num_levels += 1;
        Ok(())
    }

    /// A core `catch` in a shape tclsh's compiler inlines (no
    /// `numLevels`).  The name must still resolve to the core builtin at
    /// global level (a proc/ensemble of that name shadows it, and
    /// tclsh's compileProc decision follows resolution).
    fn inline_core_dispatch(
        &self,
        args: &[Value],
        names: [&str; 2],
        builtin: &str,
        f: crate::command::CommandFunc,
        check_literal: bool,
        inlines: impl FnOnce() -> bool,
    ) -> bool {
        let name = args.first().map(|v| v.as_str()).unwrap_or("");
        if self.current_ns_name() != "::" || (name != names[0] && name != names[1]) {
            return false;
        }
        if check_literal && !self.word_is_plain_literal(0, name) {
            return false;
        }
        if self.cmd.proc_contains(builtin) || self.cmd.ensemble_get(builtin).is_some() {
            return false;
        }
        let Some(g) = self.cmd.builtin_get(builtin) else {
            return false;
        };
        std::ptr::fn_addr_eq(g, f) && inlines()
    }

    pub(crate) fn inline_catch_dispatch(&self, args: &[Value]) -> bool {
        self.inline_core_dispatch(
            args,
            ["catch", "::catch"],
            "catch",
            crate::interp::commands::control::cmd_catch,
            false,
            || crate::interp::commands::control::catch_inlines(args, !self.frames.is_empty()),
        )
    }

    /// The try twin of [`Self::inline_catch_dispatch`].
    pub(crate) fn inline_try_dispatch(&self, args: &[Value]) -> bool {
        self.inline_core_dispatch(
            args,
            ["try", "::try"],
            "try",
            crate::interp::commands::control::cmd_try,
            true,
            || crate::interp::commands::control::try_inlines(args),
        )
    }

    /// Level-skip verdict for a resolved builtin dispatch (`catch` / `try`
    /// inline shapes do not occupy a Tcl `numLevels` slot).
    pub(crate) fn inline_builtin_level_skip(
        &self,
        f: crate::command::CommandFunc,
        args: &[Value],
    ) -> bool {
        if self.syms.borrow().get(self.current_namespace) != "::" {
            return false;
        }
        std::ptr::fn_addr_eq(
            f,
            crate::interp::commands::control::cmd_catch as crate::command::CommandFunc,
        ) && crate::interp::commands::control::catch_inlines(args, !self.frames.is_empty())
            || std::ptr::fn_addr_eq(
                f,
                crate::interp::commands::control::cmd_try as crate::command::CommandFunc,
            ) && args
                .first()
                .is_some_and(|v| self.word_is_plain_literal(0, v.as_str()))
                && crate::interp::commands::control::try_inlines(args)
    }

    /// Tier1 折叠代（只读）。Tier1 命令（`set`/`if`/`while`/…，PR#2 起
    /// 含 `lappend` 与宿主注册命令）被编译单元内联折叠，任何同名命令
    /// 的注册/改名/删除都会 bump 此计数；编译单元记录其编译时代的
    /// `epoch`，消费方（字节码 VM 的单元入口门、JIT 驱动的执行入口门）
    /// 比对两者判定折叠是否仍有效——不等则退回动态解析路径
    /// （namespace-41.1）。仅供嵌入式宿主/JIT 失效检查读取；bump 只
    /// 发生在解释器内部的注册/改名路径上，无 setter。
    /// 原生栈量规门（ARCH-DEPTH-ACCOUNTING §4.1）：真实栈消耗超预算
    /// 即拒。零记账漏洞——量规测物理栈，与计数器混合无关。wasm32 同样
    /// 启用：阴影栈（-zstack-size=576KiB）读得到栈指针，预算在
    /// `LimitState::new` 按该尺寸收窄，避免 try/finally 等重形态在层数
    /// 门前先撞线性内存边界（trap 会毒化 wasm 实例）。
    pub(crate) fn stack_guard(&self) -> std::result::Result<(), crate::error::Error> {
        if self.limits.no_limit_dbg {
            return Ok(());
        }
        let cur = stack_ptr();
        // 异线程（构造 ≠ 求值）：以当前栈位重锚（review M2）。重锚点
        // 已在求值深处，锚后消耗从该点起算——方向保守（少计锚前段），
        // 层数门仍是独立第二防线。线程身份用 TLS 哨兵地址（fs 段相对
        // 一次取址，每线程唯一且恒定）——std::thread::current() 每调
        // 走 TLS 表 + Arc 引用计数，守卫热径实测 3.4% 不可接受。
        if tls_sentinel_addr() != self.limits.gauge_tls_addr.get() {
            self.limits.gauge_tls_addr.set(tls_sentinel_addr());
            self.limits.gauge_base.set(cur);
        }
        let base = self.limits.gauge_base.get();
        let used = if cur < base { base - cur } else { 0 };
        if used > self.limits.gauge_budget {
            return Err(crate::error::Error::recursion_limit());
        }
        Ok(())
    }

    /// 同上：词括号 defer（pending 帧 + 行号——行号随帧走，defer 时
    /// 不动 err_line：构造出口帧读的是最内层日志命令的行，tclsh 的
    /// errorLine 只在日志事件处更新）。
    pub fn jit_err_set_pending(&mut self, text: &str, line: usize) {
        self.error_state
            .set_pending_top(Some((text.to_string(), line, None)));
        self.error_state.set_err_pending_unit_frame(true);
    }

    /// Pass the string for `id` alongside `&mut self` without heap allocation
    /// for symbols <= 64 bytes (stack copy in L1).
    #[inline]
    pub(crate) fn with_sym_str<R>(
        &mut self,
        id: perf_guard::SymId,
        f: impl FnOnce(&mut Self, &str) -> R,
    ) -> R {
        let s = self.syms.borrow().get(id).to_string();
        f(self, &s)
    }

    /// 同上：defer 帧清除（err_harness_frame 的 superseded 规则暴露给
    /// JIT 驱动——本层 harness 已 append 时，Sub defer 的外围命令帧
    /// 被顶替）。
    pub fn jit_err_clear_pending(&mut self) {
        self.error_state.clear_pending_top();
        self.error_state.set_err_pending_unit_frame(false);
        self.error_state.clear_pending_chain();
    }

    /// 同上：累积器 raw append（体帧退出行 `("while" body line N)` 的
    /// vm 形 = `if let Some(info) { info.push_str }`——空时跳过）。
    pub fn jit_err_append_info_raw(&mut self, text: &str) {
        if let Some(info) = self.error_state.info_mut() {
            info.push_str(text);
        }
    }

    /// 每条命令分派计一步；超限抛错。解释器（`eval_command`）与 VM
    ///（`invoke_command`/`call`）两条分派路都过这里。
    /// 每条命令分派计一步；超限抛错。解释器（`eval_command`）与 VM
    ///（`invoke_command`/`call`）两条分派路都过这里。
    pub(crate) fn charge_step(&mut self) -> crate::error::Result<()> {
        if let Some(max) = self.limits.max_steps {
            let steps = self.limits.steps.get().saturating_add(1);
            self.limits.steps.set(steps);
            if steps > max {
                return Err(crate::error::Error::runtime(
                    format!("eval step budget exceeded: {max}"),
                    crate::error::ErrorCode::Timeout,
                ));
            }
        }
        Ok(())
    }

    /// `interp limit` 检查门（oracle Tcl_LimitReady 律）：active 时
    /// ticker 自增一次，任一 limit 的 granularity 到期即真。两 limit
    /// 共享 ticker。
    pub(crate) fn resource_limits_ready(&mut self) -> bool {
        let rl = &mut self.resource_limits;
        if rl.active == 0 {
            return false;
        }
        rl.ticker = rl.ticker.wrapping_add(1);
        let t = rl.ticker;
        (rl.active & 1 != 0 && (rl.cmd_granularity == 1 || t % rl.cmd_granularity == 0))
            || (rl.active & 2 != 0 && (rl.time_granularity == 1 || t % rl.time_granularity == 0))
    }

    /// `interp limit` 超限检查（oracle Tcl_LimitCheck 律）：到期的
    /// limit 各自比对（命令数 limit vs [`Interp::cmd_count`]；时限 vs
    /// epoch 毫秒），超即置粘滞位、跑回调（回调可能续期——续期后清
    /// 位放行），仍超才报
    /// `command count limit exceeded` / `time limit exceeded`
    /// （EC TCL LIMIT COMMANDS/TIME）。回调错误走后台异常面，不打断
    /// 本检查（oracle RunLimitHandlers + Tcl_BackgroundException）。
    pub(crate) fn resource_limit_check(&mut self) -> crate::error::Result<()> {
        macro_rules! check_limit {
            ($bit:expr, $gran:ident, $over:expr, $fixed:expr, $code:expr, $msg:literal) => {
                if self.resource_limits.active & $bit != 0 {
                    let g = self.resource_limits.$gran;
                    let tick = self.resource_limits.ticker;
                    if (g == 1 || tick % g == 0) && $over {
                        self.resource_limits.exceeded |= $bit;
                        crate::interp::commands::interp_cmd::run_limit_handlers(self, $bit);
                        // The callback can re-enter this interpreter through
                        // its parent path (`interp limit ...`), so reload the
                        // post-callback state instead of reusing pre-call
                        // values across the reentrant `&mut` alias.
                        let fixed = $fixed;
                        let exceeded = unsafe {
                            std::ptr::read_volatile(std::ptr::addr_of!(
                                self.resource_limits.exceeded
                            ))
                        };
                        if fixed {
                            self.resource_limits.exceeded &= !$bit;
                        } else if exceeded & $bit != 0 {
                            crate::interp::commands::list::set_error_code(self, $code);
                            return Err(crate::error::Error::runtime(
                                $msg,
                                crate::error::ErrorCode::Generic,
                            ));
                        }
                    }
                }
            };
        }
        if self.resource_limits.active == 0 {
            return Ok(());
        }
        check_limit!(
            1,
            cmd_granularity,
            self.resource_limits
                .cmd_value
                .is_some_and(|v| v < self.cmd_count),
            self.resource_limit_cmd_fixed(),
            crate::interp::error_code::TCL_LIMIT_COMMANDS,
            "command count limit exceeded"
        );
        if self.resource_limits.active & 2 != 0 {
            let now = crate::interp::commands::interp_cmd::now_epoch_ms();
            check_limit!(
                2,
                time_granularity,
                self.resource_limits.time_moment_ms <= now,
                self.resource_limit_time_fixed(now),
                crate::interp::error_code::TCL_LIMIT_TIME,
                "time limit exceeded"
            );
        }
        Ok(())
    }

    /// Post-callback command-limit state, read volatile because a limit
    /// handler re-enters this interpreter through its parent path.
    fn resource_limit_cmd_fixed(&self) -> bool {
        let value =
            unsafe { std::ptr::read_volatile(std::ptr::addr_of!(self.resource_limits.cmd_value)) };
        let count = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(self.cmd_count)) };
        value.is_some_and(|v| v >= count)
    }

    /// Post-callback time-limit state (see [`Self::resource_limit_cmd_fixed`]).
    fn resource_limit_time_fixed(&self, now: u64) -> bool {
        let moment = unsafe {
            std::ptr::read_volatile(std::ptr::addr_of!(self.resource_limits.time_moment_ms))
        };
        moment >= now
    }

    /// 直查（oracle tclTimer/tclEvent 的 `granularityTicker = 0` +
    /// Tcl_LimitCheck 律）：vwait/阻塞 after 的到点轮先清 ticker 再查
    /// ——内部 granularity 门（t % g == 0）零档即真。
    pub(crate) fn resource_limit_check_direct(&mut self) -> crate::error::Result<()> {
        if self.resource_limits.active != 0 {
            self.resource_limits.ticker = 0;
        }
        self.resource_limit_check()
    }

    /// Hide a command from `info commands` (oracle `interp hide`
    /// semantics: moved out of the command tables, invokable only via
    /// `interp invokehidden`). The mechanism behind host bridges'
    /// internal dispatch wrappers. ARCH-TODO A1（2026-12-06）：原
    /// rtcl-internal `hidden_commands` 集退役，宿主面统一走 oracle 的
    /// hidden_cmds——`namespace which` 探测面不变。
    pub fn hide_command(&mut self, name: &str) {
        let bare = name.trim_start_matches(':').to_string();
        // 内部名（__dynmodv2:… 等）无 `::`，token = 裸名本身。
        if self.hide_command_truly(&bare, &bare).is_err() {
            return;
        }
    }

    /// Un-hide a command hidden via [`Self::hide_command`] (oracle
    /// `interp expose` semantics): restored at its original global
    /// bare key.  Tk 宿主桥把部件构造器/路径（`button`、`.b`）选回
    /// 可见面时用。
    pub fn show_command(&mut self, name: &str) {
        let bare = name.trim_start_matches(':').to_string();
        if self.expose_command_truly(&bare, &bare).is_err() {
            return;
        }
    }

    /// Mark a namespace incarnation deleted (`namespace delete`).
    pub(crate) fn bump_ns_epoch(&mut self, qualified: &str) {
        let e = self.ns.ns_epochs.entry(qualified.to_string()).or_insert(0);
        *e = e.wrapping_add(1);
    }

    /// Record the epoch for a newly opened namespace-eval/define scope.
    pub(crate) fn record_ns_frame_epoch(&mut self, qualified: &str, fid: u64) {
        let e = self.ns_epoch_of(qualified);
        self.ns.ns_frame_epochs.insert(fid, e);
    }

    /// Whether any live execution frame or namespace-eval scope still
    /// refers to `qualified` (Tcl namespace activationCount > 0).
    pub(crate) fn ns_has_active_scope(&self, qualified: &str) -> bool {
        self.frames
            .iter()
            .filter_map(|f| f.ns)
            .any(|id| self.syms.borrow().get(id) == qualified)
            || self.ns.ns_stack.iter().any(|s| s == qualified)
    }

    /// Run deferred namespace teardowns whose last active scope exited.
    pub(crate) fn finish_deferred_ns_deletes(&mut self) {
        if self.ns.ns_deferred_delete.is_empty() || self.ns.ns_delete_busy {
            return;
        }
        let pending = std::mem::take(&mut self.ns.ns_deferred_delete);
        let mut leftover: Vec<String> = Vec::new();
        for ns in pending {
            let active = self.ns_has_active_scope(&ns);
            if !self.ns.namespaces.contains_key(&ns) || (!active && !self.ns.ns_dying.contains(&ns))
            {
                self.ns.ns_deferred_inside.remove(&ns);
                continue;
            }
            if active {
                leftover.push(ns);
                continue;
            }
            self.ns.ns_dying.remove(&ns);
            self.ns.ns_resurrect_cmds.remove(&ns);
            let was_inside = self.ns.ns_deferred_inside.remove(&ns);
            let saved_inside_name = std::mem::replace(
                &mut self.ns.ns_force_inside_name,
                if was_inside { Some(ns.clone()) } else { None },
            );
            self.ns.ns_delete_busy = true;
            let cmd = [
                Value::from_str("namespace"),
                Value::from_str("delete"),
                Value::from_str(&ns),
            ];
            let _ = commands::namespace::finish_deferred_ns_delete(self, &cmd);
            self.ns.ns_delete_busy = false;
            self.ns.ns_force_inside_name = saved_inside_name;
        }
        for ns in leftover {
            if !self.ns.ns_deferred_delete.contains(&ns) {
                self.ns.ns_deferred_delete.push(ns);
            }
        }
    }

    /// Whether the executing namespace context belongs to a deleted
    /// namespace incarnation (Tcl's `NS_DYING` check in yieldto).
    pub(crate) fn current_ns_dying(&self) -> bool {
        let top_frame_ns_depth = self.frames.last().map(|f| f.ns_depth).unwrap_or(0);
        if self.ns.ns_stack.len() > top_frame_ns_depth {
            if let (Some(fid), Some(name)) = (self.ns.ns_frame_ids.last(), self.ns.ns_stack.last())
            {
                let recorded = self.ns.ns_frame_epochs.get(fid).copied().unwrap_or(0);
                return recorded != self.ns_epoch_of(name);
            }
        }
        if let Some(frame) = self.frames.last() {
            if let Some(ns_id) = frame.ns {
                let name = self.syms.borrow().get(ns_id).to_string();
                return frame.ns_epoch != self.ns_epoch_of(&name);
            }
        }
        self.ns_epoch_of("::") != 0
    }

    #[inline]
    pub(crate) fn ns_exists(&self, qualified: &str) -> bool {
        self.ns.namespaces.contains_key(qualified)
            || self.oo.is_object_ns(qualified)
            || self.oo.is_delegate_parent_ns(qualified)
    }

    /// Materialise a lazy OO object namespace into `self.ns.namespaces` and
    /// `self.ns.ns_order` on first mutation/eval/variable/delete.
    #[inline]
    pub(crate) fn ensure_ns_materialized(&mut self, qualified: &str) {
        if !self.ns.namespaces.contains_key(qualified) {
            if self.oo.is_object_ns(qualified) {
                self.ns
                    .namespaces
                    .insert(qualified.to_string(), Default::default());
                self.ns.ns_order.push(qualified.to_string());
                // ::oo 子表插入事件（audit oo4 x2）：懒物质化漏斗与
                // ensure_ns_path 同一在席尾集去重。
                self.oo.record_ns_insert(qualified);
            } else if self.oo.is_delegate_parent_ns(qualified) {
                if let Some(parent) = qualified.strip_suffix(":: oo ") {
                    self.ensure_ns_materialized(parent);
                }
                self.ns
                    .namespaces
                    .insert(qualified.to_string(), Default::default());
                self.ns.ns_order.push(qualified.to_string());
            }
        }
    }

    /// Ensure a namespace and its ancestors exist, logging creation order
    /// for the `namespace children` replay.
    pub(crate) fn ensure_ns_path(&mut self, qualified: &str) {
        if !self.ns.namespaces.contains_key("::") {
            self.ns
                .namespaces
                .insert("::".to_string(), Default::default());
            self.ns.ns_order.push("::".to_string());
        }
        if qualified == "::" {
            return;
        }
        let mut path = String::with_capacity(qualified.len());
        for part in qualified.split("::").filter(|s| !s.is_empty()) {
            path.push_str("::");
            path.push_str(part);
            if !self.ns.namespaces.contains_key(&path) {
                self.ns.namespaces.insert(path.clone(), Default::default());
                self.ns.ns_order.push(path.clone());
                // ::oo 子表插入事件（audit oo4 x2）：命名子命名空间的
                // 真实表插入时点在这里——与对象 ns 事件同一日志、同一
                // 交错史（在席尾集去重物质化二次 ensure）。
                self.oo.record_ns_insert(&path);
            }
        }
    }

    fn init_special_vars(&mut self) {
        // Startup array hosts must exist before elements are inserted.
        self.global_mark_array("tcl_platform", Some(0));
        #[cfg(feature = "env")]
        self.global_mark_array("env", Some(0));
        #[cfg(not(feature = "env"))]
        self.global_mark_array("env", None);

        #[cfg(feature = "env")]
        let mut env_elems = 0usize;
        #[cfg(feature = "env")]
        for (key, val) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("RTCL_") {
                continue;
            }
            let full = format!("env({})", key.to_string_lossy());
            self.global_insert(full, Value::from_str(&val.to_string_lossy()));
            env_elems += 1;
        }

        let byte_order = if cfg!(target_endian = "little") {
            "littleEndian"
        } else {
            "bigEndian"
        };
        let platform = if cfg!(unix) {
            "unix"
        } else if cfg!(windows) {
            "windows"
        } else {
            "unknown"
        };
        let os_name = if cfg!(target_os = "linux") {
            "Linux"
        } else if cfg!(target_os = "macos") {
            "Darwin"
        } else {
            std::env::consts::OS
        };
        #[cfg(all(feature = "std", target_os = "linux"))]
        let os_version: String = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        #[cfg(not(all(feature = "std", target_os = "linux")))]
        let os_version: String = String::new();
        macro_rules! init_pairs {
            ($method:ident, $($key:expr => $val:expr),* $(,)?) => {
                $( self.$method($key, $val); )*
            };
        }
        init_pairs!(
            init_platform,
            "byteOrder" => Value::from_str(byte_order),
            "pointerSize" => Value::from_int(std::mem::size_of::<*const ()>() as i64),
            "osVersion" => Value::from_str(&os_version),
            "platform" => Value::from_str(platform),
            "machine" => Value::from_str(std::env::consts::ARCH),
            "engine" => Value::from_str("Tcl"),
            "os" => Value::from_str(os_name),
            "pathSeparator" => Value::from_str(":"),
            "wordSize" => Value::from_int(std::mem::size_of::<usize>() as i64),
        );
        #[cfg(feature = "std")]
        self.init_platform(
            "user",
            Value::from_str(&std::env::var("USER").unwrap_or_default()),
        );
        let n = self
            .var_arena
            .root()
            .get("tcl_platform")
            .and_then(|v| v.elements())
            .map_or(0, |t| t.len()) as u32;
        self.global_mark_array("tcl_platform", Some(n));
        #[cfg(feature = "env")]
        self.global_mark_array("env", Some(env_elems as u32));
        self.arrays_env_only = true;

        #[cfg(feature = "std")]
        let argv0_default = std::env::args()
            .next()
            .unwrap_or_else(|| "rtcl".to_string());
        #[cfg(not(feature = "std"))]
        let argv0_default = "rtcl".to_string();
        #[cfg(feature = "tcl-stdlib")]
        let tcl_library_value: String = crate::interp::stdlib_data::tcl_library_report()
            .unwrap_or_else(|| crate::interp::stdlib_data::TCL_LIBRARY_PATH.to_string());
        #[cfg(not(feature = "tcl-stdlib"))]
        let tcl_library_value: String = crate::interp::stdlib_data::TCL_LIBRARY_PATH.to_string();
        init_pairs!(
            init_global,
            "tcl_rcFileName" => Value::from_str("~/.tclshrc"),
            "tcl_version" => Value::from_str("9.1"),
            "argv0" => Value::from_str(&argv0_default),
            "argv" => Value::from_str(""),
            "tcl_interactive" => Value::from_int(0),
            "argc" => Value::from_int(0),
            "env" => Value::empty(),
            "tcl_pkgPath" => Value::from_str(
                "/usr/local/lib/tcltk /usr/local/share/tcltk /usr/lib/tcltk/x86_64-linux-gnu /usr/lib/tcltk /usr/share/tcltk /usr/lib/tcltk/tcl8.6 /usr/lib",
            ),
            "auto_path" => Value::from_str(""),
            "tcl_patchLevel" => Value::from_str("9.1.0"),
            "tcl_platform" => Value::empty(),
            "tcl_library" => Value::from_str(&tcl_library_value),
        );
    }
    /// X7（oracle 钉形 2026-12-07）：**stdin/交互模式**的 auto_index
    /// 开机表项——oracle 9.1 实测：文件模式 `tclsh s.tcl` 的 info vars
    /// **不含** auto_index（2026-11-16 var-order 轮钉形同源），stdin/
    /// 交互模式恒含（init.tcl 交互装载面）。无值数组占位（惰性建面
    /// eval.rs 同形）。插点 = 插入日志**末尾**（tcl_order 重放的桶里
    /// 程碑不翻转——oracle 顶层序 `… argc tcl_platform tcl_library`
    /// 保持，auto_index 落 auto_path/env 段）。
    pub fn seed_interactive_auto_index(&mut self) {
        if !self.global_has("auto_index") {
            self.global_insert("auto_index".to_string(), Value::empty());
            self.global_mark_array("auto_index", None);
        }
        // embed-stdlib：rtcl **扩展层**（rtcl_ext/ui/http/log/rules）
        // 挂专属卷 //zipfs:/app/rtcl_ext——标准库面来自 vendored 真实
        // 库的 //zipfs:/app/tcl_library 卷（load_tcl_library），两卷不混。
        #[cfg(feature = "embed-stdlib")]
        {
            // F1：内嵌树本就 'static（include_str! 静态）——零拷贝。
            let mut files = std::collections::BTreeMap::new();
            for (name, content) in crate::interp::stdlib_data::embedded_tcl_tree() {
                files.insert(name.to_string(), content.as_bytes());
            }
            self.zipfs
                .mount_tree("//zipfs:/app/rtcl_ext", std::rc::Rc::new(files));
        }
    }

    /// Drop the `history` command wrapper (tclsh registers it only for
    /// stdin/interactive runs — tclMain's RecordAndEvalObj `history add`
    /// auto-load; a **file-argument or `-c` run has no `history` command**,
    /// 2026-11-15 实测)。Removes the `::history` proc (the `::tcl::history`
    /// implementation stays, as in tclsh) and its command-order entries so
    /// the `info commands` replay matches tclsh's file-mode table.
    pub fn drop_stdin_history(&mut self) {
        // ::tcl::history 实体同随 stdin 语境消失（tclsh 文件模式
        // `info commands ::tcl::*` = Bgerror/CopyDirectory/pkgconfig/
        // prefix 四项——history proc 由 history add 触发 auto-load，
        // probe1 面计数对齐）。tcl-stdlib 默认后 history.tcl 是 boot
        // 显式装载——真实 Hist* 族 9 proc 一并摘除（oracle 文件模式
        // 面无任何 history 残留）。
        let keys: Vec<&str> = include_str!("../../data/tests/history_keys.txt")
            .lines()
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .collect();
        for &key in &keys {
            self.cmd.proc_remove(key);
            self.cmd.builtin_remove(key);
            self.cmd.alias_remove(key);
        }
        // 序面 = 重放式强制摘除（§5 step-2）：旧账本时代本路径对
        // command_order 做 retain（含 `::tcl::history` ensemble——表里
        // 的残键不摘，账本强摘），枚举重放对「序 − history 族」重跑
        // 哈希力学（::tcl 桶布局整体重排——tclns/probe1 钉形）。活性
        // 摘链（note_delete）会被在表残键挡住（ensembles 的
        // ::tcl::history 不在本路径清退面）且保留全史布局——两者枚举
        // 序都不同。CommandTable::prune_order_replay 复刻旧语义。
        self.cmd
            .prune_order_replay(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        self.invalidate(InvalidationReason::TableMutated);
    }

    /// Resolution-cache probe: the memoised winner for invoking `name`
    /// in the current namespace, if one was cached under the live
    /// command-table generation.  Two Fx hashes, zero allocations.
    pub(crate) fn cmd_cache_get(&self, name: &str) -> Option<ResolvedCmd> {
        let map = if self.syms.borrow().get(self.current_namespace) == "::" {
            &self.cmd_cache_root
        } else {
            self.cmd_cache
                .get(self.syms.borrow().get(self.current_namespace))?
        };
        let cached = map.get(name)?;
        (cached.gen == self.cmd.generation).then(|| cached.target.clone())
    }

    /// Resolution-cache insert (miss path only — the full chain just ran).
    /// `invalidate(TableMutated)` bumps make stale entries miss, so an insert
    /// here always overwrites with a fresh verdict for the same key.
    pub(crate) fn cmd_cache_put(&mut self, name: &str, target: ResolvedCmd) {
        const CMD_CACHE_MAX: usize = 8192;
        if self.cmd_cache_len >= CMD_CACHE_MAX {
            self.cmd_cache.clear();
            self.cmd_cache_root.clear();
            self.cmd_cache_len = 0;
        }
        let entry = CachedCmd {
            gen: self.cmd.generation,
            target,
        };
        let ns = self.syms.borrow().get(self.current_namespace).to_string();
        let inserted = if ns == "::" {
            self.cmd_cache_root
                .insert(name.to_string(), entry)
                .is_none()
        } else {
            self.cmd_cache
                .entry(ns)
                .or_default()
                .insert(name.to_string(), entry)
                .is_none()
        };
        self.cmd_cache_len += usize::from(inserted);
    }

    /// Clear every compile cache together and reset its byte counter.
    /// Used by the count/byte high-water guards so a single eviction
    /// cannot leave a half-evicted unit family behind.
    pub(crate) fn clear_compile_caches(&mut self) {
        self.cc.parse_cache.clear();
        self.cc.bytecode_cache.clear();
        self.cc.const_pool.clear();
        self.cc.parse_cache_bytes = 0;
        self.cc.bytecode_cache_bytes = 0;
        self.cc.const_pool_bytes = 0;
    }

    /// Materialise `code`'s constants into the literal pool (idempotent
    /// overwrite; units without constants skip the pool entirely).
    /// Called once at each compile seam — a cached unit then serves every
    /// later execution.
    // perf-lint:expect(PERF009, reason = "keys const_pool by Rc::as_ptr and pins Rc::clone(code)")
    pub(crate) fn const_pool_insert(&mut self, code: &Rc<ByteCode>) {
        // 2048: a stdlib load inserts several hundred proc bodies; 512
        // overflowed mid-session and the clear-on-overflow evicted the
        // caller's units with no way back (pre-G8g they stayed evicted).
        const CONST_POOL_MAX: usize = 2048;
        if code.constants().is_empty() {
            return;
        }
        let values: Rc<[Value]> = code
            .constants()
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let v = crate::interp::vm_exec::const_value(code, i as u32, s);
                // census R7：区档串塞进 const pool = 最可能的静默错误
                // （编译期常量寿命 = 单元——池值必须恒堆）。debug 钉死。
                debug_assert!(!v.is_region_payload(), "const pool 值带区载荷（R7）");
                v
            })
            .collect();
        for &(idx, ref cl) in &code.const_cls {
            if let Some(v) = values.get(idx as usize) {
                v.set_cl(Rc::clone(cl));
            }
        }
        let value_bytes: usize = values.iter().map(|v| v.as_str().len() + 32).sum();
        if self.cc.const_pool.len() >= CONST_POOL_MAX
            || self.cc.const_pool_bytes + value_bytes > CONST_POOL_BYTE_BUDGET
        {
            self.cc.const_pool.clear();
            self.cc.const_pool_bytes = 0;
        }
        self.cc.const_pool.insert(
            Rc::as_ptr(code) as usize,
            ConstPoolEntry {
                code: Rc::clone(code),
                values,
                sites: Rc::default(),
            },
        );
        self.cc.const_pool_bytes += value_bytes;
    }

    /// Drop a dead proc's compiled unit from the literal/call-site pool and
    /// clear any CmdSite token that still points at its `ProcDef`.  Called
    /// on redefinition/deletion so old bodies/bytecode are not pinned until
    /// the 2048-entry pool clear.
    // perf-lint:expect(PERF009, reason = "matches cached CallSite entries by Rc::ptr_eq(def)")
    pub(crate) fn purge_proc_artifacts(&mut self, def: &Rc<ProcDef>) {
        if let Some(code) = &def.compiled {
            self.cc.const_pool.remove(&(Rc::as_ptr(code) as usize));
            crate::interp::vm_exec::run_bytecode_retire_hook(Rc::as_ptr(code));
        }
        for entry in self.cc.const_pool.values() {
            let mut sites = entry.sites.borrow_mut();
            for (_, site) in sites.iter_mut() {
                if site.def.as_ref().is_some_and(|d| Rc::ptr_eq(d, def)) {
                    site.def = None;
                }
            }
        }
    }

    /// Pool probe for a unit being executed (one hash per `exec_bytecode`
    /// call, amortised over every PushConst and call-site token it uses):
    /// the literal slice plus the call-site token table.
    pub(crate) fn const_pool_get(&self, code: &ByteCode) -> Option<LoadedUnitParts> {
        self.cc
            .const_pool
            .get(&(code as *const ByteCode as usize))
            .map(|e| (Rc::clone(&e.values), Rc::clone(&e.sites)))
    }

    /// P1 单点失效入口（ARCH-TODO「Interp 状态骨架」）：一切命令表 /
    /// Tier1 折叠世界的变异统一经此分类失效。纪元语义（与重构前
    /// 逐字节等价——`invalidate_matrix_tests` 钉形）：
    /// - [`InvalidationReason::TableMutated`]：只 bump `cmd.generation`
    ///   （解析缓存 / CmdSite token 老化面，消费全为相等比较）；
    /// - [`InvalidationReason::Tier1LeafRenamed`]：叶名提取 + 白名单
    ///   裁决收进本入口，命中才 bump `tier1_epoch`，**不动
    ///   generation**（原 `note_tier1_mutation` 语义——配对的
    ///   generation 老化面由调用点以 `TableMutated` 另行声明）；
    /// - [`InvalidationReason::Sweep`]：无条件 bump `tier1_epoch`，
    ///   不动 generation（原 `note_tier1_sweep` 语义）。
    ///
    /// 白名单常量与编译器共用单源（`rtcl-parser::compiler`）；历史上
    /// 的条件判断散在调用点外、无原因分类、新变异路径须记得叫对——
    /// 本入口收拢后调用点只声明「发生了哪类变异」。
    pub(crate) fn invalidate(&mut self, reason: InvalidationReason<'_>) {
        match reason {
            InvalidationReason::TableMutated => self.cmd.generation += 1,
            InvalidationReason::Tier1LeafRenamed { key } => {
                let leaf = key.rsplit("::").next().unwrap_or(key);
                // 单源名单：rtcl-parser 的 `TIER1_FOLD_LEAVES`（编译器
                // 折叠分派与失效代、M3 遮蔽探测三处共用）。
                if rtcl_parser::compiler::TIER1_FOLD_LEAVES.contains(&leaf)
                    || rtcl_parser::compiler::ASSOC_MATHOP_HEADS.contains(&leaf)
                {
                    self.tier1_epoch += 1;
                }
            }
            InvalidationReason::Sweep => self.tier1_epoch += 1,
        }
    }
    short_unit_methods! {
        /// 注入宿主控制台实现（wasm 宿主由此把 `puts` 的输出接到 JS 回调；
        /// 原生构建默认已是 [`crate::host::NativeConsole`]，无需调用）。
        pub fn set_console(&mut self, console: Box<dyn crate::host::HostConsole>) { self.host.console = Rc::from(console); }
        /// 注入宿主 HTTP 实现（native `net` feature 由 rtcl-cli 注入 reqwest
        /// 实现；wasm 宿主不经此路径——走 JS `__rtcl_http` 桥 + 事件回灌）。
        pub fn set_http(&mut self, http: Box<dyn crate::host::HostHttp>) { self.host.http = http; }
        /// 注入进程执行服务（宿主实现 `HostExec::spawn`；不注入 = exec 不可用）。
        pub fn set_exec(&mut self, exec: Box<dyn crate::host::HostExec>) { self.host.exec = Some(exec); }
        /// 注入宿主文件 fd 源（exec 重定向/heredoc 的 fd 来源；数据面
        /// `file`/`open` 仍走 `set_host_fs`，两层不同构）。
        pub fn set_fd_fs(&mut self, fd_fs: Box<dyn crate::host::HostFdFs>) { self.host.fd_fs = Some(fd_fs); }
        /// 注入宿主作业表（`exec &` / `job *`）。
        pub fn set_jobs(&mut self, jobs: Box<dyn crate::host::HostJobs>) { self.host.jobs = Some(jobs); }
        /// 注入宿主时钟实现（wasm 宿主由此给 `after`/`vwait`/`time` 接上
        /// JS 时钟；原生构建默认已是 [`crate::host::NativeClock`]，无需调用）。
        #[cfg(feature = "std")]
        pub fn set_clock(&mut self, clock: Box<dyn crate::host::HostClock>) { self.host.clock = Rc::from(clock); }
        /// 离开一层脚本重入。
        pub(crate) fn leave_nested(&mut self) { self.limits.nest_depth = self.limits.nest_depth.saturating_sub(1); }
        pub(crate) fn leave_command_level(&mut self) { self.num_levels = self.num_levels.saturating_sub(1); }
        /// JIT/嵌入式执行器的错误帧写入口（case-b：宿主原语错误不在嵌套
        /// eval 内发生，帧须由外部执行器按 vm_exec exec_inner 的形状补进
        /// 本累积器——proc 语境的 (procedure …) 边界帧依赖它）。与内部
        /// err_harness_frame/err_exit_frame/pending_top/err_line 同实现，
        /// 语义以 judge 差分为准。
        pub fn jit_err_harness_frame(&mut self, msg: &str, text: &str, line: usize) { self.err_harness_frame(msg, text, line); }
        /// 同上：`(tag line N)` 构造出口帧。
        pub fn jit_err_exit_frame(&mut self, tag: &str) { self.err_exit_frame(tag); }
        /// 同上：行号直设（exit_frame 前置读取的口径）。
        pub fn jit_err_set_line(&mut self, line: usize) { self.error_state.set_err_line(line); }
        /// 同上：文件语境直设。JIT 顶层单元不经 eval_impl（arm 的消费点
        /// 在那里）——wasm 单元须与「rtcl-cli 消费 arm 后的顶层单元」同
        /// 状态起步（宿主分派的嵌套 eval 各自 save/false/restore，不受
        /// 影响）。
        pub fn jit_err_set_file_script(&mut self, v: bool) { self.in_file_script = v; }
        /// 同上：无行号出口帧（vm 的 `("for" loop-end command)` 钉形）。
        pub fn jit_err_exit_frame_raw(&mut self, text: &str) { self.err_exit_frame_raw(text); }
        /// Command-table insert hook: append the key to the iteration log.
        /// 注册漏斗（ARCH-TODO §5 step-2 / B1-a；X4 合并后 = 单 entries
        /// 表）：键新入命令表（facet insert 返回 None = 新键）后调——统一
        /// 表的每命名空间序表记序：尾名摘链 + 桶头重插（在席保位 / 删后
        /// 重建换位 / 跨 facet 重注册换位——Tcl 哈希力学，tclsh 注册序
        /// 同构）。枚举面（info commands/procs）直接走序表
        /// ——账本 + 重放已退役（本函数原 command_order push/重建护栏
        /// 随表序落地删除；churn 内存面由序表的槽位回收承载——活键为界）。
        pub(crate) fn note_new_command(&mut self, key: &str) { self.cmd.note_insert(key); }
        /// 注销漏斗：键出命令表（facet remove / retain / cmd_take）后调
        /// ——键全死（:: 双形同律）才从统一表序摘链（影子残留保位）。命令面的每个删除路径都要过这里，
        /// 序表才无墓碑（§5 step-2 的枚举权威面）。
        pub(crate) fn note_delete_command(&mut self, key: &str) { self.cmd.note_delete(key); }
        /// 注入文件系统数据面服务（wasm 宿主由此把 open/file/source 的
        /// 数据面接到 JS——内存 fs / OPFS worker）。默认 NativeFs。
        #[cfg(feature = "std")]
        pub fn set_host_fs(&mut self, fs: Box<dyn crate::host::HostFs>) { self.host.host_fs = fs; }
        /// Populate special global variables (`$env`, `$tcl_platform`, etc.).
        ///
        /// The :: var table must iterate exactly like tclsh 8.6.17's startup
        /// (`info globals`: tcl_rcFileName tcl_version argv0 argv
        /// tcl_interactive auto_path auto_index env tcl_pkgPath
        /// tcl_patchLevel argc tcl_library tcl_platform; `array names
        /// tcl_platform` likewise) — the insertion sequence below replays to
        /// both orders (solved/validated in specs/tclhash/fit_model.py).
        /// Element keys (`arr(k)`) ride the same log and are filtered from
        /// the :: replay; their relative order drives per-array replay.
        fn init_global(&mut self, name: &str, value: Value) { self.global_insert(name.to_string(), value); }
        fn init_platform(&mut self, key: &str, value: Value) { self.init_global(&format!("tcl_platform({key})"), value); }
    }
    short_ret_methods! {
        /// Create a new interpreter.
        pub fn new() -> Self { Self::new_with_oo_counter(Rc::new(Cell::new(0))) }
        /// 标准库装载失败的记录（F2 回落态）：正常启动恒 None；宿主可
        /// 查询后决定降级策略。
        pub fn stdlib_load_error(&self) -> Option<&str> { self.stdlib_load_error.as_deref() }
        /// 只读访问进程执行服务（未注入 → `None`）。
        pub fn host_exec(&self) -> Option<&dyn crate::host::HostExec> { self.host.exec.as_deref() }
        /// 只读访问宿主文件 fd 源（未注入 → `None`）。
        pub fn fd_fs(&self) -> Option<&dyn crate::host::HostFdFs> { self.host.fd_fs.as_deref() }
        /// 只读访问宿主作业表（未注入 → `None`）。
        pub fn host_jobs(&self) -> Option<&dyn crate::host::HostJobs> { self.host.jobs.as_deref() }
        /// 只读访问宿主 HTTP 服务。桥命令用：`request` 返回独立拥有的响应体，
        /// 借用不跨越逐块读取循环，读取期间可 re-entrant `eval` 回调。
        pub fn host_http(&self) -> &dyn crate::host::HostHttp { &*self.host.http }
        /// 当前步数预算（None = 不限）。
        pub fn max_steps(&self) -> Option<u64> { self.limits.max_steps }
        /// 当前递归/嵌套上限。
        pub fn max_call_depth(&self) -> usize { self.limits.max_call_depth }
        /// Current raw-string parser mode.
        pub fn raw_strings(&self) -> bool { self.raw_strings }
        #[inline]
        pub(crate) fn is_complete_script(&self, script: &str) -> bool { rtcl_parser::is_complete_with_options(script, self.parse_options()) }
        pub fn tier1_epoch(&self) -> u64 { self.tier1_epoch }
        /// 执行 trace 是否在册（只读）。与 [`Self::tier1_epoch`] 同族的
        /// 嵌入式宿主/JIT 失效检查读取点：执行 trace 只在分派/树走查面
        /// 触发，任何在册 trace 都使「折叠 op 世界」（字节码 VM/JIT 的
        /// 内联 set/incr/lappend…）不可观察——与内部 `bytecode_applicable`
        /// 的首个门同口径。JIT 顶层驱动在单元入口以此回退解释器
        /// （M3：trace 先于单元注册的嵌入式窗口，h2/h5 探针面）。
        pub fn has_exec_traces(&self) -> bool { !self.trace.exec_traces.is_empty() }
        /// Current namespace name as an owned string.
        pub(crate) fn current_ns_name(&self) -> String { self.syms.borrow().get(self.current_namespace).to_string() }
        /// Intern a symbol into the interpreter's contiguous `StringArena` (4B `SymId`, freed on Drop).
        #[inline]
        pub(crate) fn sym_intern(&mut self, s: &str) -> perf_guard::SymId { self.syms.borrow_mut().intern(s) }
        /// Resolve a `SymId` to an owned UTF-8 string in O(1) (plus one allocation).
        /// `RefCell` guard cannot outlive the method — callers receive owned data.
        #[inline]
        pub(crate) fn sym_str(&self, id: perf_guard::SymId) -> String { self.syms.borrow().get(id).to_string() }
        /// 同上：当前行号（体帧的 body-relative 行计算——vm unwind_subs
        /// 的 n = err_line - (体首行 - 1) 同口径）。
        pub fn jit_err_line(&self) -> usize { self.error_state.err_line() }
        /// 同上：defer 帧在位查询——顶层 D-11 解码（decode_toplevel_flow）
        /// 的「外层胜」纪律：宿主分派路径的 defer 已种帧时，JIT 驱动不得
        /// 以自己的 cur_site 快照顶替（i2：`if 1 {return -code break}` 的
        /// 外围 if 帧由嵌套 eval 的 unwind_subs 种）。
        pub fn jit_err_has_pending(&self) -> bool { self.error_state.pending_top_is_some() }
        /// 同上：文件执行语境查询（unwind_subs 的体帧分支开关——rtcl-cli
        /// run_file 经 arm_file_script 武装；JIT 驱动同口径）。
        pub fn jit_err_in_file_script(&self) -> bool { self.in_file_script }
        /// 同上：errorInfo 累积器在位查询（体帧 append 的 vm 语义 =
        /// `if let Some(info)`——累积器为空时跳过，不造首帧）。
        pub fn jit_err_has_info(&self) -> bool { self.error_state.info_is_some() }
        /// 粘滞超位读（oracle Tcl_LimitExceeded——vwait 事件环判它）。
        pub(crate) fn resource_limits_exceeded(&self) -> bool { self.resource_limits.exceeded != 0 }
        /// True iff `qualified` is an existing namespace — either materialised
        /// in `self.ns.namespaces` or a live lazy OO object namespace (`::oo::ObjN`).
        /// Current incarnation epoch of a namespace name (0 if never deleted).
        pub(crate) fn ns_epoch_of(&self, qualified: &str) -> u64 { self.ns.ns_epochs.get(qualified).copied().unwrap_or(0) }
    }
}

/// 失效原因分类（[`Interp::invalidate`] 的单一入口参数）。
pub(crate) enum InvalidationReason<'a> {
    /// 命令表变异（generic）：bump `cmd.generation`，age 掉全部解析
    /// 缓存条目（原 `note_cmd_mutation` 调用面）。
    TableMutated,
    /// Tier1 折叠叶名遮蔽/复活面：`key` 为受变异影响的命令键（含
    /// `::` 路径形与裸形），叶名在本入口内部提取并过白名单——白名单
    /// 外的键零成本穿透（原 `note_tier1_mutation` 调用面）。
    Tier1LeafRenamed { key: &'a str },
    /// 粗失效：namespace/对象树 teardown、`::` 根清退、trace 世界切
    /// 换等受影响命令名不值得枚举的面（原 `note_tier1_sweep` 面）。
    Sweep,
}

#[cfg(test)]
#[cfg(feature = "tcl-stdlib")]
#[path = "invalidate_matrix_tests.rs"]
mod invalidate_matrix_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(script: &str) -> String {
        Interp::new().eval(script).unwrap().as_str().to_string()
    }

    fn ev_ext(script: &str) -> String {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval(script).unwrap().as_str().to_string()
    }

    fn budget_err(max: u64, script: &str) -> String {
        let mut interp = Interp::new();
        interp.set_max_steps(Some(max));
        format!("{}", interp.eval(script).expect_err("must trip budget"))
    }

    macro_rules! script_cases {
        ($interp:ident; $($script:expr => $want:expr),* $(,)?) => {
            $( assert_eq!($interp.eval($script).unwrap().as_str(), $want, "script: {}", $script); )*
        };
    }

    macro_rules! script_tests {
        ($helper:ident; $( $(#[$meta:meta])* fn $name:ident() = $script:expr => $want:expr );* $(;)?) => {$(
            $(#[$meta])* #[test]
            fn $name() { assert_eq!($helper($script), $want, "{}", $script); }
        )*};
    }

    // ---- A1 eval 步数预算 / 递归限制 ----

    macro_rules! budget_tests {
        ($(fn $name:ident($max:expr) { $($script:expr),* $(,)? })*) => {$(
            #[test]
            fn $name() {
                for script in [$($script),*] {
                    assert!(budget_err($max, script).contains("step budget"), "{script}");
                }
            }
        )*};
    }

    budget_tests! {
        fn step_budget_trips_on_runaway_while(100) { "set n 0; while {1} {incr n}" }
        fn step_budget_trips_on_empty_body_while(100) { "while {1} {}", "while {1} {continue}" }
        fn step_budget_covers_loops_that_dispatch_nothing(1000) {
            "timerate {} 3600000", "::tcl::unsupported::assemble {label L; jump L}"
        }
    }

    #[test]
    fn step_budget_default_unlimited_and_rearm_resets() {
        let mut interp = Interp::new();
        assert!(interp.max_steps().is_none());
        interp.eval("set n 0; while {$n < 2000} {incr n}").unwrap();
        assert_eq!(interp.eval("set n").unwrap().as_str(), "2000");
        interp.set_max_steps(Some(50));
        interp.eval("set m 0; while {$m < 10} {incr m}").unwrap();
        assert_eq!(interp.eval("set m").unwrap().as_str(), "10");
    }

    #[test]
    fn recursion_limit_counts_tcl_levels_only() {
        let out = ev(include_str!("../../data/tests/recursion_limit_levels.tcl"));
        assert_eq!(out, "1 {too many nested evaluations (infinite loop?)} 9");
    }

    #[test]
    fn child_inherits_stack_budget_and_limit() {
        let mut parent = Interp::new();
        parent.set_max_call_depth(77);
        parent.set_stack_budget(6 * 1024 * 1024);
        let mut child = Interp::new();
        child.inherit_from(&parent);
        let got = (child.max_call_depth(), child.limits.gauge_budget);
        assert_eq!(got, (77, parent.limits.gauge_budget));
    }

    #[test]
    fn recursion_limit_is_configurable() {
        let mut interp = Interp::new();
        assert_eq!(interp.max_call_depth(), default_max_call_depth());
        interp.set_max_call_depth(20);
        let err = interp
            .eval("proc f {n} {f $n}; f 1")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "too many nested evaluations (infinite loop?)");
        let code = interp.eval("catch {f 1} m; set ::errorCode").unwrap();
        assert_eq!(code.as_str(), "TCL LIMIT STACK");
        interp.set_max_call_depth(0);
        assert_eq!(interp.max_call_depth(), 1, "a limit is never zero");
    }

    #[test]
    fn step_budget_catches_proc_bodies_and_recursion() {
        let script =
            "proc f {n} { if {$n <= 0} { return 0 }; expr {[f [expr {$n - 1}]] + 1} }\nf 500";
        let mut interp = Interp::new();
        interp.set_max_steps(Some(45));
        assert!(
            interp.eval(script).is_err(),
            "runaway recursion must trip budget"
        );
    }

    // ---- Basic evaluation / tailcall / stdlib ----

    script_tests! { ev;
        fn test_tailcall_factorial() = include_str!("../../data/tests/tailcall_factorial.tcl") => "3628800";
        fn test_tailcall_deep_no_overflow() = include_str!("../../data/tests/tailcall_countdown.tcl") => "done";
        fn test_tailcall_mutual_recursion() = include_str!("../../data/tests/tailcall_mutual.tcl") => "1";
        fn test_stdlib_throw_list_errorcode() = "catch {throw {E C} msg} m; list $m $::errorCode" => "msg {E C}";
        fn test_stdlib_throw_ok() = "catch {throw ok hello} m; list $m $::errorCode" => "hello ok";
        fn test_stdlib_throw_catch() = "catch {throw error oops} msg; set msg" => "oops";
        fn test_stdlib_json_encode_string() = r#"::rtcl::json::encode "hello world""# => "\"hello world\"";
        fn test_stdlib_json_encode_num() = "namespace import ::rtcl::*; ::rtcl::json::encode 42 num" => "42";
        fn test_stdlib_namespace_inscope() = "namespace eval foo { proc bar {} { return \"in foo\" } }; namespace inscope foo bar" => "in foo";
        fn test_var_braced_path_slash() = r#"set {path/file.exe} "hello"; set a [set {path/file.exe}]; proc getit {} { global {path/file.exe}; set x ${path/file.exe} }; list $a [getit]"# => "hello hello";
        fn test_var_braced_absolute_path() = r#"set {/usr/local/bin/prog} "world"; proc getit {} { global {/usr/local/bin/prog}; set x ${/usr/local/bin/prog} }; getit"# => "world";
        fn test_var_braced_dots() = r#"set {config.server.host} "localhost"; proc getit {} { global {config.server.host}; set x ${config.server.host} }; getit"# => "localhost";
        fn test_var_bare_dot_boundary() = "set foo test; proc getit {} { global foo; set x $foo.bar }; getit" => "test.bar";
        fn test_var_braced_with_suffix() = r#"set {a.b} "test"; proc getit {} { global {a.b}; set x ${a.b}.x }; getit"# => "test.x";
        fn test_var_braced_in_string() = r#"set {path/file.exe} "/bin/ls"; proc getit {} { global {path/file.exe}; set x "exe=${path/file.exe}" }; getit"# => "exe=/bin/ls";
        fn test_var_array_dot_slash_key() = r#"namespace import ::rtcl::*; set arr(a.b/c) "value"; set arr(a.b/c)"# => "value";
    }

    #[test]
    fn test_pkgconfig_surface() {
        assert_eq!(ev("llength [::tcl::pkgconfig list]"), "18");
        let bindir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "/usr/bin".to_string());
        assert_eq!(ev("::tcl::pkgconfig get bindir,install"), bindir);
        assert_eq!(
            ev("catch {::tcl::pkgconfig get foo} m; set ::errorCode"),
            "TCL LOOKUP CONFIG foo"
        );
    }

    #[test]
    fn test_pkgconfig_arity_and_subcommand_errors() {
        let mut interp = Interp::new();
        script_cases!(interp;
            "catch {::tcl::pkgconfig} m; set m" => "wrong # args: should be \"::tcl::pkgconfig subcommand ?arg?\"",
            "catch {::tcl::pkgconfig foo} m; set m" => "bad subcommand \"foo\": must be get or list",
            "catch {::tcl::pkgconfig foo} m; set ::errorCode" => "TCL LOOKUP INDEX subcommand foo",
            "catch {::tcl::pkgconfig list foo} m; set m" => "wrong # args: should be \"::tcl::pkgconfig list\"",
            "catch {::tcl::pkgconfig get} m; set m" => "wrong # args: should be \"::tcl::pkgconfig get key\"",
            "catch {::tcl::pkgconfig get foo bar} m; set m" => "wrong # args: should be \"::tcl::pkgconfig subcommand ?arg?\"",
            "llength [::tcl::pkgconfig l]" => "18",
            "catch {::tcl::pkgconfig \"\"} m; set m" => "ambiguous subcommand \"\": must be get or list",
            "catch {::tcl::pkgconfig \"\"} m; set ::errorCode" => "TCL LOOKUP INDEX subcommand {}"
        );
    }

    script_tests! { ev;
        fn test_set_var() = "set x 42" => "42";
        fn test_expr() = "expr 1 + 2" => "3";
        fn test_while() = "set i 0; while {$i < 5} { incr i }; set i" => "5";
        fn timerate_rejects_negative_counts() = include_str!("../../data/tests/timerate_counts.tcl") => "ok";
        fn interp_eval_does_not_clobber_child_recursionlimit() = "interp create c; interp recursionlimit c 50; set r [interp eval c {interp recursionlimit {}}]; interp delete c; set r" => "50";
        fn test_stdlib_throw_error() = include_str!("../../data/tests/throw_error_check.tcl") => "ok";
        fn test_fileevent_native_surface() = include_str!("../../data/tests/fileevent_native_surface.tcl") => "ok";
        #[cfg(feature = "tcl-stdlib")]
        fn test_stdlib_parray() = include_str!("../../data/tests/parray_check.tcl") => "ok";
        #[cfg(feature = "tcl-stdlib")]
        fn test_auto_qualify_manpage_examples() = include_str!("../../data/tests/auto_qualify_examples.tcl") => "ok";
        #[cfg(feature = "ext")]
        fn test_stdlib_error_info() = include_str!("../../data/tests/stdlib_error_info_check.tcl") => "ok";
    }

    // ---- stdlib extensions ----

    script_tests! { ev_ext;
        #[cfg(feature = "ext")]
        fn test_stdlib_function() = "function hello" => "hello";
        #[cfg(feature = "ext")]
        fn test_stdlib_lambda() = include_str!("../../data/tests/ext_lambda.tcl") => "42";
        #[cfg(feature = "ext")]
        fn test_stdlib_curry() = include_str!("../../data/tests/ext_curry.tcl") => "15";
        #[cfg(feature = "ext")]
        fn test_stdlib_loop() = include_str!("../../data/tests/ext_loop.tcl") => "15";
        #[cfg(feature = "ext")]
        fn test_stdlib_loop_with_step() = include_str!("../../data/tests/ext_loop_step.tcl") => "0 2 4 6 8";
        #[cfg(feature = "ext")]
        fn test_stdlib_ensemble() = include_str!("../../data/tests/ext_ensemble.tcl") => "7 12";
        #[cfg(feature = "ext")]
        fn test_stdlib_defer() = include_str!("../../data/tests/ext_defer.tcl") => "body deferred2 deferred1";
    }
}

// ── ⑧ wasm32 重入哨兵 ─────────────────────────────────────────────────────
//
// JIT 的 wasm 执行期间（rtcl-jit 的 run() 括起的窗口），JS 侧对同一解释
// 器的重入（`RtclHandle::exec`/`dispatch_event`/`register_command` 等
// wasm-bindgen 导出）会在外层 wasm 帧仍持有解释器裸指针时重新进入求值
// ——单线程顺序执行下无数据竞争，但嵌套求值会经由 proc-body 钩子递归
// JIT 化同一 proc（池条目正被外层占用），栈纪律与错误帧的契约都未定义。
// 哨兵放在 rtcl-vm（rtcl-jit 与 rtcl-wasm 共同可见的层）：rtcl-jit 在
// run() 前后武装/解除，rtcl-wasm 的重入入口检测并以明确错误拒绝。
thread_local! {
    static JIT_CALL_IN_FLIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

short_unit_methods! {
    /// 武装/解除「JIT wasm 调用进行中」哨兵（rtcl-jit 专用；RAII 成对调用）。
    pub fn set_jit_call_in_flight(in_flight: bool) { JIT_CALL_IN_FLIGHT.with(|f| f.set(in_flight)); }
    /// 置位跨帧写哨兵（upvar/global 命令实现调用；帧深度>0 时）。
    pub fn jit_note_cross_frame() { JIT_CROSS_FRAME.with(|f| f.set(true)); }
}
short_ret_methods! {
    /// JIT wasm 调用是否进行中（wasm32 宿主重入入口的检测点）。
    pub fn jit_call_in_flight() -> bool { JIT_CALL_IN_FLIGHT.with(|f| f.get()) }
    /// 读取并清除跨帧写哨兵（fast linker 分派后调用）。
    pub fn jit_take_cross_frame() -> bool { JIT_CROSS_FRAME.with(|f| f.replace(false)) }
}

// ── fast-tier 跨帧写哨兵：upvar/global 命令链接到非当前帧时置位；
// rtcl-jit 的 fast linker 在每次分派后读取并写入 wasm dirty global
//（调用后槽 resync 的运行时门——常见路径零宿主读）。
thread_local! {
    static JIT_CROSS_FRAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Embedding high-water budgets for the count-bounded caches.  They are
/// deliberately conservative totals (not per-entry limits): a script can
/// fill a count cap with maximum-size entries and otherwise reach hundreds
/// of MB.  Clearing is whole-cache (no LRU), matching the existing policy.
pub(crate) const PARSE_CACHE_BYTE_BUDGET: usize = 32 * 1024 * 1024;
pub(crate) const BYTECODE_CACHE_BYTE_BUDGET: usize = 64 * 1024 * 1024;
pub(crate) const CONST_POOL_BYTE_BUDGET: usize = 32 * 1024 * 1024;
pub(crate) const LAMBDA_CACHE_BYTE_BUDGET: usize = 16 * 1024 * 1024;
pub(crate) const EXPR_CACHE_BYTE_BUDGET: usize = 16 * 1024 * 1024;

impl Interp {
    short_unit_methods! {
        /// Tell the interpreter which instance it is in its host's own tables.
        pub fn set_host_instance_id(&mut self, id: u64) { self.host.host_instance_id = id; }
        /// Close every channel without waiting for children/connections.
        pub fn abandon_channels(&mut self) { self.channels.abandon_all(); }
        /// Tcl_Main stdin loop: bind standard-channel encodings before scripts start.
        pub fn lock_std_channel_encodings(&mut self) { self.channels.lock_std_encodings(); }
    }
    short_ret_methods! {
        /// The instance id the host gave this interpreter (`u64::MAX` when none).
        pub fn host_instance_id(&self) -> u64 { self.host.host_instance_id }
        /// Whether a standard channel is still registered.
        pub fn stdin_channel_open(&self) -> bool { self.channels.contains("stdin") }
        /// Current live tty flag of the linked `tcl_interactive` variable.
        pub fn tcl_interactive_live(&self) -> bool { self.interactive_link.unwrap_or(false) }
    }

    /// 非交互 stdin 脚本循环的读行（`tclMain.c :445-534` 的
    /// `Tcl_GetsObj(Tcl_GetStdChannel(TCL_STDIN))` 对位）。
    pub fn read_script_line_stdin(&mut self) -> std::io::Result<Option<String>> {
        match self.channels.channel_ctx_mut("stdin") {
            Some((mut ch, mut cfg)) => crate::channel::channel_read_line_cfg(&mut *ch, &mut *cfg),
            None => Ok(None),
        }
    }

    /// Tcl_Main stdin command loop's read: delivered line, EOF, or Blocked.
    pub fn read_script_line_stdin_state(&mut self) -> std::io::Result<StdinRead> {
        if !self.channels.contains("stdin") {
            return Ok(StdinRead::Eof);
        }
        let Some((mut ch, mut cfg)) = self.channels.channel_ctx_mut("stdin") else {
            return Ok(StdinRead::Eof);
        };
        match crate::channel::channel_read_line_cfg(&mut *ch, &mut *cfg) {
            Ok(Some(line)) => Ok(StdinRead::Line(line)),
            Ok(None) if ch.input_blocked() && !ch.eof() => Ok(StdinRead::Blocked),
            Ok(None) => Ok(StdinRead::Eof),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(StdinRead::Blocked),
            Err(e) => Err(e),
        }
    }

    /// Write through a Tcl channel, honoring channel encoding/translation.
    pub fn std_channel_write(&mut self, id: &str, text: &str) -> bool {
        let Some((mut ch, mut cfg)) = self.channels.channel_ctx_mut(id) else {
            return false;
        };
        crate::channel::channel_write_str_cfg(&mut *ch, &mut *cfg, text).is_ok()
    }

    /// Tcl_Flush on a standard channel (Tcl_Main Prompt flushes stdout).
    pub fn std_channel_flush(&mut self, id: &str) {
        if !self.channels.contains(id) {
            return;
        }
        let _ = crate::interp::commands::chan_io::flush_out_stage_pre(self, id);
        if let Some(mut ch) = self.channels.get_mut(id) {
            let _ = ch.flush();
        }
    }

    short_unit_methods! {
        /// Install Tcl_Main's linked `tcl_interactive` boolean.
        pub fn link_tcl_interactive(&mut self, initial: bool) { self.interactive_link = Some(self.get_var("::tcl_interactive").ok().and_then(|v| v.as_bool()).unwrap_or(initial)); }
    }
}
/// Outcome of the Tcl_Main stdin read (see [`Interp::read_script_line_stdin_state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StdinRead {
    Line(String),
    Eof,
    Blocked,
}

/// Dropping the last interpreter handle releases OS resources via field
/// drops (ChannelTable's Drop closes files/pipes) and gives the optional
/// JIT engine a chance to drop thread-local pools/modules keyed by this
/// interpreter pointer.  No Tcl code runs here.
impl Drop for Interp {
    fn drop(&mut self) {
        // E 批：oracle AfterCleanupProc（tclTimer.c 的 interp 删除关联
        // 注销）——本 interp 的在队事件随解释器一起从线程级队列摘除。
        crate::interp::eventloop::purge_owner(self.id);
        #[cfg(feature = "exec")]
        self.reap_background_children();
        crate::interp::vm_exec::run_interp_teardown_hook(self as *mut Interp);
    }
}
