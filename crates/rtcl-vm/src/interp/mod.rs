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

pub mod commands;
// unicode 表已抽独立 crate（rtcl-regexp-spencer 双端共用同一份 Tcl
// 分类/大小写表）——re-export 保持 crate::interp::unicode 路径不变。
pub use rtcl_unicode as unicode;
mod registry;
pub(crate) mod stdlib_data;
mod vars;
pub(crate) mod error_code;
mod error_state;
pub(crate) mod usage;
mod return_opts;
pub(crate) mod trace_invoke;
mod eval_site;
pub(crate) mod cmd_meta;
pub(crate) use error_state::ErrorState;
pub(crate) use return_opts::ReturnOptions;
pub(crate) mod eval;
pub(crate) mod test_support;
pub(crate) mod boot_snapshot;
/// E 批：线程级事件环路（队列 + 所有者句柄 + 分派单点——tclTimer.c
/// ThreadSpecificData / tclEvent.c Tcl_DoOneEvent 的机制对应物）。
pub(crate) mod eventloop;
mod call;
mod vm_bridge;
mod vm_exec;
pub(crate) mod util;
pub(crate) mod varmap;
// D1 变量表重写步骤 1（specs/ARCH-DESIGN-20261126.md D1）：基础设施先
// 落（本模块自带测试）；读写面接线在步骤 1 迁移提交接入——接线后该
// 模块顶部的 dead_code 暂免收窄到未接线句柄 API。
pub(crate) mod vararena;
pub(crate) mod tclhash;
pub(crate) mod dbgtrace;
pub(crate) mod cmd_table;
pub(crate) mod tip280;

// Re-export utilities so command modules can reach them via `super::super::glob_match`
pub(crate) use util::{split_array_ref, glob_match};
pub(crate) use varmap::{VarMap, VarSet};

pub use vm_exec::{add_interp_teardown_hook, set_bytecode_disabled, set_bytecode_retire_hook, set_interp_teardown_hook, set_proc_body_executor, set_proc_precompile_hook, ByteCodeRetireHook, InterpTeardownHook, ProcBodyExecutor, ProcPrecompileHook};

use crate::command::{CommandFunc, CommandCategory, CommandMeta};
use crate::value::Value;
use rtcl_parser::ByteCode;

use crate::interp::varmap::{FxHashedMap as HashMap, FxHashedSet};
use std::cell::{Cell, RefCell};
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
    /// TIP #280 invisible continuation-line offsets for `self.body` (`None`
    /// when body has no collapsed `\<newline>`s).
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
    Frame { frame_index: usize, var_name: perf_guard::SymId },
    /// The link's target was destroyed by a `namespace delete` (or the
    /// containing array was unset) while the alias was live.  Reads keep
    /// working against the alias's seeded local copy; writes error
    /// (tclsh 8.6.17).  `array` distinguishes the two error messages.
    /// `was_global`: the target was a GLOBAL key (`::ns::v`/`g(e)`) —
    /// the read fallback may consult `globals[target]`; a frame-local
    /// dead target must NOT (a same-named global element would leak
    /// through an alias that never pointed at it — trv_p11 upvar-elem
    /// 的帧局部占位 `arr(1)` vs 全局 `arr(1)`).
    Dead { array: bool, was_global: bool, target: String },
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

/// A procedure call frame.
#[derive(Debug, Clone)]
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
    pub tailcall: Option<Vec<String>>,
    /// `info level 0` for this frame: the invocation words as dispatched
    /// (as-typed command name + evaluated arguments).  Stored raw —
    /// rendering the list form cost an allocation + quoting walk per call
    /// that the ~never-asked `info level 0` doesn't justify (tclsh renders
    /// from the live argv on demand).  [`frame_level0`] renders it.
    /// A plain reused buffer: the frame pool carries the allocation across
    /// calls (cleared, not dropped — a proc call pays no Vec malloc for
    /// this), and emptiness doubles as "not a bound invocation" (a
    /// dispatched command always has at least its name word).
    pub level0: Vec<Value>,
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
    Value::from_list(&frame.level0).as_str().to_string()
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

