//! Evaluation methods on [`Interp`] — script parsing and word expansion.

use super::{Interp, Rc, BYTECODE_CACHE_BYTE_BUDGET, PARSE_CACHE_BYTE_BUDGET};
use crate::error::{ControlFlow, Error, Result};
use crate::interp::error_code as ec;
use crate::parser::{Command, Word};
use crate::value::Value;
use core::fmt::Write as _;
use rtcl_parser::Compiler;

/// Completion-code mapping mode for [`Interp::completion`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CompletionMode {
    Error,
    BuiltinStep,
    Step,
    Deferred,
}

/// tclsh's TclMaxLogLength: the command/script excerpt logged in errorInfo
/// is capped at `min(max(len,100),150)` — so anything longer than 150
/// characters renders as its first 150 chars + `...` (parseOld-10.14).
pub fn tcl_log_excerpt(text: &str) -> String {
    // TclLogCommandInfo: `%.*s` with limit = 150 **bytes** (tclNamesp.c:
    // 5013/5039), then "...". Character counting diverged when the command
    // contains multi-byte UTF-8 (init-4.6.0 € argument).
    let bytes = text.as_bytes();
    if bytes.len() > 150 {
        let mut end = 150usize;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut s = text[..end].to_string();
        s.push_str("...");
        s
    } else {
        text.to_string()
    }
}

/// 大单元直编译门（TREE-FALLBACK F5）：超过该长度的顶层 eval 不走
/// parse-cache/bytecode **缓存**快路径，改为按请求编译执行（F5 后
/// 不再落树；D3 前这里就是大单元的落树点）。默认 1MiB（256KB 旧值
/// 是 C55 的触发门）；env `RTCL_PARSE_CACHE_MAX_SCRIPT` 显式字节值
/// 优先（OnceLock 一次读——进程内 env 语义不变，同 RTCL_DIAG
/// 口径）。
fn parse_cache_max_script() -> usize {
    static V: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *V.get_or_init(|| {
        std::env::var("RTCL_PARSE_CACHE_MAX_SCRIPT")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(1_048_576)
    })
}

fn object_or_builtin_fn(interp: &Interp, key: &str) -> Option<crate::command::CommandFunc> {
    let get = |k: &str| {
        interp
            .cmd
            .object_get(k)
            .or_else(|| interp.cmd.builtin_get(k))
    };
    get(key).or_else(|| key.strip_prefix("::").and_then(get))
}

