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
pub mod commands;
// unicode 表已抽独立 crate（rtcl-regexp-spencer 双端共用同一份 Tcl
// 分类/大小写表）——re-export 保持 crate::interp::unicode 路径不变。
pub use rtcl_unicode as unicode;
pub mod builtin_bytecode_modules;
pub mod cmd_meta;
pub mod error_code;
pub mod error_state;
pub mod eval_site;
pub mod frame_stack;
pub mod page_table;
pub mod registry;
pub mod return_opts;
pub mod stdlib_aot;
pub mod stdlib_data;
pub mod string_pages;
pub mod sym_store;
pub mod trace_invoke;
pub mod usage;
pub mod vars;
pub use error_state::ErrorState;
pub use return_opts::ReturnOptions;
pub mod boot_snapshot;
pub mod call;
pub mod eval;
/// E 批：线程级事件环路（队列 + 所有者句柄 + 分派单点——tclTimer.c
/// ThreadSpecificData / tclEvent.c Tcl_DoOneEvent 的机制对应物）。
pub mod eventloop;
pub mod frame_model;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod util;
pub mod varmap;
pub mod vm_bridge;
pub mod vm_exec;
// D1 变量表重写步骤 1（specs/ARCH-DESIGN-20261126.md D1）：基础设施先
// 落（本模块自带测试）；读写面接线在步骤 1 迁移提交接入——接线后该
// 模块顶部的 dead_code 暂免收窄到未接线句柄 API。
pub mod cmd_table;
/// P2 组件分解（specs/P2-INTERP-COMPONENTS.md）：Interp 单体字段的
/// 组件化载体——按勘定批次逐组件迁入。
pub mod components;
/// P2 目标形态 3：eval 上下文 RAII 守卫（原手工 save/restore 对的
/// 单点 Drop 收敛）。
pub mod ctx_guard;
pub mod dbgtrace;
pub mod debug;
#[cfg(feature = "diag-serialize")]
pub mod diag_codec;
pub mod ext_registry;
pub use ext_registry::ExtRegistryEntry;
pub mod extensions;
pub mod runtime;
pub mod runtime_modules;
pub mod tclhash;
pub mod tip280;
pub mod vararena;

// Re-export utilities so command modules can reach them via `super::super::glob_match`
pub use util::{glob_match, split_array_ref};
pub use varmap::VarMap;

#[cfg(feature = "diag-serialize")]
pub use diag_codec::DiagnosticRecordOwned;
pub use vm_exec::{
    add_interp_teardown_hook, clear_diagnostic_breakpoints, diagnostic_mode, diagnostic_source_fnv,
    emit_disassemble_records, extension_loader, extension_unloader, set_bytecode_retire_hook,
    set_diagnostic_breakpoints, set_diagnostic_hook, set_diagnostic_mode, set_extension_loader,
    set_extension_unloader, set_interp_teardown_hook, set_proc_body_executor,
    set_proc_precompile_hook, ByteCodeRetireHook, DiagnosticBreakpoint, DiagnosticHook,
    DiagnosticRecord, ExtensionLoader, ExtensionUnloader, InterpTeardownHook, ProcBodyExecutor,
    ProcPrecompileHook,
};

use crate::command::{CommandCategory, CommandFunc, CommandMeta};
use crate::value::Value;
pub use page_table::{CodeAddr, CodeKind, PageHeader, PageKind, PageTable};
use rtcl_parser::ByteCode;
pub use string_pages::StringPages;
pub use sym_store::SymStore;

use crate::interp::varmap::{FxHashedMap as HashMap, FxHashedSet};
use std::cell::Cell;
use std::rc::Rc;

/// A procedure definition.
#[derive(Debug, Clone)]
pub struct ProcDef {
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
    pub compiled: Option<CodeAddr>,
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
pub enum UpvarLink {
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
pub type UpvarMap = varmap::FxHashedMap<perf_guard::SymId, UpvarLink>;

impl CallFrame {
    /// By-name upvar probe without interning: a never-interned name cannot
    /// hold a link (links are installed through interned keys), so
    /// `lookup → get` is exactly equivalent to a string-keyed probe.
    #[inline]
    pub fn upvar_get<'a>(&'a self, syms: &SymStore, name: &str) -> Option<&'a UpvarLink> {
        let id = syms.lookup(name)?;
        self.upvars.get(&id)
    }

    #[inline]
    pub fn upvar_contains(&self, syms: &SymStore, name: &str) -> bool {
        syms.lookup(name)
            .is_some_and(|id| self.upvars.contains_key(&id))
    }
}

/// One OO-method `variable` prelink: the declared name plus the
/// once-ness flag of its namespace-set registration (the registering
/// namespace is the object's own, whose lifetime is the memo's — a
/// re-created namespace implies a retired chain memo).
#[derive(Debug)]
pub struct PrelinkEntry {
    pub name: perf_guard::SymId,
    /// `resolve_var_link`'s deterministic result — pure string math
    /// memoised by that call; precomputed with the prelink list so the
    /// per-call install skips the probe entirely.
    pub qualified: perf_guard::SymId,
    pub ns_part: perf_guard::SymId,
    pub registered: core::cell::Cell<bool>,
    /// The frame slot holding `name` in the linked body's compiled locals
    /// (precomputed with the list; the installing frame IS that body's, so
    /// the per-call link install skips the table scan).  `None` when the
    /// body has no slot for it (name-keyed frames fall back).
    pub slot: Option<u32>,
}

/// Instance-independent specification of one OO-method `variable` prelink:
/// computed once when the method's [`ProcDef`] compiles and shared across
/// all instances of the class (zero per-instance memory).
#[derive(Debug)]
pub struct MethodVarSpec {
    /// TIP 500 private variable: object-namespace key suffix
    /// `<epoch> : <name>` instead of the bare name.
    pub target: Option<perf_guard::SymId>,
    pub name: perf_guard::SymId,
    pub slot: Option<u32>,
    pub has_colons: bool,
}

/// One-shot OO method `variable` prelink handed from `oo.rs` to `call_proc`.
#[derive(Debug)]
pub enum FramePrelink {
    /// Hot-cache hit (repeated calls on the same instance): precomputed
    /// `PrelinkEntry` slice, zero allocations per call.
    Cached(Rc<[PrelinkEntry]>),
    /// Streaming/cold instance: instance namespace + shared method-level
    /// var specs, resolved on a stack buffer in `call_proc` (zero resident
    /// per-instance links cache overhead).
    Direct {
        ns: String,
        specs: Rc<[MethodVarSpec]>,
    },
}