pub struct Interp {
    /// D1 步骤 1（specs/ARCH-DESIGN-20261126.md D1）：全局变量表
    /// arena——`globals` 平表 + `phantom_globals` + `array_globals`
    /// （连带全局域 `elem_counts`）三合一的权威存储（步骤 1-4 的镜像
    /// 与 debug 对拍于步骤 5 退役——单一权威）。读写经 vars.rs 的
    /// global_* 咽喉；每命名空间一张的拆分随步骤 2/3。
    pub(crate) var_arena: vararena::VarArena,
    /// 顶层 slot 单元执行中（Some = 激活；exec_bytecode 进出管理）。
    pub(crate) top_slots: Option<TopSlots>,
    /// True while the :: table's ARRAY entries hold ONLY the startup
    /// arrays (`env`, `tcl_platform`): the per-op array guards in get_var/
    /// set_var/read_var then skip their `contains` probe entirely —
    /// the startup arrays make the guard permanently hot, and the
    /// probe was ~10% of var-heavy loops (dloop/oo profiles).  Every
    /// mutation site maintains the flag (inserts of any other name
    /// clear it; removals recompute — both are cold paths).
    pub(crate) arrays_env_only: bool,
    /// `array default` values (TIP 508, tclsh 9.1): keyed by the same
    /// stamp key as the array-search state (`G:name` / `F<idx>:name`).
    /// Consulted on element-miss reads (the default is NOT materialized:
    /// `info exists` stays 0, `array size` uncounted) and cleared at
    /// array removal (`loc_remove_array`) and frame death.
    pub(crate) array_defaults: VarMap<Value>,
    /// `const`-marked variables at the global level (tclsh 9.1's
    /// VAR_CONSTANT).  Frame-scoped marks ride [`CallFrame::consts`].
    pub(crate) const_globals: Vec<String>,
    /// Procedure call frames (empty at global level).  Boxed: a `CallFrame`
    /// is ~264 bytes and pool-pop/frame-push/frame-pop/pool-push moved the
    /// whole struct four times per call (a memcpy each — the fib profile's
    /// memmove bucket); boxing makes those moves 8-byte pointer copies while
    /// the box itself rides the pool.
    // Deliberate Box: see above — frame moves must stay pointer copies
    // (the pool rides them per call); clippy's size heuristic disagrees.
    #[allow(clippy::vec_box)]
// perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) frames: Vec<Box<CallFrame>>,
    /// Recycled call frames: proc return pushes its (emptied) frame here
    /// and the next call pops it, keeping the locals-map allocation and
    /// its capacity across calls (tclsh keeps one frame arena per
    /// interpreter; recursion depth bounds the pool naturally).
    // Deliberate Box: same as `frames` — the recycled frame must not be
    // memcpy'd on pool pop/push.
    #[allow(clippy::vec_box)]
// perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) frame_pool: Vec<Box<CallFrame>>,
    /// Recycled bytecode-executor states (vm_exec): every exec_bytecode
    /// call borrows one and returns it emptied, so proc calls pay no
    /// fresh stack/loops/bodies/scratch allocations.
    pub(crate) vm_pool: vm_exec::VmPool,
    /// 统一命令表（ARCH-TODO §5 step-2 / B1-a）：命令的权威存储（四
    /// 张 kind 子表）+ 每命名空间 Tcl 力学序表（枚举序的源）+ 表世代
    /// （解析缓存老化）。注册/定义/rename/ensemble/import 的写入经
    /// `note_insert` 漏斗，注销经 `note_delete` 漏斗——序表无墓碑。
    pub(crate) cmd: cmd_table::CommandTable,
    /// Command category metadata.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) command_categories: HashMap<String, CommandCategory>,
    /// Command metadata (usage + help) for built-in and registered commands.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) command_meta: HashMap<String, CommandMeta>,
    /// 运行时预置层加载中（内嵌 stdlib.tcl / ui.tcl 的 eval 期间置位）。
    /// M4「定义即编译」的排除面：预置层是 rtcl 的 rumble 层对应物
    /// （Racket CS 的 runtime 层构建期编译、不随进程重编）——每进程
    /// `Interp::new` 都重放同一批 proc 定义，预发射只产生纯启动税
    /// （实测 ~2-3ms/进程，29 个 stdlib proc × emit），且 stdlib proc
    /// 极少是用户负载的热点；保持它们的调用时编译（既有路径）。用户
    /// 脚本（含 source 的用户库）不受影响——定义即编译照常。
    pub(crate) in_rt_prelude: bool,
    /// Namespace creation order (`namespace children` replay).
    pub(crate) ns_order: Vec<String>,
    /// Live coroutines (`coroutine name cmd` → record).  A suspended
    /// record owns the coroutine's frames and the frozen bytecode-level
    /// chain (innermost last); a running record is empty (state lives in
    /// [`Interp::coro_ctx`]).
    pub(crate) coroutines: VarMap<crate::interp::commands::coro::Coroutine>,
    /// Context of the coroutine currently RUNNING on this interpreter:
    /// its record key, the frames-base at entry (frames above belong to
    /// the coroutine) and the pending suspend value.
    pub(crate) coro_ctx: Option<crate::interp::commands::coro::CoroCtx>,
    /// Suspend chain: bytecode levels that unwound on
    /// [`Error::Suspend`] freeze their executor state here, innermost
    /// first; the collector moves it into the coroutine record.
    pub(crate) coro_chain:
        Vec<(Rc<rtcl_parser::ByteCode>, vm_exec::SuspendedState)>,
    /// Host-declared extension modules (`dynmod`): pre-instantiated by
    /// the host (wasm side modules via rtcl-wasm's `register_module`),
    /// attached to the command table by `load` / detached by `unload`.
    pub(crate) dyn_modules:
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
        varmap::FxHashedMap<String, commands::dynmod::DynModule>,
    /// 文件系统数据面服务（HostFs）：file/open/source/glob/cd/pwd 的
    /// std::fs 直连点经此路由（§10quinter——通道协议面留原生，数据面
    /// 走宿主）。默认 NativeFs（std::fs，行为与路由前逐字一致）；
    /// wasm 宿主经 set_host_fs 注入 JS 实现。
    #[cfg(feature = "std")]
    pub(crate) host_fs: Box<dyn crate::host::HostFs>,
    /// Command-name resolution cache (tclsh's resolved-command tokens):
    /// outer key = the namespace the resolution ran in, inner key = the
    /// invocation name as written.  Both levels probe with `&str`, so a
    /// hit costs two Fx hashes and zero allocations.  Entries carry the
    /// command-table generation they resolved under; every mutation of
    /// `entries`（命令表）/`aliases` bumps
    /// [`Interp::cmd_generation`], ageing every entry out at once.
    /// Bounded (`cmd_cache_len` cap, clear on overflow) — wasm32 is a
    /// target.
    pub(crate) cmd_cache: VarMap<VarMap<CachedCmd>>,
    /// Root-namespace (`::`) half of the resolution cache: the common
    /// global-scope case resolves with ONE probe instead of the two-level
    /// map's two (the outer probe re-hashed `"::"` for every dispatched
    /// command — ~3% of the fib profile).  Shares `cmd_cache_len` and the
    /// generation ageing with the two-level half.
    pub(crate) cmd_cache_root: VarMap<CachedCmd>,
    /// Number of inner entries across `cmd_cache` (cheap overflow check;
    /// the cap keeps the clear-on-overflow amortised).
    pub(crate) cmd_cache_len: usize,
    /// 站点级基槽提示（P2″）：按执行点位 `pc & (WAYS-1)` 直接映射的单格
    /// 提示，元素变量读写命中即跳过根表 `slot_of`。每格以槽代数+键字节
    /// 复核（纯提示，重入/覆写安全）。非站点面（eval/命令）走根表自带的
    /// 2 路提示。
    base_site_hints: [Cell<(u32, u32)>; BASE_SITE_WAYS],
    /// `variable`-link resolution memo: current namespace → declared name →
    /// (canonical variable key, parent-namespace part).  The resolution is
    /// a pure string function of (ns, name) — a hot loop's `variable acc;`
    /// re-ran `qualify`/`normalise`/`parent_of` (three allocations) on
    /// every call, ~25% of an OO method-call benchmark whose bodies carry
    /// the link prefix.  The LIVE checks around it (parent exists, the
    /// owning namespace's variable-set insert, the per-frame upvar link)
    /// stay per-call.  No invalidation is needed; bounded like the other
    /// caches (wasm32 is a target).
// perf-lint:expect(PERF001, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
// perf-lint:expect(PERF001, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    pub(crate) var_link_cache: VarMap<VarMap<(perf_guard::SymId, perf_guard::SymId)>>,
    /// 内建名 → 内建 fn 的合并底表（`canonical_builtin_fn` 的 O(1) 探
    /// 针）：首探惰性构建一次，`Rc` 共享只读——命令表集是进程内静态
    /// （同 register_builtins 的 cfg 门），永不失效。见 registry.rs。
    pub(crate) canonical_builtins: core::cell::RefCell<Option<Rc<registry::CanonMap>>>,
    /// Parse-tree cache: script text → AST (with the source text the
    /// commands' spans point into; the key `Rc<str>` shares the unit's
    /// source allocation).  Parsing is a pure function of the text
    /// (substitution happens after parse), so a cached tree is
    /// interchangeable with a fresh parse; bodies re-evaluated per
    /// call/iteration (procs, loops) skip re-tokenization.  Entries are
    /// bounded (see `eval`) — wasm32 is a target.
// perf-lint:expect(PERF001, reason = "namespace identity on per-command paths — 阶段 4 NameId 迁移候选")
// perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) parse_cache: HashMap<Rc<str>, Rc<rtcl_parser::ScriptUnit>>,
    /// Compiled-form cache: script text → bytecode (keyed by the same
    /// shared source allocation as [`Interp::parse_cache`]).  Compiled
    /// once per cached text; the executor reproduces the tree-walk's
    /// frames exactly (see `vm_exec`), so a cached unit running op-by-op
    /// is interchangeable with the AST walk.  Bound and cleared together
    /// with the parse cache (see `eval`).
// perf-lint:expect(PERF001, reason = "namespace identity on per-command paths — 阶段 4 NameId 迁移候选")
// perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) bytecode_cache: varmap::FxHashedMap<Rc<str>, Rc<rtcl_parser::ByteCode>>,
    /// Approximate byte budgets for the compile caches (embedding
    /// high-water guard): source/AST, bytecode, materialised literal
    /// values, lambda bodies and expression-verdict entries.
    pub(crate) parse_cache_bytes: usize,
    pub(crate) bytecode_cache_bytes: usize,
    pub(crate) const_pool_bytes: usize,
    pub(crate) lambda_code_cache_bytes: usize,
    pub(crate) expr_check_cache_bytes: usize,
    /// Loop-body memo: recent body `Value`s handed to
    /// [`Interp::eval_body_value`] plus their compiled forms — a pointer
    /// compare replaces `eval`'s two full-text cache hashes on every hit
    /// (while/for/foreach bodies, `time` scripts).  32 slots, not one
    /// (D3 F6：三层以上嵌套循环的驻留集不再互相挤出): `for` alternates
    /// body and next scripts every iteration, and each nesting level
    /// keeps its own body/next resident (tclsh instead compiles loop
    /// bodies inline into the surrounding bytecode and pays nothing per
    /// iteration).  Eviction never tree-falls (F3/F5 invariant): the
    /// miss path recompiles through `eval`'s cache gates.
    pub(crate) body_memo: std::collections::VecDeque<(Value, Rc<rtcl_parser::ByteCode>)>,
    /// F3：epoch 失配体的重编译 memo（键 = 失配单元的 `Rc` 身份——
    /// stale 副本被条目钉住所以键不悬垂；体重定义后旧键随 FIFO 有界
    /// 驻留，上限 [`crate::interp::vm_exec`] 侧 `STALE_RECOMPILE_MAX`）。
    /// 值 = 当前世代的重编译产物（epoch 戳对齐消费门，跨代即废）。
    pub(crate) stale_recompiles:
        std::collections::VecDeque<(Rc<rtcl_parser::ByteCode>, Rc<rtcl_parser::ByteCode>)>,
    /// Compiled lambda bodies keyed by the apply term string — the term
    /// IS the lambda's identity, so params/body/bytecode are pure
    /// functions of it (tclsh caches the compiled form on the lambda
    /// obj).  Bounded like the parse cache (wasm32 is a target).
// perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
// perf-lint:expect(PERF004, reason = "pool pop/push moves an 8B pointer, not the ~168B frame/state — deliberate Box (clippy vec_box whitelisted)")
    pub(crate) lambda_code_cache: HashMap<String, Rc<rtcl_parser::ByteCode>>,
    /// Literal value pool: compiled unit (by `Rc` allocation address) →
    /// its constants as ready `Value`s.  `PushConst` then pushes an
    /// Rc bump instead of re-materialising the literal string on every
    /// execution (tclsh keeps literal objects in a table exactly like
    /// this).  The entry keeps the `Rc<ByteCode>` alive, so the address
    /// is unique and stable for the entry's lifetime; bounded with
    /// clear-on-overflow (wasm32 is a target).  A miss simply falls back
    /// to `Value::from_str` — correctness never depends on residency.
    pub(crate) const_pool: HashMap<usize, ConstPoolEntry>,
    /// `check_expr` verdict memo: expr text → `Err(msg)` on syntax error,
    /// `Ok(())` when clean (see `types::expr::eval_expr`).  Pure function
    /// of the text; loop conditions re-check every iteration.
// perf-lint:expect(PERF006, reason = "content-keyed cache with bounded eviction — interning arbitrary script-text keys into a non-evicting arena is an anti-pattern")
    pub(crate) expr_check_cache: varmap::FxHashedMap<String, Result<(), String>>,
    /// Call stack depth (for recursion limit).
    pub(crate) call_depth: usize,
    /// Maximum call depth.
    pub(crate) max_call_depth: usize,
    /// Script-driven re-entry that nests native frames *without* a proc
    /// call: an `unknown`-handler re-dispatch (namespace or ensemble), an
    /// alias chain, a trace callback's evaluation. `call_depth` counts
    /// proc calls and traced builtin dispatches only, so none of these
    /// were bounded — a handler naming itself, `alias a a`, or a ring of
    /// write traces each setting the next variable ran the native stack
    /// out (abort; wasm: a trap that kills the instance). One shared
    /// budget, sized like the recursion limit.
    pub(crate) nest_depth: usize,
    /// 原生栈量规基址（ARCH-DEPTH-ACCOUNTING §4）：Interp::new 时记录
    /// 构造点栈地址；各重入面入口取当前栈地址，消耗 = 基址 − 当前
    /// （x86_64/aarch64 栈向下生长）。门：消耗 > 预算即拒——量规测的是
    /// 真实栈消耗，与面混合无关，复合链（::unknown + namespace eval +
    /// uplevel 等）自动覆盖。wasm 降级不启用（层数门兜底）。
    pub(crate) gauge_base: Cell<usize>,
    /// 量规锚定线程哨兵地址（review M2）：构造线程的 TLS 哨兵地址；
    /// stack_guard 检测异哨兵（异线程）即以当前栈位重锚——嵌入常见
    /// 形态（主线程建引擎、worker 跑脚本）下跨线程栈区地址不可比，
    /// 不重锚则量规恒 0（静默失效）或恒超（假阳 recursion_limit）。
    gauge_tls_addr: Cell<usize>,
    /// 量规字节预算（宿主可设）：默认 1MB（未知线程安全值）。设定后
    /// 向子 interp 传播（对照 set_max_call_depth）。宿主应按承载线程
    /// 的栈尺寸校准——重锚换基不换预算。
    pub(crate) gauge_budget: usize,
    /// 测量桩（临时，架构分析批）：RTCL_NO_LIMITS 置位时三处层数门全
    /// 部失效，用于实测各重入面的原生栈每层成本。不进任何门禁。
    pub(crate) no_limit_dbg: bool,
    /// Eval step budget (A1): commands dispatched since last arm; every
    /// command dispatch charges one step (interpreter `eval_command` and
    /// the VM funnels `invoke_command`/`call` alike — pure control flow
    /// like `while {1} {}` is caught too).
    /// `Rc`: a child interpreter shares its parent's counter.  The budget
    /// then bounds the work of the whole family — with a counter of its
    /// own a child ran forever inside a budget the host had armed (one
    /// created before arming inherited "unlimited", and nested
    /// `interp eval` multiplied the budget by the family's size).
    pub(crate) steps: Rc<Cell<u64>>,
    /// `None` = unlimited (default — zero behavior change); `Some(n)` =
    /// trip past n steps with `ErrorCode::Timeout`. Arming re-zeroes the
    /// counter (nesting-proof: the host arms before each top-level eval).
    pub(crate) max_steps: Option<u64>,
    /// Last result.
    pub(crate) result: Value,
    /// Package registry: name → version string.
    #[cfg(feature = "package")]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) packages: HashMap<String, String>,
    /// `package ifneeded` 登记：name → [(version, script,
    /// source_pkgindex)]（**注册序**——`package versions` 按 oracle 语义
    /// 回放注册序，specs/package.allium
    /// PackageIfneededVersionsListsRegistered；第三元 = 注册发生时正在
    /// source 的 pkgIndex（`package files` 的归属凭证，oracle 跨 require
    /// 归属同形）。require 在 provided 未命中时按最高满足版本取脚本执行。
    #[cfg(feature = "package")]
    pub(crate) packages_ifneeded:
        HashMap<String, Vec<(String, String, Option<String>)>>,
    /// pkgIndex 递归扫描的当前 source 对象（`package ifneeded` 登记时
    /// 捕捉归属——扫描循环置位/清位）。
    #[cfg(feature = "package")]
    pub(crate) pkg_sourcing_pkgindex: Option<String>,
    /// `package prefer`（latest|stable；oracle 默认 stable）。
    #[cfg(feature = "package")]
    pub(crate) package_prefer: String,
    /// `package files` 追踪：name → 装载路径上 source 的文件（pkgIndex
    /// 在前、包主脚本在后——oracle `package files msgcat` 钉形）。
    #[cfg(feature = "package")]
    pub(crate) package_files: HashMap<String, Vec<String>>,
    /// `package unknown ?script?` —— 找不到包时的兜底处理器（init.tcl
    /// 设 `::tcl::tm::UnknownHandler ::tclPkgUnknown`，tm 集成入口）。
    #[cfg(feature = "package")]
    pub(crate) package_unknown_handler: Option<String>,
    /// provide 在册标记（tclPkg.c Package.clientData：SelectPackage
    /// 执行 ifneeded 脚本前置 versionToProvide，循环依赖检测 +
    /// 不良装载除账用；N1 package-3.27..3.30 钉形）。
    #[cfg(feature = "package")]
    pub(crate) package_inprogress: HashMap<String, String>,
    /// Current namespace ("::") at the global level.  `Rc<str>` — a proc
    /// call swaps this to the definition namespace and back, and the swap
    /// is a refcount bump rather than a heap copy; same for the frame's
    /// `ns`/`call_ns` records.  Names built fresh (qualify, ns eval) move
    /// their String in via `Rc::from`, which reuses the allocation.
    pub(crate) current_namespace: perf_guard::SymId,
    /// tclsh's `lookupNsPtr`: the namespace the *next* command dispatch
    /// resolves its command name in, instead of the current one.  Set by a
    /// `tailcall` to anything but a proc (TclNRTailcallEval): the command
    /// is looked up in the namespace of the frame the tailcall ran in and
    /// runs in the caller's.  One dispatch consumes it.
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cmd_lookup_ns: Option<perf_guard::SymId>,
    /// The namespace the command now running was looked up in, while that
    /// is not the current one — i.e. during a command dispatched under
    /// [`Self::cmd_lookup_ns`], after the swap ended.  A command that
    /// resolves its own word again (`my`, the object commands) resolves it
    /// here.
// perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cmd_lookup_in: Option<perf_guard::SymId>,
    /// Which host instance this interpreter is, in the tables its host
    /// keeps *outside* it (the wasm JS callback buckets).  Only the host
    /// sets it; no script can — a dispatch bridge looks the bucket up by
    /// this, never by an argument the script passed.
    pub(crate) host_instance_id: u64,
    /// Interpreter-owned zero-leak symbol arena (`perf_guard::StringArena`):
    /// single contiguous UTF-8 buffer addressed by 4-byte `SymId`, freed on `Drop`.
    pub(crate) syms: std::cell::RefCell<perf_guard::StringArena>,
    /// The root namespace as a shared `Rc` — the namespace of every
    /// global-scope proc, handed out per call without allocating.
    pub(crate) ns_root: perf_guard::SymId,
    /// Known namespaces ("::" always present).
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) namespaces: varmap::FxHashedMap<String, commands::namespace::NamespaceInfo>,
    /// Namespaces in the visibility-removal phase of a two-phase teardown
    /// (`namespace delete`, tclsh NS_DYING): `namespace exists`/require_ns
    /// report them gone, but the entity stays in [`Self::namespaces`] until
    /// the var/command delete traces have all fired — resolution walks the
    /// parent's child table without a flag check (TclGetNamespaceForQualName),
    /// so vars/commands of a dying tree stay reachable from trace callbacks.
    pub(crate) ns_dying: FxHashedSet<String>,
    /// 自删语境（`namespace delete [namespace current]` 后、eval 体尚
    /// 未退出）的**可复活命令名**（ns 全名 → 体帧窗口开始时在该 ns 的
    /// 命令全名集）：窗口内同名重建任一名单上的命令即复活整个 ns
    /// （tclsh 基本语义：basic-15.3——同名 `proc p` 重建后 ns 以新空
    /// 表归位，exists=1；不同名新建命令只在体帧内可解析、随体消亡）。
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) ns_resurrect_cmds: HashMap<String, FxHashedSet<String>>,
    /// D-2 residual (oracle pins 2026-11-29): namespaces REBUILT under a
    /// self-deleted (zombie) namespace during its eval body —
    /// `(zombie qualified, created qualified)` in creation order.  The
    /// zombie's own `namespace eval` frame exit drops the created
    /// registrations and sweeps like the not-rebuilt case (tclsh: the
    /// rebuilt tree dies with the zombie at frame exit —
    /// `namespace eval d {namespace delete [namespace current];
    /// namespace eval d {...}}` leaves NO `d` behind).  An ABS-path
    /// rebuild (`namespace eval ::d`) parents at the root and survives.
    pub(crate) ns_zombie_children: Vec<(String, String)>,
    /// Var flat keys inside the pending-unset window of a teardown (tclsh
    /// UnsetVarStruct's "in-table but undefined" step): reads and `info vars`
    /// miss them, `namespace which -variable` still resolves them (the Var
    /// struct stays in the table until the trace returns).
    pub(crate) var_nuke_pending: FxHashedSet<String>,
    /// Per-namespace `namespace unknown` handler scripts (raw, as given).
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) ns_unknown: HashMap<String, String>,
    /// Per-namespace `namespace path` command-resolution lists (qualified
    /// entries, order = search order).  Resolution walks it after the
    /// parent chain misses (lookup_command_key) — cold path only; a ns
    /// without a path entry costs one hash miss.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) ns_command_path: HashMap<String, Vec<String>>,
    /// per-Interp clock 配置（ARCH-TODO E3：`::tcl::unsupported::clock
    /// ::configure` 的存储面——-validate 接 clock scan 日期校验；oracle
    /// 初始值见 `ClockConfig::default`）。
    #[cfg(feature = "clock")]
    pub(crate) clock_cfg: crate::interp::commands::clock::ClockConfig,
    /// Ensemble rewrite 作用域状态（ARCH-TODO D2：原 thread_local
    /// RefCell 载体——多 Interp 同线程互不可见、Display 副作用由此
    /// 消除；dispatch_ensemble 持有 set/restore 配对，wrong-args 在
    /// 构造点即席渲染）。
    pub(crate) ens_rewrite: Option<crate::error::EnsRewrite>,
    /// ns_split 转发器的调用名（ARCH-TODO D1 主体，2026-12-06）：
    /// WrongArgsMsg 族（array/dict/zlib/binary——wrong-args 于构造点
    /// 组装、render 侧不回看）的拆分形头来源——族 helper 按本字段
    /// 有无判形态（Some = 拆分形，头 = 调用名；None = 顶层形，头 =
    /// 「族 子命令」）。set/restore 配对在 cmd_ns_split_forward。
    pub(crate) ns_split_head: Option<String>,
    /// 标准库装载失败的记录（ARCH-TODO F2：Interp::new 回落「仅内建、
    /// 无标准库」时承载错误文本——库 crate 构造函数不 panic；宿主经
    /// [`Interp::stdlib_load_error`] 查询）。
    pub stdlib_load_error: Option<String>,
    /// Live array searches keyed by the owning array's host handle
    /// (D1 步骤 3：搜索键 = 宿主 VarRef——TableId::Array(宿主句柄)，
    /// 代数守卫使旧数组亡后的残留键不可达；帧宿主随帧出清).
    pub(crate) array_searches: HashMap<vararena::VarRef, ArraySearchList>,
    /// Mutation counters per array (element-set changes invalidate
    /// searches); keyed by the host handle, same as the searches.
    pub(crate) array_stamps: HashMap<vararena::VarRef, u64>,
    /// Container-generation counters per array, bumped on array-level
    /// create/destroy only (`array get` uses them to spot a callback that
    /// destroyed and recreated the array — snapshot elements then skip).
    /// Monotonic stamp bumped on every array container create/delete.
    /// A single interpreter-wide counter replaces a per-array map (which
    /// grew with array-name churn and had no removal path): `array get`
    /// snapshots are conservatively invalidated by any array mutation.
    pub(crate) array_generation: u64,
    /// 持有 trace 集（`Var.traces: Option<Box<TraceSet>>` 在席）的宿主
    /// Var 数——「任意变量 trace 在册」的 O(1) 真源（D1 步骤 4）。快径
    /// 守卫（ts 单元、scalar_top 读写、incr/lappend/append 元素快径、
    /// read_var 免火臂、槽 fast path……）据此让路：>0 走全语义链。
    /// 计数形与旧字符串表的「键 linger」守卫语义逐字同：注册建集 +1；
    /// `trace remove` 只摘记录（空集**留存**——lingering 键形，基线钉
    /// 形：摘净后 upvar-8.7 仍拦）；宿主整体消亡（快照 take/unset 摘
    /// 除/帧清场/ns 清扫）时 −1。方向偏差只可能偏保守（守卫多让路 =
    /// 走全链 = 语义等价，仅慢）。
    pub(crate) n_trace_hosts: usize,
    /// Currently-firing trace targets (tclsh's VAR_TRACE_ACTIVE, D-36):
    /// `W\0{stamp}` for whole-variable fires, `E\0{stamp}\0{elem}` for
    /// element fires.  A fire on an active target is skipped, so a
    /// callback reading/writing its own traced variable cannot recurse.
    pub(crate) trace_guards: trace_invoke::TraceGuards,
    /// `trace add command` registrations (stored; rename/delete traces).
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cmd_traces: HashMap<String, Vec<(Vec<String>, String, String)>>,
    /// `trace add execution` registrations (stored; enter/leave/step traces).
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) exec_traces: HashMap<String, Vec<ExecTrace>>,
    /// Identity counter for [`ExecTrace`] records.
    pub(crate) exec_trace_ids: u64,
    /// 步骤 6b（C 面）：当前单元是 catch 词法体（ByteCode.lexical_ctx
    /// 置位）——循环族分派 reader 的 same_unit 门据此取 frameless 形
    /// （编译等价 tclsh 的 catch 体 inline 语义）。exec_bytecode 按
    /// 单元建立/恢复。
    pub(crate) lexical_ctx_unit: bool,
    /// Shadow epoch for compiled proc bodies: bumped whenever a command
    /// whose *leaf* name matches one of the inline-folded Tier1 commands
    /// (`set`, `if`, `while`, `for`, `expr`, `incr`, `return`, `exit`,
    /// `break`, `continue`) gains, loses, or changes its binding.  Those
    /// folds bypass dispatch, so code compiled under an older epoch must
    /// fall back to the dynamically-resolving tree-walk (namespace-41.1:
    /// `test` compiled `set ::g 0` inline, then `proc set` shadowed it —
    /// tclsh re-resolves and so must we).
    pub(crate) tier1_epoch: u64,
    /// X11/N7.1（tclInterp.c 律，2026-12-07）：子解释器默认名的
    /// **单调计数器**——`interp delete` 释放的名不复用（oracle：
    /// create → delete → create = interp0、interp1），原形取首个
    /// 空闲名造成路径复用（旧 interp0 命令劫持）。Cell（默认名
    /// 闭包走 &Interp）。
    pub(crate) interp_name_counter: core::cell::Cell<u64>,
    /// True while executing a compiled PROC-CONTEXT unit (`locals_mode`:
    /// proc bodies, compiled lambda bodies) — the runtime mirror of
    /// tclsh's compiledLocals context.  DynCall'd commands consult it to
    /// reproduce semantics the compiler bakes in at inline sites
    /// (cmd_catch: a braced body runs lexically — its constructs inline,
    /// loop-variable writes stay plain — instead of as a fresh
    /// dispatched unit).  Cleared at every fresh-unit boundary (`eval`
    /// of a new text), like `lexical_body`.
    pub(crate) in_locals_unit: bool,
    // C1（2026-12-06 94dca009/本批）：六张链接旁表（五张本批物理
    // 退役 + 存活窗口 GC 记账两员见下）——eval 级链接 =
    // [`vararena::VarTable`] 条目上的 [`vararena::Var::link`]（oracle
    // Var.linkPtr），解析面 link_follow 随链；存活窗口 GC 记账 =
    // ns_eval_keep/ns_eval_keep_rebuild（见下）。
    /// Namespace variables kept alive past `namespace delete` because a
    /// live variable link still references them; dropped when the
    /// declaring `namespace eval` exits.
    pub(crate) ns_eval_keep: Vec<String>,
    /// C1 存活窗口（2026-12-06）：同前缀 ns-eval **重建体**入口自
    /// `ns_eval_keep` 移交的（键, 值快照）——旧表变量在重建体退出时
    /// 仅当**值未被重建体改写**才清（oracle ns_zombie_rebuild shape4
    /// 钉形：abs 重建后旧 v=1 死、重建 q=2 存；shape E/F：重建体重声
    /// 明同名 → 新值存）。值快照 = `Value` 克隆（COW 句柄，引用计数）。
    pub(crate) ns_eval_keep_rebuild: Vec<(String, Value)>,
    /// In-flight error protocol state (single owner; see error_state.rs).
    pub(crate) error_state: ErrorState,
    /// X7（upvar-5.4-5.6/N6.1 域）：元素别名访问的 trace **name1 覆盖**
    /// ——链接写/读/unset 的重入/换道面在入径时置位（= 调用词
    /// `x1`），fire_traces 取用即清（take-on-use——trace 回调内层
    /// set 的自有 fire 看到已清的 None，嵌套安全）。同步重入窗内无
    /// 第三方 fire 可窃（别名换道后直落元素写路径）。
    pub(crate) trace_name1: Option<String>,
    /// Newlines between the enclosing script's first line and the script
    /// currently being evaluated by a construct that re-evals a word of
    /// its own source (`while`/`for`/`foreach` bodies): a body command's
    /// parse-relative line + this offset is the line within the enclosing
    /// script, which is what `(procedure ... line N)` must report (tclsh
    /// keeps one absolute line table).  0 at script level.
    pub(crate) line_offset: usize,
    /// Line of the command currently dispatching (parse-relative).
    pub(crate) cur_cmd_line: usize,
    /// X15 词级行的**增量基线**（sync_interp_site 每分派写）：当前命令
    /// 的 span 起点 + 其单元绝对行——词 span 的行 = 基线行 + 命令头到
    /// 词起点的换行数（窗口 = 单命令内几个字节；整文件 O(偏移) 全扫
    /// 曾把 startup 打成平方级——X15 回归钉形）。
    pub(crate) cur_cmd_base_pos: usize,
    pub(crate) cur_cmd_base_line: usize,
    /// Line of the command currently dispatching **absolute in the
    /// current unit**（树走 = cmd.line + line_offset；VM = entry_offset +
    /// site.line）——运行时 expr 求值器的括号行重定基以它为基
    /// （tclsh 编译单元的行表 = 单元绝对行；site.line_rel 是括号内容
    /// 相对行，单 Cmd token 表达式留在运行时求值器时以此为准）。
    pub(crate) cur_cmd_line_abs: usize,
    /// X15/info-frame 续行律（2026-12-08）：当前**外层命令**（非括号
    /// 嵌套内）的起始行——level 0 的 line 键 = 命令起始行（oracle C
    /// 钉形：`return \<nl>[info frame 0]` 全命令记起始行 9 非内层行
    /// 10）。Sub 区内的 BeginCmd 不推进（owner 保持外层）。
    pub(crate) cur_owner_line_abs: usize,
    /// X15/info-frame 锚点律（2026-12-08）：当前 eval 串 line 1 的
    /// **eval 场绝对行**（cmd_eval 入场 = eval 命令的 cur_cmd_line_abs；
    /// 出场恢复，嵌套 eval 层叠）。eval 串内 def 的单元锚 = 本值 +
    /// 串内行 - 1（oracle UE 钉形 = eval 场行；errorInfo 的 eval 体行
    /// 保持脚本相对——站点行不动，锚点单独携带）。0 = 非_eval 语境。
    pub(crate) eval_base_abs: usize,
    /// X13/timer-8.2（oracle bgerror 律，2026-12-08）：本 interp 的后台
    /// 错误 handler 命令前缀原文（`interp bgerror {} prefix` 设置）。
    /// None = 缺省面（::tcl::Bgerror / stderr 转储）。事件回调错误时
    /// 在席即分发 prefix + (msg, options)——stderr 转储被顶替。
    pub(crate) bgerror_handler: Option<String>,
    /// Raw source of each word of the command currently dispatching,
    /// aligned with its arguments — braced/quoted script words carry their
    /// delimiters, letting constructs recover their body's line offset.
    /// Spans resolve through [`Interp::cur_source`]; borrowed from the
    /// owning unit/AST (see [`WordSrcs`]) so per-command save/restore is
    /// a pointer copy, not a refcount bump.
    pub(crate) cur_cmd_word_srcs: util::WordSrcs,
    /// Source text of the command currently dispatching, for constructs
    /// that need the raw invocation (`info level 0` inside
    /// `namespace eval`).  Span into [`Interp::cur_source`].
    pub(crate) cur_cmd_text: rtcl_parser::SrcSpan,
    /// exec trace 专帧文本覆写（errframe 批）：ensstep 改写形经
    /// ens_step_dispatch → dispatch_dynamic 分派，被派发词向量是改写形
    /// （`::ue a`）而非当前源码命令——step fire 的
    /// `(enter/leave trace on …)` 帧文本须随之（oracle f2g 钉形）。
    /// 仅改写形分派窗内置位（调用方置/清），其余 fire 缺省取
    /// `cur_cmd_text` 源码片段。
    pub(crate) step_frame_override: Option<String>,
    /// Source text of the script unit the currently dispatching command
    /// was parsed from — [`Interp::cur_cmd_text`] and
    /// [`Interp::cur_cmd_word_srcs`] are spans into it.  Shared with the
    /// parse cache: swapping it per dispatch is a refcount bump.
// perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
    pub(crate) cur_source: Rc<str>,
    /// TIP #280 invisible continuation-line offsets of the currently executing
    /// unit (`code.cl_locs` during bytecode execution; `None` otherwise).
    pub(crate) cur_cl_locs: Option<Rc<[u32]>>,
    /// `info level 0` inside `namespace eval`: the ns-eval command's
    /// source text, one entry per live `namespace eval` (tclsh's
    /// namespace-eval varFrame is visible to `info level 0`).
    pub(crate) ns_level0: Vec<String>,
    /// The qualified namespace of each live `namespace eval`, parallel to
    /// [`Interp::ns_level0`] — uplevel's scope chain needs the target's
    /// namespace, not just its level-0 text.
    pub(crate) ns_stack: Vec<String>,
    /// TIP #280 unique frame identities parallel to [`Interp::ns_stack`].
    pub(crate) ns_frame_ids: Vec<u64>,
    /// TIP #280 monotonic allocator for non-zero `CallFrame` / `ns_eval` IDs.
    pub(crate) next_frame_id: u64,
    /// TIP #280 physical active CallFrame (`iPtr->framePtr` in Tcl 9.1 — NOT
    /// popped by `uplevel`): `(frame_id, proc_name, lambda_term)`.
    pub(crate) phys_call_frame: (u64, Option<Rc<str>>, Option<Rc<str>>),
    /// TIP #280 command-frame stack (`iPtr->cmdFramePtr` in Tcl 9.1).
    pub(crate) cmd_frames: Vec<tip280::CmdFrame>,
    /// Number of synthetic file-context body frames currently open.  Only
    /// the outermost inline/dispatched body of a top-level file command is
    /// a distinct `info frame` level; nested constructs share that unit.
    pub(crate) file_body_depth: usize,
    /// tclsh `iPtr->numLevels`: command invocations currently on the
    /// evaluation stack.  A dispatched command counts for its whole run
    /// (its body's commands dispatch deeper); compiler-inlined ops (the
    /// tier1 `set`/`incr`/loop forms) never dispatch and add none — the
    /// same shape tclsh's bytecode has.  `recursionlimit` is enforced
    /// against this at every command start (TclInterpReady), and
    /// `interp recursionlimit` compares it for the fallback error.  This
    /// is the single depth metric — script evaluation levels add nothing
    /// (tclsh's Tcl_EvalEx does not bump numLevels either).
    pub(crate) num_levels: usize,
    /// 协程挂起展开中的 CmdFrame 停放位（oo-22.3-6/X15）。cmd_yield/
    /// cmd_yieldto 置位后，suspend 错误沿协程自身栈展开，各边界
    /// （call_proc/catch/uplevel…）的 pop_cmd_frame 把弹出的帧改道
    /// 入此栈（它们全部属于协程帧链——tclsh 的 CmdFrame 随 ExecEnv
    /// 冻结同构）；collect_suspend 取走随记录冻结，resume 回放时压回
    /// cmd_frames。None = 非挂起展开（pop 照常丢弃）。
    pub(crate) coro_suspend_park: Option<Vec<tip280::CmdFrame>>,
    /// TIP #280 literal-argument provenance table (`iPtr->lineLAPtr` in Tcl 9.1).
    pub(crate) line_la: HashMap<usize, tip280::LiteralArgLoc>,
    /// TIP #280 total commands executed in this interpreter (`info cmdcount`).
    pub(crate) cmd_count: u64,
    /// X13/io.test（2026-12-09）：事件处理器内的 `exit`（tclsh 律 = 立即
    /// 终止进程）。处理器错误面（bgerror/stderr 转储）不适用 Exit 完成——
    /// 转存于此，vwait/update 泵出场时作为 Exit 完成上抛（CLI 的
    /// decode_toplevel_flow → TopExit 终止进程）。
    pub(crate) pending_exit: Option<i32>,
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
    pub(crate) lexical_body: bool,
    /// eval 递归深度（0 = 最外层——文件/REPL 顶层；≥1 = 嵌套 eval）。
    /// 顶层 slot 编译只在深度 0 生效（嵌套体 eval 的变量链接语义
    /// ——dict update/with 的别名——依赖非 slot 编译）。
    pub(crate) eval_depth: usize,
    /// Pending "the next `eval` is part of the current proc body unit"
    /// request (see [`Interp::lexical_body`]).
    pub(crate) next_eval_lexical: bool,
    /// 每个活动 `namespace eval` 的调用词重建文本（CALL 条目载荷；
    /// 与 [`Interp::ns_stack`] 平行），不是 ns_level0 的源文本。
    pub(crate) ns_call_text: Vec<String>,
    /// 下一次 call_proc 是否由 `next` 调起：tclsh 的下一实现帧 usage
    /// 词是 `next`（`wrong # args: should be "next x"`），且合成的方法
    /// 名参数不进 usage。
    pub(crate) frame_next_call: bool,
    /// 当前脚本单元是否处于**文件执行语境**（tclsh 的 TclEvalEx 逐命令
    /// 路径：`rtcl -f` 的文件、`source` 的文件）。tclsh 的文件脚本经
    /// TclNREvalFile → TclEvalEx 逐命令执行：每条顶层命令经
    /// Tcl_EvalObjv 分派，出错时由该命令所在脚本层的错误路径记帧
    /// （tclBasic.c:5613）——文件级 if/while/for 字面体的体错误因此多记
    /// `("while"/"for" body line N)` + 命令 invoker 帧；catch/proc 体等
    /// 编译语境则全部内联、只记最内层命令。arm 由文件入口设置，
    /// eval_impl 逐单元消费（嵌套 eval/catch 体 = 编译语境 = false）。
    pub(crate) in_file_script: bool,
    /// [`Interp::in_file_script`] 的入口武装位（文件入口 set，首个
    /// eval_impl 消费）。
    pub(crate) file_script_armed: bool,
    /// 下一次 call_proc 建 **objc=0 特殊帧**（tclsh 析构器帧）：
    /// `info level 0` 为空、错误日志事件不追加 CALL。
    pub(crate) frame_level0_empty: bool,
    /// Current script name (for info script).
    #[cfg(feature = "std")]
    pub(crate) script_name: String,
    /// Channel table (stdin/stdout/stderr + opened files/pipes).
    #[cfg(feature = "std")]
    pub channels: crate::channel::ChannelTable,
    /// Background `exec ... &` children: retained so their handles are not
    /// leaked and so `try_wait` can reap zombies (Tcl's detached-process
    /// reaper model, on the event-loop tick / before the next spawn).
    #[cfg(feature = "exec")]
    pub(crate) background_children: Vec<std::process::Child>,
    /// Exit status (raw) of background children already reaped before a
    /// `wait` asked for them (exec/update/Drop reap finished children):
    /// pid → raw status. Read by `wait`, cleared past a cap.
    #[allow(dead_code)]
    pub(crate) child_status: HashMap<u32, i32>,
    /// 宿主控制台服务：无 `io` 特性构建里 `puts` 的 stdout/stderr 落点
    /// （原生 stdio，或 wasm 宿主注入的 JS 实现）。
    /// `Rc`: a child interpreter shares its parent's (a child with the
    /// default one dropped every `puts`).
    pub(crate) console: Rc<dyn crate::host::HostConsole>,
    /// 宿主 HTTP 服务：`http::*` 词表层的 native 落点（缺省
    /// [`crate::host::NullHttp`]——请求即报"网络服务不可用"；rtcl-cli 的
    /// `net` feature 注入 reqwest 实现；wasm 走 JS 桥，不经此处）。
    pub(crate) http: Box<dyn crate::host::HostHttp>,
    /// 进程执行服务（wasm 外部命令）：`None` → 该宿主不提供 exec。
    pub(crate) exec: Option<Box<dyn crate::host::HostExec>>,
    /// 宿主文件 fd 源（[`crate::host::HostFdFs`]）：exec 重定向把路径
    /// 变成 `HostFd` 放进子进程 fd 表（`None` → 该宿主不提供文件 fd）。
    /// 与上方 `host_fs`（数据面通道服务）是平行的兄弟接缝，见 host.rs。
    pub(crate) fd_fs: Option<Box<dyn crate::host::HostFdFs>>,
    /// 宿主作业表（`exec &` / `job *`）；`None` → 不支持后台作业。
    pub(crate) jobs: Option<Box<dyn crate::host::HostJobs>>,
    /// 时钟服务：`after`/`vwait`/`time` 的 now/sleep 落点
    /// （原生 `Instant`，或 wasm 宿主注入的 JS 实现）。
    /// `Rc`: a child interpreter shares its parent's (a child with the
    /// native one trapped on every `after`/`vwait`/`time` on a host that
    /// has no native clock — wasm).
    #[cfg(feature = "std")]
    pub(crate) clock: Rc<dyn crate::host::HostClock>,
    /// Alias definitions (name → target + prefix args).
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) aliases: HashMap<String, commands::introspect::AliasInfo>,
    /// Reference table for ref/getref/setref.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) references: HashMap<String, commands::introspect::RefInfo>,
    /// Next reference ID counter.
    pub(crate) next_ref_id: u64,
    /// Saved command definitions for upcall support.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) saved_commands: HashMap<String, commands::introspect::SavedCommand>,
    /// Set of tainted variable names.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) tainted_vars: HashMap<String, bool>,
    /// Execution trace callback script (xtrace). Empty = disabled.
    pub(crate) xtrace_callback: String,
    /// E 批：本解释器的登记表主键（线程级事件环路的 InterpId——
    /// Interp::new 取号；事件的所有者句柄即此 id + 树根名字链，见
    /// eventloop.rs）。after/timer 队列、泵批、停止旗全部**线程级**
    /// （tclTimer.c ThreadSpecificData 律）——本结构不再各自持有。
    pub(crate) id: u64,
    /// 事件处理器调用深度（handler 内可重入 vwait/update——缓冲 ready
    /// 面在递归事件循环里可再触发，tclTimerProc 律；io-54.1）。
    pub(crate) event_handler_depth: usize,
    /// `expr rand()/srand()` 的 LCG 种子（tclBasic.c iPtr->randSeed 对应
    /// 物——Park-Miller 16807/2^31-1；None = 未初始化，首个 rand 取时钟
    /// 面。X13/zlib-7.8 的 rand 面单源）。
    pub(crate) rand_seed: std::cell::Cell<Option<i64>>,
    /// 后台 `chan copy -command` 任务（tclsh TclCopyChannel 模型）：
    /// 调度即挂起、事件循环（update/vwait）泵送、回调收累计数。
    /// 门随类型走 `io`（chan_io 模块）；std-without-io 组合（wasm
    /// guest：std+regexp-lite+clock）不携带。
    #[cfg(feature = "io")]
    pub(crate) copy_jobs: Vec<commands::chan_io::ChanCopyJob>,
    /// `socket -server` 回调命令前缀（通道 id → 列表词）。通道关闭时由
    /// 事件泵惰性清除（close 命令面无 server 概念）。
    #[cfg(feature = "net")]
    pub(crate) server_callbacks: HashMap<crate::channel::ChannelId, Vec<String>>,
    /// Child interpreter table for `interp` command, keyed by the
    /// interpreter's name.  `None` while the interpreter is
    /// being evaluated (`interp eval` takes it out so that it and its
    /// parent are two separate values; the evaluating frame owns it) —
    /// the name still exists meanwhile.
    #[cfg(feature = "std")]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) child_interps: HashMap<String, Option<Box<Interp>>>,
    /// Commands `interp hide` took away.  Hidden means gone from every
    /// table an invocation resolves through — a script in this
    /// interpreter gets `invalid command name` — until `interp expose`
    /// puts them back; only the master's `interp invokehidden` reaches
    /// them meanwhile.  (the oracle `interp hide` set is another thing:
    /// a listing filter for host bridges, invokable as ever.)
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) hidden_cmds: HashMap<String, commands::interp_cmd::HiddenCmd>,
    /// `interp create -safe`: the commands that could reach outside
    /// this interpreter are hidden.
    pub(crate) is_safe: bool,
    /// Aliases whose words run in another interpreter (`interp alias
    /// this name {} target …`): the command name and where the words run.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) cross_aliases: HashMap<String, commands::interp_cmd::CrossAlias>,
    /// The interpreter whose table this one is in — null for the one no
    /// other holds.  A child lives inside its parent, so the pointer is
    /// good for as long as this interpreter is.
    #[cfg(feature = "std")]
    pub(crate) owner: *mut Interp,
    /// An alias renamed in this interpreter: the name it was made under
    /// (which still names it, tclsh's alias token) → the key it is under.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) alias_tokens: HashMap<String, String>,
    /// The command of each child interpreter, by the name it goes by —
    /// it follows a `rename` — to the interpreter's name in the table.
    #[cfg(feature = "std")]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) interp_path_names: HashMap<String, String>,
    /// One-shot variable-link list for the next `call_proc` frame: the OO
    /// method dispatcher hands its owner's `variable` declarations over
    /// and `call_proc` installs the links at frame setup — the same
    /// triple the `variable` command performs (alias entry, per-name slot
    /// aliasing, seed-if-exists), minus a dispatched command per variable
    /// per call.  Prefix errors are unreachable: declaration names are
    /// validated by the `variable` define word and object namespaces
    /// always exist.
    pub(crate) frame_prelink: Option<FramePrelink>,
    /// One-shot level-0 word override for the next `call_proc` frame
    /// (`apply` renders `info level 0` as `apply {<term>} <args...>`,
    /// which the plain arg-list form can't express).
    pub(crate) frame_level0_args: Option<Vec<Value>>,
    /// TclOO object-system state (`oo::` commands, objects, classes).
    pub(crate) oo: commands::oo::OoState,
    /// ZipFS 挂载注册表（`zipfs` 命令族 + //zipfs:/ 路径的 file 面）。
    pub zipfs: crate::zipfs::ZipFs,
    /// ::unknown 处理中的缺失命令名（镜像 Tcl 级 UnknownPending）：
    /// 同名再入不触发 unknown 回落（改报 plain invalid command——
    /// tclsh 的编译体 fold op 对同形缺失直报、不经 unknown）。
    pub(crate) unknown_pending: crate::interp::varmap::FxHashedSet<String>,
    /// Reflected channels created by `chan create`, keyed by handle
    /// (`rc0`, `rc1`, ...). Reads/writes route through the handler script.
    #[cfg(feature = "io")]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) reflected: HashMap<String, commands::chan_io::ReflectedChannel>,
    /// Deferred background-error dumps (reflected `chan postevent` 派发的
    /// 处理器脚本错误——tclsh 的 Tcl_BackgroundException 面：报错不落
    /// stderr、排入后台队列，下一次事件循环进场（update / update
    /// idletasks / vwait / pump_events）才转储；脚本不经事件循环直接
    /// 结束则静默。事件泵（sockev 批的通道处理器路径）不受影响——其
    /// 错误仍当场转储（既有钉形）。
    #[cfg(feature = "io")]
    pub(crate) pending_bg_dumps: Vec<String>,
    /// `Tcl_BackgroundException` 队列：错误值 + return options，由下一次
    /// 事件循环（update / update idletasks / vwait）经 bgerror 面分发。
    /// OO 隐式销毁（rename 空名 / namespace delete / 类级联析构）的析构
    /// 器错误即此面（tclOO.c:1448）；显式 `destroy` 方法仍同步传播。
    pub(crate) pending_bg_errors: Vec<BackgroundError>,
    /// Transforms pushed with `chan push`, keyed by the channel handle they
    /// wrap.
    #[cfg(feature = "io")]
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) transforms: HashMap<String, commands::chan_io::ChannelTransform>,
    /// `zlib stream` objects keyed by their instance command name
    /// (`::tcl::zlib::streamcmd_N`); `close` removes both the entry and
    /// the command.  Unconditional: the zlib command family is a
    /// Standard-cat builtin (no feature gating).
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub(crate) zlib_streams: HashMap<String, commands::zlib::ZStreamState>,
    /// `zlib stream` creation counter — names run streamcmd_1, _2, ...
    /// (oracle-pinned: the first stream in an interp is streamcmd_1).
    pub(crate) zlib_stream_seq: u64,
}