impl Interp {
    /// Literal heads that currently resolve to `::tcl::mathop` under this
    /// interpreter's namespace path/imports.  The compiler receives this
    /// per-unit set for the REVERSE mathop fold; definitions that shadow an
    /// operator (bare or qualified) drop it from the set.
    pub fn mathop_fold_heads(&self) -> Vec<String> {
        use crate::interp::commands::namespace::origin_of;
        let mut out = Vec::new();
        for &head in rtcl_parser::compiler::ASSOC_MATHOP_HEADS {
            let origin = format!("::tcl::mathop::{head}");
            for name in [
                head.to_string(),
                format!("tcl::mathop::{head}"),
                origin.clone(),
            ] {
                if origin_of(self, &name).as_deref() == Some(origin.as_str()) {
                    out.push(name);
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    fn_block! {
    fn compile_eval_unit_cl(interp: &Interp, source: &Rc<str>, commands: &[Command], cl_locs: Option<Rc<[u32]>>) -> rtcl_parser::ByteCode {
            let shadows = interp.shadowed_tier1_folds();
            // F2：exec trace 在席 → trace_mode 编译（Tier1 折叠名一律分派，
            // D-39① 的漏触发缺口闭合）。trace add/remove 已 bump
            // tier1_epoch：既有单元失配重编译走到本入口，形状随世界切换。
            let trace_mode = !interp.debug.exec_traces.is_empty();
            let has_foreach = commands.iter().any(|c| {
                c.words.first().map(
                    |w| matches!(w, rtcl_parser::Word::Literal(n) if n == "foreach" || n == "lmap"),
                ) == Some(true)
            });
            // F4 诊断模式：no_fuse——编译期跳过超指令融合（规范窗口形状，
            // 非 fused→unfused 展开形——见 compile_proc_body 同注）。
            let no_fuse = super::vm_exec::diagnostic_mode();
            // C1 门加 frames.is_empty()：步骤 6c 余段器（D 面）在 proc 帧
            // 内放弃时 eval_depth 恰为 1，但余段裸名的槽读**按位置**落进
            // 外层 proc 帧的槽表（p9g/p10 钉形：$r2 读到 label="d1"）——
            // proc 语境余段必须非顶层槽形（名键读解活帧）。顶层 eval（帧
            // 空）C1 形不变。
            let mathop_folds = interp.mathop_fold_heads();
            let depth = rtcl_parser::CompileDepth {
                base_levels: interp.num_levels,
                max_depth: interp.limits.max_call_depth,
            };
            macro_rules! unit {
                ($f:ident) => {
                    Compiler::$f(
                        Rc::clone(source),
                        commands,
                        &shadows,
                        &mathop_folds,
                        trace_mode,
                        no_fuse,
                        cl_locs,
                        depth,
                        interp.raw_strings,
                        interp,
                    )
                };
            }
            let mut code = if interp.eval_depth == 1 && interp.frames.is_empty() && !has_foreach {
                unit!(compile_unit_toplevel_skipping_cl_depth_raw)
            } else {
                unit!(compile_unit_skipping_cl_depth_raw)
            };
            code.epoch = interp.tier1_epoch;
            code
        }
    }

    fn_block! {
        /// TIP #280: evaluate `script` with invisible continuation-line offsets
        /// `cl_locs` (e.g. extracted from a `Value::cl_locs()`).
    pub fn eval_with_cl(&mut self, script: &str, cl_locs: Option<Rc<[u32]>>) -> Result<Value> {
            // mem_epoch 脚本边界（census R6/§4.3 + 开放问题 1/5 的收口）：
            // 入口记区帧栈基线，出口清场——漏斗 Err 臂冻结的区帧在此全部
            // 丢弃（在飞错误载荷已在 Err 臂统一提升，冻结帧是纯垃圾；此
            // 策略比 census 预言的「捕获点提升」更保守：unwind_subs/
            // truncate_regions 的错误展开路径不存在子区提前回卷点可勘）。
            // 顶层词装配的出生面也落在本边界的区帧里。
            let base = crate::region::region_depth();
            // Script evaluation adds no `numLevels` (tclsh Tcl_EvalEx does
            // not bump it either); only the commands inside are counted.
            let r = self.eval_with_cl_inner(script, cl_locs);
            crate::region::region_truncate_to(base);
            r
        }
    }

    /// 执行已解码的 AOT 单元（boot 字节码容器按名直取路径）：与
    /// `eval()` 同语境包装（root CmdFrame、eval_depth +1、UnitCtxGuard、
    /// 区帧截断），不查缓存/不 parse。
    pub(crate) fn eval_precompiled_unit(&mut self, code: &Rc<rtcl_parser::ByteCode>) -> Result<Value> {
        let base = crate::region::region_depth();
        let r = self.eval_precompiled_inner(code);
        crate::region::region_truncate_to(base);
        // 启动期库单元只执行一次：执行结束后撤掉 const_pool 对顶层单元的
        // 钉留（否则 ByteCode/Site/源码副本随 pool 常驻到解释器结束；
        // 过程体另有独立编译单元，不依赖顶层单元）。
        if let Some(entry) = self
            .cc
            .const_pool
            .remove(&(Rc::as_ptr(code) as usize))
        {
            let bytes: usize = entry.values.iter().map(|v| v.as_str().len() + 32).sum();
            self.cc.const_pool_bytes = self.cc.const_pool_bytes.saturating_sub(bytes);
        }
        r
    }

    fn eval_precompiled_inner(&mut self, code: &Rc<rtcl_parser::ByteCode>) -> Result<Value> {
        let pushed_root = self.cmd_frames.is_empty();
        if pushed_root {
            if !self.script_name.is_empty() {
                let f = Rc::from(self.script_name.as_str());
                self.push_cmd_frame(super::tip280::CmdFrameKind::Source, Some(f), 1);
            } else {
                self.push_cmd_frame(super::tip280::CmdFrameKind::Eval, None, 1);
            }
        }
        self.eval_depth += 1;
        let r = {
            let mut unit_ctx = super::ctx_guard::UnitCtxGuard::arm(self);
            unit_ctx.exec_unit_restore(code)
        };
        self.eval_depth -= 1;
        if pushed_root {
            self.pop_cmd_frame();
        }
        r
    }

    fn eval_with_cl_inner(&mut self, script: &str, cl_locs: Option<Rc<[u32]>>) -> Result<Value> {
        let pushed_root = self.cmd_frames.is_empty();
        if pushed_root {
            if !self.script_name.is_empty() {
                let f = Rc::from(self.script_name.as_str());
                self.push_cmd_frame(super::tip280::CmdFrameKind::Source, Some(f), 1);
            } else {
                self.push_cmd_frame(super::tip280::CmdFrameKind::Eval, None, 1);
            }
        }
        self.eval_depth += 1;
        let r = self.eval_impl_cl(script, cl_locs);
        self.eval_depth -= 1;
        if pushed_root {
            self.pop_cmd_frame();
        }
        r
    }
    /// （步骤 6d）原 `eval_incremental` 流式入口退役：全部调用方收敛
    /// 到 [`Interp::eval`]——整体 parse（缓存命中即快路径，`source` 热
    /// 路恢复 `-f` 级成本）+ parse 失败时 eval_impl 内的前缀流式（tclsh
    /// TclEvalEx 语义，泛化到全语境）。文件语境由 arm_file_script +
    /// eval_impl 的逐单元武装位消费承接（sourced 文件自此真正拿到
    /// io.rs 注释声明的 file-level 帧——旧 incremental 路径武装位悬空
    /// 未消费）。

    /// 文件语境的整体 parse 失败回落(tclsh TclEvalEx 流式语义):逐条
    /// 执行前缀命令直至 parse 失败点(或前缀中的执行错误),返回该错误。
    /// 调用方保持文件语境状态(in_file_script 已置位),本函数只在
    /// [`Interp::eval_impl`] 的整体 parse 失败分支使用。
    /// 帧重优化批：parse 失败面的流式重放整体离驻留链（冷路径，
    /// `#[inline(never)]`——IncrementalScript 装配不进 eval 热帧）。
    #[inline(never)]
    fn eval_prefix_stream(&mut self, script: &str) -> Option<Error> {
        // perf-lint:expect(PERF001, reason = "unbounded script text shared across ByteCode clones — Rc<str> is the correct shared-ownership structure; SymId interning applies to bounded identifier sets, not arbitrary text")
        let source: Rc<str> = Rc::from(script);
        let mut reader =
            rtcl_parser::IncrementalScript::new_with_options(&source, self.parse_options());
        loop {
            match reader.next_command() {
                Ok(Some(cmd)) => {
                    // 步骤 6d：流式逐命令字节码化（前缀语义不变）。
                    if let Err(e) = self.eval_single_command_unit(&source, &cmd) {
                        // 前缀中的执行错误直接传播(tclsh 同:执行错误
                        // 先于后续任何 parse)。
                        return Some(e);
                    }
                }
                Ok(None) => return None,
                Err(pe) => return Some(self.seed_parse_error(&source, &pe)),
            }
        }
    }

    fn eval_impl_cl(&mut self, script: &str, cl_locs: Option<Rc<[u32]>>) -> Result<Value> {
        // This eval IS the unit an armed "same unit" request names (a
        // construct's inline body, a `[...]` word): consume the flag for
        // the unit's duration, restoring the enclosing unit's context on
        // every exit.  A nested eval nobody armed runs non-lexical — a
        // fresh unit (eval/uplevel/namespace eval/source), matching the
        // compiler's compile_unit (never locals_mode) for those texts.
        // §3.5（步骤 6e 树删除后）：求值嵌套入层数记账——tclsh 单一
        // recursionlimit（proc 帧 + eval 层共享），纯 eval 深套是
        // catchable 错误而非栈溢出（wasm 面栈溢出 = 实例不可用的
        // trap，见 default_max_call_depth 注）。
        self.stack_guard()?;
        // P2 目标形态 3（specs/P2-INTERP-COMPONENTS.md 耦合族第 10 条）：
        // 单元语境三对（lexical_body + next_eval_lexical 武装位消费 /
        // in_locals_unit / in_file_script + file_script_armed 武装位
        // 消费）收敛为 RAII 守卫单点 Drop——原入口快照 + 五臂助手
        // 6 处出口恢复全部由守卫覆盖（早退/?/parse 失败臂同点恢复，
        // 语义逐字等价；panic 展开时守卫恢复、手工对不恢复——宿主
        // catch_unwind 复用面更干净，正常路径字节面不变）。
        let mut unit_ctx = super::ctx_guard::UnitCtxGuard::arm(self);
        // TIP #280: when the script carries invisible continuation-line
        // offsets (`cl_locs.is_some()`), bypass string-only bytecode caches
        // and compile with `cl_locs` directly so identical cooked texts with
        // different continuation tables never alias.
        if let Some(cl) = cl_locs {
            return unit_ctx.eval_impl_with_cl(script, cl);
        }
        // Bytecode fast path — the same gate as proc bodies (Site A).
        // 帧重优化批（task/frame）：本函数是 concat 词求值每层驻留链的
        // 一环，热帧只留探针活集——parse 装配/缓存写入（冷：首调一次，
        // [`Self::eval_impl_uncached`]）、epoch 重编译（冷：每单元每世
        // 代一次，[`Self::eval_impl_recompile`]）拆出 #[inline(never)]
        // 驻留链，执行+语境恢复收口 [`Self::exec_unit_restore`]。查取面
        // 等价：两缓存同族清空、同门写入——bytecode_cache 命中 ⇒ 缓存
        // 语义与原「parse_cache 先探 + 快路径探」逐字一致；原实现每
        // eval 先 clone 的 parse_cache Rc 不再驻留热帧。
        // F4 诊断模式：小单元同样旁路 bytecode_cache，落到
        // eval_impl_uncached 按请求编译即弃。
        if script.len() <= parse_cache_max_script() && !super::vm_exec::diagnostic_mode() {
            let cached = unit_ctx.cc.bytecode_cache.get(script).cloned();
            let code = match cached
                .filter(|_| super::vm_exec::bytecode_applicable(&mut *unit_ctx))
            {
                Some(code) if code.epoch == unit_ctx.tier1_epoch => Some(code),
                Some(code) => return unit_ctx.eval_impl_recompile(script, code),
                None if unit_ctx.boot_snapshot_eligible() => {
                    super::boot_snapshot::unit_lookup(script, unit_ctx.tier1_epoch)
                        .or_else(|| super::stdlib_aot::lookup(script, &unit_ctx))
                }
                None if unit_ctx.eval_depth != 1 || !unit_ctx.frames.is_empty() => {
                    super::stdlib_aot::lookup_general(script, &unit_ctx)
                }
                None => None,
            };
            if let Some(code) = code {
                return unit_ctx.exec_unit_restore(&code);
            }
        }
        // miss/冷路径：parse 装配（含 parse 失败前缀流）、缓存写入、F5
        // 尾——驻留链外执行，语义逐字保持。
        unit_ctx.eval_impl_uncached(script)
    }

    /// TIP #280 cold path: compile and execute a script carrying invisible
    /// continuation-line offsets (`cl`).
    #[inline(never)]
    fn eval_impl_with_cl(&mut self, script: &str, cl: Rc<[u32]>) -> Result<Value> {
        let unit = rtcl_parser::ScriptUnit::parse_with_options(script, self.parse_options())
            .map_err(|pe| self.eval_parse_error(script, &pe))?;
        let code = Rc::new(Self::compile_eval_unit_cl(
            self,
            &unit.source,
            &unit.commands,
            Some(cl),
        ));
        self.exec_unit_restore(&code)
    }

    fn_block! {
        /// 执行一个已编译单元并恢复调用单元语境（帧重优化批：eval/proc 体
        /// 执行出口的公共收口——热驻留帧的恢复活集压缩为一次出口调用）。
        #[inline(never)]
    fn exec_unit_restore(&mut self, code: &Rc<rtcl_parser::ByteCode>) -> Result<Value> {
            // 语境恢复已收口调用方（eval_impl_cl）的 UnitCtxGuard 单点
            // Drop（P2 目标形态 3）——本函数只保留执行驻留链出口职责。
            if matches!(self.cc.record_unit, Some(None)) {
                self.cc.record_unit = Some(Some(Rc::clone(code)));
            }
            super::vm_exec::exec_bytecode(self, code)
        }

        /// Evaluate a REPL/CLI input and return the top-level ByteCodeUnit it
        /// executed (one-shot capture; `None` on parse/setup failure).
        pub fn eval_record_unit(
            &mut self,
            script: &str,
        ) -> (Result<Value>, Option<Rc<rtcl_parser::ByteCode>>) {
            self.cc.record_unit = Some(None);
            let r = self.eval(script);
            let unit = self.cc.record_unit.take().and_then(|v| v);
            (r, unit)
        }

        /// Evaluate a REPL/CLI input and append its top-level unit to an
        /// `RTBS` v1 append-only stream (existing prefix bytes are preserved).
        pub fn eval_record_stream(&mut self, script: &str, stream: &mut Vec<u8>) -> Result<Value> {
            let (r, unit) = self.eval_record_unit(script);
            if let Some(code) = unit {
                rtcl_ir::append_unit_stream(stream, &code).map_err(|e| {
                    Error::runtime(
                        format!("bytecode stream encode failed: {e}"),
                        crate::error::ErrorCode::Generic,
                    )
                })?;
            }
            r
        }

        /// epoch 失配缓存体的重编译执行（原 eval_impl 快路径重编译臂，逐字
        /// 保持；unit 文本 = 缓存键 = `script`——bytecode 命中 ⇒ parse_cache
        /// 同族在席，查不到时理论不达面回落 F5 同款按请求编译）。
        #[inline(never)]
    fn eval_impl_recompile(&mut self, script: &str, stale: Rc<rtcl_parser::ByteCode>) -> Result<Value> {
            crate::interp::dbgtrace::event("recompile_eval", "");
            let unit = match self.cc.parse_cache.get(script).cloned() {
                Some(rc) => rc,
                None => match rtcl_parser::ScriptUnit::parse_with_options(script, self.parse_options())
                {
                    Ok(unit) => Rc::new(unit),
                    Err(_) => {
                        // 理论不达（诊断模式根本不进快路径）：语境恢复由
                        // UnitCtxGuard 出口 Drop 承担（同点），按空结果退出，
                        // 形状对齐 F4 关断面的旧行为半径。
                        return Ok(Value::empty());
                    }
                },
            };
            let fresh = Rc::new(Self::compile_eval_unit(self, &unit.source, &unit.commands));
            let byte_cost = fresh.estimated_heap_size();
            self.cc.bytecode_cache_bytes = self.cc.bytecode_cache_bytes
                .saturating_sub(stale.estimated_heap_size()) + byte_cost;
            self.const_pool_insert(&fresh);
            self.cc.bytecode_cache.insert(Rc::clone(&unit.source), Rc::clone(&fresh));
            self.exec_unit_restore(&fresh)
        }
    }

    /// miss/冷路径：parse 装配（含 parse 失败前缀流）、缓存写入、F5 按
    /// 请求编译执行（原 eval_impl 的对应余部，逐字保持）。
    #[inline(never)]
    fn eval_impl_uncached(&mut self, script: &str) -> Result<Value> {
        // Parse-tree cache: parsing is a pure function of the text, so a
        // cached tree is interchangeable with a fresh parse — substitutions
        // all happen after parse, and the AST retains each command's
        // line/text/word_srcs (loop line-rebasing and `info level 0` are
        // unaffected).  Hot bodies (procs, loop iterations, catch/try) then
        // skip re-tokenization entirely.  Failures are never cached.
        // Entries are bounded: wasm32 is a target and one-shot scripts
        // (source files, trace callbacks) must not grow it unboundedly.
        const PARSE_CACHE_MAX: usize = 1024;
        // D2 第二步：大单元门（F5）从 256KB 提到 1MiB（256KB 是 C55 的
        // 触发门：big-unit 12000-loop ≈ 528KB 单元整段落树），env
        // `RTCL_PARSE_CACHE_MAX_SCRIPT` 可配（字节）。F1 的 u16 操作数
        // 上限已由宽操作数关闭；F5 落地后超门单元按请求编译，这里只剩
        // 「是否进缓存」的语义。
        let cacheable = script.len() <= parse_cache_max_script() && !super::vm_exec::diagnostic_mode();
        let cached = cacheable
            .then(|| self.cc.parse_cache.get(script).cloned())
            .flatten();
        let unit = match cached {
            Some(rc) => rc,
            None => {
                let rc =
                    match rtcl_parser::ScriptUnit::parse_with_options(script, self.parse_options())
                    {
                        Ok(unit) => Rc::new(unit),
                        Err(pe) => {
                            // tclsh TclEvalEx 流式语义：parse 到哪执行到哪——
                            // 整体 parse 失败时**失败命令之前的前缀已经跑
                            // 过**（brace 未闭合词吸收到 EOF 的钉形 pidx/
                            // ix1/globprobe 下前缀语义照跑）。步骤 6d 泛化：
                            // 全语境前缀流式（原仅文件语境；eval 体/-c 行经
                            // incremental 的同款流式收敛到此处），逐条执行至
                            // 失败点再抛同一 parse 错误。文件语境下前缀带文
                            // 件级帧（in_file_script 已按武装位置位）。
                            return Err(self.eval_parse_error(script, &pe));
                        }
                    };
                // F4 诊断模式：parse_cache/bytecode_cache 存入旁路。
                if cacheable {
                    let parse_cost = script.len().saturating_mul(2) + 128;
                    if self.cc.parse_cache.len() >= PARSE_CACHE_MAX
                        || self.cc.parse_cache_bytes + parse_cost > PARSE_CACHE_BYTE_BUDGET
                    {
                        self.clear_compile_caches();
                    }
                    // Key shares the unit's source allocation (one Rc clone).
                    self.cc
                        .parse_cache
                        .insert(Rc::clone(&rc.source), Rc::clone(&rc));
                    self.cc.parse_cache_bytes += parse_cost;
                    // Compiled once per cached text; the executor reproduces
                    // the uncached eval's frames, so the op loop is
                    // interchangeable with `eval_commands`.  Compiled units
                    // with non-whitelisted ops carry `fallback` and are
                    // cached anyway (the check is per call — a Tier1 shadow
                    // bump must keep taking effect on cached code).
                    //
                    // 顶层 slot 形（C1）：仅最外层 eval（深度 1）——嵌套体
                    // eval（dict update/with、eval 命令）的变量链接语义依
                    // 赖非 slot 编译。foreach/lmap/catch 保持顶层分派语义
                    // （其分派语义面——bind 写帧/体作用域——在顶层 slot 单
                    // 元未覆盖 → 非 slot 编译，正确性优先）。形状决策与 M3
                    // 遮蔽面、epoch 戳统一收在 [`Self::compile_eval_unit`]
                    // （F3 失配重编译 / F5 按请求编译共用同一入口）。
                    let code = Rc::new(Self::compile_eval_unit(self, &rc.source, &rc.commands));
                    // ARCH-TODO F1 boot 快照存底：首个 Interp 的预置层
                    // 编译物化为进程级条目（复用门内；fallback 单元不
                    // 存——每 Interp 按请求重编译，现状一致）。
                    if self.boot_snapshot_eligible() {
                        super::boot_snapshot::unit_insert(&code);
                    }
                    let byte_cost = code.estimated_heap_size();
                    if self.cc.bytecode_cache_bytes + byte_cost > BYTECODE_CACHE_BYTE_BUDGET {
                        // Clears the parse entry inserted above with the
                        // rest of the family; `rc` keeps this call alive.
                        self.clear_compile_caches();
                    }
                    self.const_pool_insert(&code);
                    self.cc.bytecode_cache.insert(Rc::clone(&rc.source), code);
                    self.cc.bytecode_cache_bytes += byte_cost;
                }
                rc
            }
        };
        // 执行面：新装配体即插即用（原快路径的探针+执行，随装配在席，
        // 与原流逐字一致）；fallback/诊断/大单元落 F5 尾。
        if cacheable {
            let hit = self.cc.bytecode_cache.get(script).cloned().filter(|code| {
                super::vm_exec::bytecode_applicable(self)
                    && code.epoch == self.tier1_epoch
            });
            if let Some(code) = hit {
                return self.exec_unit_restore(&code);
            }
        }
        // F5/F4/步骤 6a：一切门未中的单元按请求编译执行（同一形状决策
        // + 当前遮蔽面 + 当前 epoch 戳；大单元绕过 parse-cache 键/存入，
        // 诊断模式任何单元都到此处即弃）。
        //
        // 旧「树遍历回落点」（tf_eval/tf_big）随步骤 6a 退役：D2 宽操
        // 作数后 index_overflow 零写点、opspec 白名单对编译器产物恒真
        // （census 钉）、assemble 手组码走自备栈机解释器不经本门——
        // fallback 对 eval 路径不可达。exec_inner 对全部 op 变体有实
        // 现，万一未来白名单外的形状出现按字节码执行（单引擎后无树面
        // 可落）。
        // 语境恢复 = UnitCtxGuard 出口 Drop（单点，见 eval_impl_cl）。
        let code = Rc::new(Self::compile_eval_unit(self, &unit.source, &unit.commands));
        super::vm_exec::exec_bytecode(self, &code)
    }

    fn_block! {
    pub fn eval_lexical_unit_cl(&mut self, script: &str, cl_locs: Option<Rc<[u32]>>) -> Result<Value> {
            // 编译语境（tclsh 内联 catch 体）：文件级逐命令帧不适用。
            // P2 目标形态 3：in_file_script/eval_depth 对改 RAII 守卫
            // （原两出口恢复收敛为单点 Drop）。
            let parse_opts = self.parse_options();
            let mut body_ctx = super::ctx_guard::CatchBodyGuard::arm(self);
            let unit = rtcl_parser::ScriptUnit::parse_with_options(script, parse_opts)
                .map_err(|pe| body_ctx.seed_parse_error(script, &pe))?;
            let mut code =
                Self::compile_eval_unit_cl(&mut *body_ctx, &unit.source, &unit.commands, cl_locs);
            code.lexical_ctx = true;
            // 体单元 = tclsh 内联 catch 体语义：foreach var-write PLAIN
            // （frameless，语料 gen_lmap-4.15 + vm_exec 钉形测试同面）——
            // 编译期 framed 按分派语境置真，此处翻转。
            code.foreach_infos_set_frameless();
            super::vm_exec::exec_bytecode(&mut *body_ctx, &Rc::new(code))
        }
    }

    /// Evaluate a command body held as a [`Value`] — the per-iteration
    /// case (while/for/foreach bodies, `time` scripts).  [`Interp::eval`]
    /// hashes the full body text twice per call (parse-cache probe +
    /// bytecode-cache probe); this memo replaces both with one pointer
    /// compare when the caller hands back the exact allocation it
    /// received on the previous iteration (tclsh instead compiles loop
    /// bodies inline into the surrounding bytecode and pays nothing per
    /// iteration).  A miss runs plain `eval` and memoizes the bytecode
    /// that eval seeded for this text; the hit path re-checks `eval`'s
    /// applicability gates every iteration, so a registered exec trace
    /// falls straight back to `eval`.  A Tier1 epoch bump used to pin the
    /// body to uncached eval — D3 F3/F6: the miss path recompiles the
    /// stale unit through `eval`'s gate (per epoch generation), so
    /// eviction/staleness never tree-falls a body; only fallback ops,
    /// traces and the manual switch do.
    pub fn eval_body_value(&mut self, body: &Value) -> Result<Value> {
        // A caller that armed the "same unit" request (cmd_while/cmd_for —
        // the constructs whose bodies the compiler inlines when the gates
        // pass) hands it to this body eval.  The compiled-unit hit path
        // discards it: an eval'd body TEXT is its own unit (compile_unit,
        // never locals_mode), so anything inside it — including a DynCall'd
        // foreach — runs dispatched, exactly like the compiler would emit
        // for that text.  The miss path re-arms so `eval` runs the body
        // script with the proc-unit context (the uncached twin of the
        // compiler inlining the body into the surrounding unit).
        let armed = std::mem::take(&mut self.next_eval_lexical);
        if let Some(cl) = body.cl_locs() {
            self.next_eval_lexical = armed;
            return self.eval_with_cl(body.as_str(), Some(cl));
        }
        // Pointer-identity scan of the resident bodies (FIFO, bounded).
        // D3 F6：容量 4→32。旧 4 槽 = 单层 for 的驻留形状（body + next
        // + 一层嵌套的 body/next）；三层以上嵌套循环的驻留集互相挤出，
        // 被挤出的体每次迭代退回 eval 的双哈希查取。32 覆盖 ~10 层嵌
        // 套的驻集上界，超出仍走 FIFO 淘汰（有界驻留，wasm32 目标）。
        // 淘汰永不落树（F3/F5 后的不变式）：miss 路径走 eval → 缓存门
        // ——epoch 失配即重编译、超门即按请求编译、缓存被预算清掉即重
        // 解析重编译，全部回到字节码；落树只剩 fallback / trace / 手动
        // 关断。即「挤出后下次遇到同 body 重新编译」，不再因挤出回落。
        // F4 诊断模式：memo 全旁路（查取+回填）——体文本走 eval 按请求
        // 编译。
        let hit = if super::vm_exec::diagnostic_mode() {
            None
        } else {
            self.cc
                .body_memo
                .iter()
                .find(|(v, c)| {
                    v.same_allocation(body) && c.epoch == self.tier1_epoch
                })
                .map(|(_, c)| Rc::clone(c))
        };
        if let Some(code) = hit {
            if super::vm_exec::bytecode_applicable(self) {
                return super::vm_exec::exec_bytecode(self, &code);
            }
        }
        self.next_eval_lexical = armed;
        let text = body.as_str();
        let r = self.eval(text);
        if r.is_ok() && !super::vm_exec::diagnostic_mode() {
            if let Some(code) = self.cc.bytecode_cache.get(text) {
                const BODY_MEMO_MAX: usize = 32;
                if self.cc.body_memo.len() == BODY_MEMO_MAX {
                    self.cc.body_memo.pop_front();
                }
                self.cc.body_memo.push_back((body.clone(), Rc::clone(code)));
            }
        }
        r
    }

    expr_fns! {
        #[inline(never)]
        fn eval_parse_error(&mut self, script: &str, pe: &rtcl_parser::ParseError) -> Error =
            self.eval_prefix_stream(script)
                .unwrap_or_else(|| self.seed_parse_error(script, pe));
    }

    /// Parse-failure → tclsh errorInfo seeding: the logged frame is the
    /// failing command's text from its first character through the
    /// offending delimiter (tclsh logs the partially-consumed command,
    /// e.g. `set x $a(` for an unclosed array subscript), then the usual
    /// `(file ...)` exit frame is appended at the top level.  The returned
    /// Error stays message-only — a catch'd nested parse error is bare
    /// (tclsh: `catch {set x $a(} m` → `m` = `missing )`).
    fn seed_parse_error(&mut self, script: &str, pe: &rtcl_parser::ParseError) -> Error {
        if self.error_state.info_is_none() {
            let mut end = (pe.offset + 1).min(script.len());
            while end > 0 && !script.is_char_boundary(end) {
                end -= 1;
            }
            // tclsh 的引文起点 = **最外层命令**的起点（parse_command
            // 失败上浮时盖章的 cmd_start——globprobe 的嵌套引文递归
            // 产出跨行引文，150-cap 截断）；无章（错误不经命令词循环）
            // 退回行首规则（单行命令同形）。
            let start = pe.cmd_start.unwrap_or_else(|| {
                let e = end.min(script.len());
                script[..e].rfind(['\n', ';']).map(|i| i + 1).unwrap_or(0)
            });
            let start = start.min(end);
            let log_line = pe.cmd_line.unwrap_or(pe.line);
            let partial = format!(
                "{}\n    while executing\n\"{}\"",
                pe.message,
                tcl_log_excerpt(&script[start..end])
            );
            // -errorstack for a parse failure: a single INNER entry
            // `{syntax <msg> {-code 1 -level 0 -errorcode NONE
            // -errorinfo <partial> -errorline <line>}}` (tclsh's
            // Tcl_AddErrorInfo on the syntax error completion).
            let inner_opts = format!(
                "-code 1 -level 0 -errorcode NONE -errorinfo {} -errorline {}",
                crate::value::tcl_quote(&partial),
                log_line
            );
            self.error_state.stack.set_inner(Some(format!(
                "syntax {} {}",
                crate::value::tcl_quote(&pe.message),
                crate::value::tcl_quote(&inner_opts)
            )));
            self.error_state.stack.clear_calls();
            self.error_state.set_err_info(Some(partial));
            self.error_state.set_err_line(log_line);
            // 一个新错误的 errorInfo 是全新的（tclsh ERR_LOGGED 语义）：
            // 之前被循环吞掉的控制流完成留下的延迟帧在此作废；词括号
            // 替换旗标同批（不跨错误泄漏——见 catch 消费点注）。
            self.error_state.clear_pending_top();
            self.error_state.clear_pending_chain();
            self.error_state.set_err_from_subst(false);
            self.error_state.set_err_expr_origin(false);
        }
        Error::syntax(&pe.message, pe.line, pe.column)
    }

    /// Run `script` with errorInfo accumulation isolated: internal
    /// side-evals (deferred scripts, trace callbacks, package indexes)
    /// must not append frames to an error propagating through the caller.
    pub fn eval_isolated(&mut self, script: &str) -> Result<Value> {
        let saved_log = self.error_state.save_log_state(true, false);
        let r = self.eval(script);
        self.error_state.restore_log_state(saved_log);
        r
    }

    fn invoke_stk_inner(words: Option<&[Value]>, text: &str) -> super::error_state::InnerEntry {
        match words {
            Some(w) if !w.is_empty() => {
                let mut v = Vec::with_capacity(w.len() + 1);
                v.push(Value::from_str("invokeStk"));
                v.extend(w.iter().cloned());
                // Stack words may carry region payloads from the current VM
                // frame; the error stack outlives that region (catch/render),
                // so promote before storing it.
                for x in &mut v {
                    x.promote_if_region();
                }
                super::error_state::InnerEntry::List(v)
            }
            _ => {
                super::error_state::InnerEntry::Text(format!("invokeStk {}", tcl_log_excerpt(text)))
            }
        }
    }

    /// 同 [`Interp::err_harness_frame`]，但首帧 INNER 的
    /// `invokeStk1` 载荷可用**已求值调用词**重建（tclsh 的 pc/tos
    /// 内省：`Tcl_NewListObj` 里是栈上的词，不是源码片段——`f $x`
    /// 记 `invokeStk1 f 5`）。`None` 时回落源码片段。
    ///
    /// `hint` 覆盖 INNER 为 tclsh 的 bytecode 操作码形（D-3 残差收口）：
    /// `invokeReplace`（字面命令词且为 ensemble 的派发错误）、
    /// `invokeExpanded`（动态 `{*}` 展开的派发错误）、以及变量读取
    /// 失败的 `loadScalar1`/`loadScalar`/`loadArray1`/`loadArray`/
    /// `loadArrayStk`/`loadStk`。
    pub fn err_harness_frame_words(
        &mut self,
        msg: &str,
        text: &str,
        line: usize,
        words: Option<&[Value]>,
        hint: Option<&'static str>,
    ) {
        if self.error_state.take_err_skip_log() {
            return;
        }
        let fresh = self.error_state.err_fresh();
        let has_info = self.error_state.info_is_some();
        if has_info && fresh {
            self.error_state.set_err_fresh(false);
        } else {
            if has_info {
                let kw = if self.error_state.take_err_while_exec() {
                    "while executing"
                } else {
                    "invoked from within"
                };
                if let Some(info) = self.error_state.info_mut() {
                    let _ = write!(info, "\n    {}\n\"{}\"", kw, tcl_log_excerpt(text));
                }
            } else {
                self.error_state.set_err_force_inner(false);
                self.error_state.set_err_while_exec(false);
                self.error_state.set_err_info(Some(format!(
                    "{}\n    while executing\n\"{}\"",
                    msg,
                    tcl_log_excerpt(text)
                )));
            }
            self.error_state.set_err_line(line);
            if !has_info || self.error_state.take_err_force_inner() {
                self.error_state.stack.clear_calls();
                self.error_state.stack.set_call_body(false);
                let hint_entry = inner_hint_text(hint, words, text);
                self.error_state
                    .stack
                    .record_inner(hint_entry, || Self::invoke_stk_inner(words, text));
            }
            self.err_log_call();
        }
        self.error_state.clear_pending_top();
        self.error_state.clear_pending_chain();
    }

    /// D-3 -errorstack 的 CALL/UP 追加——每次错误日志事件（tclsh
    /// `Tcl_LogCommandInfo` 的 TIP #348 段）：
    /// * `uplevel` 上下文：`UP <framePtr.level - varFramePtr.level>`；
    /// * 否则当前最内层作用域（proc / OO 方法 / `namespace eval`）的
    ///   **调用词**（= `info level 0` 的渲染，tclsh 用 framePtr 的
    ///   objv 重建）；
    /// * 根帧（顶层脚本）不记。
    pub fn err_log_call(&mut self) {
        if let Some(&(delta, base)) = self.error_state.stack.uplevel_last() {
            // UP 仅在当前帧仍是 uplevel 帧本体（其后未进 proc 帧）时记：
            // tclsh Tcl_LogCommandInfo 的 varFramePtr 分支按
            // framePtr.level != varFramePtr.level 判定，uplevel 脚本里
            // 调用的 proc 帧（framePtr == varFramePtr）走 CALL 分支
            // （probe return_decode_matrix N 形：CALL p7 UP 1 CALL …）。
            if self.frames.len() == base {
                self.error_state.stack.push_call("UP".to_string());
                self.error_state.stack.push_call(delta.to_string());
                return;
            }
        }
        let frame_ns_depth = self.frames.last().map(|f| f.ns_depth).unwrap_or(0);
        if self.ns.ns_stack.len() > frame_ns_depth {
            // 最内层作用域是 namespace eval（它的 varFrame 未随 proc
            // 帧记录）。
            if let Some(words) = self.ns.ns_call_text.last() {
                self.error_state.stack.push_call("CALL".to_string());
                self.error_state.stack.push_call(words.clone());
            }
        } else if let Some(f) = self.frames.last() {
            let words = crate::interp::frame_level0(f);
            // 空 level0 = tclsh 的 objc==0 特殊帧（析构器）：
            // "Special frame, nothing to report"。
            if !words.is_empty() {
                self.error_state.stack.push_call("CALL".to_string());
                self.error_state.stack.push_call(words);
            }
        }
    }

    /// Construct-exit frame append — `(procedure "x" line N)`,
    /// `(in namespace eval "::n" script line N)`, `("uplevel" body line
    /// N)`, `(file "p" line N)`: pass the tag without the `line N` tail.
    /// No-op when no error info is accumulating.
    pub fn err_exit_frame(&mut self, tag: &str) {
        let line = self.error_state.err_line();
        if let Some(info) = self.error_state.info_mut() {
            let _ = write!(info, "\n    ({} line {})", tag, line);
        }
    }

    /// Same frame with an explicit line override — the ns-eval body exit
    /// in the word-substitution defer shape reads the pending payload's
    /// UNIT-RELATIVE line (we5: the innermost log line sits in the nested
    /// proc's unit; tclsh's errorLine at that boundary is body-relative).
    pub fn err_exit_frame_at(&mut self, tag: &str, line: usize) {
        if let Some(info) = self.error_state.info_mut() {
            let _ = write!(info, "\n    ({} line {})", tag, line);
        }
    }

    /// 无行号的错误出口帧（tclsh：`("for" loop-end command)`）。
    pub fn err_exit_frame_raw(&mut self, text: &str) {
        if let Some(info) = self.error_state.info_mut() {
            let _ = write!(info, "\n    ({})", text);
        }
    }

    /// [`Interp::err_pending_top`] 顶替纪律（e8/e9）：词级 defer / Sub
    /// 区 unwind 覆写前调用——在位的**单元边界帧**移入
    /// `err_pending_chain`（嵌套替换单元的出口帧，文件级退出逐帧兑
    /// 现——tclsh `set x [[ [[a]b]c]d]` 五帧序）；非单元帧（expr 抑制
    /// 臂置 false 的 pending）按旧口径静默丢弃。
    pub fn err_pending_supersede(&mut self) {
        if let Some((text, line, _)) = self.error_state.take_pending_top() {
            if self.error_state.take_err_pending_unit_frame() {
                self.error_state.push_pending_chain((text, line));
            }
        }
    }

    /// 链式载体提交（e8/e9）：`error_report` 的文件级退出——先链后顶
    /// 逐帧追加 `invoked from within`（弹出序 = 内层先），行随帧走。
    pub fn err_pending_chain_commit(&mut self) {
        let chain = self.error_state.take_pending_chain();
        for (text, line) in chain {
            if let Some(info) = self.error_state.info_mut() {
                let _ = write!(
                    info,
                    "\n    invoked from within\n\"{}\"",
                    tcl_log_excerpt(&text)
                );
                self.error_state.set_err_line(line);
            }
        }
    }

    /// Does this error participate in errorInfo frame accumulation?
    /// Control-flow completions (return/break/continue/exit, tail-call
    /// requests) propagate framelessly.
    pub fn err_is_error(&self, e: &Error) -> bool {
        !(e.is_return()
            || e.is_break()
            || e.is_continue()
            || e.is_exit()
            || e.is_tail_call()
            || e.is_suspend())
    }

    /// Confirms that word `idx` of the command currently dispatching is
    /// the given script verbatim (a braced or quoted literal): `Some(0)`
    /// — the body starts on the delimiter's line, so the word carries no
    /// extra newline offset — or `None` when the word source is something
    /// else (variable, concat, `{*}`) and the body's true line origin is
    /// unknowable.  Lets loop constructs map their bodies' parse-relative
    /// command lines onto the enclosing script's absolute lines, the way
    /// tclsh's single bytecode line table does.
    pub fn body_is_verbatim_script(&self, idx: usize, script: &str) -> Option<usize> {
        let span = self.cur_cmd_word_srcs.get(idx)?;
        let src = span.slice(&self.cur_source);
        let matches = if let Some(inner) = src.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            inner == script
                || (inner.contains('\\') && rtcl_parser::cook_braced_bsnl(inner) == script)
        } else if let Some(inner) = src.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            inner == script
        } else {
            false
        };
        if matches {
            let extra = rtcl_ir::bytecode::count_lines_with_cl(
                &self.cur_source,
                self.cur_cl_locs.as_deref(),
                self.cur_cmd_base_pos,
                span.start as usize,
            );
            Some(extra)
        } else {
            None
        }
    }

    /// Would the compiler inline body word `idx` of the currently
    /// dispatching command — the shape half of the gates constructs check
    /// before preserving the proc-unit context through their bodies (the
    /// lexical twin of `Compiler`'s inline decision; the compiler also
    /// requires `locals_mode`, which the tree side models as
    /// [`Interp::lexical_body`])?  Braces-only verbatim — stricter than
    /// [`Self::body_is_verbatim_script`], which also accepts quotes — and
    /// the script must parse.  An empty body word inlines too.
    pub fn body_would_compile(&self, idx: usize, value: &str) -> bool {
        if value.is_empty() {
            return true;
        }
        match self.cur_cmd_word_srcs.get(idx) {
            Some(ws) => {
                let src = ws.slice(&self.cur_source);
                src.len() >= 2
                    && src.starts_with('{')
                    && src.ends_with('}')
                    && &src[1..src.len() - 1] == value
                    && rtcl_parser::parse_with_options(value, self.parse_options()).is_ok()
            }
            None => false,
        }
    }

    /// Is word `idx` of the command currently dispatching known literal
    /// at compile time (tclsh `TclWordKnownAtCompileTime` 近似)?  Braced
    /// words, quoted words without `$`/`[`, and bare words without
    /// substitution/backslash/`{*}`.  Used where tclsh's bytecode decides
    /// whether a body runs inline (no invoking-command error frame) or as
    /// a dynamic eval unit (frame logged).
    pub fn word_is_compile_time_literal(&self, idx: usize) -> bool {
        self.cur_cmd_word_srcs
            .get(idx)
            .map(|ws| super::vm_exec::src_word_is_literal(ws.slice(&self.cur_source)))
            .unwrap_or(false)
    }

    /// Is word `idx` of the command currently dispatching a plain literal
    /// word — no substitution, bare/braced/quoted text — whose content is
    /// `value`?  The value-level mirror of `matches!(words[idx],
    /// Word::Literal(_))`: the compiler's while/for condition gates and
    /// `if`'s keyword walk require Literal WORDS, not just literal-shaped
    /// values (a `$cond` or `"$c$ond"` word must not pass).  A bare word
    /// whose source carries backslash continuations is rejected (the
    /// unescaped content is not re-derivable) — a residual, vanishingly
    /// rare divergence class.
    pub fn word_is_plain_literal(&self, idx: usize, value: &str) -> bool {
        match self.cur_cmd_word_srcs.get(idx) {
            Some(ws) => {
                let src = ws.slice(&self.cur_source);
                (src == value && !src.contains('\\'))
                    || src
                        .strip_prefix('{')
                        .and_then(|s| s.strip_suffix('}'))
                        .is_some_and(|inner| inner == value)
                    || src
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .is_some_and(|inner| inner == value)
            }
            None => false,
        }
    }
    fn_block! {
        /// - proc 信号（in_locals_unit）经 6b 的 `lexical_ctx` 机制继承
        ///   （分派构造 frameless 面 + in_locals_unit 真值）；
        /// - 单元 source 全量保留（site 跨度绝对，行号不变）；
        /// - break/continue/return 经 `?` 沿 exec_inner 旧传播路径（loop
        ///   栈纪律与树余段一致）；
        /// - 重进入点仍只支持命令边界（命令中段 bump 维持记录分歧）。
    pub fn eval_command_units_from(&mut self, unit: &rtcl_parser::ScriptUnit, k: usize) -> Result<Value> {
            let saved_depth = self.eval_depth;
            if saved_depth == 0 {
                self.eval_depth = 1;
            }
            let r = self.eval_command_units_from_inner(unit, k);
            self.eval_depth = saved_depth;
            r
        }

    fn eval_command_units_from_inner(&mut self, unit: &rtcl_parser::ScriptUnit, k: usize) -> Result<Value> {
            let mut result = Value::empty();
            let from = k.min(unit.commands.len());
            for cmd in &unit.commands[from..] {
                result = self.eval_single_command_unit(&unit.source, cmd)?;
            }
            self.result = result.clone();
            Ok(result)
        }

        /// 步骤 6d：单命令单元的编译门——incremental/prefix 流式（A 面）
        /// 与 6c 余段器共用。按当前世界取形（遮蔽/trace_mode/no_fuse，
        /// epoch 当前代）；proc 信号经 lexical_ctx 继承（in_locals_unit 真
        /// 值时——A 面入口置假，继承只在 D 面余段发生）。
    fn eval_single_command_unit(&mut self, source: &Rc<str>, cmd: &rtcl_parser::Command) -> Result<Value> {
            let single = rtcl_parser::ScriptUnit {
                source: Rc::clone(source),
                commands: vec![cmd.clone()],
            };
            let mut code = Self::compile_eval_unit(self, &single.source, &single.commands);
            if self.in_locals_unit {
                code.lexical_ctx = true;
                code.foreach_infos_set_frameless();
            }
            super::vm_exec::exec_bytecode(self, &Rc::new(code))
        }
    }

    /// D-39①：builtin 命令的 enter/leave 括号（cache 命中臂与慢链共用）。
    /// enter 先行且其错误替换本次调用（trace-40.1）；leave 带解码后的
    /// (code, result)，handler 错误替换命令结果且记录保留（D-39③）。
    /// exec_fire_* 的 exec_step_running 守卫挡掉回调内重入。注册键经
    /// 命名空间规范化（与 call_proc 的 exec_key 同一解析）。F2 trace 态
    /// 编译全分派形（Tier1 折叠名一律 DynCall），eval 与字节码分派
    /// （vm_exec dispatch_dynamic → dispatch_values）同经本面——事件层
    /// 单一收口。
    /// Tcl 9.1 builtin ensemble families (`info`, `string`, `dict`, `namespace`,
    /// `file`, `chan`, `clock`, `array`, `binary`, `encoding`, `zlib`, …) execute
    /// as a two-step ensemble dispatch (`cmd` → `::tcl::<cmd>::<sub>`), so each
    /// subcommand invocation accounts for +1 on `cmd_count` uniformly.
    #[inline]
    pub fn note_builtin_ensemble_cmd_count(&mut self, name: &str, argc: usize) {
        if argc >= 2 {
            let leaf = name.rsplit("::").next().unwrap_or(name);
            if super::commands::namespace::ens_family_subs(leaf).is_some() {
                self.cmd_count += 1;
            }
        }
    }

    expr_fns! {
    /// Record ids of the step-capable execution traces registered on `key`.
            pub fn trace_step_ids(&self, key: &str) -> Vec<u64> =
                self.debug.exec_traces.get(key)
                    .map(|v| v.iter().filter(|t| t.has_step_op()).map(|t| t.id).collect())
                    .unwrap_or_default();
    }

    pub fn completion(
        &self,
        r: &Result<Value>,
        mode: CompletionMode,
    ) -> Option<(&'static str, String)> {
        match r {
            Ok(v) => Some(("0", v.as_str().to_string())),
            Err(e) if self.err_is_error(e) => Some(("1", e.message_text().to_string())),
            Err(e) if e.is_return() => match mode {
                CompletionMode::Error => Some(("1", e.message_text().to_string())),
                CompletionMode::BuiltinStep | CompletionMode::Step => {
                    Some(("2", e.message_text().to_string()))
                }
                CompletionMode::Deferred => match e.deferred_code() {
                    code if code <= 0 => Some(("0", e.message_text())),
                    1 => Some(("1", e.message_text())),
                    3 => Some(("3", String::new())),
                    4 => Some(("4", String::new())),
                    _ => None,
                },
            },
            Err(e) if e.is_break() => Some(("3", String::new())),
            Err(e) if e.is_continue() => Some(("4", String::new())),
            Err(e) if mode == CompletionMode::Error || mode == CompletionMode::BuiltinStep => {
                Some(("1", e.message_text()))
            }
            Err(_) => None,
        }
    }

    fn_block! {
    fn invoke_builtin_traced(&mut self, cmd_name: &str, args: &[Value], f: crate::command::CommandFunc) -> Result<Value> {
            self.note_builtin_ensemble_cmd_count(cmd_name, args.len());
            let traced =
                !self.debug.exec_traces.is_empty() && self.debug.trace_guards.step_running() == 0;
            let exec_key = traced
                .then(|| {
                    super::commands::proc::resolve_command_key(self, cmd_name)
                        .unwrap_or_else(|| cmd_name.to_string())
                })
                .filter(|k| self.debug.exec_traces.contains_key(k));
            let cmdtext = exec_key.as_ref().map(|_| Value::from_list(args).as_str().to_string());
            if let (Some(k), Some(t)) = (&exec_key, &cmdtext) {
                self.exec_fire_enter(k, t, None)?;
            }
            // D-39①（traceev 批 2026-11-30）：被追踪 builtin 入 step 栈。
            // oracle 的 enterstep/leavestep 语义 = 「被追踪命令**动态范围**
            // 内每条命令一步」（p1–p15 oracle 矩阵）：eval/catch/uplevel/
            // apply 的脚本实参、if/while/for 体与 next 脚本、括号词、被调
            // proc 体全部延拓；proc 面已在 call_proc 推入，builtin 面在此
            // 补齐——键在册且含 step op（enterstep/leavestep）记录才推入
            // （enter/leave-only 记录无 step 语义，推入无可观察效果，徒增
            // 每分派 String 成本）。enterstep 先于本推入（分派站点的
            // exec_step_begin 在 dispatch_values 之前）→ 被追踪命令自身
            // 调用不发本键 step 事件，oracle 同形。命令结束先弹出再发
            // leave（proc 面「frame gone 后 leave」同形）。
            let step_key = exec_key.as_ref().and_then(|k| {
                self.debug.exec_traces.get(k).is_some_and(|v| v.iter().any(|t| t.has_step_op())).then(|| k.clone())
            });
            if let Some(k) = &step_key {
                // 入口快照：本调用动态范围内后加的执行 trace 不参与本帧
                // 的 step 事件（trace-36/37/38）。
                let ids = self.trace_step_ids(k);
                self.debug.trace_guards.push_step((k.clone(), ids));
            }
            // D-39① ensstep 批（2026-11-30）：std 族 ensemble 命令的改写形
            // 步事件对。oracle 9.1 的 string/dict/namespace/info/file/chan/
            // clock/array/binary/encoding/zlib 真身是 ensemble，子命令经
            // -map 分派到 ::tcl::<family>::<sub>——内层改写调用自身也是一次
            // 命令求值，动态范围内每命令一步的语义下多出一对步事件
            // （a_string_step 钉形：原词形在前、改写形在后；leavestep 反序
            // 且链式进位只在改写序列内——k_chain2 chain 钉形：原词形
            // leavestep 的 result 实参重新从命令结果起步）。改写对挂本面
            // （builtin 括号）的收口点：eval 与字节码分派共用。门 = 本键
            // step 记录在册或 step 栈非空（动态范围内）——无 trace 会话在
            // step_key None + 栈空处短路，零新增成本。子命令不解析（oracle
            // ensemble 解析报错处）→ 无改写对，只发原词形对（d_errors
            // unknown-sub 钉形）。binary encode/decode 级联两级（i_rewritten
            // 钉形）。enterstep begin 的 handler 错误照 dispatch_dynamic 同
            // 形传播（`?`）；leavestep end 的 handler 错误替换后**继续向外
            // 发外层改写对**（嵌套漏斗：外层以内层替换后的结果完成）。
            let ens_rw = (step_key.is_some() || !self.debug.trace_guards.step_stack_empty())
                .then(|| super::commands::namespace::ens_step_rewrites(self, cmd_name, args))
                .flatten();
            let mut ens_ctxs: Vec<super::ExecStepCtx> = Vec::new();
            if let Some(rws) = &ens_rw {
                for rw in rws {
                    let ft = Value::from_list(rw).as_str().to_string();
                    match self.exec_step_begin(rw, Some(&ft)) {
                        Ok(Some(ctx)) => ens_ctxs.push(ctx),
                        Ok(None) => {}
                        Err(e) => {
                            if step_key.is_some() {
                                self.debug.trace_guards.pop_step();
                            }
                            return Err(e);
                        }
                    }
                }
            }
            // C39（9.1 口径）：内联循环命令（while/for/foreach——tclsh 把体
            // 内联编译进调用者单元，体不是求值层）不占递归深度：体递归的
            // 每层只有 proc 调用 +1，9.1 实测到 ~998 层；每次分派 +1 会让
            // 字节码语境的循环体递归在 500 层翻车。
            // 仅字节码语境豁免：纯 eval 语境（诊断/未缓存）的
            // 每层 Rust 栈 ≈ 8KB+，998 层会爆 8MB 栈——那里保留 per-dispatch
            // 计数当栈防线（资源上限机制不动；eval 循环体递归停在资源
            // 界 ~499，记账到 D3 树引擎删除时随根消掉）。其他 builtin 分派
            // 照旧 +1——同为 eval 栈防线。
            // 层级豁免统一走 dispatch_counts_level（review m1）：eval/uplevel
            // 的分派括号与脚本 eval_depth 同层双计——树/trace 态面与字节码
            // 分派臂（vm_exec 同名谓词）必须同口径，否则 trace 在册时每层
            // 双计（oracle traced 499 vs rtcl 249）、摘除后 cmd cache 失效
            // 期分派落本面残计（removed 卡 249 不回 996）。内联循环豁免
            // （C39 体不内联计层）已含于谓词。
            let depth_free = !super::vm_exec::dispatch_counts_level(cmd_name);
            if !depth_free {
                self.limits.call_depth += 1;
            }
            let mut result = f(self, args);
            if !depth_free {
                self.limits.call_depth -= 1;
            }
            if !ens_ctxs.is_empty() {
                for ctx in ens_ctxs.iter().rev() {
                    let (code, res) = self.completion(&result, CompletionMode::BuiltinStep).unwrap();
                    if let Err(le) = self.exec_step_end(ctx, code, &res) {
                        result = Err(le);
                    }
                }
            }
            // 弹出本帧推入的 step 键（f 同步执行、内层推入/弹出配平——栈顶
            // 恒为本帧键；错误路径照弹，与 call_proc 的无条件弹出同形）。
            if step_key.is_some() {
                self.debug.trace_guards.pop_step();
            }
            let result = self.fill_wrong_args(cmd_name, result);
            if let (Some(k), Some(t)) = (&exec_key, &cmdtext) {
                let (code, res) = self.completion(&result, CompletionMode::Error).unwrap();
                if let Err(le) = self.exec_fire_leave(k, t, code, &res, None) {
                    return Err(le);
                }
            }
            result
        }
    }

    /// Dispatch an already-evaluated argument vector: procs, ensembles,
    /// builtins, expr functions, then unknown handlers.  This is the tail
    /// of [`eval_command`] shared with ensemble/unknown re-dispatch.
    /// 以已求值实参直接分派一条命令（JIT CallProc 直连 / 嵌入式调用
    /// 方用）。与内部调用点同一实现——完整解析链（procs/ensembles/
    /// builtins/unknown）、无自身 harness 帧（调用方负责站点帧——
    /// vm_exec exec_inner 同款职责）。
    pub fn dispatch_values(&mut self, args: &[Value]) -> Result<Value> {
        if args.is_empty() {
            return Ok(Value::empty());
        }
        // tclsh TclNREvalObjv: every dispatched command holds one
        // level for its whole run (TclInterpReady rejects above the
        // recursion limit).  The empty vector is no command at all;
        // a compiler-inlined `catch` shape never dispatches in tclsh
        // and adds none.
        let skip_level = self.inline_catch_dispatch(args) || self.inline_try_dispatch(args);
        super::vm_exec::bracket_command(self, skip_level, |this| this.dispatch_values_inner(args))
    }

    fn dispatch_values_inner(&mut self, args: &[Value]) -> Result<Value> {
        // A fresh dispatch starts a fresh error: raise-site ::errorCode
        // installs (scan formats, exec, `error`) mark this flag, and a
        // `catch` later decides preserve-vs-derive from it.
        self.error_state.set_err_code_raised(false);

        // tclsh's `lookupNsPtr` (TclNRTailcallEval → TEOV_LookupCmdFromObj):
        // under an override the command *name* resolves in that namespace
        // — the one the `tailcall` ran in — while everything the command
        // then does sees the caller's.  The resolution chain below reads
        // `current_namespace`, so the override swaps it for the lookup and
        // the body hands it back before the command runs.
        match self.cmd_lookup_ns.take() {
            None => self.dispatch_values_body(args, None),
            Some(ns) => {
                let mut restore = Some(std::mem::replace(&mut self.current_namespace, ns));
                let r = self.dispatch_values_body(args, Some(&mut restore));
                // A dispatch that never reached a command (nothing found,
                // or a handler that was itself not found) ends here.
                self.end_command_lookup(&mut restore);
                r
            }
        }
    }

    // perf-lint:expect(PERF001, reason = "content-keyed cache with bounded eviction — interning keys into a non-evicting arena is an anti-pattern")
    // perf-lint:expect(PERF001, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    fn_block! {
    /// End the lookup phase of a lookup-override dispatch (see
    /// [`Interp::cmd_lookup_ns`]): execution from here on is in the
    /// caller's namespace again.  Yields the namespace the command was
    /// looked up in when an override was in force.
    fn end_command_lookup(&mut self, restore: &mut Option<perf_guard::SymId>) -> Option<perf_guard::SymId> {
            restore.take().map(|saved| {
                let lookup = std::mem::replace(&mut self.current_namespace, saved);
                lookup
            })
        }


        /// Run a builtin an override dispatch has resolved: while it runs,
        /// [`Interp::cmd_lookup_in`] names the namespace its word was looked
        /// up in, for the commands that resolve their word a second time.
    fn invoke_proc_resolved(
        &mut self,
        cmd_name: &str,
        args: &[Value],
        def: super::Rc<super::ProcDef>,
        carried: String,
        restore: &mut Option<&mut Option<perf_guard::SymId>>,
    ) -> Result<Value> {
        let sym = self.sym_intern(&carried);
        self.cmd_cache_put(cmd_name, super::ResolvedCmd::Proc(sym));
        self.lookup_done(restore);
        self.call_proc(&def, args, &carried, None)
    }

    fn invoke_ens_resolved(
        &mut self,
        cmd_name: &str,
        args: &[Value],
        def: super::Rc<super::EnsembleDef>,
        key: String,
        restore: &mut Option<&mut Option<perf_guard::SymId>>,
    ) -> Result<Value> {
        let sym = self.sym_intern(&key);
        self.cmd_cache_put(cmd_name, super::ResolvedCmd::Ensemble(sym));
        self.lookup_done(restore);
        crate::interp::commands::namespace::dispatch_ensemble(self, &key, def, args)
    }

    fn invoke_builtin_resolved(&mut self, cmd_name: &str, args: &[Value], f: crate::command::CommandFunc, restore: &mut Option<&mut Option<perf_guard::SymId>>, cache: bool) -> Result<Value> {
            if cache {
                self.cmd_cache_put(cmd_name, super::ResolvedCmd::Builtin(f));
            }
            let looked_up_in = self.lookup_done(restore);
            self.invoke_looked_up(looked_up_in, cmd_name, args, f)
        }

    fn invoke_looked_up(&mut self, looked_up_in: Option<perf_guard::SymId>, cmd_name: &str, args: &[Value], f: crate::command::CommandFunc) -> Result<Value> {
            match looked_up_in {
                None => self.invoke_builtin_traced(cmd_name, args, f),
                Some(ns) => {
                    let saved = self.cmd_lookup_in.replace(ns);
                    let r = self.invoke_builtin_traced(cmd_name, args, f);
                    self.cmd_lookup_in = saved;
                    r
                }
            }
        }
    }

    /// Tcl TEOV_NotFound (tclBasic.c:4982-4985): when command lookup was
    /// under a lookupNsPtr override (TCL_EVAL_INVOKE alias/forward/etc.)
    /// the unknown handler runs with the current var frame's ns temporarily
    /// replaced by the lookup namespace, and restored afterwards.  Our
    /// var-frame chain is modelled by `ns_stack` (namespace eval scopes)
    /// and proc frames (`ns`); override whichever is topmost.
    fn with_lookup_ns_frame_scope<R>(&mut self, active: bool, f: impl FnOnce(&mut Self) -> R) -> R {
        if !active {
            return f(self);
        }
        let lookup_id = self.current_namespace;
        let lookup_s = self.syms.borrow().get(lookup_id).to_string();
        let ns_len = self.ns.ns_stack.len();
        let frame_depth = self.frames.last().map(|fr| fr.ns_depth).unwrap_or(0);
        let ns_idx = (ns_len > frame_depth && ns_len > 0).then(|| ns_len - 1);
        let saved_ns = ns_idx.map(|i| std::mem::replace(&mut self.ns.ns_stack[i], lookup_s));
        let frame_idx =
            (ns_idx.is_none() && !self.frames.is_empty()).then(|| self.frames.len() - 1);
        let saved_frame_ns = frame_idx.map(|i| {
            let frame = &mut self.frames[i];
            let old = frame.ns;
            frame.ns = Some(lookup_id);
            old
        });
        let r = f(self);
        if let (Some(i), Some(old)) = (ns_idx, saved_ns) {
            if let Some(slot) = self.ns.ns_stack.get_mut(i) {
                *slot = old;
            }
        }
        if let (Some(i), Some(old)) = (frame_idx, saved_frame_ns) {
            if let Some(frame) = self.frames.get_mut(i) {
                frame.ns = old;
            }
        }
        r
    }

    fn_block! {
    fn dispatch_values_body(&mut self, args: &[Value], mut restore: Option<&mut Option<perf_guard::SymId>>) -> Result<Value> {
            let cmd_name = args[0].as_str();
            // Resolution cache (tclsh's resolved command tokens): the probe
            // costs two Fx hashes and reproduces the winner the chain below
            // produced for this (namespace, name, table generation) — the
            // builtin/proc call shapes below are shared with the hit arms.
            // Ensemble/unknown/unresolved outcomes are never cached, so they
            // fall straight through to the full chain.
            match self.cmd_cache_get(cmd_name) {
                Some(super::ResolvedCmd::Builtin(f)) => {
                    return self.invoke_builtin_resolved(cmd_name, args, f, &mut restore, false);
                }
                Some(super::ResolvedCmd::Proc(key_id)) => {
                    // A generation-valid hit implies the key is still
                    // registered (every procs mutation bumps); the defensive
                    // fall-through covers a stale entry anyway.
                    let key_str = self.syms.borrow().get(key_id).to_string();
                    if let Some(def) = self.cmd.proc_get(key_str.as_str()).cloned() {
                        if let Some(r) = restore.as_deref_mut() {
                            self.end_command_lookup(r);
                        }
                        return self
                            .with_sym_str(key_id, |this, key| this.call_proc(&def, args, key, None));
                    }
                }
                Some(super::ResolvedCmd::Ensemble(key_id)) => {
                    let ens_str = self.syms.borrow().get(key_id).to_string();
                    if let Some(def) = self.cmd.ensemble_get(ens_str.as_str()).cloned() {
                        if let Some(r) = restore.as_deref_mut() {
                            self.end_command_lookup(r);
                        }
                        return self.with_sym_str(key_id, |this, key| {
                            crate::interp::commands::namespace::dispatch_ensemble(this, key, def, args)
                        });
                    }
                }
                None => {}
            }
            // 帧重优化批：缓存未命中/陈旧即离驻留链——完整解析链
            // （命名空间限定/import 别名/ensemble/unknown/未找到）拆出
            // #[inline(never)]（[`Self::dispatch_values_resolve`]）。深
            // 递归热路径每层只付探针活集，解析链的装配活集不驻留热帧。
            self.dispatch_values_resolve(args, restore)
        }

        /// 完整命令解析链（原 dispatch_values_body 缓存探针后的余部，逐字
        /// 保持）——缓存未命中（首调）/ ensemble / unknown / 陈旧条目的
        /// 冷路径。
        #[inline(never)]
    fn dispatch_values_resolve(&mut self, args: &[Value], mut restore: Option<&mut Option<perf_guard::SymId>>) -> Result<Value> {
            let lookup_active = restore.as_ref().is_some();
            let cmd_name = args[0].as_str();
            if self.runtime_modules.command_autoload_target(cmd_name).is_some()
                && crate::interp::commands::namespace::resolve_command_common(self, cmd_name)
                    .is_none()
            {
                if let Err(e) = self.try_autoload_command(cmd_name) {
                    return Err(Error::runtime(e, crate::error::ErrorCode::Generic));
                }
            }

            // Namespace-aware command lookup:
            // 1. Try the name as-is (handles fully-qualified "::ns::cmd" and global commands)
            // 2. If in a non-global namespace, try qualifying the name in the current namespace
            // 3. Fall back to global unqualified name

            // OO object-namespace virtual `my` and `::oo::Helpers` path
            // (`self`/`next`/`nextto`/`classvariable`): local procs/commands
            // in the object namespace take precedence; global ones do not
            // shadow them (matching tclsh's namespace path).
            let cur_ns = self.current_ns_name();
            if cur_ns != "::" && !super::util::has_double_colon(cmd_name) {
                let qualified = crate::interp::commands::namespace::qualify(&cur_ns, cmd_name);
                if !self.cmd.proc_contains(&qualified) && !self.cmd.builtin_contains(&qualified) {
                    if let Some(f) =
                        crate::interp::extensions::local_virtual_command(self, &cur_ns, cmd_name)
                    {
                        return self.invoke_builtin_resolved(cmd_name, args, f, &mut restore, true);
                    }
                }
            }

            // Public core single source: proc/alias/ensemble/builtin facets
            // resolve via resolve_command_common; post-processing here does
            // cache bookkeeping, proc dispatch, alias follow, ensemble dispatch
            // and direct builtin invocation.
            if let Some((key, facet)) =
                crate::interp::commands::namespace::resolve_command_common(self, cmd_name)
            {
                use crate::interp::commands::namespace::CmdFacet;
                let abs_simple = cmd_name.starts_with("::") && key != cmd_name && key == cmd_name.trim_start_matches(':');
                match facet {
                    CmdFacet::Proc => {
                        if let Some(d) = self.cmd.proc_get(key.as_str()).cloned() {
                            let carried = if abs_simple { cmd_name.to_string() } else { key };
                            return self.invoke_proc_resolved(cmd_name, args, d, carried, &mut restore);
                        }
                    }
                    CmdFacet::Alias => {
                        let origin = crate::interp::commands::namespace::origin_of(self, &key)
                            .ok_or_else(|| Error::invalid_command(cmd_name.to_string()))?;
                        if let Some(d) = self.cmd.proc_get(origin.as_str()).cloned() {
                            return self.invoke_proc_resolved(cmd_name, args, d, origin, &mut restore);
                        }
                        if let Some(d) = self.cmd.ensemble_get(origin.as_str()).cloned() {
                            return self.invoke_ens_resolved(cmd_name, args, d, origin, &mut restore);
                        }
                        if let Some(f) = object_or_builtin_fn(self, &origin) {
                            let mut call = args.to_vec();
                            call[0] = Value::from_str(&origin);
                            let looked_up_in = self.lookup_done(&mut restore);
                            return self.invoke_looked_up(looked_up_in, &origin, &call, f);
                        }
                    }
                    CmdFacet::Ensemble => {
                        if let Some(d) = self.cmd.ensemble_get(key.as_str()).cloned() {
                            return self.invoke_ens_resolved(cmd_name, args, d, key, &mut restore);
                        }
                    }
                    CmdFacet::Object | CmdFacet::Builtin => {
                        if let Some(f) = object_or_builtin_fn(self, &key) {
                            return self.invoke_builtin_resolved(
                                cmd_name, args, f, &mut restore, true,
                            );
                        }
                    }
                }
            }

            // 公共核未中（None）：分发器漏斗的按名特判面（§5/A5 收口面，
            // 保留原序）——虚拟 my/myclass 限定形、expr 数学函数命令面、
            // unsupported 遮蔽态回退、namespace unknown / ::unknown 链。
            // Qualified virtual `::oo::ObjN::my` / `::oo::ObjN::myclass`
            // (d16 钉形：限定词从任意语境直指对象自身命令——虚拟面不落
            // 表，公共核探不到)。旧 builtin 链末 or_else 同位。
            if let Some(f) = crate::interp::extensions::qualified_virtual_command(self, cmd_name) {
                return self.invoke_builtin_resolved(cmd_name, args, f, &mut restore, true);
            }
            if let Some(f) =
                crate::interp::extensions::fallback_command(self, &cur_ns, cmd_name)
            {
                return self.invoke_builtin_resolved(cmd_name, args, f, &mut restore, false);
            }
            // Expr functions double as commands: `::tcl::mathfunc::abs -0`
            // (expr-38.5). The tail after tcl::mathfunc:: is the function.
            let mf = cmd_name
                .strip_prefix("::tcl::mathfunc::")
                .or_else(|| cmd_name.strip_prefix("tcl::mathfunc::"));
            if let Some(fname) = mf {
                // X13/zlib-7.8：rand/srand 种子存 interp（LCG 单源）。
                let seed = self as *const _ as usize;
                return crate::types::expr_funcs::call_math_func(fname, args[1..].to_vec(), seed);
            }
            // ::tcl::unsupported::* — representation (internal-rep debug
            // view, expr-52.1) and disassemble/getbytecode (Tcl 8.6 compiler
            // introspection, compile-18.x).  These funnel fallbacks answer
            // relative/shadowed names; the registered entries are the primary
            // dispatch surface (info commands visible).
            match cmd_name
                .strip_prefix("::tcl::unsupported::")
                .or_else(|| cmd_name.strip_prefix("tcl::unsupported::"))
            {
                Some("representation") => return cmd_unsupported_representation(self, args),
                Some("disassemble") | Some("getbytecode") => {
                    return unsupported_bytecode_cmd(self, args)
                }
                _ => {}
            }
            // `namespace unknown` handler: the current namespace's
            // own handler first, then ancestors' (tclsh 52.7 walks up
            // to ::).  An explicitly-set value stops the walk even
            // when it parses to an empty prefix.
            if cmd_name != "unknown" {
                // `namespace unknown` handler: current namespace's own handler
                // first, then ancestors (tclsh 52.7 walks up to ::).  An
                // explicitly-set value stops the walk even when it parses empty.
                let mut anc = self.current_namespace;
                loop {
                    let anc_s = self.syms.borrow().get(anc).to_string();
                    if let Some(v) = self.ns.ns_unknown.get(&anc_s) {
                        let mut words: Vec<Value> = Value::from_str(v.as_str()).as_list()
                            .map(|l| l.iter().map(|w| Value::from_str(w.as_str())).collect())
                            .unwrap_or_default();
                        if !words.is_empty() {
                            words.extend(args.iter().cloned());
                            self.enter_nested()?;
                            let r = self.with_lookup_ns_frame_scope(lookup_active, |this| {
                                this.dispatch_values(&words)
                            });
                            self.leave_nested();
                            return r;
                        }
                        break;
                    }
                    if anc_s == "::" {
                        break;
                    }
                    anc = self.syms.borrow_mut()
                        .intern(&crate::interp::commands::namespace::parent_of(&anc_s));
                }
                // ::auto_index lazy first-create (default .tclsh unknown runs
                // auto_load; the array is created on entry even when lookup fails).
                if !self.global_has("auto_index") {
                    self.global_insert("auto_index".to_string(), Value::empty());
                    self.global_mark_array("auto_index", None);
                }
                // Hidden commands exist but are not callable — no unknown
                // fallback (interp hide set recursion guard; real tclsh parity).
                let hidden_hit = self.sub.hidden_cmds.contains_key(cmd_name);
                let has_unknown = !hidden_hit
                    && (["unknown", "::unknown"].iter().any(|n| {
                        self.cmd.proc_contains(n) || self.cmd.ensemble_contains(n)
                    }) || self.cmd.is_live("unknown"));
                if has_unknown {
                    let mut unknown_args = vec![Value::from_str("::unknown")];
                    unknown_args.extend(args.iter().cloned());
                    return self.with_lookup_ns_frame_scope(lookup_active, |this| {
                        this.dispatch_values(&unknown_args)
                    });
                }
            }
            // An unknown command raises a fresh `TCL LOOKUP COMMAND`
            // errorCode (tclsh: `set errorCode` after `nosuchcmd` →
            // `TCL LOOKUP COMMAND nosuchcmd`).
            let name = cmd_name.to_string();
            super::commands::list::set_error_code(self, &ec::lookup_command(&name));
            Err(Error::invalid_command(name))
        }
    }

    expr_fns! {
    /// D-3 `-errorstack` 值：INNER 条目（returnImm/invokeStk 形）+
    /// 传播序 CALL 条目。tclsh 形状实测：`error boom` →
    /// `INNER {returnImm boom {}}`；proc 内 error →
    /// `INNER {returnImm x {}} CALL p1`；nosuchcmd →
    /// `INNER {invokeStk1 nosuchcmd a}`；双层 proc →
    /// `INNER {invokeStk1 nosuch z} CALL p1 CALL outer`。
            pub fn error_stack_render(&self) -> String =
                self.error_state.stack.render();
    }

    fn error_report_impl(&mut self, e: &Error, file: Option<&str>) -> String {
        if self.err_is_error(e) {
            let tag = file.map(|f| format!("file \"{}\"", f));
            // A word-substitution error that escaped every enclosing
            // construct frameless gets its enclosing command's frame
            // here (tclsh logs it at the top level, after the skip).
            // 链式载体先行（e8/e9）：嵌套替换单元的出口帧按顶替序逐帧
            // 落账（tclsh 文件级退出——`set x [[ [[a]b]c]d]` 五帧序：
            // "[a]b"/"[[a]b]c"/"[ [[a]b]c]d"/"set x …"/file）。
            self.err_pending_chain_commit();
            if let Some((text, line, _unit_rel)) = self.error_state.take_pending_top() {
                if let Some(info) = self.error_state.info_mut() {
                    let _ = write!(
                        info,
                        "\n    invoked from within\n\"{}\"",
                        tcl_log_excerpt(&text)
                    );
                    // 追加即日志事件：errorLine 更新为该命令的行
                    // （tclsh TclEvalEx 错误路径）。
                    self.error_state.set_err_line(line);
                }
            }
            if let Some(tag) = &tag {
                self.err_exit_frame(tag);
            }
            if let Some(info) = self.error_state.take_info() {
                return info;
            }
        }
        e.to_string()
    }

    /// Top-level control-flow completion decoding (tclsh main-loop
    /// semantics, D-11): with no enclosing catch/proc/loop left, a
    /// deferred `return -code error/break/continue` and a bare
    /// break/continue ARE errors.  Converts in place, seeding errorInfo
    /// with the deferred converting-command frame (tclsh logs the frame
    /// of the command whose dispatch saw the completion); a `-errorinfo`
    /// option replaces the auto base (TclProcessReturn).  Plain value
    /// returns and exit pass through untouched.
    pub fn decode_toplevel_flow(&mut self, e: Error) -> Error {
        self.error_state.set_err_force_inner(false);
        self.error_state.set_err_while_exec(false);
        self.error_state.set_err_skip_log(false);
        self.error_state.set_err_from_subst(false);
        self.error_state.set_err_expr_origin(false);
        let Error::ControlFlow {
            kind,
            level,
            ret_code,
            error_info: opt_info,
            error_code,
            ..
        } = &e
        else {
            return e;
        };
        let msg = match kind {
            ControlFlow::Break => "invoked \"break\" outside of a loop".to_string(),
            ControlFlow::Continue => "invoked \"continue\" outside of a loop".to_string(),
            ControlFlow::Return if *level >= 2 => "command returned bad code: 2".to_string(),
            ControlFlow::Return => match *ret_code {
                0 => return e,
                1 => e.message_text(),
                3 => "invoked \"break\" outside of a loop".to_string(),
                4 => "invoked \"continue\" outside of a loop".to_string(),
                n => format!("command returned bad code: {n}"),
            },
            _ => return e,
        };
        let error_info = if let Some(info) = opt_info {
            self.error_state.clear_pending_top();
            self.error_state.clear_pending_chain();
            Some(info.to_string())
        } else {
            self.error_state.clear_pending_chain();
            self.error_state
                .take_pending_top()
                .map(|(text, line, _unit)| {
                    self.error_state.set_err_line(line);
                    format!(
                        "{}\n    while executing\n\"{}\"",
                        msg,
                        tcl_log_excerpt(&text)
                    )
                })
        };
        if let Some(info) = &error_info {
            self.error_state.set_err_info(Some(info.clone()));
            self.error_state.set_err_fresh(false);
            let _ = self.set_var("::errorInfo", Value::from_str(info));
        } else {
            let _ = self.set_var("::errorInfo", Value::from_str(&msg));
        }
        Error::ControlFlow {
            kind: ControlFlow::Error,
            value: Some(Value::from_str(&msg)),
            level: 1,
            ret_code: 0,
            error_info: error_info.map(Into::into),
            error_code: error_code.clone(),
        }
    }

    fn_block! {
        /// [`Self::eval_word`] with the unit context: a WHOLE-WORD `[...]`
        /// compiles inline into the surrounding unit (`SubMark`/`SubEnd`) when
        /// its script parses, so at word top level the uncached twin keeps the
        /// proc-unit context — arm the "same unit" request.  A bracket inside a
        /// Concat part or a `{*}` word compiles through `compile_word` →
        /// `EvalScript` (a nested unit); those recurse with `same_unit = false`
        /// and their brackets start fresh, non-lexical units.
    fn eval_word_ctx(&mut self, word: &Word, same_unit: bool, word_idx: Option<usize>) -> Result<Value> {
            match word {
                Word::Literal(s) => Ok(Value::from_str(s)),
                Word::ByteLiteral(b) => Ok(Value::from_bytes(b.clone())),
                Word::VarRef(name) => self.eval_var_ref(name),
                Word::CommandSub(cmd_text) => {
                    // X15 词级行（NS-3.3/upvar-10.1 钉形）：替换词的绝对行
                    // 快照——词内分派（call_proc）的 call_line = **调用词所
                    // 在行**（oracle：apply 参数词 [linenumber] 的行 ≠ apply
                    // 命令起始行——u101 形 5/4 → r=1）。行 = 词 span 起点
                    // 前的换行数 + 1（词 span 在父单元 source 内，绝对坐标
                    // ✓）；word_idx 缺席（Concat 部件等）落命令行。
                    if let Some(i) = word_idx {
                        if let Some(span) = self.cur_cmd_word_srcs.get(i) {
                            let pos = (span.start as usize).min(self.cur_source.len());
                            // 增量窗扫描：命令头 → 词起点（几字节；全量
                            // O(偏移) 扫描曾把 startup 打成平方级）。
                            let base_pos = self.cur_cmd_base_pos;
                            let src_b = self.cur_source.as_bytes();
                            let start = if pos >= base_pos && base_pos <= src_b.len() { base_pos } else { 0 };
                            let nl = src_b[start..pos].iter().filter(|&&b| b == b'\n').count();
                            self.cur_cmd_line_abs = self.cur_cmd_base_line + nl;
                            self.cur_cmd_line = self.cur_cmd_line.max(1) + nl;
                        }
                    }
                    // X15 词单元行基（vm_exec EvalScript 同律——EvalScript 孪生）：
                    // 嵌套单元 line_offset = 词行 - 1（word_idx 缺席 =
                    // Concat 部件等——命令行兜底）。line_offset 陈旧 0 时嵌
                    // 套单元行坍缩为括号相对（incr n -[ln] 词行钉形）。
                    let saved_word_offset = self.line_offset;
                    if same_unit && self.lexical_body {
                        self.next_eval_lexical = true;
                    }
                    // Evaluating the bracket's text nests without a proc call
                    // in between (the inner words are evaluated before the
                    // inner command dispatches): one level of the nesting
                    // budget, so that deep `[` nesting is an error, not a
                    // stack overflow.
                    let entered = self.enter_nested();
                    if entered.is_err() {
                        self.line_offset = saved_word_offset;
                        return Err(entered.unwrap_err());
                    }
                    let r = self.eval(cmd_text);
                    self.leave_nested();
                    self.line_offset = saved_word_offset;
                    match r {
                        Ok(v) => Ok(v),
                        Err(e) => {
                            // 单元出口**不落账**（e8/e9 链式载体）：整词替换
                            // 单元的命令帧是延迟帧（词级失败路径 defer 的
                            // err_pending_top——`[[a]b]` 的 "[a]b"、
                            // `[list [a]b]` 的 "list [a]b"），由外层词级
                            // defer 顶替时移入 err_pending_chain（tclsh 只在
                            // 文件级退出兑现整链——catch 形三帧不含替换帧、
                            // proc/while 体边界一并丢弃）。early-commit（在
                            // 此落账）会穿透 catch 边界——P4/P6/P9 钉形否决。
                            // pending 为空 = 失败命令就是单元自身的命令
                            // （`set x [a]` 的 "a"——分派路径已直落）。
                            // Mark the boundary: the enclosing command must not
                            // log its own frame (the nested eval just did).
                            self.error_state.set_err_from_subst(true);
                            Err(e)
                        }
                    }
                }
                Word::Concat(parts) => {
                    // 与 VM 的 Concat op 同一装配律（Value::concat_values）：
                    // byte-array 部件保留原始字节（io-60.1）。
                    let mut values: Vec<Value> = Vec::with_capacity(parts.len());
                    for part in parts {
                        values.push(self.eval_word_ctx(part, false, None)?);
                    }
                    Ok(Value::concat_values(&values))
                }
                Word::Expand(inner) => self.eval_word_ctx(inner, false, None),
            }
        }
    }

    /// Compile a runtime expression string into a `kind=Expr` ByteCodeUnit when
    /// the expression compiler covers it (same ops as inline expr compilation).
    /// Brackets/complex syntax still fall back to the runtime evaluator.
    fn compile_runtime_expr_unit(
        interp: &Interp,
        expr: &str,
    ) -> rtcl_parser::ByteCode {
        let mut bc = rtcl_parser::ByteCode::new();
        bc.kind = rtcl_ir::UnitKind::Expr;
        bc.source = Rc::from(expr);
        if rtcl_parser::expr_compile::try_compile_expr_with_options(
            &mut bc,
            expr,
            1,
            Some(0),
            interp.raw_strings(),
        ) && !bc.ops().is_empty()
        {
            let len = u32::try_from(expr.len()).unwrap_or(u32::MAX);
            bc.sites.push(rtcl_ir::CmdSite {
                text: rtcl_ir::SrcSpan { start: 0, end: len },
                line: 1,
                line_rel: 1,
                line_delta: 0,
                word_srcs: Rc::from(Vec::<rtcl_ir::SrcSpan>::new()),
                count_cmd: false,
            });
            return bc;
        }
        let mut err_bc = rtcl_parser::ByteCode::new();
        err_bc.kind = rtcl_ir::UnitKind::Expr;
        err_bc.source = Rc::from(expr);
        let idx = err_bc.add_const(expr);
        err_bc.emit(rtcl_parser::OpCode::PushConst(idx as u16), 1);
        err_bc.emit(rtcl_parser::OpCode::ExprSyntaxError, 1);
        err_bc
    }

    fn eval_expr_checked(interp: &mut Interp, expr: &str, cond: bool) -> Result<Value> {
        crate::interp::dbgtrace::event(if cond { "eval_expr_cond" } else { "eval_expr" }, "");
        let unit = Self::compile_runtime_expr_unit(interp, expr);
        let saved_line_offset = interp.line_offset;
        if interp.cur_cmd_line_abs > 0 {
            interp.line_offset = interp.cur_cmd_line_abs.saturating_sub(1);
        }
        let exec_r = crate::interp::vm_exec::exec_bytecode(interp, &Rc::new(unit));
        interp.line_offset = saved_line_offset;
        let r = match exec_r {
            Ok(v) => {
                if cond {
                    Ok(v)
                } else {
                    crate::types::expr::canonicalize_result(v)
                }
            }
            Err(e) => {
                // Dynamic expr units are dispatched from the enclosing
                // command: a bracket-origin error keeps its inner frame
                // but does not suppress the enclosing expr command frame.
                interp.error_state.set_err_from_subst(false);
                Err(e)
            }
        };
        if let Err(e) = &r {
            if interp.error_state.info_is_none()
                && rtcl_parser::expr_compile::expr_is_constant(expr, interp.raw_strings())
            {
                interp.error_state.set_err_info(Some(e.message_text()));
                interp.error_state.set_err_fresh(false);
                interp.error_state.set_err_force_inner(true);
            }
            interp.arm_expr_syntax_inner(e);
        }
        r
    }

    expr_fns! {
        /// Evaluate an expression.
        pub fn eval_expr(&mut self, expr: &str) -> Result<Value> =
            Self::eval_expr_checked(self, expr, false);
        /// Condition-context expr evaluation（`if`/`elseif`/`while`/`for`）.
        pub fn eval_expr_cond(&mut self, expr: &str) -> Result<Value> =
            Self::eval_expr_checked(self, expr, true);
    }

    /// 站点化变量引用求值（P2″）：`site` 透传到 [`Self::read_var_at`]，
    /// 元素读快径复用该点位基槽提示。
    pub fn eval_var_ref_at(&mut self, name: &str, site: u32) -> Result<Value> {
        // $a(index): the index text takes full word-level
        // substitutions before the read — tclsh evaluates
        // `[winfo name $zz]` even when the array itself is
        // missing (misc-1.1), and an index error masks the
        // array lookup entirely.
        let Some(open) = crate::interp::util::find_paren(name) else {
            return self.read_var_at(name, site);
        };
        if !name.ends_with(')') {
            return self.read_var_at(name, site);
        }
        let raw = &name[open + 1..name.len() - 1];
        if !(raw.contains('$') || raw.contains('[') || raw.contains('\\')) {
            return self.read_var_at(name, site);
        }
        // $-only subscripts take the inlined substitution without the generic
        // subst engine; anything else runs the full word substitutions.
        if raw.contains('$') && !raw.contains('[') && !raw.contains('\\') {
            if let Some(idx) = self.subst_index_vars_only(raw)? {
                let full = format!("{}({})", &name[..open], idx);
                return self.read_var_at(&full, site);
            }
        }
        let boundary = raw.contains('[');
        if boundary {
            self.top_flush();
        }
        let argv = [Value::from_str("subst"), Value::from_str(raw)];
        let idx = crate::interp::commands::misc::cmd_subst(self, &argv)?;
        if boundary {
            self.top_invalidate();
        }
        let full = format!("{}({})", &name[..open], idx.as_str());
        self.read_var_at(&full, site)
    }

    /// `$`-only 下标的内联变量替换（`eval_var_ref` 专用）。返回
    /// `Ok(None)` = 无法内联（非 ASCII 名字域），调用方回落 cmd_subst
    /// 全引擎。变量读走 get_var（trace 静默——与引擎同源；unset 读 =
    /// 错误，subst-6.1，同源同错形）。
    fn subst_index_vars_only(&mut self, raw: &str) -> Result<Option<String>> {
        if !raw.is_ascii() {
            return Ok(None);
        }
        let b = raw.as_bytes();
        let mut out = String::with_capacity(raw.len() + 8);
        let mut i = 0;
        while i < b.len() {
            if b[i] != b'$' {
                out.push(b[i] as char);
                i += 1;
                continue;
            }
            if i + 1 >= b.len() {
                out.push('$');
                break;
            }
            let mut j = i + 1;
            let (name, next) = if b[j] == b'{' {
                let start = j + 1;
                let mut end = start;
                while end < b.len() && b[end] != b'}' {
                    end += 1;
                }
                let next = if end < b.len() { end + 1 } else { end };
                if end == start {
                    out.push('$');
                    i = next;
                    continue;
                }
                (&raw[start..end], next)
            } else {
                let start = j;
                while j < b.len() {
                    if b[j] == b':' && j + 1 < b.len() && b[j + 1] == b':' {
                        j += 2;
                    } else if b[j].is_ascii_alphanumeric() || b[j] == b'_' {
                        j += 1;
                    } else {
                        break;
                    }
                }
                if start == j {
                    out.push('$');
                    i = j;
                    continue;
                }
                (&raw[start..j], j)
            };
            if next < b.len() && b[next] == b'(' {
                return Ok(None);
            }
            out.push_str(self.get_var(name)?.as_str());
            i = next;
        }
        Ok(Some(out))
    }

    /// expr 错误的 INNER errorstack 预装（D-3 残差收口）：条目 =
    /// syntax 特形——`syntax {msg} {完整 options 形}`（tclsh 实测）。
    /// 树走包装器（[`Interp::eval_expr`]）与 VM 的折叠错误 op
    /// （`ExprFoldError`，C16）共用；opts 用该错误自身的
    /// -errorcode/-errorinfo/-errorline。
    pub fn arm_expr_syntax_inner(&mut self, e: &Error) {
        // C2/C3（2026-11-16）：-errorinfo 载荷 = 抬升点已预装的
        // err_info（解析错误带 (parsing expression …) 帧、ARITH 带
        // 裸消息）；-errorcode = 解析错误的 TCL PARSE EXPR <CLASS>
        // 抬升码（err_code_raised 已装全局），其余按变体派生。
        let tec = if self.error_state.err_code_raised() {
            self.global_get("errorCode")
                .map(|v| v.as_str().to_string())
                .unwrap_or_else(|| e.tcl_error_code())
        } else {
            e.tcl_error_code()
        };
        let msg = e.message_text();
        let line = self.error_state.err_line();
        let ei = self.error_state.info_clone().unwrap_or_else(|| msg.clone());
        let opts = format!(
            "-code 1 -level 0 -errorcode {} -errorinfo {} -errorline {}",
            crate::value::tcl_quote(&tec),
            crate::value::tcl_quote(&ei),
            line
        );
        self.error_state.stack.set_pending_inner(Some(format!(
            "syntax {} {}",
            crate::value::tcl_quote(&msg),
            crate::value::tcl_quote(&opts)
        )));
        if tec.starts_with("TCL PARSE EXPR") {
            // A parse error is a new error: the next log event starts
            // a fresh -errorstack with that entry (tclsh
            // TclErrorStackResetIf).  Without this the event appended
            // the frame and left the previous error's stack standing.
            self.error_state.set_err_force_inner(true);
        }
    }
    short_unit_methods! {
        /// 武装下一个顶层 [`Interp::eval`] 为**文件执行语境**（tclsh
        /// TclEvalEx 逐命令语义）：`rtcl -f` 的文件与 `source` 的文件。
        /// 影响 errorInfo 的文件级 if/while/for 帧归属（见
        /// [`Interp::in_file_script`]），不改变整脚本解析的入口语义。
        pub fn arm_file_script(&mut self) { self.file_script_armed = true; }
        /// Script-harness frame append after a dispatched command returned an
        /// error (tclsh's TclEvalEx logging): the first append starts the
        /// accumulated info with the message and `while executing`; later
        /// appends add `invoked from within`.  `fresh` suppresses exactly one
        /// append — and leaves `err_line` alone, since the suppressed frame's
        /// command never errored (tclsh's errorLine stays at the innermost
        /// failing command, not the frameless construct that re-raised it).
        /// Non-error completions (return/break/continue/exit) never reach this.
        pub fn err_harness_frame(&mut self, msg: &str, text: &str, line: usize) { self.err_harness_frame_words(msg, text, line, None, None); }
    }
    short_ret_methods! {
        /// eval 单元编译的唯一形状决策（首次编译与 D3 F3 失配重编译、F5
        /// 按请求编译共用）。顶层 slot 形 = 最外层 eval（深度 1）且顶层无
        /// foreach/lmap（C1）；M3 遮蔽感知折叠——当前被遮蔽的折叠名分派
        /// 活绑定（产物与 VM 逐字节同语义，judge/sweep 双门钉）；epoch
        /// 戳 = 当前 tier1_epoch。F3 前 eval 单元恒 epoch 0：任何一次 Tier1
        /// 遮蔽 bump 后整个 eval 字节码快路径被消费门永久拒绝（每单元落
        /// 树）；盖章后新单元与重编译产物即刻过门。
        fn compile_eval_unit(interp: &Interp, source: &Rc<str>, commands: &[Command]) -> rtcl_parser::ByteCode { Self::compile_eval_unit_cl(interp, source, commands, None) }
        pub fn eval(&mut self, script: &str) -> Result<Value> { self.eval_with_cl(script, None) }
        /// TIP #280 variant of [`Self::eval_bracket`] forwarding sliced `cl_locs`.
        pub fn eval_bracket_with_cl(&mut self, script: &str, cl_locs: Option<Rc<[u32]>>) -> Result<Value> { self.eval_impl_cl(script, cl_locs) }
        fn lookup_done(&mut self, restore: &mut Option<&mut Option<perf_guard::SymId>>) -> Option<perf_guard::SymId> { self.end_command_lookup(restore.as_deref_mut()?) }
        /// Full uncaught-error report for the `-f`/`-c` top level: the
        /// accumulated errorInfo plus the `(file "..." line N)` frame tclsh
        /// appends as the script unwinds, or the bare message when no frames
        /// accumulated.  Prints verbatim on stderr (tclsh-compatible).
        pub fn error_report(&mut self, e: &Error, file: &str) -> String { self.error_report_impl(e, Some(file)) }
        /// Tcl_Main command-loop error report: like [`Self::error_report`] but
        /// without the trailing `file "" line N` frame (stdin evaluation has
        /// no script file — basic-46.1 / main-9.2).
        pub fn error_report_mainloop(&mut self, e: &Error) -> String { self.error_report_impl(e, None) }
        /// Evaluate a word to get its value.
        ///
        /// 仅 `::tcl::unsupported::assemble` 的非字面量操作数使用（调试
        /// 命令面）；正常执行路径的取词由 VM 的 op 循环完成，不经过这里。
        pub fn eval_word(&mut self, word: &Word) -> Result<Value> { self.eval_word_idx(word, None) }
        /// [`Interp::eval_word`] with the word's index in its command: the
        /// whole-word `[...]` substitution rebases the nested eval's line
        /// numbering onto the bracket's own line (tclsh's single line table —
        /// the bracket content's line 1 is the line of its `[`).
        pub fn eval_word_idx(&mut self, word: &Word, idx: Option<usize>) -> Result<Value> { self.eval_word_ctx(word, true, idx) }
        /// Read the variable a `$name` word refers to.  Shared by
        /// [`Interp::eval_word`] and the bytecode executor's `LoadVar`.
        pub fn eval_var_ref(&mut self, name: &str) -> Result<Value> { self.eval_var_ref_at(name, crate::interp::NO_VAR_SITE) }
        /// ⑥ 数组下标公共入口（JIT 宿主路由用）：名字可携带**未替换**的下标
        /// 文本 `a($i)`——下标先做完整词级替换再读（`eval_var_ref` 同款；
        /// rtcl-jit 跨 crate 取 pub 版）。写路径（set/incr/lappend）不需要
        /// 对应入口：编译器只对字面名发射 StoreVar/IncrVar/LappendVar，
        /// 带替换下标的写一律走 DynCall 分派（命令自己替换实参）。
        pub fn jit_read_var_ref(&mut self, name: &str) -> Result<Value> { self.eval_var_ref(name) }
    }
}

fn repr_string_tail(sv: &str) -> String {
    let head: String = sv.chars().take(13).collect();
    let dots = if sv.chars().count() > 16 { "..." } else { "" };
    format!("string representation \"{head}{dots}\"")
}

expr_fns! {
    fn repr_type_name(v: &Value) -> &'static str =
        if v.is_string_typed() { "string" } else { "pure string" };
}

fn_block! {
    /// `tcl::unsupported::disassemble` / `getbytecode` — Tcl 8.6's compiler
    /// introspection.  Validation errors byte-match tclsh 8.6.17 (judge/
    /// probes/cmp_unsupported.tcl); the success paths print rtcl's own
    /// listing because tclsh's embeds raw pointers, so the corpus never pins
    /// them.
    /// `::tcl::unsupported::representation value` — 内部表示调试视图
    ///（expr-52.1 string-matches "*no string representation*" 对未生成
    /// 字符串形的值，如列表）。由 registry 注册实体与 unknown 漏斗共用。
    pub fn cmd_unsupported_representation(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
        if args.len() != 2 {
            return Err(Error::wrong_args_with_usage(
                "::tcl::unsupported::representation",
                1,
                args.len().saturating_sub(1),
                "value",
            ));
        }
        let v = &args[1];
        let (ptr, rc, tn) = (v.obj_pointer_addr(), v.ref_count(), v.type_name());
        let tail = |v: &Value| if v.has_str_rep() {
            repr_string_tail(v.as_str())
        } else {
            "no string representation".to_string()
        };
        let with_inner = |kind: &str, inner: Option<String>, tail: String| {
            let mid = inner.map(|i| format!("internal representation {i}, ")).unwrap_or_default();
            format!("value is a {kind} with a refcount of {rc}, object pointer at 0x{ptr:x}, {mid}{tail}")
        };
        let text = if v.series().is_some() && !v.is_string_typed() {
            let inner = format!("0x{:x}:0x0", v.series_payload_bits());
            with_inner("arithseries", Some(inner), tail(v))
        } else if tn == "list" || tn == "dict" {
            format!(
                "value is a {tn} with a refcount of {rc}, object pointer at 0x{ptr:x}, internal representation: {tn}, {}",
                tail(v)
            )
        } else if tn == "bytearray" {
            let (p1, p2) = v.bytes_rep_words();
            let inner = format!("0x{p1:x}:0x{p2:x}");
            let t = if v.lacks_str_rep() {
                "no string representation".to_string()
            } else {
                repr_string_tail(v.as_str())
            };
            with_inner("bytearray", Some(inner), t)
        } else if v.has_path_rep() {
            let inner = if v.path_norm().is_some() { 16 } else { 0 };
            with_inner("path", Some(format!("0x{inner:x}:0x0")), repr_string_tail(v.as_str()))
        } else if v.lacks_str_rep() {
            with_inner(repr_type_name(v), None, "no string representation".to_string())
        } else {
            with_inner(repr_type_name(v), None, repr_string_tail(v.as_str()))
        };
        Ok(Value::from_str(&text))
    }
}

short_ret_methods! {
    /// registry 注册实体入口（漏斗同体——args[0] = 调用名）。
    pub fn cmd_unsupported_bytecode(interp: &mut Interp, args: &[Value]) -> Result<Value> { unsupported_bytecode_cmd(interp, args) }
}

fn kv_list(pairs: Vec<(&str, Value)>) -> Value {
    let out: Vec<Value> = pairs
        .into_iter()
        .flat_map(|(k, v)| [Value::from_str(k), v])
        .collect();
    Value::from_list(&out)
}

pub fn unsupported_bytecode_cmd(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let invoked = args[0].as_str();
    let is_get = invoked.ends_with("getbytecode");
    let wrong = |usage: &str| Error::Msg(format!("wrong # args: should be \"{invoked} {usage}\""));
    if args.len() < 2 {
        return Err(wrong("type ..."));
    }
    let expect =
        |n: usize, usage: &str| (args.len() == n).then_some(()).ok_or_else(|| wrong(usage));
    let (cur_ns, cur_source, raw_strings) = (
        interp.current_ns_name(),
        interp.script_name.clone(),
        interp.raw_strings(),
    );
    let listing = |script: &str| {
        Compiler::compile_script_with_options(script, raw_strings)
            .map(|c| c.to_string())
            .map_err(|e| Error::Msg(e.to_string()))
    };
    let finish = |script: &str, source_info: bool| -> Result<Value> {
        let text = listing(script)?;
        if !is_get {
            return Ok(Value::from_str(&text));
        }
        let mut fields: Vec<(&str, Value)> = pairs! {
            ("literals", Value::empty()), ("variables", Value::empty()), ("exception", Value::empty()),
            ("instructions", Value::from_list(&[Value::from_str(&text)])),
            ("auxiliary", Value::empty()), ("commands", Value::empty()),
            ("script", Value::from_str(script)), ("namespace", Value::from_str(&cur_ns)),
            ("stackdepth", Value::from_int(0)), ("exceptdepth", Value::from_int(0)),
        };
        if source_info {
            fields.extend(pairs! {
                ("initiallinenumber", Value::from_int(1)), ("sourcefile", Value::from_str(&cur_source)),
            });
        }
        Ok(kv_list(fields))
    };
    let kind = args[1].as_str();
    match kind {
        "proc" => {
            expect(3, "proc procName")?;
            let name = args[2].as_str();
            let def = resolve_proc_key(interp, name)
                .and_then(|k| interp.cmd.proc_get(&k).cloned())
                .ok_or_else(|| Error::Msg(format!("\"{name}\" isn't a procedure")))?;
            finish(&def.body, def.src_anchored)
        }
        "lambda" => {
            expect(3, "lambda lambdaTerm")?;
            let raw = args[2].as_str();
            let body = Value::from_str(raw)
                .as_list()
                .and_then(|l| l.get(1).map(|v| v.as_str().to_string()))
                .ok_or_else(|| Error::Msg(format!("can't interpret \"{raw}\" as a lambda expression")))?;
            finish(&body, true)
        }
        "script" => {
            expect(3, "script script")?;
            if is_get {
                if let Some(v) = getbytecode_assemble_shape(interp, args[2].as_str()) {
                    return Ok(v);
                }
            }
            finish(args[2].as_str(), false)
        }
        "method" | "objmethod" => {
            let is_method = kind == "method";
            let usage = if is_method { "method className methodName" } else { "objmethod objectName methodName" };
            expect(4, usage)?;
            let (typed, meth) = (args[2].as_str(), args[3].as_str());
            crate::interp::extensions::autoload_for_qualified_arg(interp, typed)?;
            let key = crate::interp::extensions::bytecode_resolve_type(interp, typed, !is_method)?;
            let body = crate::interp::extensions::bytecode_member_body(interp, &key, meth, !is_method);
            match body {
                Some(b) => finish(&b, true),
                None => Err(Error::Msg(format!("unknown method \"{meth}\""))),
            }
        }
        "constructor" | "destructor" => {
            let ctor = kind == "constructor";
            expect(3, if ctor { "constructor className" } else { "destructor className" })?;
            crate::interp::extensions::autoload_for_qualified_arg(interp, args[2].as_str())?;
            let key = crate::interp::extensions::bytecode_resolve_type(interp, args[2].as_str(), false)?;
            match crate::interp::extensions::bytecode_ctor_dtor_body(interp, &key, ctor) {
                Some(b) => finish(&b, true),
                None => Err(Error::Msg(format!(
                    "\"{}\" has no defined {}",
                    args[2].as_str(),
                    if ctor { "constructor" } else { "destructor" }
                ))),
            }
        }
        other => Err(Error::Msg(format!(
            "bad type \"{other}\": must be constructor, destructor, lambda, method, objmethod, proc, or script"
        ))),
    }
}
/// `getbytecode script` 的编译期装配子集：script = 单条
/// `tcl::unsupported::assemble {…}` 字面命令且指令全为 push/nop →
/// 返回 tclsh getbytecode 的 dict schema。不匹配 → None（回落自有清单）。
fn getbytecode_assemble_shape(interp: &mut Interp, script: &str) -> Option<Value> {
    let commands = rtcl_parser::parse_with_options(script, interp.parse_options()).ok()?;
    let cmd = commands.first().filter(|_| commands.len() == 1)?;
    if cmd.words.len() != 2 {
        return None;
    }
    fn lit(w: &crate::parser::Word) -> Option<&str> {
        match w {
            crate::parser::Word::Literal(s) => Some(s.as_str()),
            _ => None,
        }
    }
    let op = lit(&cmd.words[0])?;
    if op.strip_prefix("::").unwrap_or(op) != "tcl::unsupported::assemble" {
        return None;
    }
    let dirs = rtcl_parser::parse_with_options(lit(&cmd.words[1])?, interp.parse_options()).ok()?;
    let mut literals: Vec<String> = Vec::new();
    let mut instructions: Vec<Value> = Vec::new();
    let (mut pc, mut depth, mut max_depth) = (0usize, 0usize, 0usize);
    for d in &dirs {
        let head = lit(d.words.first()?)?;
        let push_value = match (head, d.words.len()) {
            ("nop", 1) => None,
            ("push", 2) => Some(lit(&d.words[1])?),
            _ => return None,
        };
        instructions.push(Value::from_str(&pc.to_string()));
        if let Some(v) = push_value {
            let slot = literals.iter().position(|l| l == v).unwrap_or_else(|| {
                literals.push(v.to_string());
                literals.len() - 1
            });
            instructions.push(Value::from_str(&format!("push @{}", slot)));
            pc += 5;
            depth += 1;
            max_depth = max_depth.max(depth);
        } else {
            instructions.push(Value::from_str("nop"));
            pc += 1;
        }
    }
    if depth > 1 {
        return None;
    }
    instructions.extend([Value::from_str(&pc.to_string()), Value::from_str("done")]);
    let commands_entry = kv_list(pairs! {
        ("codefrom", Value::from_int(0)), ("codeto", Value::from_int(pc as i64 - 1)),
        ("scriptfrom", Value::from_int(0)),
        ("scriptto", Value::from_int(script.chars().count() as i64 - 1)),
        ("script", Value::from_str(script)),
    });
    Some(kv_list(pairs! {
        ("literals", Value::from_int(literals.len() as i64)),
        ("variables", Value::empty()), ("exception", Value::empty()),
        ("instructions", Value::from_list(&instructions)),
        ("auxiliary", Value::empty()), ("commands", Value::from_list(&[commands_entry])),
        ("script", Value::from_str(script)),
        ("namespace", Value::from_str(&interp.current_ns_name())),
        ("stackdepth", Value::from_int(max_depth as i64)), ("exceptdepth", Value::from_int(0)),
    }))
}

/// Resolve a name against the procedure table only, mirroring dispatch's
/// fallback chain (exact → namespace-qualified → `::`-prefixed → global
/// bare).  Returns the registered key.
fn resolve_proc_key(interp: &Interp, name: &str) -> Option<String> {
    let cur = interp.current_ns_name();
    let mut cands = vec![name.to_string()];
    if cur != "::" && !name.starts_with("::") {
        cands.push(crate::interp::commands::namespace::qualify(&cur, name));
    }
    if !name.starts_with("::") && super::util::has_double_colon(name) {
        cands.push(format!("::{}", name));
    }
    if name.starts_with("::") && !super::util::has_double_colon(&name[2..]) {
        cands.push(name[2..].to_string());
    }
    cands.into_iter().find(|k| interp.cmd.proc_contains(k))
}

// ── D-3 残差：INNER 的 bytecode 操作码形 ──────────────────────────────

expr_fns! {
    /// tclsh 8.6 的 ensemble 命令集：这些命令的**派发期**错误（arity/未知
    /// 子命令）在编译单元里由 ensemble 编译器记 `invokeReplace`。
    pub fn is_ensemble_name(name: &str) -> bool =
        matches!(name.strip_prefix("::").unwrap_or(name),
            "namespace" | "string" | "info" | "dict" | "array"
            | "file" | "binary" | "chan" | "encoding");
}

/// INNER 载荷 = 已求值词列表本身（不带操作码名）。tclsh 对字面
/// `regexp` 的 pattern 编译失败使用该形（编译器直接内联正则）。
pub const INNER_RAW_WORDS: &str = "\u{0}raw-words";
/// `file` 数据错误面的 INNER 哨兵：oracle 把 file ensemble 的数据类
/// 错误记为 **子命令解析名** 的调用帧
/// `invokeStk ::tcl::file::<sub> <args...>`（tclCmdAH.c 的
/// ::tcl::file::* 注册面；fileName/fileSystem 套件 2026-12-14 钉形）。
pub const INNER_FILE_SUB: &str = "\u{0}file-sub";

fn_block! {
    /// Tcl 9.1 的 INNER 操作码词形：窄形指令（1/4 字节操作数）已弃用，
    /// 从 hint 构造 INNER 串：RAW 哨兵展开为 `Value::from_list(words)`。
    fn inner_hint_text(hint: Option<&'static str>, words: Option<&[Value]>, text: &str) -> Option<super::error_state::InnerEntry> {
        use super::error_state::InnerEntry;
        match hint {
            Some(h) if h == INNER_RAW_WORDS => Some(match words {
                Some(w) if !w.is_empty() => {
                    let mut v = w.to_vec();
                    for x in &mut v {
                        x.promote_if_region();
                    }
                    InnerEntry::List(v)
                }
                _ => InnerEntry::Text(tcl_log_excerpt(text)),
            }),
            Some(h) if h == INNER_FILE_SUB => Some(match words {
                // 词 0 换成 ::tcl::file::<词1>，词 1 摘除（oracle 的
                // `INNER {invokeStk ::tcl::file::size nosuch}` 形）；
                // hint_text 是**整 INNER 串**（record_inner 直用），带前缀。
                Some(w) if w.len() >= 2 => {
                    let mut nw: Vec<Value> = Vec::with_capacity(w.len());
                    nw.push(Value::from_str("invokeStk"));
                    nw.push(Value::from_str(&format!("::tcl::file::{}", w[1].as_str())));
                    nw.extend(w[2..].iter().cloned());
                    for x in &mut nw {
                        x.promote_if_region();
                    }
                    InnerEntry::List(nw)
                }
                _ => InnerEntry::Text(format!("invokeStk {}", tcl_log_excerpt(text))),
            }),
            Some(h) => Some(InnerEntry::Text(super::error_state::op_word_91(h))),
            None => None,
        }
    }
}

#[cfg(test)]
mod incremental_tests {
    use super::*;