/// A live `namespace ensemble` — the ensemble command's dispatch table
/// (tclsh 8.6.17).  Keyed in `Interp::ensembles` by the ensemble's
/// registered command name (canonical, `::`-prefixed).
#[derive(Debug, Clone)]
pub struct EnsembleDef {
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
    pub fn set_map(&mut self, map: Vec<(String, Vec<String>)>) {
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
pub enum ResolvedCmd {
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
pub struct CachedCmd {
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
#[derive(Debug)]
pub struct Level0View {
    owned: Option<Vec<Value>>,
    ptr: *const Value,
    len: usize,
}

impl Default for Level0View {
    fn default() -> Self {
        Self::new()
    }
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

impl std::ops::Deref for Level0View {
    type Target = [Value];
    fn deref(&self) -> &[Value] {
        self.as_slice()
    }
}

impl Level0View {
    pub fn new() -> Self {
        Self {
            owned: None,
            ptr: std::ptr::null(),
            len: 0,
        }
    }
    pub fn from_owned(v: Vec<Value>) -> Self {
        let len = v.len();
        Self {
            owned: Some(v),
            ptr: std::ptr::null(),
            len,
        }
    }
    /// Borrow `words` (caller guarantees they outlive the frame or the
    /// frame is materialized before the borrow ends).
    pub fn set_borrowed(&mut self, words: &[Value]) {
        self.owned = None;
        self.ptr = words.as_ptr();
        self.len = words.len();
    }
    pub fn clear(&mut self) {
        if let Some(v) = &mut self.owned {
            v.clear();
        }
        self.ptr = std::ptr::null();
        self.len = 0;
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn first(&self) -> Option<&Value> {
        self.as_slice().first()
    }
    pub fn as_slice(&self) -> &[Value] {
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
    pub fn materialize(&mut self) {
        if self.owned.is_none() && self.len != 0 {
            let words = unsafe { std::slice::from_raw_parts(self.ptr, self.len) }.to_vec();
            self.len = words.len();
            self.owned = Some(words);
            self.ptr = std::ptr::null();
        }
    }
    pub fn as_mut_slice(&mut self) -> &mut [Value] {
        self.materialize();
        match &mut self.owned {
            Some(v) => v.as_mut_slice(),
            None => &mut [],
        }
    }
}

/// Page-owned active Tcl call-frame list. The page's `FrameStack` owns the
/// vector; this is the field-syntax view used by existing readers/writers.
/// Single-threaded by the `Interp` contract; the page lives for the
/// interpreter lifetime (reset only after `release_frame_stack_page`).
pub struct FrameList {
    ptr: *mut Vec<Box<CallFrame>>,
}

impl Default for FrameList {
    fn default() -> Self {
        Self {
            ptr: std::ptr::null_mut(),
        }
    }
}

impl FrameList {
    fn new(ptr: *mut Vec<Box<CallFrame>>) -> Self {
        Self { ptr }
    }

    fn is_bound(&self) -> bool {
        !self.ptr.is_null()
    }

    fn take_vec(&mut self) -> Vec<Box<CallFrame>> {
        std::mem::take(&mut **self)
    }

    fn replace_vec(&mut self, v: Vec<Box<CallFrame>>) {
        **self = v;
    }
}

impl std::ops::Deref for FrameList {
    type Target = Vec<Box<CallFrame>>;
    fn deref(&self) -> &Self::Target {
        assert!(self.is_bound(), "FrameList used before frame page bind");
        unsafe { &*self.ptr }
    }
}

impl std::ops::DerefMut for FrameList {
    fn deref_mut(&mut self) -> &mut Self::Target {
        assert!(self.is_bound(), "FrameList used before frame page bind");
        unsafe { &mut *self.ptr }
    }
}

impl<'a> IntoIterator for &'a FrameList {
    type Item = &'a Box<CallFrame>;
    type IntoIter = std::slice::Iter<'a, Box<CallFrame>>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut FrameList {
    type Item = &'a mut Box<CallFrame>;
    type IntoIter = std::slice::IterMut<'a, Box<CallFrame>>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

/// A procedure call frame.
#[derive(Debug, Clone, Default)]
pub struct CallFrame {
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
    pub is_ns_frame: bool,
    /// TIP #280 unique frame identity (`> 0`; `0` is global/root frame).
    pub frame_id: u64,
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
    pub slot_table: Option<CodeAddr>,
    /// The proc's compiled-locals table, in slot mode and out of it
    /// alike (it stays when the frame degrades).  It names the locals
    /// tclsh's compiler gave a slot in its compiledLocals array: their
    /// entry exists before the first `set` and after `unset`, and they
    /// are listed before the locals made at run time.  `Rc` — one bump
    /// per call.
    pub compiled: Option<CodeAddr>,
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
    pub fn reset_var_state(&mut self) {
        if self.vt.is_pristine() && self.locals_order.is_empty() && self.prelink_vars.is_empty() {
            return;
        }
        self.vt.reset();
        self.locals_order.clear();
        self.prelink_vars.clear();
    }

    /// 刷新帧表的表身份（推栈点——池化帧可换帧栈深度复用；协程 resume
    /// 重推同款）。句柄产出据此携带当次栈位。
    pub fn bind_var_table(&mut self, frame_idx: usize) {
        self.vt
            .set_owner(vararena::TableId::Frame(frame_idx as u32));
    }

    /// Slot index of `name` in this frame's compiled locals table, when
    /// the frame is slot-compiled (`None` for name-keyed/degraded frames
    /// or table misses — the caller then takes its ordinary path).  A
    /// linear scan, like tclsh's compiledLocals lookup; tables are small
    /// (params + `set`/`incr` targets).
    pub fn slot_index_of(&self, name: &str, pages: &PageTable) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        pages
            .bytecode(self.slot_table?)?
            .locals()
            .iter()
            .position(|n| n == name)
    }

    /// Is `name` one of the proc's compiled locals (see
    /// [`Self::compiled`])?  A linear scan, for the cold paths only.
    pub fn is_compiled_local(&self, name: &str, pages: &PageTable) -> bool {
        self.compiled
            .and_then(|a| pages.bytecode(a))
            .is_some_and(|t| t.locals().iter().any(|l| l == name))
    }

    /// Current value of the named slot (`None` when unset or absent).
    pub fn slot_value(&self, name: &str, pages: &PageTable) -> Option<&Value> {
        let i = self.slot_index_of(name, pages)?;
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
pub fn frame_level0(frame: &CallFrame) -> String {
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
pub type CmdSites = page_table::PageId;

/// One loaded unit's pooled constants plus its call-site token table —
/// the pair [`Interp::const_pool_get`] hands the executor (a single pool
/// probe serves both halves, so they travel together).
// perf-lint:expect(PERF003, reason = "interp-local interior mutability behind &self accessors — single-threaded by Interp contract")
pub type LoadedUnitParts = (Rc<[Value]>, CmdSites);

/// One [`Interp::const_pool`] entry: a compiled unit's string constants
/// pre-materialised as `Value`s (tclsh's literal table).  Holds the
/// `Rc<ByteCode>` keepalive so the address key stays valid for the
/// entry's lifetime.
pub struct ConstPoolEntry {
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
    /// Page-backed per-call-site resolved-command tokens (tclsh caches a
    /// resolved `Command *` on its invoke instructions the same way):
    /// typed `Vec<(pc, CmdSite)>` page sorted by pc.
    pub sites: CmdSites,
}

/// One call-site resolution token: the dispatch outcome a specific
/// compiled call op resolved to, valid while the command-table generation,
/// the invocation name, and the resolving namespace all hold (a
/// substituted command word or a namespace switch re-resolves).
#[derive(Debug, Clone)]
pub struct CmdSite {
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
pub struct ArraySearch {
    /// Rendered identifier, e.g. `s-1-a` — includes the array name as given.
    pub rendered: String,
    /// Remaining element names, in snapshot order.
    pub elements: std::collections::VecDeque<String>,
    /// Snapshot of the array's stamp when the search started.
    pub stamp: u64,
}

/// Per-array search table: tclsh's monotonic search counter (reset when the
/// last search goes away) plus the live searches.
pub struct ArraySearchList {
    pub ctr: i64,
    pub active: Vec<ArraySearch>,
}

/// One registered `trace add variable` callback: canonical ops (sorted
/// array/read/unset/write) plus the script invoked with `name1 name2 op`
/// appended.  D1 步骤 4 起数据本体驻 [`vararena::TraceSet`]（挂 Var），
/// 本类型是记录形状。
#[derive(Clone, Debug)]
pub struct VarTrace {
    pub ops: Vec<String>,
    pub script: String,
}

/// One registered `trace add execution` callback: identity (tclsh's
/// TraceObservation record — `trace remove` matches the *registration*, so a
/// remove+re-add is a different record even if byte-identical), canonical ops
/// (sorted enter/leave/enterstep/leavestep) plus the script invoked with the
/// command text and op appended.
#[derive(Clone)]
pub struct ExecTrace {
    pub id: u64,
    pub ops: Vec<String>,
    pub script: String,
}

impl ExecTrace {
    pub fn has_step_op(&self) -> bool {
        self.ops
            .iter()
            .any(|o| o == "enterstep" || o == "leavestep")
    }
}

/// Enterstep bookkeeping for one dispatching command (see
/// [`Interp::exec_step_begin`], implemented in `commands::trace`).
pub struct ExecStepCtx {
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
pub struct TopSlots {
    pub names: Vec<String>,
    pub values: Vec<Value>,
    /// 名已数组化/链接（槽 op 回落名路径，is-array 错误归属全链）。
    pub aliased: Vec<bool>,
}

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
fn default_max_call_depth() -> usize {
    if cfg!(target_arch = "wasm32") {
        150
    } else {
        1000
    }
}

/// 当前栈地址探针（栈向下生长平台上即「栈深度」坐标）。
#[inline]
/// 当前线程的 TLS 哨兵地址：每线程唯一且线程内恒定（TLS 布局），
/// 作为零成本线程身份比对（stack_guard 异线程重锚检测热径用）。
pub fn tls_sentinel_addr() -> usize {
    thread_local! {
        static SENTINEL: u8 = 0;
    }
    SENTINEL.with(|p| std::ptr::from_ref(&*p) as usize)
}

pub fn stack_ptr() -> usize {
    let probe = 0u8;
    std::hint::black_box(&probe) as *const u8 as usize
}

/// 非站点调用（eval/命令面）的哨兵：变量读写走非站点提示路径。
pub const NO_VAR_SITE: u32 = u32::MAX;
/// 站点级基槽提示的直接映射路数（按执行点位 `pc` 取模）。
const BASE_SITE_WAYS: usize = 8;
const NO_SITE_HINT: (u32, u32) = (u32::MAX, 0);

/// One queued background error (`Tcl_BackgroundException`): the error message,
/// its `-errorinfo` chain at raise time, and the return-options dict handed to
/// the bgerror handler.
pub struct BackgroundError {
    pub msg: String,
    pub dump: String,
    pub options: Value,
}

/// 当前求值点的 TIP280/行归因寄存器快照（内部模块桥接命令透明化用）。
#[derive(Clone)]
pub struct EvalProvenance {
    pub cur_source: Rc<str>,
    pub cur_cl_locs: Option<Rc<[u32]>>,
    pub cur_cmd_text: rtcl_parser::SrcSpan,
    pub cur_cmd_line: usize,
    pub cur_cmd_line_abs: usize,
    pub cur_cmd_base_pos: usize,
    pub cur_cmd_base_line: usize,
    pub cur_owner_line_abs: usize,
    pub eval_base_abs: usize,
    pub line_offset: usize,
    pub cur_cmd_word_srcs: util::WordSrcs,
}

pub struct Interp {
    /// D1 步骤 1（specs/ARCH-DESIGN-20261126.md D1）：全局变量表
    /// arena——`globals` 平表 + `phantom_globals` + `array_globals`
    /// （连带全局域 `elem_counts`）三合一的权威存储（步骤 1-4 的镜像
    /// 与 debug 对拍于步骤 5 退役——单一权威）。读写经 vars.rs 的
    /// global_* 咽喉；每命名空间一张的拆分随步骤 2/3。
    pub var_arena: vararena::VarArena,
    /// 顶层 slot 单元执行中（Some = 激活；exec_bytecode 进出管理）。
    pub top_slots: Option<TopSlots>,
    /// True while the :: table's ARRAY entries hold ONLY the startup
    /// arrays (`env`, `tcl_platform`): the per-op array guards in get_var/
    /// set_var/read_var then skip their `contains` probe entirely —
    /// the startup arrays make the guard permanently hot, and the
    /// probe was ~10% of var-heavy loops (dloop/oo profiles).  Every
    /// mutation site maintains the flag (inserts of any other name
    /// clear it; removals recompute — both are cold paths).
    pub arrays_env_only: bool,
    /// env 管理 detach 位（env-5.2）：本 interp `unset env`（整 Var 删
    /// 除）后，C 级 trace 随 Var 消亡——env 读/写不再镜像进程环境，
    /// 数组面回归普通数组语义（直至 interp 结束）。
    #[cfg(feature = "env")]
    pub env_detached: bool,
    /// `array default` values (TIP 508, tclsh 9.1): keyed by the same
    /// stamp key as the array-search state (`G:name` / `F<idx>:name`).
    /// Consulted on element-miss reads (the default is NOT materialized:
    /// `info exists` stays 0, `array size` uncounted) and cleared at
    /// array removal (`loc_remove_array`) and frame death.
    pub array_defaults: VarMap<Value>,
    /// `const`-marked variables at the global level (tclsh 9.1's
    /// VAR_CONSTANT).  Frame-scoped marks ride [`CallFrame::consts`].
    pub const_globals: Vec<String>,
    /// Procedure call frames (empty at global level).  Boxed: a `CallFrame`
    /// is ~264 bytes and pool-pop/frame-push/frame-pop/pool-push moved the
    /// whole struct four times per call (a memcpy each — the fib profile's
    /// memmove bucket); boxing makes those moves 8-byte pointer copies while
    /// the box itself rides the pool.
    // Deliberate Box: see above — frame moves must stay pointer copies
    // (the pool rides them per call); clippy's size heuristic disagrees.
    #[allow(clippy::vec_box)]
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub frames: FrameList,
    /// Recycled call frames: proc return pushes its (emptied) frame here
    /// and the next call pops it, keeping the locals-map allocation and
    /// its capacity across calls (tclsh keeps one frame arena per
    /// interpreter; recursion depth bounds the pool naturally).
    // Deliberate Box: same as `frames` — the recycled frame must not be
    // memcpy'd on pool pop/push.
    #[allow(clippy::vec_box)]
    // perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub frame_pool: Vec<Box<CallFrame>>,
    /// Recycled bytecode-executor states (vm_exec): every exec_bytecode
    /// call borrows one and returns it emptied, so proc calls pay no
    /// fresh stack/loops/bodies/scratch allocations.
    pub vm_pool: vm_exec::VmPool,
    /// 统一命令表（ARCH-TODO §5 step-2 / B1-a）：命令的权威存储（四
    /// 张 kind 子表）+ 每命名空间 Tcl 力学序表（枚举序的源）+ 表世代
    /// （解析缓存老化）。注册/定义/rename/ensemble/import 的写入经
    /// `note_insert` 漏斗，注销经 `note_delete` 漏斗——序表无墓碑。
    pub cmd: cmd_table::CommandTable,
    /// Command category metadata.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub command_categories: varmap::SymOverlayMap<CommandCategory>,
    /// Command metadata (usage + help) for built-in and registered commands.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub command_meta: varmap::SymOverlayMap<CommandMeta>,
    /// 运行时预置层加载中（内嵌 stdlib.tcl / ui.tcl 的 eval 期间置位）。
    /// M4「定义即编译」的排除面：预置层是 rtcl 的 rumble 层对应物
    /// （Racket CS 的 runtime 层构建期编译、不随进程重编）——每进程
    /// `Interp::new` 都重放同一批 proc 定义，预发射只产生纯启动税
    /// （实测 ~2-3ms/进程，29 个 stdlib proc × emit），且 stdlib proc
    /// 极少是用户负载的热点；保持它们的调用时编译（既有路径）。用户
    /// 脚本（含 source 的用户库）不受影响——定义即编译照常。
    pub in_rt_prelude: bool,
    /// Opt-in raw-string syntax (TASK-RAW-STRING): per-interp switch,
    /// default false.  All subsequent evals parse under this mode; caches
    /// are cleared on toggle so text cached under one mode never leaks
    /// into the other.
    pub raw_strings: bool,
    /// 协程面（P2 批次 F 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；coroutines/coro_ctx/
    /// coro_chain/coro_suspend_park 四字段一体迁入
    /// [`components::CoroState`]，字段文档随迁——耦合族清单第 4 条）。
    pub coro: components::CoroState,
    /// 已载入本 interp 的静态库前缀（tclLoad.c InterpLibrary assoc data
    /// 对应物——`load {} Tcltest` 二次载入 = no-op 的 per-interp 在册
    /// 面；registry 见 dynmod::static_libraries）。
    pub static_loaded: Vec<&'static str>,
    /// 宿主服务接缝面（P2 批次 B-2 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；fs/console/http/exec/fd_fs/
    /// jobs/clock/host_instance_id 八字段一体迁入
    /// [`components::HostServices`]，字段文档随迁）。
    pub host: components::HostServices,
    /// 解释器树共享运行时（OO 计数器 + 启动蓝图模板；子解释器由
    /// `Interp::fork_child` 复用，不重放标准库脚本）。
    pub shared: Rc<runtime::RuntimeShared>,
    /// Command-name resolution cache (tclsh's resolved-command tokens):
    /// outer key = the namespace the resolution ran in, inner key = the
    /// invocation name as written.  Both levels probe with `&str`, so a
    /// hit costs two Fx hashes and zero allocations.  Entries carry the
    /// command-table generation they resolved under; every mutation of
    /// `entries`（命令表）/`aliases` bumps
    /// [`Interp::cmd_generation`], ageing every entry out at once.
    /// Bounded (`cmd_cache_len` cap, clear on overflow) — wasm32 is a
    /// target.
    pub cmd_cache: VarMap<VarMap<CachedCmd>>,
    /// Root-namespace (`::`) half of the resolution cache: the common
    /// global-scope case resolves with ONE probe instead of the two-level
    /// map's two (the outer probe re-hashed `"::"` for every dispatched
    /// command — ~3% of the fib profile).  Shares `cmd_cache_len` and the
    /// generation ageing with the two-level half.
    pub cmd_cache_root: VarMap<CachedCmd>,
    /// Number of inner entries across `cmd_cache` (cheap overflow check;
    /// the cap keeps the clear-on-overflow amortised).
    pub cmd_cache_len: usize,
    /// 站点级基槽提示（P2″）：按执行点位 `pc & (WAYS-1)` 直接映射的单格
    /// 提示，元素变量读写命中即跳过根表 `slot_of`。每格以槽代数+键字节
    /// 复核（纯提示，重入/覆写安全）。非站点面（eval/命令）走根表自带的
    /// 2 路提示。
    base_site_hints: [Cell<(u32, u32)>; BASE_SITE_WAYS],
    /// 编译缓存面（P2 批次 C 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；var_link_cache/parse_cache/
    /// bytecode_cache/五字节预算/body_memo/stale_recompiles/
    /// lambda_code_cache/const_pool/expr_check_cache 十三字段一体迁入
    /// [`components::CompileCache`]，字段文档随迁——耦合族清单第 1 条）。
    pub cc: components::CompileCache,
    pub pages: PageTable,
    /// 帧栈页句柄（M2）：懒分配的统一 `PageKind::Stack` 页，承载
    /// [`frame_stack::FrameStack`]；`None` 表示尚未创建。
    pub frame_stack_page: Option<page_table::PageId>,
    /// 执行模块 ByteCode 单元期间的调用方 provenance（内部 `oo.internal`
    /// 桥接命令回调期间临时切回，保证核心命令/错误帧看到外层调用点）。
    pub internal_unit_outer_prov: Option<EvalProvenance>,
    /// 下一次 `exec_bytecode_with` 入口保留外层 provenance（透明
    /// `TransparentBytecode` 分派单元：内部命令看到外层调用点词源）。
    pub next_unit_transparent_prov: bool,
    /// 内建名 → 内建 fn 的合并底表（`canonical_builtin_fn` 的 O(1) 探
    /// 针）：首探惰性构建一次，`Rc` 共享只读——命令表集是进程内静态
    /// （同 register_builtins 的 cfg 门），永不失效。见 registry.rs。
    pub canonical_builtins: core::cell::OnceCell<Rc<registry::CanonMap>>,
    /// 递归深度、原生栈量规与步数预算面（P2 批次 D 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；call_depth/max_call_depth/
    /// nest_depth/gauge_base/gauge_tls_addr/gauge_budget/no_limit_dbg/
    /// steps/max_steps 九字段一体迁入 [`components::LimitState`]，
    /// 字段文档随迁——耦合族清单第 2 条）。
    pub limits: components::LimitState,
    /// Last result.
    pub result: Value,
    /// `package` 命令族注册面（P2 批次 A 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；六字段一体迁入
    /// [`components::PackageState`]，字段文档随迁）。
    pub pkg: components::PackageState,
    /// Current namespace ("::") at the global level.  `Rc<str>` — a proc
    /// call swaps this to the definition namespace and back, and the swap
    /// is a refcount bump rather than a heap copy; same for the frame's
    /// `ns`/`call_ns` records.  Names built fresh (qualify, ns eval) move
    /// their String in via `Rc::from`, which reuses the allocation.
    pub current_namespace: perf_guard::SymId,
    /// Current namespace name kept as data alongside [`Self::current_namespace`]
    /// so dispatch/query paths read it without borrowing the shared symbol arena.
    // perf-lint:expect(PERF001, reason = "namespace name data register mirrored at namespace switch points")
    pub current_ns_name: std::rc::Rc<str>,
    /// tclsh's `lookupNsPtr`: the namespace the *next* command dispatch
    /// resolves its command name in, instead of the current one.  Set by a
    /// `tailcall` to anything but a proc (TclNRTailcallEval): the command
    /// is looked up in the namespace of the frame the tailcall ran in and
    /// runs in the caller's.  One dispatch consumes it.
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub cmd_lookup_ns: Option<perf_guard::SymId>,
    /// The namespace the command now running was looked up in, while that
    /// is not the current one — i.e. during a command dispatched under
    /// [`Self::cmd_lookup_ns`], after the swap ended.  A command that
    /// resolves its own word again (`my`, the object commands) resolves it
    /// here.
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub cmd_lookup_in: Option<perf_guard::SymId>,
    /// Namespace name paired with [`Self::cmd_lookup_in`] when a lookup override
    /// is active (data register, no symbol-arena borrow at alias/command query).
    pub cmd_lookup_in_name: Option<std::rc::Rc<str>>,
    /// Interpreter-owned zero-leak symbol arena (`perf_guard::StringArena`):
    /// single contiguous UTF-8 buffer addressed by 4-byte `SymId`, freed on `Drop`.
    pub syms: SymStore,
    /// The root namespace as a shared `Rc` — the namespace of every
    /// global-scope proc, handed out per call without allocating.
    pub ns_root: perf_guard::SymId,
    /// 命名空间生命周期面（P2 批次 H 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；namespaces/ns_order/ns_dying/
    /// ns_resurrect_cmds/ns_zombie_children/ns_unknown/ns_command_path/
    /// ns_eval_keep/ns_eval_keep_rebuild + ns 平行四向量
    /// ns_frames（NsEvalFrame 单栈）/ns 表一体迁入
    /// [`components::NsState`]，字段文档随迁——耦合族清单第 9 条）。
    pub ns: components::NsState,
    /// Var flat keys inside the pending-unset window of a teardown (tclsh
    /// UnsetVarStruct's "in-table but undefined" step): reads and `info vars`
    /// miss them, `namespace which -variable` still resolves them (the Var
    /// struct stays in the table until the trace returns).
    pub var_nuke_pending: FxHashedSet<String>,
    /// per-Interp clock 配置（ARCH-TODO E3：`::tcl::unsupported::clock
    /// ::configure` 的存储面——-validate 接 clock scan 日期校验；oracle
    /// 初始值见 `ClockConfig::default`）。
    #[cfg(feature = "clock")]
    pub clock_cfg: crate::interp::commands::clock::ClockConfig,
    /// Ensemble rewrite 作用域状态（ARCH-TODO D2：原 thread_local
    /// RefCell 载体——多 Interp 同线程互不可见、Display 副作用由此
    /// 消除；dispatch_ensemble 持有 set/restore 配对，wrong-args 在
    /// 构造点即席渲染）。
    pub ens_rewrite: Option<crate::error::EnsRewrite>,
    /// ns_split 转发器的调用名（ARCH-TODO D1 主体，2026-12-06）：
    /// WrongArgsMsg 族（array/dict/zlib/binary——wrong-args 于构造点
    /// 组装、render 侧不回看）的拆分形头来源——族 helper 按本字段
    /// 有无判形态（Some = 拆分形，头 = 调用名；None = 顶层形，头 =
    /// 「族 子命令」）。set/restore 配对在 cmd_ns_split_forward。
    pub ns_split_head: Option<String>,
    /// 标准库装载失败的记录（ARCH-TODO F2：Interp::new 回落「仅内建、
    /// 无标准库」时承载错误文本——库 crate 构造函数不 panic；宿主经
    /// [`Interp::stdlib_load_error`] 查询）。
    pub stdlib_load_error: Option<String>,
    /// Live array searches keyed by the owning array's host handle
    /// (D1 步骤 3：搜索键 = 宿主 VarRef——TableId::Array(宿主句柄)，
    /// 代数守卫使旧数组亡后的残留键不可达；帧宿主随帧出清).
    pub array_searches: HashMap<vararena::VarRef, ArraySearchList>,
    /// Mutation counters per array (element-set changes invalidate
    /// searches); keyed by the host handle, same as the searches.
    pub array_stamps: HashMap<vararena::VarRef, u64>,
    /// Container-generation counters per array, bumped on array-level
    /// create/destroy only (`array get` uses them to spot a callback that
    /// destroyed and recreated the array — snapshot elements then skip).
    /// Monotonic stamp bumped on every array container create/delete.
    /// A single interpreter-wide counter replaces a per-array map (which
    /// grew with array-name churn and had no removal path): `array get`
    /// snapshots are conservatively invalidated by any array mutation.
    pub array_generation: u64,
    /// trace 面（P2 批次 G 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；n_trace_hosts/trace_guards/
    /// cmd_traces/exec_traces/exec_trace_ids/trace_name1/
    /// xtrace_callback 七字段一体迁入 [`debug::DebugState`]，
    /// 字段文档随迁——耦合族清单第 5 条）。
    pub debug: debug::DebugState,
    /// 步骤 6b（C 面）：当前单元是 catch 词法体（ByteCode.lexical_ctx
    /// 置位）——循环族分派 reader 的 same_unit 门据此取 frameless 形
    /// （编译等价 tclsh 的 catch 体 inline 语义）。exec_bytecode 按
    /// 单元建立/恢复。
    pub lexical_ctx_unit: bool,
    /// Shadow epoch for compiled proc bodies: bumped whenever a command
    /// whose *leaf* name matches one of the inline-folded Tier1 commands
    /// (`set`, `if`, `while`, `for`, `expr`, `incr`, `return`, `exit`,
    /// `break`, `continue`) gains, loses, or changes its binding.  Those
    /// folds bypass dispatch, so code compiled under an older epoch must
    /// fall back to the dynamically-resolving tree-walk (namespace-41.1:
    /// `test` compiled `set ::g 0` inline, then `proc set` shadowed it —
    /// tclsh re-resolves and so must we).
    pub tier1_epoch: u64,
    /// True while executing a compiled PROC-CONTEXT unit (`locals_mode`:
    /// proc bodies, compiled lambda bodies) — the runtime mirror of
    /// tclsh's compiledLocals context.  DynCall'd commands consult it to
    /// reproduce semantics the compiler bakes in at inline sites
    /// (cmd_catch: a braced body runs lexically — its constructs inline,
    /// loop-variable writes stay plain — instead of as a fresh
    /// dispatched unit).  Cleared at every fresh-unit boundary (`eval`
    /// of a new text), like `lexical_body`.
    pub in_locals_unit: bool,
    // C1（2026-12-06 94dca009/本批）：六张链接旁表（五张本批物理
    // 退役 + 存活窗口 GC 记账两员见下）——eval 级链接 =
    // [`vararena::VarTable`] 条目上的 [`vararena::Var::link`]（oracle
    // Var.linkPtr），解析面 link_follow 随链；存活窗口 GC 记账 =
    // ns 组件的 ns_eval_keep/ns_eval_keep_rebuild（P2 批次 H 迁入）。
    /// In-flight error protocol state (single owner; see error_state.rs).
    pub error_state: ErrorState,
    /// Newlines between the enclosing script's first line and the script
    /// currently being evaluated by a construct that re-evals a word of
    /// its own source (`while`/`for`/`foreach` bodies): a body command's
    /// parse-relative line + this offset is the line within the enclosing
    /// script, which is what `(procedure ... line N)` must report (tclsh
    /// keeps one absolute line table).  0 at script level.
    pub line_offset: usize,
    /// Line of the command currently dispatching (parse-relative).
    pub cur_cmd_line: usize,
    /// X15 词级行的**增量基线**（sync_interp_site 每分派写）：当前命令
    /// 的 span 起点 + 其单元绝对行——词 span 的行 = 基线行 + 命令头到
    /// 词起点的换行数（窗口 = 单命令内几个字节；整文件 O(偏移) 全扫
    /// 曾把 startup 打成平方级——X15 回归钉形）。
    pub cur_cmd_base_pos: usize,
    pub cur_cmd_base_line: usize,
    /// Line of the command currently dispatching **absolute in the
    /// current unit**（树走 = cmd.line + line_offset；VM = entry_offset +
    /// site.line）——运行时 expr 求值器的括号行重定基以它为基
    /// （tclsh 编译单元的行表 = 单元绝对行；site.line_rel 是括号内容
    /// 相对行，单 Cmd token 表达式留在运行时求值器时以此为准）。
    pub cur_cmd_line_abs: usize,
    /// X15/info-frame 续行律（2026-12-08）：当前**外层命令**（非括号
    /// 嵌套内）的起始行——level 0 的 line 键 = 命令起始行（oracle C
    /// 钉形：`return \<nl>[info frame 0]` 全命令记起始行 9 非内层行
    /// 10）。Sub 区内的 BeginCmd 不推进（owner 保持外层）。
    #[allow(dead_code)]
    pub cur_owner_line_abs: usize,
    /// X15/info-frame 锚点律（2026-12-08）：当前 eval 串 line 1 的
    /// **eval 场绝对行**（cmd_eval 入场 = eval 命令的 cur_cmd_line_abs；
    /// 出场恢复，嵌套 eval 层叠）。eval 串内 def 的单元锚 = 本值 +
    /// 串内行 - 1（oracle UE 钉形 = eval 场行；errorInfo 的 eval 体行
    /// 保持脚本相对——站点行不动，锚点单独携带）。0 = 非_eval 语境。
    #[allow(dead_code)]
    pub eval_base_abs: usize,
    /// X13/timer-8.2（oracle bgerror 律，2026-12-08）：本 interp 的后台
    /// 错误 handler 命令前缀原文（`interp bgerror {} prefix` 设置）。
    /// None = 缺省面（::tcl::Bgerror / stderr 转储）。事件回调错误时
    /// 在席即分发 prefix + (msg, options)——stderr 转储被顶替。
    pub bgerror_handler: Option<String>,
    /// Set when a bgerror handler returned TCL_BREAK: the remaining
    /// background errors of the current update/vwait batch are discarded
    /// (Tcl HandleBgErrors break handling).  Cleared at the start of each
    /// update/vwait.
    pub bg_error_break: bool,
    /// Tcl_Main's `Tcl_LinkVar(..., "tcl_interactive", ..., TCL_LINK_BOOLEAN)`:
    /// `Some(live)` while the variable is linked to the main loop's tty
    /// state (CLI stdin loop).  `None` in embedded/library interpreters.
    pub interactive_link: Option<bool>,
    /// tclTest.c `testsetplatform` virtual platform switch (TclGetPlatform):
    /// false = unix (native), true = windows (path-semantics tests).
    pub virtual_platform_windows: bool,
    /// TIP #3xx `interp debug -frame` 单向开关位（oracle ChildDebugCmd
    /// 律 2026-12-15）：置 1 后关不掉（`-frame 0` 静默忽略）；子 interp
    /// 创建时继承 `TCL_INTERP_DEBUG_FRAME` 环境变量（在席即 1——oracle
    /// tclBasic.c 只查 getenv 存在性）。rtcl 仅存位（帧装饰面未建——
    /// 套件只钉开关值；38.1/38.2）。
    pub debug_frame: bool,
    /// `interp limit` 资源限制（命令数/墙钟 + 回调，oracle tclInterp.c
    /// `Interp.limit` 律）。缺省全关（active=0）——检查路径
    /// active 门控零开销。
    pub resource_limits: components::InterpResourceLimits,
    /// Raw source of each word of the command currently dispatching,
    /// aligned with its arguments — braced/quoted script words carry their
    /// delimiters, letting constructs recover their body's line offset.
    /// Spans resolve through [`Interp::cur_source`]; borrowed from the
    /// owning unit/AST (see [`WordSrcs`]) so per-command save/restore is
    /// a pointer copy, not a refcount bump.
    pub cur_cmd_word_srcs: util::WordSrcs,
    /// Source text of the command currently dispatching, for constructs
    /// that need the raw invocation (`info level 0` inside
    /// `namespace eval`).  Span into [`Interp::cur_source`].
    pub cur_cmd_text: rtcl_parser::SrcSpan,
    /// exec trace 专帧文本覆写（errframe 批）：ensstep 改写形经
    /// ens_step_dispatch → dispatch_dynamic 分派，被派发词向量是改写形
    /// （`::ue a`）而非当前源码命令——step fire 的
    /// `(enter/leave trace on …)` 帧文本须随之（oracle f2g 钉形）。
    /// 仅改写形分派窗内置位（调用方置/清），其余 fire 缺省取
    /// `cur_cmd_text` 源码片段。
    pub step_frame_override: Option<String>,
    /// Source text of the script unit the currently dispatching command
    /// was parsed from — [`Interp::cur_cmd_text`] and
    /// [`Interp::cur_cmd_word_srcs`] are spans into it.  Shared with the
    /// parse cache: swapping it per dispatch is a refcount bump.
    // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub cur_source: Rc<str>,
    /// TIP #280 invisible continuation-line offsets of the currently executing
    /// unit (`code.cl_locs` during bytecode execution; `None` otherwise).
    pub cur_cl_locs: Option<Rc<[u32]>>,
    /// TIP #280 monotonic allocator for non-zero `CallFrame` / `ns_eval` IDs.
    pub next_frame_id: u64,
    /// TIP #280 physical active CallFrame (`iPtr->framePtr` in Tcl 9.1 — NOT
    /// popped by `uplevel`): `(frame_id, proc_name, lambda_term)`.
    pub phys_call_frame: (u64, Option<Rc<str>>, Option<Rc<str>>),
    /// TIP #280 command-frame stack 页句柄（统一 `PageTable` 的
    /// `PageKind::Stack` typed 页，载荷 `Vec<tip280::CmdFrame>`）。
    pub cmd_frames_page: Option<page_table::PageId>,
    /// Number of synthetic file-context body frames currently open.  Only
    /// the outermost inline/dispatched body of a top-level file command is
    /// a distinct `info frame` level; nested constructs share that unit.
    pub file_body_depth: usize,
    /// tclsh `iPtr->numLevels`: command invocations currently on the
    /// evaluation stack.  A dispatched command counts for its whole run
    /// (its body's commands dispatch deeper); compiler-inlined ops (the
    /// tier1 `set`/`incr`/loop forms) never dispatch and add none — the
    /// same shape tclsh's bytecode has.  `recursionlimit` is enforced
    /// against this at every command start (TclInterpReady), and
    /// `interp recursionlimit` compares it for the fallback error.  This
    /// is the single depth metric — script evaluation levels add nothing
    /// (tclsh's Tcl_EvalEx does not bump numLevels either).
    pub num_levels: usize,
    /// TIP #280 literal-argument provenance table (`iPtr->lineLAPtr` in Tcl 9.1).
    pub line_la: HashMap<usize, tip280::LiteralArgLoc>,
    /// TIP #280 total commands executed in this interpreter (`info cmdcount`).
    pub cmd_count: u64,
    /// X13/io.test（2026-12-09）：事件处理器内的 `exit`（tclsh 律 = 立即
    /// 终止进程）。处理器错误面（bgerror/stderr 转储）不适用 Exit 完成——
    /// 转存于此，vwait/update 泵出场时作为 Exit 完成上抛（CLI 的
    /// decode_toplevel_flow → TopExit 终止进程）。
    pub pending_exit: Option<i32>,
    /// The script unit currently tree-walking is part of a proc body —
    /// the context tclsh compiles foreach/lmap in (compiledLocals), so
    /// dispatched `foreach` takes the compiled semantics (frameless body
    /// errors, absolute lines, plain var-write errors).  Arming a
    /// construct's body for "same unit" (while/for/if-arm bodies,
    /// `[...]` words, expr-operand brackets — the seams the compiler
    /// inlines into the surrounding unit) sets
    /// [`Interp::next_eval_lexical`]; `eval` consumes it at entry and
    /// restores this field on exit.  `exec_bytecode` runs its unit with
    /// this cleared: a DynCall'd command inside compiled unit is tclsh's
    /// INST_CALL fallback — dispatched semantics.
    pub lexical_body: bool,
    /// eval 递归深度（0 = 最外层——文件/REPL 顶层；≥1 = 嵌套 eval）。
    /// 顶层 slot 编译只在深度 0 生效（嵌套体 eval 的变量链接语义
    /// ——dict update/with 的别名——依赖非 slot 编译）。
    pub eval_depth: usize,
    /// Pending "the next `eval` is part of the current proc body unit"
    /// request (see [`Interp::lexical_body`]).
    pub next_eval_lexical: bool,
    /// 下一次 call_proc 是否由 `next` 调起：tclsh 的下一实现帧 usage
    /// 词是 `next`（`wrong # args: should be "next x"`），且合成的方法
    /// 名参数不进 usage。
    pub frame_next_call: bool,
    /// 当前脚本单元是否处于**文件执行语境**（tclsh 的 TclEvalEx 逐命令
    /// 路径：`rtcl -f` 的文件、`source` 的文件）。tclsh 的文件脚本经
    /// TclNREvalFile → TclEvalEx 逐命令执行：每条顶层命令经
    /// Tcl_EvalObjv 分派，出错时由该命令所在脚本层的错误路径记帧
    /// （tclBasic.c:5613）——文件级 if/while/for 字面体的体错误因此多记
    /// `("while"/"for" body line N)` + 命令 invoker 帧；catch/proc 体等
    /// 编译语境则全部内联、只记最内层命令。arm 由文件入口设置，
    /// eval_impl 逐单元消费（嵌套 eval/catch 体 = 编译语境 = false）。
    pub in_file_script: bool,
    /// [`Interp::in_file_script`] 的入口武装位（文件入口 set，首个
    /// eval_impl 消费）。
    pub file_script_armed: bool,
    /// 下一次 call_proc 建 **objc=0 特殊帧**（tclsh 析构器帧）：
    /// `info level 0` 为空、错误日志事件不追加 CALL。
    pub frame_level0_empty: bool,
    /// Current script name (for info script).
    #[cfg(feature = "std")]
    pub script_name: String,
    /// Channel table (stdin/stdout/stderr + opened files/pipes).
    #[cfg(feature = "std")]
    pub channels: crate::channel::ChannelTable,
    /// Background `exec ... &` children: retained so their handles are not
    /// leaked and so `try_wait` can reap zombies (Tcl's detached-process
    /// reaper model, on the event-loop tick / before the next spawn).
    #[cfg(feature = "exec")]
    pub background_children: Vec<std::process::Child>,
    /// Exit status (raw) of background children already reaped before a
    /// `wait` asked for them (exec/update/Drop reap finished children):
    /// pid → raw status. Read by `wait`, cleared past a cap.
    #[allow(dead_code)]
    pub child_status: HashMap<u32, i32>,
    /// Alias definitions (name → target + prefix args).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub aliases: HashMap<String, commands::introspect::AliasInfo>,
    /// Reference table for ref/getref/setref.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub references: HashMap<String, commands::introspect::RefInfo>,
    /// Next reference ID counter.
    pub next_ref_id: u64,
    /// Saved command definitions for upcall support.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub saved_commands: HashMap<String, commands::introspect::SavedCommand>,
    /// Set of tainted variable names.
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub tainted_vars: HashMap<String, bool>,
    /// E 批：本解释器的登记表主键（线程级事件环路的 InterpId——
    /// Interp::new 取号；事件的所有者句柄即此 id + 树根名字链，见
    /// eventloop.rs）。after/timer 队列、泵批、停止旗全部**线程级**
    /// （tclTimer.c ThreadSpecificData 律）——本结构不再各自持有。
    pub id: u64,
    /// 事件处理器调用深度（handler 内可重入 vwait/update——缓冲 ready
    /// 面在递归事件循环里可再触发，tclTimerProc 律；io-54.1）。
    pub event_handler_depth: usize,
    /// `expr rand()/srand()` 的 LCG 种子（tclBasic.c iPtr->randSeed 对应
    /// 物——Park-Miller 16807/2^31-1；None = 未初始化，首个 rand 取时钟
    /// 面。X13/zlib-7.8 的 rand 面单源）。
    pub rand_seed: std::cell::Cell<Option<i64>>,
    /// 后台 `chan copy -command` 任务（tclsh TclCopyChannel 模型）：
    /// 调度即挂起、事件循环（update/vwait）泵送、回调收累计数。
    /// 门随类型走 `io`（chan_io 模块）；std-without-io 组合（wasm
    /// guest：std+regexp-lite+clock）不携带。
    #[cfg(feature = "io")]
    pub copy_jobs: Vec<commands::chan_io::ChanCopyJob>,
    /// `socket -server` 回调命令前缀（通道 id → 列表词）。通道关闭时由
    /// 事件泵惰性清除（close 命令面无 server 概念）。
    #[cfg(feature = "net")]
    pub server_callbacks: HashMap<crate::channel::ChannelId, Vec<String>>,
    /// 子解释器面（P2 批次 E 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；child_interps/hidden_cmds/
    /// is_safe/cross_aliases/owner/alias_tokens/interp_path_names/
    /// interp_name_counter 八字段一体迁入
    /// [`components::ChildInterpState`]，字段文档随迁——耦合族清单
    /// 第 3 条）。
    pub sub: components::ChildInterpState,
    /// One-shot variable-link list for the next `call_proc` frame: the OO
    /// method dispatcher hands its owner's `variable` declarations over
    /// and `call_proc` installs the links at frame setup — the same
    /// triple the `variable` command performs (alias entry, per-name slot
    /// aliasing, seed-if-exists), minus a dispatched command per variable
    /// per call.  Prefix errors are unreachable: declaration names are
    /// validated by the `variable` define word and object namespaces
    /// always exist.
    pub frame_prelink: Option<FramePrelink>,
    /// One-shot level-0 word override for the next `call_proc` frame
    /// (`apply` renders `info level 0` as `apply {<term>} <args...>`,
    /// which the plain arg-list form can't express).
    pub frame_level0_args: Option<Level0View>,
    /// Generic runtime module registry + module service registry.
    pub runtime_modules: runtime_modules::RuntimeModuleState,
    /// Opaque per-module state slots (module-owned types; core never interprets).
    pub module_states: HashMap<String, Box<dyn std::any::Any>>,
    /// ZipFS 挂载注册表（`zipfs` 命令族 + //zipfs:/ 路径的 file 面）。
    pub zipfs: crate::zipfs::ZipFs,
    /// Virtual current directory when the interpreter's cwd is inside
    /// `//zipfs:/...` (None = native process cwd).
    pub zip_cwd: Option<String>,
    /// ::unknown 处理中的缺失命令名（镜像 Tcl 级 UnknownPending）：
    /// 同名再入不触发 unknown 回落（改报 plain invalid command——
    /// tclsh 的编译体 fold op 对同形缺失直报、不经 unknown）。
    #[allow(dead_code)]
    pub unknown_pending: crate::interp::varmap::FxHashedSet<String>,
    /// Reflected channels created by `chan create`, keyed by handle
    /// (`rc0`, `rc1`, ...). Reads/writes route through the handler script.
    #[cfg(feature = "io")]
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub reflected: HashMap<String, commands::chan_io::ReflectedChannel>,
    /// Deferred background-error dumps (reflected `chan postevent` 派发的
    /// 处理器脚本错误——tclsh 的 Tcl_BackgroundException 面：报错不落
    /// stderr、排入后台队列，下一次事件循环进场（update / update
    /// idletasks / vwait / pump_events）才转储；脚本不经事件循环直接
    /// 结束则静默。事件泵（sockev 批的通道处理器路径）不受影响——其
    /// 错误仍当场转储（既有钉形）。
    #[cfg(feature = "io")]
    pub pending_bg_dumps: Vec<String>,
    /// `Tcl_BackgroundException` 队列：错误值 + return options，由下一次
    /// 事件循环（update / update idletasks / vwait）经 bgerror 面分发。
    /// OO 隐式销毁（rename 空名 / namespace delete / 类级联析构）的析构
    /// 器错误即此面（tclOO.c:1448）；显式 `destroy` 方法仍同步传播。
    pub pending_bg_errors: Vec<BackgroundError>,
    /// Transforms pushed with `chan push`, keyed by the channel handle they
    /// wrap.
    #[cfg(feature = "io")]
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub transforms: HashMap<String, commands::chan_io::ChannelTransform>,
    /// `zlib stream` 对象面（P2 批次 B-1 组件——勘定报告
    /// specs/P2-INTERP-COMPONENTS.md §1.3；流表 + 命名序号一体迁入
    /// [`components::ZlibState`]，字段文档随迁）。
    pub zlib: components::ZlibState,
}

/// E 批退役：TimedEvent 迁线程级队列（eventloop::OwnedEvent——事件
/// 携带所有者句柄）。
impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

/// Startup options for [`Interp::new_with_options`].
///
/// Host services are attached before stdlib boot.  The mount table is fixed
/// for the interpreter's lifetime: runtime mount-table modification is not
/// supported.
/// Construction-time host services for an isolated child interpreter
/// (`fork_child_with_vfs`): the child boots against `host_fs` only.
pub struct ChildFsOptions {
    pub host_fs: Rc<dyn crate::host::HostFs>,
    pub inherit_zipfs: bool,
    pub auto_path: Option<Vec<String>>,
}

#[derive(Default)]
pub struct InterpOptions {
    /// VFS instances mounted by absolute prefix (Linux mount semantics:
    /// longest prefix routes; `/` is optional and synthesized as an empty
    /// directory when absent).  Empty means the default host filesystem
    /// (`NativeFs`).
    pub mounts: Vec<(String, Box<dyn crate::host::HostFs>)>,
    /// Host network service injected before boot; `None` keeps the default
    /// (`NativeNet` when built with `std+net`, otherwise `NullNet`).
    pub net: Option<Box<dyn crate::host::HostNet>>,
}

impl Interp {
    /// Create a new interpreter with default startup options.
    pub fn new() -> Self {
        Self::new_with_options(InterpOptions::default())
            .expect("default interpreter options are always valid")
    }

    /// Create an interpreter with explicit startup options.  Host VFS
    /// mounts and network service are attached **before** startup/boot
    /// scripts run.
    pub fn new_with_options(options: InterpOptions) -> crate::error::Result<Self> {
        let host_fs: Option<Box<dyn crate::host::HostFs>> = if options.mounts.is_empty() {
            None
        } else {
            let table = crate::host::MountTable::new(options.mounts)
                .map_err(|e| crate::error::Error::runtime(e, crate::error::ErrorCode::Generic))?;
            Some(Box::new(table))
        };
        Ok(Self::new_with_host_fs_opt(host_fs, options.net))
    }

    fn new_with_host_fs_opt(
        host_fs: Option<Box<dyn crate::host::HostFs>>,
        net: Option<Box<dyn crate::host::HostNet>>,
    ) -> Self {
        let shared = Rc::new(runtime::RuntimeShared::new());
        let mut interp = Self::new_bare_with_shared(shared, host_fs);
        if let Some(net) = net {
            interp.set_host_net(net);
        }
        let boot_pre = runtime::BootPre::capture(&interp);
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
        if interp.stdlib_load_error.is_none() {
            if let Some(bp) = runtime::BootBlueprint::capture(boot_pre, &mut interp) {
                interp.shared.set_boot(Rc::new(bp));
            }
        }
        interp
    }

    /// Construct the pre-stdlib interpreter skeleton (builtins, special
    /// variables, OO core) around a shared runtime; `fork_child` reuses the
    /// parent's startup blueprint instead of re-evaluating stdlib scripts.
    fn new_bare_with_shared(
        shared: Rc<runtime::RuntimeShared>,
        host_fs: Option<Box<dyn crate::host::HostFs>>,
    ) -> Self {
        let syms = shared.syms();
        let root_ns_init = syms.intern("::");
        let _current_ns_init = root_ns_init;
        let mut interp = Interp {
            var_arena: vararena::VarArena::new(),
            arrays_env_only: true,
            #[cfg(feature = "env")]
            env_detached: false,
            array_defaults: VarMap::default(),
            const_globals: Vec::new(),
            array_searches: HashMap::default(),
            array_stamps: HashMap::default(),
            array_generation: 0,
            debug: debug::DebugState::default(),
            lexical_ctx_unit: false,
            tier1_epoch: 0,
            error_state: ErrorState::new(),
            zlib: components::ZlibState::default(),
            line_offset: 0,
            cur_cmd_line: 0,
            cur_cmd_base_pos: 0,
            cur_cmd_base_line: 0,
            cur_cmd_word_srcs: util::WordSrcs::empty(),
            cur_cmd_text: rtcl_parser::SrcSpan { start: 0, end: 0 },
            step_frame_override: None,
            cur_source: Rc::from(""),
            cur_cl_locs: None,
            lexical_body: false,
            in_file_script: false,
            file_script_armed: false,
            cur_cmd_line_abs: 0,
            cur_owner_line_abs: 0,
            eval_base_abs: 0,
            bgerror_handler: None,
            bg_error_break: false,
            interactive_link: None,
            virtual_platform_windows: false,
            debug_frame: std::env::var_os("TCL_INTERP_DEBUG_FRAME").is_some(),
            resource_limits: components::InterpResourceLimits::default(),
            eval_depth: 0,
            top_slots: None,
            next_eval_lexical: false,
            frame_next_call: false,
            frame_level0_empty: false,
            next_frame_id: 1,
            phys_call_frame: (0, None, None),
            cmd_frames_page: None,
            file_body_depth: 0,
            num_levels: 0,
            line_la: HashMap::default(),
            cmd_count: 0,
            pending_exit: None,
            frames: FrameList::default(),
            frame_pool: Vec::new(),
            vm_pool: vm_exec::VmPool::new(),
            cmd: cmd_table::CommandTable::new(),
            command_categories: varmap::SymOverlayMap::default(),
            command_meta: varmap::SymOverlayMap::default(),
            cmd_cache: VarMap::default(),
            cmd_cache_root: VarMap::default(),
            cmd_cache_len: 0,
            base_site_hints: core::array::from_fn(|_| Cell::new(NO_SITE_HINT)),
            cc: components::CompileCache::default(),
            pages: PageTable::default(),
            frame_stack_page: None,
            internal_unit_outer_prov: None,
            next_unit_transparent_prov: false,
            canonical_builtins: core::cell::OnceCell::new(),
            in_locals_unit: false,
            limits: components::LimitState::new(default_max_call_depth()),
            result: Value::empty(),
            pkg: components::PackageState::default(),
            current_namespace: root_ns_init,
            current_ns_name: std::rc::Rc::from("::"),
            cmd_lookup_ns: None,
            cmd_lookup_in: None,
            cmd_lookup_in_name: None,
            sub: components::ChildInterpState::default(),
            host: components::HostServices::default(),
            shared,
            syms,
            ns_root: root_ns_init,
            ns: components::NsState::default(),
            var_nuke_pending: FxHashedSet::default(),
            #[cfg(feature = "clock")]
            clock_cfg: crate::interp::commands::clock::ClockConfig::default(),
            ens_rewrite: None,
            ns_split_head: None,
            coro: components::CoroState::default(),
            static_loaded: Vec::new(),
            #[cfg(feature = "std")]
            script_name: String::new(),
            #[cfg(feature = "std")]
            channels: crate::channel::ChannelTable::new(),
            #[cfg(feature = "exec")]
            background_children: Vec::new(),
            child_status: HashMap::default(),
            aliases: HashMap::default(),
            references: HashMap::default(),
            next_ref_id: 0,
            saved_commands: HashMap::default(),
            tainted_vars: HashMap::default(),
            // E 批：InterpId = 线程级事件环路的登记表主键（Interp::new
            // 取号——interp create 的子解释器同源；见 eventloop.rs）。
            id: crate::interp::eventloop::alloc_interp_id(),
            event_handler_depth: 0,
            rand_seed: std::cell::Cell::new(None),
            #[cfg(feature = "io")]
            copy_jobs: Vec::new(),
            #[cfg(feature = "net")]
            server_callbacks: HashMap::default(),
            #[cfg(feature = "std")]
            frame_level0_args: None,
            frame_prelink: None,
            runtime_modules: runtime_modules::RuntimeModuleState::default(),
            module_states: HashMap::default(),
            zipfs: crate::zipfs::ZipFs::default(),
            zip_cwd: None,
            unknown_pending: crate::interp::varmap::FxHashedSet::default(),
            #[cfg(feature = "io")]
            reflected: HashMap::default(),
            #[cfg(feature = "io")]
            pending_bg_dumps: Vec::new(),
            pending_bg_errors: Vec::new(),
            #[cfg(feature = "io")]
            transforms: HashMap::default(),
            in_rt_prelude: false,
            raw_strings: false,
            stdlib_load_error: None,
        };
        #[cfg(feature = "std")]
        if let Some(fs) = host_fs {
            interp.host.host_fs = Rc::from(fs);
        }
        #[cfg(not(feature = "std"))]
        let _ = host_fs;
        interp.ensure_frame_stack_page();
        #[cfg(all(feature = "std", feature = "net"))]
        interp.channels.set_host_net(Rc::clone(&interp.host.net));
        // 内建 provide（oracle 9.1.0 启动面，`package names` 6 项——
        // specs/package.allium PackageRequireTcl* 族 + TODO T10-5）。
        // FxHashedMap 无 From<[_; N]>，构造后插入。
        #[cfg(feature = "package")]
        for (name, ver) in [
            ("Tcl", "9.1.0"),
            ("tcl", "9.1.0"),
            ("tcl::tommath", "9.1.0"),
            ("tcl::zlib", "2.0.1"),
        ] {
            interp
                .pkg
                .packages
                .insert(name.to_string(), ver.to_string());
        }
        interp.ensure_ns_path("::zlib");
        interp.register_builtins();
        interp.init_special_vars();
        interp
    }

    /// Fork a child interpreter from `parent`: shares host services, limits
    /// and the startup blueprint (`Rc<ProcDef>`/`Rc<ByteCode>` templates)
    /// while keeping all mutable interpreter state child-local.
    pub fn fork_child(parent: &Interp) -> Self {
        Self::fork_child_with_vfs(
            parent,
            ChildFsOptions {
                host_fs: Rc::clone(&parent.host.host_fs),
                inherit_zipfs: true,
                auto_path: None,
            },
        )
    }

    /// Fork a child with a construction-time host VFS injection.  The
    /// parent's VFS is never visible to the child's boot; `inherit_zipfs =
    /// false` also clears the parent's zipfs mounts.
    pub fn fork_child_with_vfs(parent: &Interp, opts: ChildFsOptions) -> Self {
        let mut child = Self::new_bare_with_shared(Rc::clone(&parent.shared), None);
        child.inherit_from(parent);
        child.host.host_fs = opts.host_fs;
        if !opts.inherit_zipfs {
            child.zipfs = crate::zipfs::ZipFs::default();
            child.zip_cwd = None;
        }
        if let Some(bp) = parent.shared.boot() {
            bp.apply(&mut child);
        } else {
            // Boot failed at parent construction: replay the same degraded
            // path so the child sees the identical builtins-only state.
            if let Err(e) = child.load_stdlib() {
                child.stdlib_load_error = Some(e);
            }
            child.seed_command_order();
        }
        // Inherit runtime module definitions/services and re-install loaded
        // modules into the child's own state (e.g. TclOO object tables).
        child.runtime_modules = parent.runtime_modules.clone_for_child();
        for name in parent.loaded_runtime_modules() {
            let _ = child.load_runtime_module(&name);
        }
        if let Some(paths) = opts.auto_path {
            let vals: Vec<Value> = paths.iter().map(|p| Value::from_str(p)).collect();
            child.global_insert("auto_path".to_string(), Value::from_list(&vals));
        }
        child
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
    fn load_stdlib(&mut self) -> Result<(), String> {
        self.in_rt_prelude = true;
        let r = self.load_stdlib_inner();
        self.in_rt_prelude = false;
        r
    }

    fn load_stdlib_inner(&mut self) -> Result<(), String> {
        // ① 真实 Tcl 标准库（vendored，crates/rtcl-vm/tcl-stdlib/）。
        #[cfg(feature = "tcl-stdlib")]
        self.load_tcl_library()?;
        // ①b wasm 默认轨（无 tcl-stdlib 源包）：加载最小 stdlib 预置脚本，
        //     均从 boot AOT 单元直接执行。
        #[cfg(all(not(feature = "tcl-stdlib"), target_family = "wasm"))]
        for src in stdlib_aot::AOT_MINI_SCRIPTS {
            if let Some(code) = stdlib_aot::lookup_general(src, self) {
                crate::interp::vm_exec::exec_bytecode(self, &code)
                    .map_err(|e| format!("embedded stdlib AOT failed to load: {e}"))?;
            } else {
                self.eval(src)
                    .map_err(|e| format!("embedded stdlib script failed to load: {e}"))?;
            }
        }
        // ②a core-in 脚本面（lambda/curry/function）——D6 裁定恒在，
        //     与 std-only 的 rtcl_ext.tcl（ext_rtcl 门）分离。
        {
            if let Some(code) = crate::interp::stdlib_aot::lookup_boot_named("rtcl_core.tcl", self)
            {
                if let Err(e) = self.eval_precompiled_unit(&code) {
                    return Err(format!("rtcl_core.tcl failed to load: {e}"));
                }
            } else {
                const RTCL_CORE_TCL: &str =
                    include_str!(concat!(env!("OUT_DIR"), "/rtcl_core.tcl"));
                if let Err(e) = self.eval(RTCL_CORE_TCL) {
                    return Err(format!("rtcl_core.tcl failed to load: {e}"));
                }
            }
        }
        // ② rtcl 专属扩展层（throw/lambda/curry/function/ensemble/
        //    popen/{file copy}/{file delete force}/stackdump/errorInfo
        //    ——36 项裁定保留面中的脚本部分，见 rtcl_ext.tcl 头注）：
        //    feature "ext_rtcl"（ext = rtcl + jimtcl 并集，rtcl_std
        //    恒含）才载——Core Profile（wasm core 轨）不注册这批名字。
        //    与真实库无名字重叠，无让位。
        #[cfg(feature = "ext_rtcl")]
        {
            if let Some(code) = crate::interp::stdlib_aot::lookup_boot_named("rtcl_ext.tcl", self) {
                if let Err(e) = self.eval_precompiled_unit(&code) {
                    return Err(format!("rtcl_ext.tcl failed to load: {e}"));
                }
            } else {
                const RTCL_EXT_TCL: &str = include_str!(concat!(env!("OUT_DIR"), "/rtcl_ext.tcl"));
                if let Err(e) = self.eval(RTCL_EXT_TCL) {
                    return Err(format!("rtcl_ext.tcl failed to load: {e}"));
                }
            }
        }
        Ok(())
    }

    /// 带标准库装载结果上抛的构造入口（ARCH-TODO F2）：宿主要「失败
    /// 即拒绝」语义时用这个；[`Self::new`] 保留并回落「仅内建、无
    /// 标准库」（错误记入 [`Self::stdlib_load_error`]）。
    /// Register all built-in ByteCodeUnit command modules (definitions only;
    /// loaded on demand through the runtime module registry).
    pub fn register_builtin_bytecode_modules(&mut self) {
        builtin_bytecode_modules::register_all(self);
    }

    pub fn try_new() -> Result<Self, String> {
        let mut interp = Self::new();
        if let Some(e) = interp.stdlib_load_error.take() {
            return Err(e);
        }
        Ok(interp)
    }

    /// 标准库装载失败的记录（F2 回落态）：正常启动恒 None；宿主可
    /// 查询后决定降级策略。
    pub fn stdlib_load_error(&self) -> Option<&str> {
        self.stdlib_load_error.as_deref()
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
            embedded_tcl_library_container, override_tree_shared, tcl_library_container,
            tcl_library_override, vendored_available, vendored_lookup,
        };
        // ① 库数据源：默认内嵌容器/索引（免整棵 845 键 BTreeMap 物化——
        //    仅按名直查 INDEX 取 boot 脚本；文件字节直接从容器静态切
        //    片零拷贝）。`RTCL_TCL_LIBRARY` 覆盖时用磁盘目录的进程级
        //    共享表（每目录 walk 一次）。
        let override_tbl: Option<std::rc::Rc<std::collections::BTreeMap<String, &'static [u8]>>> =
            match tcl_library_override() {
                Some(d) => {
                    let t = override_tree_shared(&d)?;
                    (!t.is_empty()).then_some(t)
                }
                None => None,
            };
        let deterministic_key = override_tbl.is_none();
        if deterministic_key && !vendored_available() {
            return Err(
                "tcl stdlib unavailable: vendor crates/rtcl-vm/tcl-stdlib (or set RTCL_TCL_LIBRARY)"
                    .to_string(),
            );
        }
        let lookup = |name: &str| -> Option<std::borrow::Cow<'static, [u8]>> {
            match &override_tbl {
                Some(t) => t.get(name).copied().map(std::borrow::Cow::Borrowed),
                None => vendored_lookup(name),
            }
        };
        // ②③ boot 脚本：默认走按名 AOT 字节码容器（自含源码）直接执行
        //    ——不读 tcl-stdlib 原始容器、不 hash 源码。覆盖库
        //    （RTCL_TCL_LIBRARY）或形状不符时回退读源码路径。
        const ZTCL_LIBRARY: &str = "//zipfs:/app/tcl_library";
        let aot_boot = |name: &str, interp: &mut Interp| {
            if deterministic_key {
                crate::interp::stdlib_aot::lookup_boot_named(name, interp)
            } else {
                None
            }
        };
        let boot_init = aot_boot("init.tcl", self);
        let boot_hist = aot_boot("history.tcl", self);
        let boot_zipfs = aot_boot("zipfs_procs.tcl", self);
        let init_buf = if boot_init.is_some() {
            None
        } else {
            Some(lookup("init.tcl").ok_or("vendored tcl stdlib missing init.tcl")?)
        };
        let init = init_buf
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|_| "vendored init.tcl is not UTF-8".to_string())?;
        let hist_buf = if boot_hist.is_some() {
            None
        } else {
            Some(lookup("history.tcl").ok_or("vendored tcl stdlib missing history.tcl")?)
        };
        let hist = hist_buf
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|_| "vendored history.tcl is not UTF-8".to_string())?;
        let zipfs_buf = if boot_zipfs.is_some() {
            None
        } else {
            lookup("zipfs_procs.tcl")
                .filter(|b| std::str::from_utf8(b).is_ok())
                .or_else(|| {
                    // The C-level ZipfsSetup always evaluates this embedded
                    // script; an override library directory (RTCL_TCL_LIBRARY)
                    // does not carry it on disk (it is a vendored materialisation
                    // of tclZipfs.c's findproc string).
                    vendored_lookup("zipfs_procs.tcl")
                })
        };
        let zipfs_procs = zipfs_buf
            .as_deref()
            .and_then(|b| std::str::from_utf8(b).ok());
        // ① zipfs 挂载：vendored 树打包成临时容器，挂载在 //zipfs:/app
        //    （tclsh 9.1 同布局：容器内含 tcl_library/...，根部条目是
        //    挂载点 //zipfs:/app）。
        let container = match &override_tbl {
            Some(t) => tcl_library_container(t, deterministic_key),
            None => embedded_tcl_library_container(),
        };
        if let Some((container_path, bytes)) = container {
            let mounted = match bytes {
                std::borrow::Cow::Borrowed(static_bytes) => self.zipfs.mount_archive_static(
                    static_bytes,
                    "//zipfs:/app",
                    &container_path,
                    None,
                    true,
                ),
                std::borrow::Cow::Owned(vec_bytes) => {
                    self.zipfs
                        .mount_archive(vec_bytes, "//zipfs:/app", &container_path, None, true)
                }
            };
            if let Err(e) = mounted {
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
        if let Some(code) = boot_init {
            self.eval_lib_unit(&code, "init.tcl")?;
        } else if let Some(src) = init {
            self.eval_lib_script(src, "init.tcl")?;
        }
        // ③ history.tcl：oracle stdin 语境同样 boot 载（`history add`
        //    自动装载）；-f 文件模式由 CLI 的 drop_stdin_history 摘除。
        if let Some(code) = boot_hist {
            self.eval_lib_unit(&code, "history.tcl")?;
        } else if let Some(src) = hist {
            self.eval_lib_script(src, "history.tcl")?;
        }
        // ③b zipfs_procs.tcl：tclZipfs.c findproc 内嵌串的 vendored
        //    物化（::tcl::zipfs::Find/find——oracle 在 ZipfsSetup 每
        //    interp eval 同文）。架构红线：脚本实现不得 Rust 重写，
        //    cmd_zipfs 的 find 臂委托到此。
        self.ensure_ns_path("::tcl::zipfs");
        if let Some(code) = boot_zipfs {
            self.eval_lib_unit(&code, "zipfs_procs.tcl")?;
        } else if let Some(zp) = zipfs_procs {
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

    /// 预编译 boot 单元的同语义装载（非 error 控制流完成码 = 正常）。
    #[cfg(feature = "tcl-stdlib")]
    fn eval_lib_unit(
        &mut self,
        code: &std::rc::Rc<rtcl_parser::ByteCode>,
        what: &str,
    ) -> Result<(), String> {
        match self.eval_precompiled_unit(code) {
            Ok(_) => Ok(()),
            Err(e) if !self.err_is_error(&e) => Ok(()),
            Err(e) => Err(format!("{what}: {e}")),
        }
    }

    /// Evaluate a trusted prelude/library script inside the boot-snapshot
    /// window: compiled bytecode is shared process-wide across interpreters
    /// (the Chez boot-file idea: parse/compile once, replay per world) while
    /// every side effect still lands on *this* interpreter.  Public entry for
    /// hosts (wasm world packages, native embeds) that install library
    /// scripts after construction.
    pub fn eval_prelude_script(&mut self, script: &str) -> crate::error::Result<Value> {
        let was_prelude = self.in_rt_prelude;
        self.in_rt_prelude = true;
        let r = self.eval(script);
        self.in_rt_prelude = was_prelude;
        r
    }

    /// 注入宿主控制台实现（wasm 宿主由此把 `puts` 的输出接到 JS 回调；
    /// 原生构建默认已是 [`crate::host::NativeConsole`]，无需调用）。
    pub fn set_console(&mut self, console: Box<dyn crate::host::HostConsole>) {
        self.host.console = Rc::from(console);
        self.host.console_override = true;
    }

    /// 注入宿主 HTTP 实现（native `net` feature 由 rtcl-cli 注入 reqwest
    /// 实现；wasm 宿主不经此路径——走 JS `__rtcl_http` 桥 + 事件回灌）。
    pub fn set_http(&mut self, http: Box<dyn crate::host::HostHttp>) {
        self.host.http = Rc::from(http);
    }

    /// Inject the network service instance at startup (or replace it).
    pub fn set_host_net(&mut self, net: Box<dyn crate::host::HostNet>) {
        self.host.net = Rc::from(net);
        #[cfg(all(feature = "std", feature = "net"))]
        self.channels.set_host_net(Rc::clone(&self.host.net));
    }

    /// 注入进程执行服务（宿主实现 `HostExec::spawn`；不注入 = exec 不可用）。
    pub fn set_exec(&mut self, exec: Box<dyn crate::host::HostExec>) {
        self.host.exec = Some(exec);
    }

    /// 只读访问进程执行服务（未注入 → `None`）。
    pub fn host_exec(&self) -> Option<&dyn crate::host::HostExec> {
        self.host.exec.as_deref()
    }

    /// 注入宿主文件 fd 源（exec 重定向/heredoc 的 fd 来源；数据面
    /// `file`/`open` 仍走 `set_host_fs`，两层不同构）。
    pub fn set_fd_fs(&mut self, fd_fs: Box<dyn crate::host::HostFdFs>) {
        self.host.fd_fs = Some(fd_fs);
    }

    /// 只读访问宿主文件 fd 源（未注入 → `None`）。
    pub fn fd_fs(&self) -> Option<&dyn crate::host::HostFdFs> {
        self.host.fd_fs.as_deref()
    }

    /// 注入宿主作业表（`exec &` / `job *`）。
    pub fn set_jobs(&mut self, jobs: Box<dyn crate::host::HostJobs>) {
        self.host.jobs = Some(jobs);
    }

    /// 只读访问宿主作业表（未注入 → `None`）。
    pub fn host_jobs(&self) -> Option<&dyn crate::host::HostJobs> {
        self.host.jobs.as_deref()
    }

    /// 只读访问宿主 HTTP 服务。桥命令用：`request` 返回独立拥有的响应体，
    /// 借用不跨越逐块读取循环，读取期间可 re-entrant `eval` 回调。
    pub fn host_http(&self) -> &dyn crate::host::HostHttp {
        &*self.host.http
    }

    /// 注入宿主时钟实现（wasm 宿主由此给 `after`/`vwait`/`time` 接上
    /// JS 时钟；原生构建默认已是 [`crate::host::NativeClock`]，无需调用）。
    #[cfg(feature = "std")]
    pub fn set_clock(&mut self, clock: Box<dyn crate::host::HostClock>) {
        self.host.clock = Rc::from(clock);
    }

    /// Give a freshly built child interpreter what it starts with from
    /// its parent: the host services (the console, the clock) and the
    /// limits.  A child used to get the native ones — on a host that has
    /// no native clock (wasm) every `after`/`vwait`/`time` in it trapped
    /// and took the instance with it; with a host console its `puts`
    /// went nowhere — and no step budget, so `interp eval child {while
    /// {1} {}}` ran past the budget the host had armed.
    #[allow(clippy::needless_pass_by_ref_mut)]
    pub fn inherit_from(&mut self, parent: &Interp) {
        self.zipfs = parent.zipfs.snapshot();
        self.zip_cwd = parent.zip_cwd.clone();
        self.host.console = Rc::clone(&parent.host.console);
        self.host.console_override = parent.host.console_override;
        self.host.http = Rc::clone(&parent.host.http);
        self.host.net = Rc::clone(&parent.host.net);
        #[cfg(all(feature = "std", feature = "net"))]
        self.channels.set_host_net(Rc::clone(&parent.host.net));
        #[cfg(feature = "std")]
        {
            self.host.clock = Rc::clone(&parent.host.clock);
            self.host.host_fs = Rc::clone(&parent.host.host_fs);
        }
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
    pub fn set_max_steps(&mut self, max: Option<u64>) {
        self.limits.steps.set(0);
        self.limits.max_steps = max;
        // Children keep independent step counters; propagate only the bound.
        for child in self.sub.child_interps.values_mut().flatten() {
            child.limits.max_steps = max;
        }
    }

    /// 当前步数预算（None = 不限）。
    pub fn max_steps(&self) -> Option<u64> {
        self.limits.max_steps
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
        for child in self.sub.child_interps.values_mut().flatten() {
            child.limits.gauge_budget = bytes;
        }
    }

    pub fn set_max_call_depth(&mut self, max: usize) {
        self.limits.max_call_depth = max.max(1);
        // Children never get to recurse deeper than their parent.
        for child in self.sub.child_interps.values_mut().flatten() {
            child.limits.max_call_depth = self.limits.max_call_depth;
        }
    }

    /// 当前递归/嵌套上限。
    pub fn max_call_depth(&self) -> usize {
        self.limits.max_call_depth
    }

    /// Enable/disable the opt-in raw-string syntax (`"""..."""` /
    /// `"#""...""#"`).  Default false.  Clears this interpreter's parse /
    /// bytecode caches and propagates to existing child interpreters.
    pub fn set_raw_strings(&mut self, enabled: bool) {
        self.raw_strings = enabled;
        self.clear_raw_mode_caches();
        for child in self.sub.child_interps.values_mut().flatten() {
            child.set_raw_strings(enabled);
        }
    }

    /// Current raw-string parser mode.
    pub fn raw_strings(&self) -> bool {
        self.raw_strings
    }

    fn clear_raw_mode_caches(&mut self) {
        self.clear_compile_caches();
        self.cc.lambda_code_cache.clear();
        self.cc.lambda_def_cache.clear();
        self.cc.lambda_code_cache_bytes = 0;
        self.cc.body_memo.clear();
        self.cc.stale_recompiles.clear();
        self.cc.expr_check_cache.clear();
        self.cc.expr_check_cache_bytes = 0;
    }

    #[inline]
    pub fn parse_options(&self) -> rtcl_parser::ParseOptions {
        rtcl_parser::ParseOptions {
            raw_strings: self.raw_strings,
        }
    }

    #[inline]
    pub fn is_complete_script(&self, script: &str) -> bool {
        rtcl_parser::is_complete_with_options(script, self.parse_options())
    }

    /// 进入一层脚本重入（见 [`Interp::nest_depth`]）。每个
    /// `enter_nested` 与同一路径上的 `leave_nested` 成对——中间的调用
    /// 以 `Result` 返回（含 Suspend/exit flow），计数随栈展开恢复。
    pub fn enter_nested(&mut self) -> std::result::Result<(), crate::error::Error> {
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

    /// 离开一层脚本重入。
    pub fn leave_nested(&mut self) {
        self.limits.nest_depth = self.limits.nest_depth.saturating_sub(1);
    }

    /// Enter one command-invocation level (tclsh TclNREvalObjv's
    /// `numLevels++`; TclInterpReady's check turns it into the recursion
    /// error).  Compiled-inline ops do not pass here — the compiler
    /// shape decides, as in tclsh.
    pub fn enter_command_level(&mut self) -> std::result::Result<(), crate::error::Error> {
        if !self.limits.no_limit_dbg && self.num_levels >= self.limits.max_call_depth {
            return Err(crate::error::Error::recursion_limit());
        }
        self.num_levels += 1;
        Ok(())
    }

    pub fn leave_command_level(&mut self) {
        self.num_levels = self.num_levels.saturating_sub(1);
    }

    /// A core `catch` in a shape tclsh's compiler inlines (no
    /// `numLevels`).  The name must still resolve to the core builtin at
    /// global level (a proc/ensemble of that name shadows it, and
    /// tclsh's compileProc decision follows resolution).
    pub fn inline_catch_dispatch(&self, args: &[Value]) -> bool {
        if self.current_namespace != self.ns_root {
            return false;
        }
        let name = args.first().map(|v| v.as_str()).unwrap_or("");
        if name != "catch" && name != "::catch" {
            return false;
        }
        if self.cmd.proc_contains("catch") || self.cmd.ensemble_get("catch").is_some() {
            return false;
        }
        let Some(f) = self.cmd.builtin_get("catch") else {
            return false;
        };
        std::ptr::fn_addr_eq(
            f,
            crate::interp::commands::control::cmd_catch as crate::command::CommandFunc,
        ) && crate::interp::commands::control::catch_inlines(args, !self.frames.is_empty())
    }

    /// The try twin of [`Self::inline_catch_dispatch`]: a compiled
    /// `try body ...` shape adds no runtime command level (tclsh emits
    /// inline exception range opcodes; TclCompileTryCmd).
    pub fn inline_try_dispatch(&self, args: &[Value]) -> bool {
        if self.current_namespace != self.ns_root {
            return false;
        }
        let name = args.first().map(|v| v.as_str()).unwrap_or("");
        if name != "try" && name != "::try" {
            return false;
        }
        if !self.word_is_plain_literal(0, name) {
            return false;
        }
        if self.cmd.proc_contains("try") || self.cmd.ensemble_get("try").is_some() {
            return false;
        }
        let Some(f) = self.cmd.builtin_get("try") else {
            return false;
        };
        std::ptr::fn_addr_eq(
            f,
            crate::interp::commands::control::cmd_try as crate::command::CommandFunc,
        ) && crate::interp::commands::control::try_inlines(args)
    }

    /// Level-skip verdict for a resolved builtin dispatch (`catch` / `try`
    /// inline shapes do not occupy a Tcl `numLevels` slot).
    pub fn inline_builtin_level_skip(
        &self,
        f: crate::command::CommandFunc,
        args: &[Value],
    ) -> bool {
        if self.current_namespace != self.ns_root {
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
    pub fn stack_guard(&self) -> std::result::Result<(), crate::error::Error> {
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

    pub fn tier1_epoch(&self) -> u64 {
        self.tier1_epoch
    }

    /// Coarse world invalidation (module hot replacement / world epoch bump):
    /// bump the Tier1 fold epoch so every compiled unit stamped with the old
    /// epoch recompiles on its next entry and JIT epoch guards see the move.
    /// Returns the new epoch.
    ///
    /// This is the host-facing counterpart of the internal `Sweep`
    /// invalidation reason: it deliberately does not touch command-table
    /// generation (no command was renamed/deleted — the stable module proxy
    /// keeps the same Tcl name while its backing generation changes).
    pub fn bump_epoch(&mut self) -> u64 {
        self.invalidate(InvalidationReason::Sweep);
        self.tier1_epoch
    }

    /// 执行 trace 是否在册（只读）。与 [`Self::tier1_epoch`] 同族的
    /// 嵌入式宿主/JIT 失效检查读取点：执行 trace 只在分派/树走查面
    /// 触发，任何在册 trace 都使「折叠 op 世界」（字节码 VM/JIT 的
    /// 内联 set/incr/lappend…）不可观察——与内部 `bytecode_applicable`
    /// 的首个门同口径。JIT 顶层驱动在单元入口以此回退解释器
    /// （M3：trace 先于单元注册的嵌入式窗口，h2/h5 探针面）。
    pub fn has_exec_traces(&self) -> bool {
        !self.debug.exec_traces.is_empty()
    }

    /// JIT/嵌入式执行器的错误帧写入口（case-b：宿主原语错误不在嵌套
    /// eval 内发生，帧须由外部执行器按 vm_exec exec_inner 的形状补进
    /// 本累积器——proc 语境的 (procedure …) 边界帧依赖它）。与内部
    /// err_harness_frame/err_exit_frame/pending_top/err_line 同实现，
    /// 语义以 judge 差分为准。
    pub fn jit_err_harness_frame(&mut self, msg: &str, text: &str, line: usize) {
        self.err_harness_frame(msg, text, line);
    }

    /// 同上：`(tag line N)` 构造出口帧。
    pub fn jit_err_exit_frame(&mut self, tag: &str) {
        self.err_exit_frame(tag);
    }

    /// 同上：词括号 defer（pending 帧 + 行号——行号随帧走，defer 时
    /// 不动 err_line：构造出口帧读的是最内层日志命令的行，tclsh 的
    /// errorLine 只在日志事件处更新）。
    pub fn jit_err_set_pending(&mut self, text: &str, line: usize) {
        self.error_state
            .set_pending_top(Some((text.to_string(), line, None)));
        self.error_state.set_err_pending_unit_frame(true);
    }

    /// Intern a symbol into the interpreter's contiguous `StringArena` (4B `SymId`, freed on Drop).
    #[inline]
    pub fn sym_intern(&mut self, s: &str) -> perf_guard::SymId {
        self.syms.intern(s)
    }

    #[inline]
    pub fn sym_intern_shared(&self, s: &str) -> perf_guard::SymId {
        self.syms.intern(s)
    }

    /// Resolve a `SymId` to an owned UTF-8 string in O(1) (plus one allocation).
    #[inline]
    pub fn sym_str(&self, id: perf_guard::SymId) -> String {
        self.syms.get_owned(id)
    }

    #[inline]
    pub fn sym_lookup(&self, s: &str) -> Option<perf_guard::SymId> {
        self.syms.lookup(s)
    }

    #[inline]
    pub fn sym_eq(&self, id: perf_guard::SymId, s: &str) -> bool {
        self.syms.eq(id, s)
    }

    #[inline]
    pub fn sym_starts_with(&self, id: perf_guard::SymId, prefix: &str) -> bool {
        self.syms.starts_with(id, prefix)
    }

    /// Pass the string for `id` alongside `&mut self` without heap allocation
    /// for symbols <= 64 bytes (stack copy in L1).
    ///
    /// The copy (rather than borrowing the arena) releases the `syms`
    /// `RefCell` borrow before `f` runs `&mut self` — proc dispatch and
    /// ensemble forwarding used to allocate a fresh `String` per call here.
    #[inline]
    pub fn with_sym_str<R>(
        &mut self,
        id: perf_guard::SymId,
        f: impl FnOnce(&mut Self, &str) -> R,
    ) -> R {
        let mut stack = [0u8; 64];
        let mut heap: Option<String> = None;
        let len = self.syms.with_pages(|syms| {
            let s = syms.get(id);
            if s.len() <= stack.len() {
                stack[..s.len()].copy_from_slice(s.as_bytes());
                s.len()
            } else {
                heap = Some(s.to_string());
                heap.as_ref().map_or(0, String::len)
            }
        });
        if let Some(s) = heap.as_deref() {
            f(self, s)
        } else {
            // SAFETY: the bytes were copied from a `&str` (valid UTF-8).
            let s = unsafe { std::str::from_utf8_unchecked(&stack[..len]) };
            f(self, s)
        }
    }

    /// 同上：行号直设（exit_frame 前置读取的口径）。
    pub fn jit_err_set_line(&mut self, line: usize) {
        self.error_state.set_err_line(line);
    }

    /// 同上：当前行号（体帧的 body-relative 行计算——vm unwind_subs
    /// 的 n = err_line - (体首行 - 1) 同口径）。
    pub fn jit_err_line(&self) -> usize {
        self.error_state.err_line()
    }

    /// 同上：defer 帧清除（err_harness_frame 的 superseded 规则暴露给
    /// JIT 驱动——本层 harness 已 append 时，Sub defer 的外围命令帧
    /// 被顶替）。
    pub fn jit_err_clear_pending(&mut self) {
        self.error_state.clear_pending_top();
        self.error_state.set_err_pending_unit_frame(false);
        self.error_state.clear_pending_chain();
    }

    /// 同上：defer 帧在位查询——顶层 D-11 解码（decode_toplevel_flow）
    /// 的「外层胜」纪律：宿主分派路径的 defer 已种帧时，JIT 驱动不得
    /// 以自己的 cur_site 快照顶替（i2：`if 1 {return -code break}` 的
    /// 外围 if 帧由嵌套 eval 的 unwind_subs 种）。
    pub fn jit_err_has_pending(&self) -> bool {
        self.error_state.pending_top_is_some()
    }

    /// 同上：文件执行语境查询（unwind_subs 的体帧分支开关——rtcl-cli
    /// run_file 经 arm_file_script 武装；JIT 驱动同口径）。
    pub fn jit_err_in_file_script(&self) -> bool {
        self.in_file_script
    }

    /// 同上：文件语境直设。JIT 顶层单元不经 eval_impl（arm 的消费点
    /// 在那里）——wasm 单元须与「rtcl-cli 消费 arm 后的顶层单元」同
    /// 状态起步（宿主分派的嵌套 eval 各自 save/false/restore，不受
    /// 影响）。
    pub fn jit_err_set_file_script(&mut self, v: bool) {
        self.in_file_script = v;
    }

    /// 同上：无行号出口帧（vm 的 `("for" loop-end command)` 钉形）。
    pub fn jit_err_exit_frame_raw(&mut self, text: &str) {
        self.err_exit_frame_raw(text);
    }

    /// 同上：errorInfo 累积器在位查询（体帧 append 的 vm 语义 =
    /// `if let Some(info)`——累积器为空时跳过，不造首帧）。
    pub fn jit_err_has_info(&self) -> bool {
        self.error_state.info_is_some()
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
    pub fn charge_step(&mut self) -> crate::error::Result<()> {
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

    /// Command-table insert hook: append the key to the iteration log.
    /// 注册漏斗（ARCH-TODO §5 step-2 / B1-a；X4 合并后 = 单 entries
    /// 表）：键新入命令表（facet insert 返回 None = 新键）后调——统一
    /// 表的每命名空间序表记序：尾名摘链 + 桶头重插（在席保位 / 删后
    /// 重建换位 / 跨 facet 重注册换位——Tcl 哈希力学，tclsh 注册序
    /// 同构）。枚举面（info commands/procs）直接走序表
    /// ——账本 + 重放已退役（本函数原 command_order push/重建护栏
    /// 随表序落地删除；churn 内存面由序表的槽位回收承载——活键为界）。
    pub fn note_new_command(&mut self, key: &str) {
        self.cmd.note_insert(key);
        self.runtime_modules.note_command(key);
    }

    /// 命令元数据/类别冷表（SymId 键，与 interner 去重）访问器。
    pub fn cmd_meta_insert(&mut self, key: &str, meta: CommandMeta) -> Option<CommandMeta> {
        let id = self.sym_intern(key);
        self.command_meta.insert(id, meta)
    }
    pub fn cmd_meta_get(&self, key: &str) -> Option<&CommandMeta> {
        let id = self.sym_lookup(key)?;
        self.command_meta.get(id)
    }
    pub fn cmd_meta_get_mut(&mut self, key: &str) -> Option<&mut CommandMeta> {
        let id = self.sym_lookup(key)?;
        self.command_meta.get_mut(id)
    }
    pub fn cmd_meta_remove(&mut self, key: &str) -> Option<CommandMeta> {
        let id = self.sym_lookup(key)?;
        self.command_meta.remove(id)
    }
    pub fn cmd_category_insert(
        &mut self,
        key: &str,
        cat: CommandCategory,
    ) -> Option<CommandCategory> {
        let id = self.sym_intern(key);
        self.command_categories.insert(id, cat)
    }
    pub fn cmd_category_get(&self, key: &str) -> Option<CommandCategory> {
        let id = self.sym_lookup(key)?;
        self.command_categories.get(id).copied()
    }
    pub fn cmd_category_remove(&mut self, key: &str) -> Option<CommandCategory> {
        let id = self.sym_lookup(key)?;
        self.command_categories.remove(id)
    }

    /// `interp limit` 检查门（oracle Tcl_LimitReady 律）：active 时
    /// ticker 自增一次，任一 limit 的 granularity 到期即真。两 limit
    /// 共享 ticker。
    pub fn resource_limits_ready(&mut self) -> bool {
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
    pub fn resource_limit_check(&mut self) -> crate::error::Result<()> {
        if self.resource_limits.active == 0 {
            return Ok(());
        }
        // 命令数 limit
        if self.resource_limits.active & 1 != 0 {
            let t = self.resource_limits.ticker;
            let due = self.resource_limits.cmd_granularity == 1
                || t % self.resource_limits.cmd_granularity == 0;
            let over = due
                && self
                    .resource_limits
                    .cmd_value
                    .is_some_and(|v| v < self.cmd_count);
            if over {
                self.resource_limits.exceeded |= 1;
                crate::interp::commands::interp_cmd::run_limit_handlers(self, 1);
                // The callback can re-enter this interpreter through its
                // parent path, so reload post-callback state explicitly.
                let cmd_value = unsafe {
                    std::ptr::read_volatile(std::ptr::addr_of!(self.resource_limits.cmd_value))
                };
                let fixed = cmd_value.is_some_and(|v| v >= self.cmd_count);
                let exceeded = unsafe {
                    std::ptr::read_volatile(std::ptr::addr_of!(self.resource_limits.exceeded))
                };
                if fixed {
                    self.resource_limits.exceeded &= !1;
                } else if exceeded & 1 != 0 {
                    // oracle：回调若移除/重置 limit（Tcl_LimitSetCommands
                    // 会清 exceeded 位），else if 不成立 → 不报错
                    // （interp-34.5/34.6）。
                    crate::interp::commands::list::set_error_code(
                        self,
                        crate::interp::error_code::TCL_LIMIT_COMMANDS,
                    );
                    return Err(crate::error::Error::runtime(
                        "command count limit exceeded",
                        crate::error::ErrorCode::Generic,
                    ));
                }
            }
        }
        // 墙钟 limit
        if self.resource_limits.active & 2 != 0 {
            let t = self.resource_limits.ticker;
            let due = self.resource_limits.time_granularity == 1
                || t % self.resource_limits.time_granularity == 0;
            let now = crate::interp::commands::interp_cmd::now_epoch_ms();
            let over = due && self.resource_limits.time_moment_ms <= now;
            if over {
                self.resource_limits.exceeded |= 2;
                crate::interp::commands::interp_cmd::run_limit_handlers(self, 2);
                let moment = unsafe {
                    std::ptr::read_volatile(std::ptr::addr_of!(self.resource_limits.time_moment_ms))
                };
                let exceeded = unsafe {
                    std::ptr::read_volatile(std::ptr::addr_of!(self.resource_limits.exceeded))
                };
                if moment >= now {
                    self.resource_limits.exceeded &= !2;
                } else if exceeded & 2 != 0 {
                    crate::interp::commands::list::set_error_code(
                        self,
                        crate::interp::error_code::TCL_LIMIT_TIME,
                    );
                    return Err(crate::error::Error::runtime(
                        "time limit exceeded",
                        crate::error::ErrorCode::Generic,
                    ));
                }
            }
        }
        Ok(())
    }

    /// 直查（oracle tclTimer/tclEvent 的 `granularityTicker = 0` +
    /// Tcl_LimitCheck 律）：vwait/阻塞 after 的到点轮先清 ticker 再查
    /// ——内部 granularity 门（t % g == 0）零档即真。
    pub fn resource_limit_check_direct(&mut self) -> crate::error::Result<()> {
        if self.resource_limits.active != 0 {
            self.resource_limits.ticker = 0;
        }
        self.resource_limit_check()
    }

    /// 粘滞超位读（oracle Tcl_LimitExceeded——vwait 事件环判它）。
    pub fn resource_limits_exceeded(&self) -> bool {
        self.resource_limits.exceeded != 0
    }

    /// 注销漏斗：键出命令表（facet remove / retain / cmd_take）后调
    /// ——键全死（:: 双形同律）才从统一表序摘链（影子残留保位）。命令面的每个删除路径都要过这里，
    /// 序表才无墓碑（§5 step-2 的枚举权威面）。
    pub fn note_delete_command(&mut self, key: &str) {
        self.cmd.note_delete(key);
    }

    /// 注入文件系统数据面服务（wasm 宿主由此把 open/file/source 的
    /// 数据面接到 JS——内存 fs / OPFS worker）。默认 NativeFs。
    #[cfg(feature = "std")]
    pub fn set_host_fs(&mut self, fs: Box<dyn crate::host::HostFs>) {
        self.host.host_fs = Rc::from(fs);
    }

    /// Share an already-constructed VFS instance (e.g. host embeds one VFS
    /// across multiple interpreters/worlds).  Must be set before boot when
    /// construction-time boot IO should see it (see
    /// [`Self::new_with_options`] for construction-time injection).
    pub fn set_host_vfs(&mut self, fs: Rc<dyn crate::host::HostFs>) {
        self.host.host_fs = fs;
    }

    /// Access the VFS instance attached to this interpreter.
    #[cfg(feature = "std")]
    pub fn host_vfs(&self) -> Rc<dyn crate::host::HostFs> {
        Rc::clone(&self.host.host_fs)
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

    /// True iff `qualified` is an existing namespace — either materialised
    /// in `self.ns.namespaces` or a live lazy OO object namespace (`::oo::ObjN`).
    /// Current incarnation epoch of a namespace name (0 if never deleted).
    pub fn ns_epoch_of(&self, qualified: &str) -> u64 {
        self.ns.ns_epochs.get(qualified).copied().unwrap_or(0)
    }

    /// Mark a namespace incarnation deleted (`namespace delete`).
    pub fn bump_ns_epoch(&mut self, qualified: &str) {
        let e = self.ns.ns_epochs.entry(qualified.to_string()).or_insert(0);
        *e = e.wrapping_add(1);
    }

    /// Record the epoch for a newly opened namespace-eval/define scope.
    pub fn record_ns_frame_epoch(&mut self, qualified: &str, fid: u64) {
        let e = self.ns_epoch_of(qualified);
        self.ns.ns_frame_epochs.insert(fid, e);
    }

    /// Whether any live execution frame or namespace-eval scope still
    /// refers to `qualified` (Tcl namespace activationCount > 0).
    pub fn ns_has_active_scope(&self, qualified: &str) -> bool {
        for f in &self.frames {
            if let Some(id) = f.ns {
                if self.sym_eq(id, qualified) {
                    return true;
                }
            }
        }
        self.ns_frames().iter().any(|f| f.namespace == qualified)
    }

    /// TIP #280 CmdFrame 栈视图（统一页表 Stack 页）。
    #[inline]
    pub fn cmd_frames(&self) -> &[tip280::CmdFrame] {
        let Some(page) = self.cmd_frames_page else {
            return &[];
        };
        self.pages
            .typed_by_id::<Vec<tip280::CmdFrame>>(page)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    #[inline]
    pub fn cmd_frame_count(&self) -> usize {
        self.cmd_frames().len()
    }

    #[inline]
    pub fn cmd_frame_top(&self) -> Option<&tip280::CmdFrame> {
        self.cmd_frames().last()
    }

    #[inline]
    pub fn cmd_frame_get(&self, idx: usize) -> Option<&tip280::CmdFrame> {
        self.cmd_frames().get(idx)
    }

    #[inline]
    pub fn cmd_frames_is_empty(&self) -> bool {
        self.cmd_frames().is_empty()
    }

    #[inline]
    pub(crate) fn ensure_cmd_frames_page(&mut self) -> page_table::PageId {
        if let Some(page) = self.cmd_frames_page {
            return page;
        }
        let page = self
            .pages
            .alloc_typed_page_id(page_table::PageKind::Stack, Vec::<tip280::CmdFrame>::new());
        self.cmd_frames_page = Some(page);
        page
    }

    pub fn cmd_frames_push(&mut self, frame: tip280::CmdFrame) {
        let page = self.ensure_cmd_frames_page();
        if let Some(frames) = self.pages.typed_mut_by_id::<Vec<tip280::CmdFrame>>(page) {
            frames.push(frame);
        }
    }

    pub fn cmd_frames_push_many(&mut self, frames_in: Vec<tip280::CmdFrame>) {
        if frames_in.is_empty() {
            return;
        }
        let page = self.ensure_cmd_frames_page();
        if let Some(frames) = self.pages.typed_mut_by_id::<Vec<tip280::CmdFrame>>(page) {
            frames.extend(frames_in);
        }
    }

    pub fn cmd_frame_pop(&mut self) -> Option<tip280::CmdFrame> {
        let page = self.cmd_frames_page?;
        self.pages
            .typed_mut_by_id::<Vec<tip280::CmdFrame>>(page)?
            .pop()
    }

    pub fn cmd_frame_top_mut(&mut self) -> Option<&mut tip280::CmdFrame> {
        let page = self.cmd_frames_page?;
        self.pages
            .typed_mut_by_id::<Vec<tip280::CmdFrame>>(page)?
            .last_mut()
    }

    pub fn cmd_frames_take(&mut self) -> Vec<tip280::CmdFrame> {
        let Some(page) = self.cmd_frames_page else {
            return Vec::new();
        };
        self.pages
            .typed_mut_by_id::<Vec<tip280::CmdFrame>>(page)
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn cmd_frames_restore(&mut self, frames: Vec<tip280::CmdFrame>) {
        if frames.is_empty() {
            if let Some(page) = self.cmd_frames_page {
                if let Some(slot) = self.pages.typed_mut_by_id::<Vec<tip280::CmdFrame>>(page) {
                    *slot = frames;
                }
            }
            return;
        }
        let page = self.ensure_cmd_frames_page();
        if let Some(slot) = self.pages.typed_mut_by_id::<Vec<tip280::CmdFrame>>(page) {
            *slot = frames;
        }
    }

    pub fn cmd_frames_drain_above(&mut self, base: usize) -> Vec<tip280::CmdFrame> {
        let Some(page) = self.cmd_frames_page else {
            return Vec::new();
        };
        let Some(frames) = self.pages.typed_mut_by_id::<Vec<tip280::CmdFrame>>(page) else {
            return Vec::new();
        };
        let keep = base.min(frames.len());
        frames.drain(keep..).collect()
    }

    /// 当前活动的 namespace eval / define-body 帧栈视图（统一页表 Stack 页）。
    #[inline]
    pub fn ns_frames(&self) -> &[components::NsEvalFrame] {
        let Some(page) = self.ns.ns_frames_page else {
            return &[];
        };
        self.pages
            .typed_by_id::<Vec<components::NsEvalFrame>>(page)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    #[inline]
    pub fn ns_frame_count(&self) -> usize {
        self.ns_frames().len()
    }

    #[inline]
    pub fn ns_last_frame(&self) -> Option<&components::NsEvalFrame> {
        self.ns_frames().last()
    }

    fn ensure_ns_frames_page(&mut self) -> page_table::PageId {
        if let Some(page) = self.ns.ns_frames_page {
            return page;
        }
        let page = self.pages.alloc_typed_page_id(
            page_table::PageKind::Stack,
            Vec::<components::NsEvalFrame>::new(),
        );
        self.ns.ns_frames_page = Some(page);
        page
    }

    pub fn ns_push_frame(
        &mut self,
        namespace: String,
        frame_id: u64,
        level0: String,
        call_text: String,
    ) {
        let page = self.ensure_ns_frames_page();
        if let Some(frames) = self
            .pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)
        {
            frames.push(components::NsEvalFrame {
                namespace,
                frame_id,
                level0,
                call_text,
            });
        }
    }

    pub fn ns_pop_frame(&mut self) -> Option<components::NsEvalFrame> {
        let page = self.ns.ns_frames_page?;
        self.pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)?
            .pop()
    }

    pub fn ns_take_frames(&mut self) -> Vec<components::NsEvalFrame> {
        let Some(page) = self.ns.ns_frames_page else {
            return Vec::new();
        };
        self.pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn ns_restore_frames(&mut self, frames: Vec<components::NsEvalFrame>) {
        if frames.is_empty() {
            if let Some(page) = self.ns.ns_frames_page {
                if let Some(slot) = self
                    .pages
                    .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)
                {
                    *slot = frames;
                }
            }
            return;
        }
        let page = self.ensure_ns_frames_page();
        if let Some(slot) = self
            .pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)
        {
            *slot = frames;
        }
    }

    pub fn ns_split_off_frames(&mut self, keep: usize) -> Vec<components::NsEvalFrame> {
        if self.ns_frame_count() <= keep {
            return Vec::new();
        }
        let page = self.ensure_ns_frames_page();
        self.pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)
            .map(|frames| frames.split_off(keep))
            .unwrap_or_default()
    }

    pub fn ns_extend_frames(&mut self, frames: Vec<components::NsEvalFrame>) {
        if frames.is_empty() {
            return;
        }
        let page = self.ensure_ns_frames_page();
        if let Some(slot) = self
            .pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)
        {
            slot.extend(frames);
        }
    }

    #[inline]
    pub fn ns_frame_namespace(&self, idx: usize) -> Option<String> {
        self.ns_frames().get(idx).map(|f| f.namespace.clone())
    }

    pub fn ns_replace_frame_namespace(&mut self, idx: usize, namespace: String) -> Option<String> {
        let page = self.ns.ns_frames_page?;
        let frames = self
            .pages
            .typed_mut_by_id::<Vec<components::NsEvalFrame>>(page)?;
        let frame = frames.get_mut(idx)?;
        Some(std::mem::replace(&mut frame.namespace, namespace))
    }

    /// Run deferred namespace teardowns whose last active scope exited.
    pub fn finish_deferred_ns_deletes(&mut self) {
        if self.ns.ns_deferred_delete.is_empty() || self.ns.ns_delete_busy {
            return;
        }
        let pending = std::mem::take(&mut self.ns.ns_deferred_delete);
        let mut leftover: Vec<String> = Vec::new();
        for ns in pending {
            if !self.ns.namespaces.contains_key(&ns) {
                self.ns.ns_deferred_inside.remove(&ns);
                continue;
            }
            if self.ns_has_active_scope(&ns) {
                leftover.push(ns);
                continue;
            }
            if !self.ns.ns_dying.contains(&ns) {
                self.ns.ns_deferred_inside.remove(&ns);
                continue; // recreated/resurrected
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
    pub fn current_ns_dying(&self) -> bool {
        let top_frame_ns_depth = self.frames.last().map(|f| f.ns_depth).unwrap_or(0);
        if self.ns_frame_count() > top_frame_ns_depth {
            if let Some(frame) = self.ns_last_frame() {
                let recorded = self
                    .ns
                    .ns_frame_epochs
                    .get(&frame.frame_id)
                    .copied()
                    .unwrap_or(0);
                return recorded != self.ns_epoch_of(&frame.namespace);
            }
        }
        if let Some(frame) = self.frames.last() {
            if let Some(ns_id) = frame.ns {
                let name = self.sym_str(ns_id);
                return frame.ns_epoch != self.ns_epoch_of(&name);
            }
        }
        self.ns_epoch_of("::") != 0
    }

    #[inline]
    pub fn ns_exists(&self, qualified: &str) -> bool {
        self.ns.namespaces.contains_key(qualified)
            || extensions::namespace_virtual(self, qualified)
            || extensions::namespace_alias_parent(self, qualified)
    }

    /// Materialise a lazy OO object namespace into `self.ns.namespaces` and
    /// `self.ns.ns_order` on first mutation/eval/variable/delete.
    #[inline]
    pub fn ensure_ns_materialized(&mut self, qualified: &str) {
        if !self.ns.namespaces.contains_key(qualified) {
            if extensions::namespace_virtual(self, qualified) {
                self.ns
                    .namespaces
                    .insert(qualified.to_string(), Default::default());
                self.ns.ns_order.push(qualified.to_string());
            } else if extensions::namespace_alias_parent(self, qualified) {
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
    pub fn ensure_ns_path(&mut self, qualified: &str) {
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
            }
        }
    }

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
    fn init_special_vars(&mut self) {
        // --- 启动数组容器先行（D1 步骤 3）：元素表 = 宿主 Var 的子表
        // ——元素写入前宿主必须已是数组（标记建无值 Var + 子表；基键
        // 的值随后照旧落表——插入序红线不动：无值标记被下方基键
        // global_insert 按「占位上值 = 新建序位」搬到落表位）。
        self.global_mark_array("tcl_platform", Some(0));
        #[cfg(feature = "env")]
        self.global_mark_array("env", Some(0));
        #[cfg(not(feature = "env"))]
        self.global_mark_array("env", None);

        // --- $env array (mirror OS environment; environ order) ---
        // `vars_os`: `std::env::vars()` panics on a variable that is not
        // valid Unicode, which made `Interp::new()` abort the host (one
        // stray RTCL_BAD=\xff\xfe in the environment was enough); tclsh
        // passes the bytes through. Lossy here (the string is Tcl text).
        #[cfg(feature = "env")]
        let mut env_elems = 0usize;
        #[cfg(feature = "env")]
        for (key, val) in std::env::vars_os() {
            // X13/sweep（oracle 差分不变式 2026-12-09）：RTCL_* 实现
            // 旋钮不入脚本可见的 $env 面（misc.rs is_impl_knob 同一
            // 规则的数组侧——oracle 无此族，differential sweep 的
            // tree 臂由此差分干净）。
            if key.to_string_lossy().starts_with("RTCL_") {
                continue;
            }
            // perf-lint:expect(PERF012, reason = "once-per-env-key name construction")
            let full = format!("env({})", key.to_string_lossy());
            self.global_insert(full, Value::from_str(&val.to_string_lossy()));
            env_elems += 1;
        }

        // --- $tcl_platform array (element order replays to tclsh's) ---
        self.global_insert(
            "tcl_platform(byteOrder)".to_string(),
            Value::from_str(if cfg!(target_endian = "little") {
                "littleEndian"
            } else {
                "bigEndian"
            }),
        );
        self.global_insert(
            "tcl_platform(pointerSize)".to_string(),
            Value::from_int(std::mem::size_of::<*const ()>() as i64),
        );
        // osVersion：oracle = `uname -r` 形（Linux /proc 单读，启动一
        // 次；无探针钉空值——2026-12-04 stdlib91 对拍）。
        #[cfg(all(feature = "std", target_os = "linux"))]
        let os_version: String = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        #[cfg(not(all(feature = "std", target_os = "linux")))]
        let os_version: String = String::new();
        self.global_insert(
            "tcl_platform(osVersion)".to_string(),
            Value::from_str(&os_version),
        );
        self.global_insert(
            "tcl_platform(platform)".to_string(),
            Value::from_str(if cfg!(unix) {
                "unix"
            } else if cfg!(windows) {
                "windows"
            } else {
                "unknown"
            }),
        );
        self.global_insert(
            "tcl_platform(machine)".to_string(),
            Value::from_str(std::env::consts::ARCH),
        );
        // threaded：9.1 boot 面无此元素（8.6 有；2026-12-04 对拍 parray
        // tcl_platform——9 个元素）。pkgconfig 的 threaded 键不受影响。
        // engine：oracle 面为 "Tcl"（同批对拍）。无探针钉旧值。
        self.global_insert("tcl_platform(engine)".to_string(), Value::from_str("Tcl"));
        // os：oracle = `uname -s` 形（Linux/Darwin/Windows 首字母大写）。
        self.global_insert(
            "tcl_platform(os)".to_string(),
            Value::from_str(if cfg!(target_os = "linux") {
                "Linux"
            } else if cfg!(target_os = "macos") {
                "Darwin"
            } else {
                std::env::consts::OS
            }),
        );
        self.global_insert(
            "tcl_platform(pathSeparator)".to_string(),
            Value::from_str(":"),
        );
        self.global_insert(
            "tcl_platform(wordSize)".to_string(),
            Value::from_int(std::mem::size_of::<usize>() as i64),
        );
        #[cfg(feature = "std")]
        self.global_insert(
            "tcl_platform(user)".to_string(),
            Value::from_str(&std::env::var("USER").unwrap_or_default()),
        );
        // D1 步骤 1/3：两个启动数组的位/计数入 arena（global_mark_array
        // ——对已标记宿主只更新计数）。元素已在上方入子表（D1 步骤 3
        // ——元素形键经 global_insert 落宿主子表，平键域不再持有元素
        // 键；`array names` 序 = 子表插入序的重放，与旧平键序逐字同）。
        // env 无 env 特性时无计数（与旧平表同形）。
        {
            let n = self
                .var_arena
                .root()
                .get("tcl_platform")
                .and_then(|v| v.elements())
                .map(|t| t.len())
                .unwrap_or(0);
            self.global_mark_array("tcl_platform", Some(n as u32));
        }
        #[cfg(feature = "env")]
        {
            self.global_mark_array("env", Some(env_elems as u32));
        }
        self.arrays_env_only = true;

        // --- :: var table in tclsh's iteration order ---
        // ::auto_index 惰性首建（2026-11-16 var-order 轮）：tclsh 文件
        // 模式启动不含 auto_index——unknown→auto_load 首次运行时由
        // auto_load_index 创建（oo2 r4 / ai* 差分）。rtcl 的 stdlib
        // auto_load_index 移植体在触发时同样 set auto_index(...)。
        // tcl_rcFileName 是 Tcl_Main 在 init.tcl 批**之前**设的应用
        // 变量(IVQ 钉形:`info globals`/`info vars` 全局序以它为首,
        // 同桶链头位)——先插,再进 init.tcl 批。
        self.global_insert("tcl_rcFileName".to_string(), Value::from_str("~/.tclshrc"));
        self.global_insert("tcl_version".to_string(), Value::from_str("9.1"));
        // argv0：oracle 启动形 = 调用方二进制路径（stdin/-c/交互语境）；
        // 文件模式由 CLI 覆写为脚本路径（tclsh Tcl_Main 同语义）。空串
        // 会让 `$argv0 eq [info script]` 双空误真——platform.tcl 的
        // Demo 块因此在 require 时误跑（2026-12-04 stdlib91 里程碑）。
        #[cfg(feature = "std")]
        let argv0_default: String = std::env::args()
            .next()
            .unwrap_or_else(|| "rtcl".to_string());
        #[cfg(not(feature = "std"))]
        let argv0_default: String = "rtcl".to_string();
        self.global_insert("argv0".to_string(), Value::from_str(&argv0_default));
        self.global_insert("argv".to_string(), Value::from_str(""));
        self.global_insert("tcl_interactive".to_string(), Value::from_int(0));
        self.global_insert("argc".to_string(), Value::from_int(0));
        // `env` base sits between argc and tcl_pkgPath in tclsh's
        // insertion sequence (replay-validated; see fn docs).
        self.global_insert("env".to_string(), Value::empty());
        self.global_insert(
            "tcl_pkgPath".to_string(),
            Value::from_str(
                "/usr/local/lib/tcltk /usr/local/share/tcltk /usr/lib/tcltk/x86_64-linux-gnu /usr/lib/tcltk /usr/share/tcltk /usr/lib/tcltk/tcl8.6 /usr/lib",
            ),
        );
        self.global_insert("auto_path".to_string(), Value::from_str(""));
        self.global_insert("tcl_patchLevel".to_string(), Value::from_str("9.1.0"));
        self.global_insert("tcl_platform".to_string(), Value::empty());
        // tcl-stdlib：真实库可用时 ::tcl_library 报真实目录（否则回落
        // embed-stdlib 的 zipfs 布局）。
        #[cfg(feature = "tcl-stdlib")]
        let tcl_library_value: String = crate::interp::stdlib_data::tcl_library_report()
            .unwrap_or_else(|| crate::interp::stdlib_data::TCL_LIBRARY_PATH.to_string());
        #[cfg(not(feature = "tcl-stdlib"))]
        let tcl_library_value: String = crate::interp::stdlib_data::TCL_LIBRARY_PATH.to_string();
        self.global_insert(
            "tcl_library".to_string(),
            Value::from_str(&tcl_library_value),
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
        let keys = [
            "::history",
            "history",
            "::tcl::history",
            "::tcl::HistAdd",
            "::tcl::HistKeep",
            "::tcl::HistClear",
            "::tcl::HistInfo",
            "::tcl::HistRedo",
            "::tcl::HistIndex",
            "::tcl::HistEvent",
            "::tcl::HistChange",
            "::tcl::HistNextID",
        ];
        for key in keys {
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

    /// Whether we are inside a procedure scope.
    #[allow(dead_code)]
    pub fn in_proc(&self) -> bool {
        !self.frames.is_empty()
    }

    /// Resolution-cache probe: the memoised winner for invoking `name`
    /// in the current namespace, if one was cached under the live
    /// command-table generation.  Two Fx hashes, zero allocations.
    pub fn cmd_cache_get(&self, name: &str) -> Option<ResolvedCmd> {
        if self.current_ns_name_str() == "::" {
            let cached = self.cmd_cache_root.get(name)?;
            return (cached.gen == self.cmd.generation).then(|| cached.target.clone());
        }
        let inner = self.cmd_cache.get(self.current_ns_name_str())?;
        let cached = inner.get(name)?;
        (cached.gen == self.cmd.generation).then(|| cached.target.clone())
    }

    /// Resolution-cache insert (miss path only — the full chain just ran).
    /// `invalidate(TableMutated)` bumps make stale entries miss, so an insert
    /// here always overwrites with a fresh verdict for the same key.
    pub fn cmd_cache_put(&mut self, name: &str, target: ResolvedCmd) {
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
        let ns_name = std::rc::Rc::clone(&self.current_ns_name);
        if &*ns_name == "::" {
            if self
                .cmd_cache_root
                .insert(name.to_string(), entry)
                .is_none()
            {
                self.cmd_cache_len += 1;
            }
            return;
        }
        match self.cmd_cache.get_mut(&*ns_name) {
            Some(inner) => {
                if inner.insert(name.to_string(), entry).is_none() {
                    self.cmd_cache_len += 1;
                }
            }
            None => {
                let mut inner: VarMap<CachedCmd> = VarMap::default();
                inner.insert(name.to_string(), entry);
                self.cmd_cache.insert(ns_name.to_string(), inner);
                self.cmd_cache_len += 1;
            }
        }
    }

    /// Clear every compile cache together and reset its byte counter.
    /// Used by the count/byte high-water guards so a single eviction
    /// cannot leave a half-evicted unit family behind.
    pub fn clear_compile_caches(&mut self) {
        self.cc.parse_cache.clear();
        self.cc.bytecode_cache.clear();
        self.clear_const_pools();
        if let Some(page) = self.cc.shadow_fold_page {
            if let Some(cache) = self
                .pages
                .typed_mut_by_id::<Vec<(u64, Option<String>, Vec<String>)>>(page)
            {
                cache.clear();
            }
        }
        self.cc.parse_cache_bytes = 0;
        self.cc.bytecode_cache_bytes = 0;
        self.cc.const_pool_bytes = 0;
    }

    fn make_const_pool_values(code: &Rc<ByteCode>) -> Option<(Rc<[Value]>, usize)> {
        if code.constants().is_empty() {
            return None;
        }
        let values: Rc<[Value]> = code
            .constants()
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let v = crate::interp::vm_exec::const_value(code, i as u32, s);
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
        Some((values, value_bytes))
    }

    fn alloc_site_page(&mut self) -> CmdSites {
        self.pages
            .alloc_typed_page_id(page_table::PageKind::Data, Vec::<(u32, CmdSite)>::new())
    }

    fn release_site_page(&mut self, page: CmdSites) {
        let page_no = page.page_no();
        self.pages.retire_page(page_no);
        self.pages.release_retired(page_no);
        self.pages.recycle_released(page_no);
    }

    fn clear_const_pools(&mut self) {
        let ptr = std::mem::take(&mut self.cc.const_pool);
        let page_map = std::mem::take(&mut self.cc.const_pool_pages);
        self.cc.const_pool_bytes = 0;
        for (_, entry) in ptr {
            self.release_site_page(entry.sites);
        }
        for (_, entry) in page_map {
            self.release_site_page(entry.sites);
        }
    }

    fn const_pool_make_room(&mut self, value_bytes: usize) {
        const CONST_POOL_MAX: usize = 2048;
        if self.cc.const_pool.len() + self.cc.const_pool_pages.len() >= CONST_POOL_MAX
            || self.cc.const_pool_bytes + value_bytes > CONST_POOL_BYTE_BUDGET
        {
            self.clear_const_pools();
        }
    }

    /// Materialise `code`'s constants into the pointer-keyed pool used by
    /// non-page units (eval/boot/module payloads).
    // perf-lint:expect(PERF009, reason = "keys const_pool by Rc::as_ptr and pins Rc::clone(code)")
    pub fn const_pool_insert(&mut self, code: &Rc<ByteCode>) {
        let Some((values, value_bytes)) = Self::make_const_pool_values(code) else {
            return;
        };
        self.const_pool_make_room(value_bytes);
        let sites = self.alloc_site_page();
        self.cc.const_pool.insert(
            Rc::as_ptr(code) as usize,
            ConstPoolEntry {
                code: Rc::clone(code),
                values,
                sites,
            },
        );
        self.cc.const_pool_bytes += value_bytes;
    }

    /// Materialise a page-installed unit's constants keyed by its `CodeAddr`.
    pub fn const_pool_insert_at(&mut self, addr: CodeAddr, code: &Rc<ByteCode>) {
        let Some((values, value_bytes)) = Self::make_const_pool_values(code) else {
            return;
        };
        self.const_pool_make_room(value_bytes);
        let sites = self.alloc_site_page();
        self.cc.const_pool_pages.insert(
            addr,
            ConstPoolEntry {
                code: Rc::clone(code),
                values,
                sites,
            },
        );
        self.cc.const_pool_bytes += value_bytes;
    }

    pub fn const_pool_evict_at(&mut self, addr: CodeAddr) {
        if let Some(entry) = self.cc.const_pool_pages.remove(&addr) {
            let bytes: usize = entry.values.iter().map(|v| v.as_str().len() + 32).sum();
            self.cc.const_pool_bytes = self.cc.const_pool_bytes.saturating_sub(bytes);
            self.release_site_page(entry.sites);
        }
    }

    pub fn const_pool_remove_code(&mut self, code: &ByteCode) {
        let key = code as *const ByteCode as usize;
        if let Some(entry) = self.cc.const_pool.remove(&key) {
            let bytes: usize = entry.values.iter().map(|v| v.as_str().len() + 32).sum();
            self.cc.const_pool_bytes = self.cc.const_pool_bytes.saturating_sub(bytes);
            self.release_site_page(entry.sites);
        }
    }

    /// Drop a dead proc's compiled unit from the literal/call-site pool and
    /// clear any CmdSite token that still points at its `ProcDef`.  Called
    /// on redefinition/deletion so old bodies/bytecode are not pinned until
    /// the 2048-entry pool clear.
    // perf-lint:expect(PERF009, reason = "matches cached CallSite entries by Rc::ptr_eq(def)")
    pub fn purge_proc_artifacts(&mut self, def: &Rc<ProcDef>) {
        if let Some(addr) = def.compiled {
            self.const_pool_evict_at(addr);
            if let Some(code) = self.pages.bytecode_rc(addr) {
                self.const_pool_remove_code(&code);
                crate::interp::vm_exec::run_bytecode_retire_hook(Rc::as_ptr(&code));
            }
            self.pages.retire(addr);
        }
        let site_pages: Vec<CmdSites> = self
            .cc
            .const_pool
            .values()
            .chain(self.cc.const_pool_pages.values())
            .map(|entry| entry.sites)
            .collect();
        for page in site_pages {
            if let Some(cells) = self.pages.typed_mut_by_id::<Vec<(u32, CmdSite)>>(page) {
                for (_, site) in cells.iter_mut() {
                    if site.def.as_ref().is_some_and(|d| Rc::ptr_eq(d, def)) {
                        site.def = None;
                    }
                }
            }
        }
    }

    /// Pool probe for a unit being executed (one hash per `exec_bytecode`
    /// call, amortised over every PushConst and call-site token it uses):
    /// the literal slice plus the call-site token table.
    pub fn const_pool_get(&self, code: &ByteCode) -> Option<LoadedUnitParts> {
        self.cc
            .const_pool
            .get(&(code as *const ByteCode as usize))
            .map(|e| (Rc::clone(&e.values), e.sites))
    }

    pub fn const_pool_get_at(&self, addr: page_table::CodeAddr) -> Option<LoadedUnitParts> {
        self.cc
            .const_pool_pages
            .get(&addr)
            .map(|e| (Rc::clone(&e.values), e.sites))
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
    pub fn invalidate(&mut self, reason: InvalidationReason<'_>) {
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
}

/// 失效原因分类（[`Interp::invalidate`] 的单一入口参数）。
pub enum InvalidationReason<'a> {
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

    #[test]
    fn namespace_name_register_tracks_scope_switches() {
        let mut interp = Interp::new();
        assert_eq!(interp.current_ns_name_str(), "::");
        let out = interp
            .eval("namespace eval a { namespace eval b { namespace current } }")
            .unwrap();
        assert_eq!(out.as_str(), "::a::b");
        assert_eq!(interp.current_ns_name_str(), "::");
        interp
            .eval("namespace eval ns { proc p {} { namespace current } }")
            .unwrap();
        assert_eq!(interp.eval("ns::p").unwrap().as_str(), "::ns");
        assert_eq!(interp.current_ns_name_str(), "::");
        interp
            .eval(
                "proc c {} { yield [namespace current]; namespace eval x { yield [namespace current] }; return done }\nset ::co [coroutine co c]",
            )
            .unwrap();
        assert_eq!(interp.current_ns_name_str(), "::");
        assert_eq!(interp.eval("co").unwrap().as_str(), "::x");
        assert_eq!(interp.eval("co").unwrap().as_str(), "done");
        assert_eq!(interp.current_ns_name_str(), "::");
    }

    // ---- A1 eval 步数预算（huijuan B7 前置：agent 脚本防跑飞） ----

    #[test]
    fn step_budget_trips_on_runaway_while() {
        let mut interp = Interp::new();
        interp.set_max_steps(Some(100));
        let r = interp.eval("set n 0; while {1} {incr n}");
        let msg = format!("{}", r.expect_err("runaway while must trip budget"));
        assert!(msg.contains("step budget"), "{msg}");
    }

    #[test]
    fn step_budget_trips_on_empty_body_while() {
        // TASKS A1 的原始案例：空体 + 字面条件——编译形里零命令分派，
        // 只能靠 VM 回边计步。
        let mut interp = Interp::new();
        interp.set_max_steps(Some(100));
        let r = interp.eval("while {1} {}");
        let msg = format!("{}", r.expect_err("empty-body while must trip budget"));
        assert!(msg.contains("step budget"), "{msg}");
        // 字面条件 + continue 体同样拦下。
        let mut interp = Interp::new();
        interp.set_max_steps(Some(100));
        assert!(interp.eval("while {1} {continue}").is_err());
    }

    #[test]
    fn step_budget_default_unlimited_and_rearm_resets() {
        let mut interp = Interp::new();
        // 缺省不限：大循环照常完成（conformance 零行为变化）。
        assert!(interp.max_steps().is_none());
        interp.eval("set n 0; while {$n < 2000} {incr n}").unwrap();
        assert_eq!(interp.eval("set n").unwrap().as_str(), "2000");
        // 武装即清零：上一段 2000+ 步不累计进下一段预算。
        interp.set_max_steps(Some(50));
        interp.eval("set m 0; while {$m < 10} {incr m}").unwrap();
        assert_eq!(interp.eval("set m").unwrap().as_str(), "10");
    }

    #[test]
    fn step_budget_covers_loops_that_dispatch_nothing() {
        // `timerate {} <ms>` iterates an empty script and an assemble
        // `jump` loop runs instructions only: neither dispatches a
        // command, so both used to outrun an armed budget.
        let mut interp = Interp::new();
        interp.set_max_steps(Some(1000));
        let r = interp.eval("timerate {} 3600000");
        let msg = format!("{}", r.expect_err("timerate iterations must charge steps"));
        assert!(msg.contains("step budget"), "{msg}");
        let mut interp = Interp::new();
        interp.set_max_steps(Some(1000));
        let r = interp.eval("::tcl::unsupported::assemble {label L; jump L}");
        let msg = format!(
            "{}",
            r.expect_err("assemble instructions must charge steps")
        );
        assert!(msg.contains("step budget"), "{msg}");
    }

    #[test]
    fn timerate_rejects_negative_counts() {
        // `as u64` used to wrap a negative duration/maxcount into a deadline
        // days away. Tcl 9.1 (tclCmdMZ.c Tcl_TimeRateObjCmd) clamps: negative
        // duration stops after 1 iter; negative maxcount yields 0 iters.
        let mut interp = Interp::new();
        let v1 = interp
            .eval("timerate {} -1")
            .expect("negative duration returns immediately");
        let list1 = v1.as_list().expect("8-element list");
        assert_eq!(list1.len(), 8);
        assert_eq!(list1[2].as_str(), "1");
        let v2 = interp
            .eval("timerate {} 10 -5")
            .expect("negative maxcount returns immediately");
        let list2 = v2.as_list().expect("8-element list");
        assert_eq!(list2.len(), 8);
        assert_eq!(list2[2].as_str(), "0");
    }

    #[test]
    fn interp_eval_does_not_clobber_child_recursionlimit() {
        let mut interp = Interp::new();
        let v = interp
            .eval(
                "interp create c\n\
                 interp recursionlimit c 50\n\
                 interp eval c {interp recursionlimit {}}",
            )
            .expect("configured child");
        assert_eq!(v.as_str(), "50");
        let _ = interp.eval("interp delete c");
    }

    #[test]
    fn recursion_limit_counts_tcl_levels_only() {
        // Root eval = level 1; each proc body adds one.  An inline `catch`
        // body adds none (tclsh compiles it into the enclosing unit), so
        // limit 10 allows 9 recursive proc entries before rejecting.
        let mut interp = Interp::new();
        let v = interp
            .eval(
                "set c [interp create]\n\
                 set r [interp eval $c {\n\
                     interp recursionlimit {} 10\n\
                     proc p {} {incr ::i; p}\n\
                     set i 0\n\
                     list [catch p m] $m $i\n\
                 }]\n\
                 interp delete $c\n\
                 set r",
            )
            .expect("child recursion");
        assert_eq!(
            v.as_str(),
            "1 {too many nested evaluations (infinite loop?)} 9"
        );
    }

    #[test]
    fn child_inherits_stack_budget_and_limit() {
        let mut parent = Interp::new();
        parent.set_max_call_depth(77);
        parent.set_stack_budget(6 * 1024 * 1024);
        let mut child = Interp::new();
        child.inherit_from(&parent);
        assert_eq!(child.max_call_depth(), 77);
        assert_eq!(child.limits.gauge_budget, parent.limits.gauge_budget);
    }

    #[test]
    fn recursion_limit_is_configurable() {
        let mut interp = Interp::new();
        assert_eq!(interp.max_call_depth(), default_max_call_depth());
        interp.set_max_call_depth(20);
        let r = interp.eval("proc f {n} {f $n}; f 1");
        let msg = format!("{}", r.expect_err("must hit the lowered limit"));
        // tclsh's wording for its own limit (Tcl_LimitCheck) — and the
        // errorCode a `catch` reports with it.
        assert_eq!(msg, "too many nested evaluations (infinite loop?)");
        let code = interp
            .eval("catch {f 1} m; set ::errorCode")
            .expect("the catch returns");
        assert_eq!(code.as_str(), "TCL LIMIT STACK");
        interp.set_max_call_depth(0);
        assert_eq!(interp.max_call_depth(), 1, "a limit is never zero");
    }

    #[test]
    fn step_budget_catches_proc_bodies_and_recursion() {
        let mut interp = Interp::new();
        // 预算 45（≈15 层递归处拦截）：master 的 VM 帧比旧线胖，debug
        // 深递归会先于预算撞上 2MB 测试线程栈——浅拦截同样证明 proc
        // 体与递归都被计步。
        interp.set_max_steps(Some(45));
        let r = interp.eval(
            "proc f {n} { if {$n <= 0} { return 0 }; expr {[f [expr {$n - 1}]] + 1} }\nf 500",
        );
        assert!(r.is_err(), "runaway recursion must trip budget");
    }

    #[test]
    fn step_budget_is_isolated_between_parent_and_siblings() {
        let mut parent = Interp::new();
        parent.set_max_steps(Some(100));
        parent.charge_step().unwrap();
        let mut a = Interp::new();
        let mut b = Interp::new();
        a.inherit_from(&parent);
        b.inherit_from(&parent);
        assert_eq!(a.limits.steps.get(), 0, "child starts with its own counter");
        assert_eq!(b.limits.steps.get(), 0);
        assert_eq!(parent.limits.steps.get(), 1);

        a.set_max_steps(Some(2));
        assert_eq!(
            parent.limits.steps.get(),
            1,
            "arming a child must not clear the parent counter"
        );
        b.set_max_steps(Some(2));
        assert_eq!(b.limits.steps.get(), 0);
        a.charge_step().unwrap();
        a.charge_step().unwrap();
        assert!(a.charge_step().is_err());
        assert_eq!(b.limits.steps.get(), 0, "sibling budget is independent");
        assert_eq!(parent.limits.steps.get(), 1);

        b.charge_step().unwrap();
        assert_eq!(b.limits.steps.get(), 1);
        b.set_max_steps(Some(5));
        assert_eq!(
            a.limits.steps.get(),
            3,
            "rearming one does not clear others"
        );
        assert_eq!(parent.limits.steps.get(), 1);
        a.set_max_steps(Some(5));
        assert_eq!(b.limits.steps.get(), 0);
    }

    #[test]
    fn step_budget_counts_nested_eval_in_same_interpreter() {
        let mut interp = Interp::new();
        interp.set_max_steps(Some(40));
        let r = interp.eval("set n 0; while {$n < 100} {incr n; eval {incr n}}");
        let msg = format!(
            "{}",
            r.expect_err("nested eval must share its own interp budget")
        );
        assert!(msg.contains("step budget"), "{msg}");
    }

    #[cfg(feature = "std")]
    #[test]
    fn fork_child_with_vfs_isolates_boot_and_autopath() {
        use crate::host::NativeFs;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let a = std::env::temp_dir().join(format!("rtcl-child-parent-{stamp}"));
        let b = std::env::temp_dir().join(format!("rtcl-child-isolated-{stamp}"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("parent.txt"), "p").unwrap();
        std::fs::write(b.join("child.txt"), "c").unwrap();
        let mut parent = Interp::new();
        parent.set_host_vfs(Rc::from(
            Box::new(NativeFs::with_root(&a)) as Box<dyn crate::host::HostFs>
        ));
        let mut child = Interp::fork_child_with_vfs(
            &parent,
            ChildFsOptions {
                host_fs: Rc::from(Box::new(NativeFs::with_root(&b)) as Box<dyn crate::host::HostFs>),
                inherit_zipfs: false,
                auto_path: Some(vec!["/isolated-lib".to_string()]),
            },
        );
        assert_eq!(child.eval("file exists parent.txt").unwrap().as_str(), "0");
        assert_eq!(child.eval("file exists child.txt").unwrap().as_str(), "1");
        assert_eq!(
            child.eval("set auto_path").unwrap().as_str(),
            "/isolated-lib"
        );
        assert_eq!(parent.eval("file exists parent.txt").unwrap().as_str(), "1");
        assert_eq!(parent.eval("file exists child.txt").unwrap().as_str(), "0");
        std::fs::remove_dir_all(&a).unwrap();
        std::fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn test_set_var() {
        let mut interp = Interp::new();
        interp.eval("set x 42").unwrap();
        assert_eq!(interp.get_var("x").unwrap().as_int(), Some(42));
    }

    #[test]
    fn test_expr() {
        let mut interp = Interp::new();
        let result = interp.eval("expr 1 + 2").unwrap();
        assert_eq!(result.as_int(), Some(3));
    }

    #[test]
    fn test_while() {
        let mut interp = Interp::new();
        interp.eval("set i 0").unwrap();
        interp.eval("while {$i < 5} { incr i }").unwrap();
        assert_eq!(interp.get_var("i").unwrap().as_int(), Some(5));
    }

    #[test]
    fn test_tailcall_factorial() {
        let mut interp = Interp::new();
        interp
            .eval(
                "proc fact {n acc} {
                    if {$n <= 1} { return $acc }
                    tailcall fact [expr {$n - 1}] [expr {$n * $acc}]
                }",
            )
            .unwrap();
        let result = interp.eval("fact 10 1").unwrap();
        assert_eq!(result.as_str(), "3628800");
    }

    #[test]
    fn test_tailcall_deep_no_overflow() {
        let mut interp = Interp::new();
        interp
            .eval(
                "proc countdown {n} {
                    if {$n <= 0} { return done }
                    tailcall countdown [expr {$n - 1}]
                }",
            )
            .unwrap();
        // Without TCO this would overflow the 1000-deep call stack
        let result = interp.eval("countdown 5000").unwrap();
        assert_eq!(result.as_str(), "done");
    }

    #[test]
    fn test_tailcall_mutual_recursion() {
        let mut interp = Interp::new();
        interp
            .eval(
                "proc tc_even {n} {
                    if {$n == 0} { return 1 }
                    tailcall tc_odd [expr {$n - 1}]
                }
                proc tc_odd {n} {
                    if {$n == 0} { return 0 }
                    tailcall tc_even [expr {$n - 1}]
                }",
            )
            .unwrap();
        let result = interp.eval("tc_even 100").unwrap();
        assert_eq!(result.as_str(), "1");
    }

    // --- stdlib.tcl tests ---

    #[test]
    fn test_stdlib_throw_error() {
        let mut interp = Interp::new();
        let err = interp.eval("throw error {something broke}").unwrap_err();
        assert!(err.to_string().contains("something broke"));
    }

    #[test]
    fn test_stdlib_throw_list_errorcode() {
        // dict-deep：throw {E C} msg —— code 是列表形 errorCode。
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {throw {E C} msg} m; list $m $::errorCode")
            .unwrap();
        assert_eq!(r.as_str(), "msg {E C}");
    }

    #[test]
    fn test_stdlib_throw_ok() {
        // tclsh 8.6 throw 语义：code 是 errorCode（任意串），一律报错。
        let mut interp = Interp::new();
        let code = interp
            .eval("catch {throw ok hello} m; list $m $::errorCode")
            .unwrap();
        assert_eq!(code.as_str(), "hello ok");
    }

    #[test]
    fn test_stdlib_throw_catch() {
        let mut interp = Interp::new();
        let result = interp
            .eval("catch {throw error oops} msg; set msg")
            .unwrap();
        assert_eq!(result.as_str(), "oops");
    }

    // embedded 组合不装载 vendored 标准库（parray 经 parray.tcl 惰性
    // auto_load、auto_qualify 在 init.tcl）——2026-12-05 H1 首次真跑出
    //（此前被 *_SUBS cfg 缺门挡在编译层，假象是空输出 rc=1）。
    #[cfg(feature = "tcl-stdlib")]
    #[test]
    fn test_stdlib_parray() {
        let mut interp = Interp::new();
        // parray writes to stdout; just verify it doesn't error
        interp.eval("array set x {a 1 b 2 c 3}").unwrap();
        interp.eval("parray x").unwrap();
    }

    // --- auto_qualify (stdlib.tcl, tclsh 8.6 init.tcl parity / gen_init) ---

    #[cfg(feature = "tcl-stdlib")]
    #[test]
    fn test_auto_qualify_manpage_examples() {
        let mut interp = Interp::new();
        let cases = [
            ("::foo::bar ::blue", "::foo::bar"),
            ("::global ::sub", "global"),
            ("nocolons ::", "nocolons"),
            ("nocolons ::sub", "::sub::nocolons nocolons"),
            ("foo::bar ::", "::foo::bar"),
            ("foo::bar ::sub", "::sub::foo::bar ::foo::bar"),
            (":::foo::::bar ::blue", "::foo::bar"),
            (":::foo ::bar", "foo"),
        ];
        for (call, want) in cases {
            let got = interp
                .eval(&format!("auto_qualify {call}"))
                .unwrap()
                .as_str()
                .to_string();
            assert_eq!(got, want, "auto_qualify {call}");
        }
    }

    // --- ::tcl::pkgconfig (misc.rs, tclPkgConfig.c parity / gen_config) ---

    #[test]
    fn test_pkgconfig_surface() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("llength [::tcl::pkgconfig list]")
                .unwrap()
                .as_str(),
            "18"
        );
        // bindir,* 报告运行中二进制所在目录（真实安装陈述；exe 路径
        // 不可得时回退表值 /usr/bin）——期望值同源计算。
        let expected_bindir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "/usr/bin".to_string());
        assert_eq!(
            interp
                .eval("::tcl::pkgconfig get bindir,install")
                .unwrap()
                .as_str(),
            expected_bindir
        );
        assert_eq!(
            interp
                .eval("catch {::tcl::pkgconfig get foo} m; set ::errorCode")
                .unwrap()
                .as_str(),
            "TCL LOOKUP CONFIG foo"
        );
    }

    #[test]
    fn test_pkgconfig_arity_and_subcommand_errors() {
        let mut interp = Interp::new();
        let cases = [
            (
                "catch {::tcl::pkgconfig} m; set m",
                "wrong # args: should be \"::tcl::pkgconfig subcommand ?arg?\"",
            ),
            (
                "catch {::tcl::pkgconfig foo} m; set m",
                "bad subcommand \"foo\": must be get or list",
            ),
            (
                "catch {::tcl::pkgconfig foo} m; set ::errorCode",
                "TCL LOOKUP INDEX subcommand foo",
            ),
            (
                "catch {::tcl::pkgconfig list foo} m; set m",
                "wrong # args: should be \"::tcl::pkgconfig list\"",
            ),
            (
                "catch {::tcl::pkgconfig get} m; set m",
                "wrong # args: should be \"::tcl::pkgconfig get key\"",
            ),
            (
                "catch {::tcl::pkgconfig get foo bar} m; set m",
                "wrong # args: should be \"::tcl::pkgconfig subcommand ?arg?\"",
            ),
            // Prefix resolution + ambiguity (Tcl_GetIndexFromObj semantics).
            ("llength [::tcl::pkgconfig l]", "18"),
            (
                "catch {::tcl::pkgconfig \"\"} m; set m",
                "ambiguous subcommand \"\": must be get or list",
            ),
            (
                "catch {::tcl::pkgconfig \"\"} m; set ::errorCode",
                "TCL LOOKUP INDEX subcommand {}",
            ),
        ];
        for (script, want) in cases {
            let got = interp.eval(script).unwrap().as_str().to_string();
            assert_eq!(got, want, "script: {script}");
        }
    }

    // --- Phase 5B stdlib tests ---

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_function() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("function hello").unwrap();
        assert_eq!(result.as_str(), "hello");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_lambda() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp
            .eval(
                r#"
            set f [lambda {x} { expr {$x * 2} }]
            $f 21
        "#,
            )
            .unwrap();
        assert_eq!(result.as_str(), "42");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_curry() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp
            .eval(
                r#"
            set add5 [curry expr 5 +]
            $add5 10
        "#,
            )
            .unwrap();
        assert_eq!(result.as_str(), "15");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_loop() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp
            .eval(
                r#"
            set sum 0
            loop i 1 6 {
                incr sum $i
            }
        "#,
            )
            .unwrap();
        let result = interp.eval("set sum").unwrap();
        assert_eq!(result.as_str(), "15");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_loop_with_step() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp
            .eval(
                r#"
            set vals {}
            loop i 0 10 2 {
                lappend vals $i
            }
        "#,
            )
            .unwrap();
        let result = interp.eval("set vals").unwrap();
        assert_eq!(result.as_str(), "0 2 4 6 8");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_ensemble() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp
            .eval(
                r#"
            proc {myns add} {a b} { expr {$a + $b} }
            proc {myns mul} {a b} { expr {$a * $b} }
            ensemble myns
        "#,
            )
            .unwrap();
        let result = interp.eval("myns add 3 4").unwrap();
        assert_eq!(result.as_str(), "7");
        let result = interp.eval("myns mul 3 4").unwrap();
        assert_eq!(result.as_str(), "12");
    }

    #[test]
    fn test_fileevent_native_surface() {
        let mut interp = Interp::new();
        // 查询/设置/查询 + 方向与未知通道错误（原生命令，不再是 shim）。
        assert_eq!(
            interp.eval("fileevent stdin readable").unwrap().as_str(),
            ""
        );
        assert_eq!(
            interp
                .eval("fileevent stdin readable {puts hi}")
                .unwrap()
                .as_str(),
            ""
        );
        assert_eq!(
            interp.eval("fileevent stdin readable").unwrap().as_str(),
            "puts hi"
        );
        assert_eq!(
            interp.eval("fileevent stdout writable").unwrap().as_str(),
            ""
        );
        assert!(interp.eval("fileevent nosuch readable {}").is_err());
        assert!(interp.eval("fileevent stdout readable {}").is_err());
        assert!(interp.eval("fileevent stdin writable {}").is_err());
    }

    #[test]
    fn test_stdlib_json_encode_string() {
        let mut interp = Interp::new();
        let result = interp
            .eval(r#"::rtcl::json::encode "hello world""#)
            .unwrap();
        assert_eq!(result.as_str(), "\"hello world\"");
    }

    #[test]
    fn test_stdlib_json_encode_num() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("::rtcl::json::encode 42 num").unwrap();
        assert_eq!(result.as_str(), "42");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_error_info() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval(r#"errorInfo "something failed""#).unwrap();
        assert!(result.as_str().contains("something failed"));
    }

    #[test]
    fn test_stdlib_namespace_inscope() {
        let mut interp = Interp::new();
        interp
            .eval(
                r#"
            namespace eval foo {
                proc bar {} { return "in foo" }
            }
        "#,
            )
            .unwrap();
        let result = interp.eval("namespace inscope foo bar").unwrap();
        assert_eq!(result.as_str(), "in foo");
    }

    // --- Variable names with special characters ---

    #[test]
    fn test_var_braced_path_slash() {
        let mut interp = Interp::new();
        interp.eval(r#"set {path/file.exe} "hello""#).unwrap();
        let result = interp.eval("set {path/file.exe}").unwrap();
        assert_eq!(result.as_str(), "hello");
        // Also verify ${} deref syntax in a proc
        interp
            .eval("proc getit {} { global {path/file.exe}; set x ${path/file.exe} }")
            .unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "hello");
    }

    #[test]
    fn test_var_braced_absolute_path() {
        let mut interp = Interp::new();
        interp.eval(r#"set {/usr/local/bin/prog} "world""#).unwrap();
        interp
            .eval("proc getit {} { global {/usr/local/bin/prog}; set x ${/usr/local/bin/prog} }")
            .unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "world");
    }

    #[test]
    fn test_var_braced_dots() {
        let mut interp = Interp::new();
        interp
            .eval(r#"set {config.server.host} "localhost""#)
            .unwrap();
        interp
            .eval("proc getit {} { global {config.server.host}; set x ${config.server.host} }")
            .unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "localhost");
    }

    #[test]
    fn test_var_bare_dot_boundary() {
        let mut interp = Interp::new();
        // $foo.bar should be $foo + ".bar", not variable "foo.bar"
        interp.eval("set foo test").unwrap();
        interp
            .eval("proc getit {} { global foo; set x $foo.bar }")
            .unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "test.bar");
    }

    #[test]
    fn test_var_braced_with_suffix() {
        let mut interp = Interp::new();
        interp.eval(r#"set {a.b} "test""#).unwrap();
        interp
            .eval("proc getit {} { global {a.b}; set x ${a.b}.x }")
            .unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "test.x");
    }

    #[test]
    fn test_var_braced_in_string() {
        let mut interp = Interp::new();
        interp.eval(r#"set {path/file.exe} "/bin/ls""#).unwrap();
        interp
            .eval(r#"proc getit {} { global {path/file.exe}; set x "exe=${path/file.exe}" }"#)
            .unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "exe=/bin/ls");
    }

    #[test]
    fn test_var_array_dot_slash_key() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval(r#"set arr(a.b/c) "value""#).unwrap();
        let result = interp.eval("set arr(a.b/c)").unwrap();
        assert_eq!(result.as_str(), "value");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_defer() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp
            .eval(
                r#"
            set log {}
            proc cleanup {} {
                global log
                defer {global log; lappend log "deferred1"}
                defer {global log; lappend log "deferred2"}
                lappend log "body"
            }
            cleanup
        "#,
            )
            .unwrap();
        let result = interp.eval("set log").unwrap();
        // defer runs in reverse order on proc exit
        assert_eq!(result.as_str(), "body deferred2 deferred1");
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

/// 武装/解除「JIT wasm 调用进行中」哨兵（rtcl-jit 专用；RAII 成对调用）。
pub fn set_jit_call_in_flight(in_flight: bool) {
    JIT_CALL_IN_FLIGHT.with(|f| f.set(in_flight));
}

/// JIT wasm 调用是否进行中（wasm32 宿主重入入口的检测点）。
pub fn jit_call_in_flight() -> bool {
    JIT_CALL_IN_FLIGHT.with(|f| f.get())
}

// ── fast-tier 跨帧写哨兵：upvar/global 命令链接到非当前帧时置位；
// rtcl-jit 的 fast linker 在每次分派后读取并写入 wasm dirty global
//（调用后槽 resync 的运行时门——常见路径零宿主读）。
thread_local! {
    static JIT_CROSS_FRAME: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 置位跨帧写哨兵（upvar/global 命令实现调用；帧深度>0 时）。
pub fn jit_note_cross_frame() {
    JIT_CROSS_FRAME.with(|f| f.set(true));
}

/// 读取并清除跨帧写哨兵（fast linker 分派后调用）。
pub fn jit_take_cross_frame() -> bool {
    JIT_CROSS_FRAME.with(|f| f.replace(false))
}

/// Embedding high-water budgets for the count-bounded caches.  They are
/// deliberately conservative totals (not per-entry limits): a script can
/// fill a count cap with maximum-size entries and otherwise reach hundreds
/// of MB.  Clearing is whole-cache (no LRU), matching the existing policy.
pub const PARSE_CACHE_BYTE_BUDGET: usize = 32 * 1024 * 1024;
pub const BYTECODE_CACHE_BYTE_BUDGET: usize = 64 * 1024 * 1024;
pub const CONST_POOL_BYTE_BUDGET: usize = 32 * 1024 * 1024;
pub const LAMBDA_CACHE_BYTE_BUDGET: usize = 16 * 1024 * 1024;
pub const EXPR_CACHE_BYTE_BUDGET: usize = 16 * 1024 * 1024;

impl Interp {
    /// Tell the interpreter which instance it is in its host's own
    /// tables (see [`Interp::host_instance_id`]).
    pub fn set_host_instance_id(&mut self, id: u64) {
        self.host.host_instance_id = id;
    }

    /// The instance id the host gave this interpreter
    /// ([`Interp::set_host_instance_id`]); `u64::MAX` when none.
    pub fn host_instance_id(&self) -> u64 {
        self.host.host_instance_id
    }

    /// Close every channel the way leaving the process should: without
    /// waiting for a pipe child or a pending connection.  A host about to
    /// exit calls this before dropping the interpreter; the plain `Drop`
    /// still closes, and waits — an interpreter dropped inside a live
    /// process must not leave children unreaped.
    pub fn abandon_channels(&mut self) {
        self.channels.abandon_all();
    }

    /// 非交互 stdin 脚本循环的读行（`tclMain.c :445-534` 的
    /// `Tcl_GetsObj(Tcl_GetStdChannel(TCL_STDIN))` 对位）：脚本输入必须
    /// 走 `stdin` 通道——通道缓冲/EOF 位与 `[gets stdin]`、
    /// `fileevent stdin readable` 单源。若宿主另起读者（如直接读 OS
    /// fd），子进程脚本里 `fileevent stdin readable` + `vwait` 的 EOF
    /// 面与自己读脚本的读者互相吞数据（io.test io-53.9 挂死根因）。
    pub fn read_script_line_stdin(&mut self) -> std::io::Result<Option<String>> {
        match self.channels.channel_ctx_mut("stdin") {
            Some((mut ch, mut cfg)) => crate::channel::channel_read_line_cfg(&mut *ch, &mut *cfg),
            None => Ok(None),
        }
    }

    /// Tcl_Main stdin command loop's read: distinguishes a delivered line,
    /// true EOF, and `Tcl_InputBlocked` (non-blocking stdin with no data —
    /// the main loop retries, main-5.2).
    pub fn read_script_line_stdin_state(&mut self) -> std::io::Result<StdinRead> {
        if !self.channels.contains("stdin") {
            return Ok(StdinRead::Eof);
        }
        match self.channels.channel_ctx_mut("stdin") {
            Some((mut ch, mut cfg)) => {
                match crate::channel::channel_read_line_cfg(&mut *ch, &mut *cfg) {
                    Ok(Some(line)) => Ok(StdinRead::Line(line)),
                    Ok(None) => {
                        if ch.input_blocked() && !ch.eof() {
                            Ok(StdinRead::Blocked)
                        } else {
                            Ok(StdinRead::Eof)
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(StdinRead::Blocked),
                    Err(e) => Err(e),
                }
            }
            None => Ok(StdinRead::Eof),
        }
    }

    /// Whether a standard channel is still registered (`close stdin` removes
    /// it; Tcl_Main re-fetches the std channels after every eval/prompt).
    /// Tcl_Main stdin loop: bind standard-channel encodings before the
    /// script starts (later `encoding system` changes do not re-encode
    /// already-existing standard channels).
    pub fn lock_std_channel_encodings(&mut self) {
        self.channels.lock_std_encodings();
    }

    pub fn stdin_channel_open(&self) -> bool {
        self.channels.contains("stdin")
    }

    /// Write through a Tcl channel (CLI prompts/echo/errors honor `close
    /// stdout`/`close stderr` and channel encoding/translation).  Returns
    /// false when the channel is closed or the write fails.
    pub fn std_channel_write(&mut self, id: &str, text: &str) -> bool {
        if !self.channels.contains(id) {
            return false;
        }
        let ok = match self.channels.channel_ctx_mut(id) {
            Some((mut ch, mut cfg)) => {
                crate::channel::channel_write_str_cfg(&mut *ch, &mut *cfg, text).is_ok()
            }
            None => false,
        };
        if !ok {
            return false;
        }
        // Tcl_Main writes result/prompt lines with Tcl_WriteObj/WriteChars;
        // line-buffered/unbuffered channels flush at newline in the stage
        // machine, full-buffered stdout is flushed explicitly by Prompt.
        true
    }

    /// Tcl_Flush on a standard channel (Tcl_Main Prompt flushes stdout).
    pub fn std_channel_flush(&mut self, id: &str) {
        if !self.channels.contains(id) {
            return;
        }
        #[cfg(feature = "io")]
        let _ = crate::interp::commands::chan_io::flush_out_stage_pre(self, id);
        if let Some(mut ch) = self.channels.get_mut(id) {
            let _ = ch.flush();
        }
    }

    /// Install Tcl_Main's linked `tcl_interactive` boolean (called by the
    /// CLI stdin loop after RC sourcing).  The variable's existing valid
    /// boolean value seeds the live tty flag; the raw value is preserved.
    pub fn link_tcl_interactive(&mut self, initial: bool) {
        let cur = self
            .get_var("::tcl_interactive")
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(initial);
        self.interactive_link = Some(cur);
    }

    /// Current live tty flag of the linked `tcl_interactive` variable.
    pub fn tcl_interactive_live(&self) -> bool {
        self.interactive_link.unwrap_or(false)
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
        #[cfg(all(feature = "exec", unix))]
        self.reap_background_children();
        crate::interp::vm_exec::run_interp_teardown_hook(self as *mut Interp);
    }
}

impl Interp {
    /// Current namespace name as an owned string.
    pub fn current_ns_name(&self) -> String {
        self.current_ns_name.to_string()
    }

    /// Current namespace name read directly from the interpreter data register.
    #[inline]
    pub fn current_ns_name_str(&self) -> &str {
        &self.current_ns_name
    }

    /// Switch the current namespace and update its data-register name together.
    #[inline]
    pub fn set_current_namespace(&mut self, ns: perf_guard::SymId) {
        if ns == self.current_namespace {
            return;
        }
        self.current_namespace = ns;
        let name = self.sym_str(ns);
        self.current_ns_name = std::rc::Rc::from(name.as_str());
    }

    /// Replace the current namespace, returning the previous `SymId` and
    /// keeping the data-register name synchronized.
    #[inline]
    pub fn replace_current_namespace(&mut self, ns: perf_guard::SymId) -> perf_guard::SymId {
        let previous = self.current_namespace;
        self.set_current_namespace(ns);
        previous
    }

    /// Namespace name paired with an active command lookup override, or the
    /// current namespace name when no override is active.
    #[inline]
    pub fn lookup_ns_name(&self) -> &str {
        self.cmd_lookup_in_name
            .as_deref()
            .unwrap_or(&self.current_ns_name)
    }
}