/// E 批退役：TimedEvent 迁线程级队列（eventloop::OwnedEvent——事件
/// 携带所有者句柄）。
impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

impl Interp {
    /// Create a new interpreter.
    pub fn new() -> Self {
        Self::new_with_oo_counter(Rc::new(Cell::new(0)))
    }

    /// Create a new interpreter sharing `oo_counter` with its parent tree
    /// (tclOO.c `tsdPtr->nsCount`: child interpreters advance the same
    /// `::oo::ObjN` / `creationid` sequence).
    pub(crate) fn new_with_oo_counter(oo_counter: Rc<Cell<usize>>) -> Self {
        let mut syms = perf_guard::StringArena::new();
        let root_ns_init = syms.intern("::");
        let current_ns_init = root_ns_init;
        let mut interp = Interp {
            var_arena: vararena::VarArena::new(),
            arrays_env_only: true,
            array_defaults: VarMap::default(),
            const_globals: Vec::new(),
            array_searches: HashMap::default(),
            array_stamps: HashMap::default(),
            array_generation: 0,
            n_trace_hosts: 0,
            trace_guards: trace_invoke::TraceGuards::default(),
            cmd_traces: HashMap::default(),
            exec_traces: HashMap::default(),
            exec_trace_ids: 0,
            lexical_ctx_unit: false,
            tier1_epoch: 0,
            interp_name_counter: core::cell::Cell::new(0),
            ns_eval_keep: Vec::new(),
            ns_eval_keep_rebuild: Vec::new(),
            error_state: ErrorState::new(),
            zlib_streams: HashMap::default(),
            zlib_stream_seq: 0,
            trace_name1: None,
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
            eval_depth: 0,
            top_slots: None,
            next_eval_lexical: false,
            ns_call_text: Vec::new(),
            frame_next_call: false,
            frame_level0_empty: false,
            ns_level0: Vec::new(),
            ns_stack: Vec::new(),
            ns_frame_ids: Vec::new(),
            next_frame_id: 1,
            phys_call_frame: (0, None, None),
            cmd_frames: Vec::new(),
            file_body_depth: 0,
            num_levels: 0,
            coro_suspend_park: None,
            line_la: HashMap::default(),
            cmd_count: 0,
            pending_exit: None,
            frames: Vec::new(),
            frame_pool: Vec::new(),
            vm_pool: vm_exec::VmPool::new(),
            cmd: cmd_table::CommandTable::new(),
            command_categories: HashMap::default(),
            command_meta: HashMap::default(),
            cmd_cache: VarMap::default(),
            cmd_cache_root: VarMap::default(),
            cmd_cache_len: 0,
            base_site_hints: core::array::from_fn(|_| Cell::new(NO_SITE_HINT)),
            var_link_cache: VarMap::default(),
            canonical_builtins: core::cell::RefCell::new(None),
            parse_cache: HashMap::default(),
            bytecode_cache: varmap::FxHashedMap::default(),
            parse_cache_bytes: 0,
            bytecode_cache_bytes: 0,
            const_pool_bytes: 0,
            lambda_code_cache_bytes: 0,
            expr_check_cache_bytes: 0,
            body_memo: std::collections::VecDeque::new(),
            stale_recompiles: std::collections::VecDeque::new(),
            lambda_code_cache: HashMap::default(),
            const_pool: HashMap::default(),
            in_locals_unit: false,
            expr_check_cache: varmap::FxHashedMap::default(),
            call_depth: 0,
            max_call_depth: default_max_call_depth(),
            nest_depth: 0,
            gauge_base: Cell::new(stack_ptr()),
            gauge_tls_addr: Cell::new(tls_sentinel_addr()),
            gauge_budget: 1024 * 1024,
            no_limit_dbg: std::env::var_os("RTCL_NO_LIMITS").is_some(),
            steps: Rc::new(Cell::new(0)),
            max_steps: None,
            result: Value::empty(),
            #[cfg(feature = "package")]
            packages: HashMap::default(),
            #[cfg(feature = "package")]
            packages_ifneeded: HashMap::default(),
            #[cfg(feature = "package")]
            pkg_sourcing_pkgindex: None,
            #[cfg(feature = "package")]
            // tclBasic.c:930（TIP #268，final release）：环境变量
            // TCL_PKG_PREFER_LATEST 在席（值无关）→ 新 interp 默认
            // latest；否则 stable（package-13.1 钉形）。
            package_prefer: if std::env::var_os("TCL_PKG_PREFER_LATEST").is_some() {
                "latest".to_string()
            } else {
                "stable".to_string()
            },
            #[cfg(feature = "package")]
            package_files: HashMap::default(),
            #[cfg(feature = "package")]
            package_unknown_handler: None,
            #[cfg(feature = "package")]
            package_inprogress: HashMap::default(),
            current_namespace: syms.intern("::"),
            cmd_lookup_ns: None,
            cmd_lookup_in: None,
            hidden_cmds: HashMap::default(),
            is_safe: false,
            cross_aliases: HashMap::default(),
            owner: std::ptr::null_mut(),
            alias_tokens: HashMap::default(),
            interp_path_names: HashMap::default(),
            // No instance: a value no host hands out.
            host_instance_id: u64::MAX,
            syms: std::cell::RefCell::new(syms),
            ns_root: root_ns_init,
            namespaces: {
                let mut ns = varmap::FxHashedMap::default();
                ns.insert("::".to_string(), commands::namespace::NamespaceInfo::default());
                ns
            },
            ns_dying: FxHashedSet::default(),
            ns_resurrect_cmds: HashMap::default(),
            ns_zombie_children: Vec::new(),
            var_nuke_pending: FxHashedSet::default(),
            ns_unknown: HashMap::default(),
            ns_command_path: HashMap::default(),
            #[cfg(feature = "clock")]
            clock_cfg: crate::interp::commands::clock::ClockConfig::default(),
            ens_rewrite: None,
            ns_split_head: None,
            ns_order: vec!["::".to_string()],
            coroutines: VarMap::default(),
            coro_ctx: None,
            coro_chain: Vec::new(),
            dyn_modules: varmap::FxHashedMap::default(),
            #[cfg(feature = "std")]
            host_fs: Box::new(crate::host::NativeFs),
            #[cfg(feature = "std")]
            script_name: String::new(),
            #[cfg(feature = "std")]
            channels: crate::channel::ChannelTable::new(),
            #[cfg(feature = "exec")]
            background_children: Vec::new(),
            child_status: HashMap::default(),
            console: {
                #[cfg(feature = "std")]
                let c: Rc<dyn crate::host::HostConsole> = Rc::new(crate::host::NativeConsole);
                #[cfg(not(feature = "std"))]
                let c: Rc<dyn crate::host::HostConsole> = Rc::new(crate::host::NullConsole);
                c
            },
            http: Box::new(crate::host::NullHttp),
            exec: None,
            fd_fs: None,
            jobs: None,
            aliases: HashMap::default(),
            references: HashMap::default(),
            next_ref_id: 0,
            saved_commands: HashMap::default(),
            tainted_vars: HashMap::default(),
            xtrace_callback: String::new(),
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
            clock: Rc::new(crate::host::NativeClock),
            #[cfg(feature = "std")]
            child_interps: HashMap::default(),
            #[cfg(feature = "std")]
            frame_level0_args: None,
            frame_prelink: None,
            oo: commands::oo::OoState::new_with_counter(oo_counter),
            zipfs: crate::zipfs::ZipFs::default(),
            unknown_pending: crate::interp::varmap::FxHashedSet::default(),
            #[cfg(feature = "io")]
            reflected: HashMap::default(),
            #[cfg(feature = "io")]
            pending_bg_dumps: Vec::new(),
            pending_bg_errors: Vec::new(),
            #[cfg(feature = "io")]
            transforms: HashMap::default(),
            in_rt_prelude: false,
            stdlib_load_error: None,
        };
        commands::oo::init(&mut interp);
        // 内建 provide（oracle 9.1.0 启动面，`package names` 6 项——
        // specs/package.allium PackageRequireTcl* 族 + TODO T10-5）。
        // FxHashedMap 无 From<[_; N]>，构造后插入。
        #[cfg(feature = "package")]
        for (name, ver) in [
            ("Tcl", "9.1.0"),
            ("tcl", "9.1.0"),
            ("tcl::tommath", "9.1.0"),
            ("TclOO", "1.3.1"),
            ("tcl::oo", "1.3.1"),
            ("tcl::zlib", "2.0.1"),
        ] {
            interp.packages.insert(name.to_string(), ver.to_string());
        }
        // tclOO.c TclOOInit 的 initScript（oo-0.9 机制映射）：
        // `package ifneeded TclOO/tcl::oo 1.3.1 {# Already present, OK?}`
        // ——`package versions tcl::oo` 列 1.3.1 的出处（Tcl/tcl::
        // tommath 等纯 provide 包 versions 为空的同形差异由此而来）。
        #[cfg(feature = "package")]
        for name in ["TclOO", "tcl::oo"] {
            interp.packages_ifneeded.entry(name.to_string()).or_default().push((
                "1.3.1".to_string(),
                "# Already present, OK?".to_string(),
                None,
            ));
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
        // ② rtcl 专属扩展层（throw/lambda/curry/function/ensemble/
        //    popen/{file copy}/{file delete force}/stackdump/errorInfo
        //    ——36 项裁定保留面中的脚本部分，见 rtcl_ext.tcl 头注）：
        //    feature "ext_rtcl"（ext = rtcl + jimtcl 并集，rtcl_std
        //    恒含）才载——Core Profile（wasm core 轨）不注册这批名字。
        //    与真实库无名字重叠，无让位。
        #[cfg(feature = "ext_rtcl")]
        {
            const RTCL_EXT_TCL: &str =
                include_str!(concat!(env!("OUT_DIR"), "/rtcl_ext.tcl"));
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
            override_tree_shared, tcl_library_override, vendored_tcl_tree_shared,
        };
        // ① 文件表（F1 余项——库数据进程级只物化一次）：覆盖在席走磁盘
        //    （每目录进程级 walk 一次，stdlib_data::override_tree_shared），
        //    否则 vendored blob 共享表（vendored_tcl_tree_shared）。表
        //    内容物 = 'static 切片的 Rc 只读表——每 Interp 挂载 = 引用
        //    计数一跳，不再每 Interp 重建 844 键 BTreeMap（覆盖面也不再
        //    每 Interp 重读 844 文件）。卷间隔离不变（unmount = 丢引用）。
        let table: std::rc::Rc<std::collections::BTreeMap<String, &'static [u8]>> =
            match tcl_library_override() {
                Some(d) => {
                    let t = override_tree_shared(&d)?;
                    if t.is_empty() {
                        vendored_tcl_tree_shared()
                    } else {
                        t
                    }
                }
                None => vendored_tcl_tree_shared(),
            };
        if table.is_empty() {
            return Err(
                "tcl stdlib unavailable: vendor crates/rtcl-vm/tcl-stdlib (or set RTCL_TCL_LIBRARY)"
                    .to_string(),
            );
        }
        // ②③ boot 载脚本先从表中取借用（值 = 'static 切片——拷出即
        //    脱离表借用）。字节面 UTF-8（vendored Tcl 源），借用直读。
        const ZTCL_LIBRARY: &str = "//zipfs:/app/tcl_library";
        let init = std::str::from_utf8(
            table.get("init.tcl").ok_or("vendored tcl stdlib missing init.tcl")?,
        )
        .map_err(|_| "vendored init.tcl is not UTF-8".to_string())?;
        let hist = std::str::from_utf8(
            table
                .get("history.tcl")
                .ok_or("vendored tcl stdlib missing history.tcl")?,
        )
        .map_err(|_| "vendored history.tcl is not UTF-8".to_string())?;
        let zipfs_procs = table
            .get("zipfs_procs.tcl")
            .and_then(|b| std::str::from_utf8(b).ok());
        // ① zipfs 挂载：vendored 树 → //zipfs:/app/tcl_library（只读
        //    内存卷；file/open/source/resolve 全套走 zipfs 面——oracle
        //    同形）。tzdata/encoding/msgs 数据目录一并入卷。共享表入卷
        //    （mount_tree 现收 Rc——每 Interp 引用计数一跳）。
        self.zipfs.mount_tree(ZTCL_LIBRARY, table);
        // ② 真实 init.tcl：unknown/auto_*/tclLog(缺失才定义)/::tcl::Pkg/
        //    ::tcl::CopyDirectory + `package require -exact tcl 9.1.0`
        //    （内建 provide 见 package 初始化）。
        self.eval_lib_script(init, "init.tcl")?;
        // ③ history.tcl：oracle stdin 语境同样 boot 载（`history add`
        //    自动装载）；-f 文件模式由 CLI 的 drop_stdin_history 摘除。
        self.eval_lib_script(hist, "history.tcl")?;
        // ③b zipfs_procs.tcl：tclZipfs.c findproc 内嵌串的 vendored
        //    物化（::tcl::zipfs::Find/find——oracle 在 ZipfsSetup 每
        //    interp eval 同文）。架构红线：脚本实现不得 Rust 重写，
        //    cmd_zipfs 的 find 臂委托到此。
        if let Some(zp) = zipfs_procs {
            // Ensure `::tcl::zipfs` exists before defining `proc ::tcl::zipfs::Find`
            // (mirrors Tcl 9.1 `ZipfsSetup`, required once `cmd_proc` validates
            // parent namespace existence for `proc-1.2`).
            self.ensure_ns_path("::tcl::zipfs");
            self.eval_lib_script(zp, "zipfs_procs.tcl")?;
        }
        // ④ ::tcl_library / auto_path：oracle 实测形——
        //    tcl_library = //zipfs:/app/tcl_library
        //    auto_path   = {tcl_library, //zipfs:/app}
        //    tcl_pkgPath = ""（oracle 为其安装 libdir——rtcl 无安装
        //    前缀概念；旧 8.6 时代种子清单一并退役）。
        self.global_insert("tcl_library".to_string(), Value::from_str(ZTCL_LIBRARY));
        let auto_path = format!(
            "set auto_path [list {{{d}}} //zipfs:/app]; set tcl_pkgPath {{}}",
            d = ZTCL_LIBRARY
        );
        self.eval_lib_script(&auto_path, "auto_path")?;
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
        self.in_rt_prelude = true;
        let r = self.eval(UI_TCL);
        self.in_rt_prelude = false;
        r.map(|_| ())
    }

    /// 加载 http::* 词表层（数据通道的 wasm 客户端，docs/ROADMAP.md
    /// §3）。宿主须注册 `__rtcl_http` 桥（wasm：www/http-bridge.js 的
    /// fetch 实现；原生：暂无，本方法仅供 wasm 宿主显式调用）。同样
    /// 调用时才解析桥命令，注册可晚于加载。
    pub fn load_http(&mut self) -> crate::error::Result<()> {
        const HTTP_TCL: &str = include_str!(concat!(env!("OUT_DIR"), "/http.tcl"));
        self.eval(HTTP_TCL).map(|_| ())
    }

    /// 加载 log::* 词表层（内存 ring 事件存储 + 查询管道，
    /// docs/ROADMAP.md §3 起步版）。纯 Tcl，原生与 wasm 都可用。
    pub fn load_log(&mut self) -> crate::error::Result<()> {
        const LOG_TCL: &str = include_str!(concat!(env!("OUT_DIR"), "/log.tcl"));
        self.eval(LOG_TCL).map(|_| ())
    }

    /// 加载 rules::* 词表层（规则/告警引擎，docs/ROADMAP.md §3）。
    /// after 轮询驱动；wasm 主线程形态需要宿主心跳把到点的 after
    /// 事件泵出来（www/event-loop.js）。
    pub fn load_rules(&mut self) -> crate::error::Result<()> {
        const RULES_TCL: &str = include_str!(concat!(env!("OUT_DIR"), "/rules.tcl"));
        self.eval(RULES_TCL).map(|_| ())
    }

    /// 注入宿主控制台实现（wasm 宿主由此把 `puts` 的输出接到 JS 回调；
    /// 原生构建默认已是 [`crate::host::NativeConsole`]，无需调用）。
    pub fn set_console(&mut self, console: Box<dyn crate::host::HostConsole>) {
        self.console = Rc::from(console);
    }

    /// 注入宿主 HTTP 实现（native `net` feature 由 rtcl-cli 注入 reqwest
    /// 实现；wasm 宿主不经此路径——走 JS `__rtcl_http` 桥 + 事件回灌）。
    pub fn set_http(&mut self, http: Box<dyn crate::host::HostHttp>) {
        self.http = http;
    }

    /// 注入进程执行服务（宿主实现 `HostExec::spawn`；不注入 = exec 不可用）。
    pub fn set_exec(&mut self, exec: Box<dyn crate::host::HostExec>) {
        self.exec = Some(exec);
    }

    /// 只读访问进程执行服务（未注入 → `None`）。
    pub fn host_exec(&self) -> Option<&dyn crate::host::HostExec> {
        self.exec.as_deref()
    }

    /// 注入宿主文件 fd 源（exec 重定向/heredoc 的 fd 来源；数据面
    /// `file`/`open` 仍走 `set_host_fs`，两层不同构）。
    pub fn set_fd_fs(&mut self, fd_fs: Box<dyn crate::host::HostFdFs>) {
        self.fd_fs = Some(fd_fs);
    }

    /// 只读访问宿主文件 fd 源（未注入 → `None`）。
    pub fn fd_fs(&self) -> Option<&dyn crate::host::HostFdFs> {
        self.fd_fs.as_deref()
    }

    /// 注入宿主作业表（`exec &` / `job *`）。
    pub fn set_jobs(&mut self, jobs: Box<dyn crate::host::HostJobs>) {
        self.jobs = Some(jobs);
    }

    /// 只读访问宿主作业表（未注入 → `None`）。
    pub fn host_jobs(&self) -> Option<&dyn crate::host::HostJobs> {
        self.jobs.as_deref()
    }

    /// 只读访问宿主 HTTP 服务。桥命令用：`request` 返回独立拥有的响应体，
    /// 借用不跨越逐块读取循环，读取期间可 re-entrant `eval` 回调。
    pub fn host_http(&self) -> &dyn crate::host::HostHttp {
        &*self.http
    }

    /// 注入宿主时钟实现（wasm 宿主由此给 `after`/`vwait`/`time` 接上
    /// JS 时钟；原生构建默认已是 [`crate::host::NativeClock`]，无需调用）。
    #[cfg(feature = "std")]
    pub fn set_clock(&mut self, clock: Box<dyn crate::host::HostClock>) {
        self.clock = Rc::from(clock);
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
        self.console = Rc::clone(&parent.console);
        #[cfg(feature = "std")]
        {
            self.clock = Rc::clone(&parent.clock);
        }
        self.steps = Rc::clone(&parent.steps);
        self.max_steps = parent.max_steps;
        self.max_call_depth = parent.max_call_depth;
        // Native-stack gauge budget is a property of the hosting thread:
        // a fresh child must carry the parent's calibrated budget, or the
        // unknown-thread 1MB default trips ~3x earlier inside child eval.
        self.gauge_budget = parent.gauge_budget;
    }

    /// A1 eval 步数预算：武装 `Some(n)` = 每次 eval 的命令步数上限，
    /// 超限抛 `ErrorCode::Timeout`；`None` = 不限（缺省）。武装即清零
    /// 计数——宿主每次顶层 eval 前武装一次，嵌套 eval/命令替换不重置
    ///（预算跨嵌套累计，防 `while {1} {eval {...}}` 绕过）。
    pub fn set_max_steps(&mut self, max: Option<u64>) {
        self.steps.set(0);
        self.max_steps = max;
        // The children share the counter; they get the new bound too.
        for child in self.child_interps.values_mut().flatten() {
            child.max_steps = max;
        }
    }

    /// 当前步数预算（None = 不限）。
    pub fn max_steps(&self) -> Option<u64> {
        self.max_steps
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
        self.gauge_budget = bytes;
        for child in self.child_interps.values_mut().flatten() {
            child.gauge_budget = bytes;
        }
    }

    pub fn set_max_call_depth(&mut self, max: usize) {
        self.max_call_depth = max.max(1);
        // Children never get to recurse deeper than their parent.
        for child in self.child_interps.values_mut().flatten() {
            child.max_call_depth = self.max_call_depth;
        }
    }

    /// 当前递归/嵌套上限。
    pub fn max_call_depth(&self) -> usize {
        self.max_call_depth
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
        if !self.no_limit_dbg && self.nest_depth >= self.max_call_depth {
            return Err(crate::error::Error::recursion_limit());
        }
        self.nest_depth += 1;
        Ok(())
    }

    /// 离开一层脚本重入。
    pub(crate) fn leave_nested(&mut self) {
        self.nest_depth = self.nest_depth.saturating_sub(1);
    }

    /// Enter one command-invocation level (tclsh TclNREvalObjv's
    /// `numLevels++`; TclInterpReady's check turns it into the recursion
    /// error).  Compiled-inline ops do not pass here — the compiler
    /// shape decides, as in tclsh.
    pub(crate) fn enter_command_level(&mut self) -> std::result::Result<(), crate::error::Error> {
        if !self.no_limit_dbg && self.num_levels >= self.max_call_depth {
            return Err(crate::error::Error::recursion_limit());
        }
        self.num_levels += 1;
        Ok(())
    }

    pub(crate) fn leave_command_level(&mut self) {
        self.num_levels = self.num_levels.saturating_sub(1);
    }

    /// A core `catch` in a shape tclsh's compiler inlines (no
    /// `numLevels`).  The name must still resolve to the core builtin at
    /// global level (a proc/ensemble of that name shadows it, and
    /// tclsh's compileProc decision follows resolution).
    pub(crate) fn inline_catch_dispatch(&self, args: &[Value]) -> bool {
        if self.syms.borrow().get(self.current_namespace) != "::" {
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



    /// Tier1 折叠代（只读）。Tier1 命令（`set`/`if`/`while`/…，PR#2 起
    /// 含 `lappend` 与宿主注册命令）被编译单元内联折叠，任何同名命令
    /// 的注册/改名/删除都会 bump 此计数；编译单元记录其编译时代的
    /// `epoch`，消费方（字节码 VM 的单元入口门、JIT 驱动的执行入口门）
    /// 比对两者判定折叠是否仍有效——不等则退回动态解析路径
    /// （namespace-41.1）。仅供嵌入式宿主/JIT 失效检查读取；bump 只
    /// 发生在解释器内部的注册/改名路径上，无 setter。
    /// 原生栈量规门（ARCH-DEPTH-ACCOUNTING §4.1）：真实栈消耗超预算
    /// 即拒。零记账漏洞——量规测物理栈，与计数器混合无关。wasm 降级
    /// 不启用（wasm 线性内存栈语义待验证，层数门兜底）。
    pub(crate) fn stack_guard(&self) -> std::result::Result<(), crate::error::Error> {
        if cfg!(target_arch = "wasm32") || self.no_limit_dbg {
            return Ok(());
        }
        let cur = stack_ptr();
        // 异线程（构造 ≠ 求值）：以当前栈位重锚（review M2）。重锚点
        // 已在求值深处，锚后消耗从该点起算——方向保守（少计锚前段），
        // 层数门仍是独立第二防线。线程身份用 TLS 哨兵地址（fs 段相对
        // 一次取址，每线程唯一且恒定）——std::thread::current() 每调
        // 走 TLS 表 + Arc 引用计数，守卫热径实测 3.4% 不可接受。
        if tls_sentinel_addr() != self.gauge_tls_addr.get() {
            self.gauge_tls_addr.set(tls_sentinel_addr());
            self.gauge_base.set(cur);
        }
        let base = self.gauge_base.get();
        let used = if cur < base { base - cur } else { 0 };
        if used > self.gauge_budget {
            return Err(crate::error::Error::recursion_limit());
        }
        Ok(())
    }

    pub fn tier1_epoch(&self) -> u64 {
        self.tier1_epoch
    }

    /// 执行 trace 是否在册（只读）。与 [`Self::tier1_epoch`] 同族的
    /// 嵌入式宿主/JIT 失效检查读取点：执行 trace 只在分派/树走查面
    /// 触发，任何在册 trace 都使「折叠 op 世界」（字节码 VM/JIT 的
    /// 内联 set/incr/lappend…）不可观察——与内部 `bytecode_applicable`
    /// 的首个门同口径。JIT 顶层驱动在单元入口以此回退解释器
    /// （M3：trace 先于单元注册的嵌入式窗口，h2/h5 探针面）。
    pub fn has_exec_traces(&self) -> bool {
        !self.exec_traces.is_empty()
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
        self.error_state.set_pending_top(Some((text.to_string(), line, None)));
        self.error_state.set_err_pending_unit_frame(true);
    }

    /// Intern a symbol into the interpreter's contiguous `StringArena` (4B `SymId`, freed on Drop).
    #[inline]
    pub(crate) fn sym_intern(&mut self, s: &str) -> perf_guard::SymId {
        self.syms.borrow_mut().intern(s)
    }

    /// Resolve a `SymId` to an owned UTF-8 string in O(1) (plus one allocation).
    /// `RefCell` guard cannot outlive the method — callers receive owned data.
    #[inline]
    pub(crate) fn sym_str(&self, id: perf_guard::SymId) -> String {
        self.syms.borrow().get(id).to_string()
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
    pub(crate) fn charge_step(&mut self) -> crate::error::Result<()> {
        if let Some(max) = self.max_steps {
            let steps = self.steps.get().saturating_add(1);
            self.steps.set(steps);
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
    pub(crate) fn note_new_command(&mut self, key: &str) {
        self.cmd.note_insert(key);
    }

    /// 注销漏斗：键出命令表（facet remove / retain / cmd_take）后调
    /// ——键全死（:: 双形同律）才从统一表序摘链（影子残留保位）。命令面的每个删除路径都要过这里，
    /// 序表才无墓碑（§5 step-2 的枚举权威面）。
    pub(crate) fn note_delete_command(&mut self, key: &str) {
        self.cmd.note_delete(key);
    }

    /// 注入文件系统数据面服务（wasm 宿主由此把 open/file/source 的
    /// 数据面接到 JS——内存 fs / OPFS worker）。默认 NativeFs。
    #[cfg(feature = "std")]
    pub fn set_host_fs(&mut self, fs: Box<dyn crate::host::HostFs>) {
        self.host_fs = fs;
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
    /// in `self.namespaces` or a live lazy OO object namespace (`::oo::ObjN`).
    #[inline]
    pub(crate) fn ns_exists(&self, qualified: &str) -> bool {
        self.namespaces.contains_key(qualified)
            || self.oo.is_object_ns(qualified)
            || self.oo.is_delegate_parent_ns(qualified)
    }

    /// Materialise a lazy OO object namespace into `self.namespaces` and
    /// `self.ns_order` on first mutation/eval/variable/delete.
    #[inline]
    pub(crate) fn ensure_ns_materialized(&mut self, qualified: &str) {
        if !self.namespaces.contains_key(qualified) {
            if self.oo.is_object_ns(qualified) {
                self.namespaces
                    .insert(qualified.to_string(), Default::default());
                self.ns_order.push(qualified.to_string());
                // ::oo 子表插入事件（audit oo4 x2）：懒物质化漏斗与
                // ensure_ns_path 同一在席尾集去重。
                self.oo.record_ns_insert(qualified);
            } else if self.oo.is_delegate_parent_ns(qualified) {
                if let Some(parent) = qualified.strip_suffix(":: oo ") {
                    self.ensure_ns_materialized(parent);
                }
                self.namespaces
                    .insert(qualified.to_string(), Default::default());
                self.ns_order.push(qualified.to_string());
            }
        }
    }

    /// Ensure a namespace and its ancestors exist, logging creation order
    /// for the `namespace children` replay.
    pub(crate) fn ensure_ns_path(&mut self, qualified: &str) {
        if !self.namespaces.contains_key("::") {
            self.namespaces
                .insert("::".to_string(), Default::default());
            self.ns_order.push("::".to_string());
        }
        if qualified == "::" {
            return;
        }
        let mut path = String::with_capacity(qualified.len());
        for part in qualified.split("::").filter(|s| !s.is_empty()) {
            path.push_str("::");
            path.push_str(part);
            if !self.namespaces.contains_key(&path) {
                self.namespaces
                    .insert(path.clone(), Default::default());
                self.ns_order.push(path.clone());
                // ::oo 子表插入事件（audit oo4 x2）：命名子命名空间的
                // 真实表插入时点在这里——与对象 ns 事件同一日志、同一
                // 交错史（在席尾集去重物质化二次 ensure）。
                self.oo.record_ns_insert(&path);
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
        self.global_insert("tcl_platform(byteOrder)".to_string(),
            Value::from_str(if cfg!(target_endian = "little") { "littleEndian" } else { "bigEndian" }));
        self.global_insert("tcl_platform(pointerSize)".to_string(),
            Value::from_int(std::mem::size_of::<*const ()>() as i64));
        // osVersion：oracle = `uname -r` 形（Linux /proc 单读，启动一
        // 次；无探针钉空值——2026-12-04 stdlib91 对拍）。
        #[cfg(all(feature = "std", target_os = "linux"))]
        let os_version: String = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        #[cfg(not(all(feature = "std", target_os = "linux")))]
        let os_version: String = String::new();
        self.global_insert("tcl_platform(osVersion)".to_string(), Value::from_str(&os_version));
        self.global_insert(
            "tcl_platform(platform)".to_string(),
            Value::from_str(if cfg!(unix) { "unix" } else if cfg!(windows) { "windows" } else { "unknown" }),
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
        self.global_insert("tcl_platform(os)".to_string(), Value::from_str(if cfg!(target_os = "linux") {
            "Linux"
        } else if cfg!(target_os = "macos") {
            "Darwin"
        } else {
            std::env::consts::OS
        }));
        self.global_insert("tcl_platform(pathSeparator)".to_string(), Value::from_str(":"));
        self.global_insert("tcl_platform(wordSize)".to_string(),
            Value::from_int(std::mem::size_of::<usize>() as i64));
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
        self.global_insert(
            "tcl_rcFileName".to_string(),
            Value::from_str("~/.tclshrc"),
        );
        self.global_insert("tcl_version".to_string(), Value::from_str("9.1"));
        // argv0：oracle 启动形 = 调用方二进制路径（stdin/-c/交互语境）；
        // 文件模式由 CLI 覆写为脚本路径（tclsh Tcl_Main 同语义）。空串
        // 会让 `$argv0 eq [info script]` 双空误真——platform.tcl 的
        // Demo 块因此在 require 时误跑（2026-12-04 stdlib91 里程碑）。
        #[cfg(feature = "std")]
        let argv0_default: String = std::env::args().next().unwrap_or_else(|| "rtcl".to_string());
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
        let tcl_library_value: String =
            crate::interp::stdlib_data::TCL_LIBRARY_PATH.to_string();
        self.global_insert("tcl_library".to_string(), Value::from_str(&tcl_library_value));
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
        self.cmd.prune_order_replay(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        self.invalidate(InvalidationReason::TableMutated);
    }

    /// Whether we are inside a procedure scope.
    #[allow(dead_code)]
    pub(crate) fn in_proc(&self) -> bool {
        !self.frames.is_empty()
    }

    /// Resolution-cache probe: the memoised winner for invoking `name`
    /// in the current namespace, if one was cached under the live
    /// command-table generation.  Two Fx hashes, zero allocations.
    pub(crate) fn cmd_cache_get(&self, name: &str) -> Option<ResolvedCmd> {
        if self.syms.borrow().get(self.current_namespace) == "::" {
            let cached = self.cmd_cache_root.get(name)?;
            return (cached.gen == self.cmd.generation).then(|| cached.target.clone());
        }
        let inner = self.cmd_cache.get(self.syms.borrow().get(self.current_namespace))?;
        let cached = inner.get(name)?;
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
        let entry = CachedCmd { gen: self.cmd.generation, target };
        if self.syms.borrow().get(self.current_namespace) == "::" {
            if self.cmd_cache_root.insert(name.to_string(), entry).is_none() {
                self.cmd_cache_len += 1;
            }
            return;
        }
        match self.cmd_cache.get_mut(self.syms.borrow().get(self.current_namespace)) {
            Some(inner) => {
                if inner.insert(name.to_string(), entry).is_none() {
                    self.cmd_cache_len += 1;
                }
            }
            None => {
                let mut inner: VarMap<CachedCmd> = VarMap::default();
                inner.insert(name.to_string(), entry);
                self.cmd_cache
                    .insert(self.syms.borrow().get(self.current_namespace).to_string(), inner);
                self.cmd_cache_len += 1;
            }
        }
    }

    /// Clear every compile cache together and reset its byte counter.
    /// Used by the count/byte high-water guards so a single eviction
    /// cannot leave a half-evicted unit family behind.
    pub(crate) fn clear_compile_caches(&mut self) {
        self.parse_cache.clear();
        self.bytecode_cache.clear();
        self.const_pool.clear();
        self.parse_cache_bytes = 0;
        self.bytecode_cache_bytes = 0;
        self.const_pool_bytes = 0;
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
                crate::interp::vm_exec::const_value(code, i as u32, s)
            })
            .collect();
        for &(idx, ref cl) in &code.const_cls {
            if let Some(v) = values.get(idx as usize) {
                v.set_cl(Rc::clone(cl));
            }
        }
        let value_bytes: usize = values
            .iter()
            .map(|v| v.as_str().len() + 32)
            .sum();
        if self.const_pool.len() >= CONST_POOL_MAX
            || self.const_pool_bytes + value_bytes > CONST_POOL_BYTE_BUDGET
        {
            self.const_pool.clear();
            self.const_pool_bytes = 0;
        }
        self.const_pool.insert(
            Rc::as_ptr(code) as usize,
            ConstPoolEntry {
                code: Rc::clone(code),
                values,
                sites: Rc::default(),
            },
        );
        self.const_pool_bytes += value_bytes;
    }

    /// Drop a dead proc's compiled unit from the literal/call-site pool and
    /// clear any CmdSite token that still points at its `ProcDef`.  Called
    /// on redefinition/deletion so old bodies/bytecode are not pinned until
    /// the 2048-entry pool clear.
    // perf-lint:expect(PERF009, reason = "matches cached CallSite entries by Rc::ptr_eq(def)")
    pub(crate) fn purge_proc_artifacts(&mut self, def: &Rc<ProcDef>) {
        if let Some(code) = &def.compiled {
            self.const_pool.remove(&(Rc::as_ptr(code) as usize));
            crate::interp::vm_exec::run_bytecode_retire_hook(Rc::as_ptr(code));
        }
        for entry in self.const_pool.values() {
            let mut sites = entry.sites.borrow_mut();
            for (_, site) in sites.iter_mut() {
                if site
                    .def
                    .as_ref()
                    .is_some_and(|d| Rc::ptr_eq(d, def))
                {
                    site.def = None;
                }
            }
        }
    }

    /// Pool probe for a unit being executed (one hash per `exec_bytecode`
    /// call, amortised over every PushConst and call-site token it uses):
    /// the literal slice plus the call-site token table.
    pub(crate) fn const_pool_get(&self, code: &ByteCode) -> Option<LoadedUnitParts> {
        self.const_pool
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
        let msg = format!("{}", r.expect_err("assemble instructions must charge steps"));
        assert!(msg.contains("step budget"), "{msg}");
    }

    #[test]
    fn timerate_rejects_negative_counts() {
        // `as u64` used to wrap a negative duration/maxcount into a deadline
        // days away. Tcl 9.1 (tclCmdMZ.c Tcl_TimeRateObjCmd) clamps: negative
        // duration stops after 1 iter; negative maxcount yields 0 iters.
        let mut interp = Interp::new();
        let v1 = interp.eval("timerate {} -1").expect("negative duration returns immediately");
        let list1 = v1.as_list().expect("8-element list");
        assert_eq!(list1.len(), 8);
        assert_eq!(list1[2].as_str(), "1");
        let v2 = interp.eval("timerate {} 10 -5").expect("negative maxcount returns immediately");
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
        assert_eq!(child.gauge_budget, parent.gauge_budget);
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
        let code = interp.eval("catch {throw ok hello} m; list $m $::errorCode").unwrap();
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
        let result = interp.eval(r#"
            set f [lambda {x} { expr {$x * 2} }]
            $f 21
        "#).unwrap();
        assert_eq!(result.as_str(), "42");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_curry() {
        let mut interp = Interp::new();
    let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval(r#"
            set add5 [curry expr 5 +]
            $add5 10
        "#).unwrap();
        assert_eq!(result.as_str(), "15");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_loop() {
        let mut interp = Interp::new();
    let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval(r#"
            set sum 0
            loop i 1 6 {
                incr sum $i
            }
        "#).unwrap();
        let result = interp.eval("set sum").unwrap();
        assert_eq!(result.as_str(), "15");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_loop_with_step() {
        let mut interp = Interp::new();
    let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval(r#"
            set vals {}
            loop i 0 10 2 {
                lappend vals $i
            }
        "#).unwrap();
        let result = interp.eval("set vals").unwrap();
        assert_eq!(result.as_str(), "0 2 4 6 8");
    }

    
    #[cfg(feature = "ext")]
    #[test]
    fn test_stdlib_ensemble() {
        let mut interp = Interp::new();
    let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval(r#"
            proc {myns add} {a b} { expr {$a + $b} }
            proc {myns mul} {a b} { expr {$a * $b} }
            ensemble myns
        "#).unwrap();
        let result = interp.eval("myns add 3 4").unwrap();
        assert_eq!(result.as_str(), "7");
        let result = interp.eval("myns mul 3 4").unwrap();
        assert_eq!(result.as_str(), "12");
    }

    #[test]
    fn test_fileevent_native_surface() {
        let mut interp = Interp::new();
        // 查询/设置/查询 + 方向与未知通道错误（原生命令，不再是 shim）。
        assert_eq!(interp.eval("fileevent stdin readable").unwrap().as_str(), "");
        assert_eq!(
            interp.eval("fileevent stdin readable {puts hi}").unwrap().as_str(),
            ""
        );
        assert_eq!(interp.eval("fileevent stdin readable").unwrap().as_str(), "puts hi");
        assert_eq!(interp.eval("fileevent stdout writable").unwrap().as_str(), "");
        assert!(interp.eval("fileevent nosuch readable {}").is_err());
        assert!(interp.eval("fileevent stdout readable {}").is_err());
        assert!(interp.eval("fileevent stdin writable {}").is_err());
    }

    #[test]
    fn test_stdlib_json_encode_string() {
        let mut interp = Interp::new();
        let result = interp.eval(r#"::rtcl::json::encode "hello world""#).unwrap();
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
        interp.eval(r#"
            namespace eval foo {
                proc bar {} { return "in foo" }
            }
        "#).unwrap();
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
        interp.eval("proc getit {} { global {path/file.exe}; set x ${path/file.exe} }").unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "hello");
    }

    #[test]
    fn test_var_braced_absolute_path() {
        let mut interp = Interp::new();
        interp.eval(r#"set {/usr/local/bin/prog} "world""#).unwrap();
        interp.eval("proc getit {} { global {/usr/local/bin/prog}; set x ${/usr/local/bin/prog} }").unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "world");
    }

    #[test]
    fn test_var_braced_dots() {
        let mut interp = Interp::new();
        interp.eval(r#"set {config.server.host} "localhost""#).unwrap();
        interp.eval("proc getit {} { global {config.server.host}; set x ${config.server.host} }").unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "localhost");
    }

    #[test]
    fn test_var_bare_dot_boundary() {
        let mut interp = Interp::new();
        // $foo.bar should be $foo + ".bar", not variable "foo.bar"
        interp.eval("set foo test").unwrap();
        interp.eval("proc getit {} { global foo; set x $foo.bar }").unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "test.bar");
    }

    #[test]
    fn test_var_braced_with_suffix() {
        let mut interp = Interp::new();
        interp.eval(r#"set {a.b} "test""#).unwrap();
        interp.eval("proc getit {} { global {a.b}; set x ${a.b}.x }").unwrap();
        let result = interp.eval("getit").unwrap();
        assert_eq!(result.as_str(), "test.x");
    }

    #[test]
    fn test_var_braced_in_string() {
        let mut interp = Interp::new();
        interp.eval(r#"set {path/file.exe} "/bin/ls""#).unwrap();
        interp.eval(r#"proc getit {} { global {path/file.exe}; set x "exe=${path/file.exe}" }"#).unwrap();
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
        interp.eval(r#"
            set log {}
            proc cleanup {} {
                global log
                defer {global log; lappend log "deferred1"}
                defer {global log; lappend log "deferred2"}
                lappend log "body"
            }
            cleanup
        "#).unwrap();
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
pub(crate) const PARSE_CACHE_BYTE_BUDGET: usize = 32 * 1024 * 1024;
pub(crate) const BYTECODE_CACHE_BYTE_BUDGET: usize = 64 * 1024 * 1024;
pub(crate) const CONST_POOL_BYTE_BUDGET: usize = 32 * 1024 * 1024;
pub(crate) const LAMBDA_CACHE_BYTE_BUDGET: usize = 16 * 1024 * 1024;
pub(crate) const EXPR_CACHE_BYTE_BUDGET: usize = 16 * 1024 * 1024;

impl Interp {
    /// Tell the interpreter which instance it is in its host's own
    /// tables (see [`Interp::host_instance_id`]).
    pub fn set_host_instance_id(&mut self, id: u64) {
        self.host_instance_id = id;
    }

    /// The instance id the host gave this interpreter
    /// ([`Interp::set_host_instance_id`]); `u64::MAX` when none.
    pub fn host_instance_id(&self) -> u64 {
        self.host_instance_id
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
            Some((mut ch, mut cfg)) => {
                crate::channel::channel_read_line_cfg(&mut *ch, &mut *cfg)
            }
            None => Ok(None),
        }
    }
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