    fn eval_str(interp: &mut Interp, script: &str) -> String {
        interp.eval(script).unwrap().as_str().to_string()
    }

    macro_rules! ok {
        ($i:ident; $($script:expr => $want:expr),* $(,)?) => {
            $( assert_eq!(eval_str(&mut $i, $script), $want, "{}", $script); )*
        };
    }

    #[test]
    fn eval_incremental_runs_prefix_before_later_syntax_error() {
        let mut interp = Interp::new();
        let err = interp.eval("set x 1\nset y $x\nset z {").unwrap_err();
        assert!(matches!(err, Error::Syntax { .. }));
        ok!(interp; "set x" => "1", "set y" => "1");
        let info = interp.error_state.info().unwrap_or("");
        assert!(
            info.starts_with("missing close-brace") && info.contains("set z {"),
            "info={info}"
        );
        assert!(interp.error_stack_render().starts_with("INNER {syntax "));
    }

    #[test]
    fn raw_strings_eval_and_toggle_clears_caches() {
        let mut interp = Interp::new();
        let script = "set s \"\"\"raw $x [bad] { unclosed\"\"\"";
        let off =
            |i: &mut Interp| i.eval(script).is_err() && i.eval_expr("\"\"\"raw\"\"\"").is_err();
        assert!(off(&mut interp));
        interp.set_raw_strings(true);
        assert!(interp.raw_strings());
        ok!(interp;
            script => "raw $x [bad] { unclosed",
            "expr {\"\"\"a + b\"\"\"}" => "a + b",
            "expr {\"\"\"a\"\"\" eq \"a\"}" => "1",
            "expr {1 ? \"\"\"a?b||c\"\"\" : \"x\"}" => "a?b||c"
        );
        interp.set_raw_strings(false);
        assert!(off(&mut interp));
        interp.set_raw_strings(true);
        assert_eq!(eval_str(&mut interp, script), "raw $x [bad] { unclosed");
    }

    #[test]
    fn raw_strings_completeness_info_complete_and_parsing_sites() {
        let mut interp = Interp::new();
        let q = "info complete {set s \"\"\"abc}";
        assert_eq!(eval_str(&mut interp, q), "1");
        interp.set_raw_strings(true);
        ok!(interp;
            q => "0",
            "info complete {set s \"\"\"a\"\"\"}" => "1",
            "proc p {} {return \"\"\"raw $x [bad]\"\"\"}; p" => "raw $x [bad]",
            "eval {set v \"\"\"ev\"\"\"}" => "ev",
            "set r [list \"\"\"a]b\"\"\" c]; lindex $r 0" => "a]b"
        );
        let path = std::env::temp_dir().join(format!("rtcl_raw_source_{}.tcl", std::process::id()));
        std::fs::write(&path, "set src \"\"\"from-file\"\"\"\n").unwrap();
        assert_eq!(
            eval_str(&mut interp, &format!("source {{{}}}", path.display())),
            "from-file"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn raw_strings_child_inherit_propagate_and_snapshot_isolation() {
        let mut parent = Interp::new();
        parent.set_raw_strings(true);
        let q = "interp create child; child eval {set s \"\"\"inh\"\"\"}";
        assert_eq!(eval_str(&mut parent, q), "inh");
        let mut p2 = Interp::new();
        p2.eval("interp create c2").unwrap();
        p2.set_raw_strings(true);
        assert_eq!(
            eval_str(&mut p2, "c2 eval {set s \"\"\"prop\"\"\"}"),
            "prop"
        );
        let script = "set s \"\"\"raw\"\"\"";
        let mut on = Interp::new();
        on.set_raw_strings(true);
        let mut off = Interp::new();
        assert_eq!(eval_str(&mut on, script), "raw");
        assert!(off.eval(script).is_err());
        assert_eq!(eval_str(&mut on, script), "raw");
        let mut pre = Interp::new();
        pre.set_raw_strings(true);
        pre.in_rt_prelude = true;
        assert_eq!(eval_str(&mut pre, script), "raw");
        pre.in_rt_prelude = false;
        assert!(Interp::new().eval(script).is_err());
    }
}
