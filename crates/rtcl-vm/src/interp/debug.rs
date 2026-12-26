//! 调试状态与只读调试视图（设备调试寄存器式边界）。
//!
//! 解释器内核只负责**记录**调试数据：trace 注册表/守卫、TIP #280 命令帧、
//! 错误状态、命令计数与当前源/行；如何解释、渲染和暴露给脚本由命令视图
//! 层（`commands/debug`）与宿主通过 [`DebugView`] / [`DebugSnapshot`] 读取。
//! 状态字段保持 crate 内直访（热路径零间接），命令层不再直接持有字段布局。

use crate::error::Result;
use crate::interp::varmap::FxHashedMap as HashMap;
use crate::interp::{trace_invoke, ExecStepCtx, ExecTrace, Interp};
use crate::value::Value;

/// 内核调试寄存器状态（trace 注册表 + 触发守卫 + xtrace 回调）。
pub struct DebugState {
    /// 持有 trace 集（`Var.traces: Option<Box<TraceSet>>` 在席）的宿主
    /// Var 数——「任意变量 trace 在册」的 O(1) 真源（D1 步骤 4）。
    /// 计数形与旧字符串表的「键 linger」守卫语义逐字同：注册建集 +1；
    /// `trace remove` 只摘记录（空集**留存**——lingering 键形，基线钉
    /// 形：摘净后 upvar-8.7 仍拦）；宿主整体消亡时 −1。
    pub n_trace_hosts: usize,
    /// Currently-firing trace targets (tclsh's VAR_TRACE_ACTIVE, D-36):
    /// a fire on an active target is skipped, so a callback reading/
    /// writing its own traced variable cannot recurse.
    pub trace_guards: trace_invoke::TraceGuards,
    /// `trace add command` registrations (stored; rename/delete traces).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub cmd_traces: HashMap<String, Vec<(Vec<String>, String, String)>>,
    /// `trace add execution` registrations (stored; enter/leave/step traces).
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    pub exec_traces: HashMap<String, Vec<ExecTrace>>,
    /// Identity counter for `ExecTrace` records.
    pub exec_trace_ids: u64,
    /// X7（upvar-5.4-5.6/N6.1 域）：元素别名访问的 trace **name1 覆盖**
    /// ——链接写/读/unset 的重入/换道面在入径时置位（= 调用词
    /// `x1`），fire_traces 取用即清（take-on-use）。
    pub trace_name1: Option<String>,
    /// Execution trace callback script (xtrace). Empty = disabled.
    pub xtrace_callback: String,
}

impl Default for DebugState {
    fn default() -> Self {
        Self {
            n_trace_hosts: 0,
            trace_guards: trace_invoke::TraceGuards::default(),
            cmd_traces: HashMap::default(),
            exec_traces: HashMap::default(),
            exec_trace_ids: 0,
            trace_name1: None,
            xtrace_callback: String::new(),
        }
    }
}

impl DebugState {
    /// 注册命令 trace 记录（命令视图层唯一写入口）。
    pub fn register_command_trace(
        &mut self,
        key: String,
        ops: Vec<String>,
        script: String,
        decl_ns: String,
    ) {
        self.cmd_traces
            .entry(key)
            .or_default()
            .push((ops, script, decl_ns));
    }

    /// 移除一条精确匹配的命令 trace（返回是否删除）。
    pub fn unregister_command_trace(&mut self, key: &str, ops: &[String], script: &str) -> bool {
        let Some(v) = self.cmd_traces.get_mut(key) else {
            return false;
        };
        let Some(i) = v
            .iter()
            .position(|(o, s, _)| o.as_slice() == ops && s == script)
        else {
            return false;
        };
        v.remove(i);
        if v.is_empty() {
            self.cmd_traces.remove(key);
        }
        true
    }

    /// 只读查询命令 trace 注册项（ops, script）。
    pub fn command_traces(&self, key: &str) -> Vec<(Vec<String>, String)> {
        self.cmd_traces
            .get(key)
            .map(|v| {
                v.iter()
                    .map(|(ops, script, _)| (ops.clone(), script.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 注册执行 trace 记录，分配稳定记录 id。
    pub fn register_exec_trace(&mut self, key: String, ops: Vec<String>, script: String) -> u64 {
        self.exec_trace_ids += 1;
        let id = self.exec_trace_ids;
        self.exec_traces
            .entry(key)
            .or_default()
            .push(ExecTrace { id, ops, script });
        id
    }

    /// 移除一条精确匹配的执行 trace（返回是否删除）。
    pub fn unregister_exec_trace(&mut self, key: &str, ops: &[String], script: &str) -> bool {
        let Some(v) = self.exec_traces.get_mut(key) else {
            return false;
        };
        let Some(i) = v
            .iter()
            .position(|t| t.ops.as_slice() == ops && t.script == script)
        else {
            return false;
        };
        v.remove(i);
        if v.is_empty() {
            self.exec_traces.remove(key);
        }
        true
    }

    /// 只读查询执行 trace 注册项（注册序，供 info 视图逆序渲染）。
    pub fn exec_traces(&self, key: &str) -> Vec<(Vec<String>, String)> {
        self.exec_traces
            .get(key)
            .map(|v| {
                v.iter()
                    .map(|t| (t.ops.clone(), t.script.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn command_trace_count(&self) -> usize {
        self.cmd_traces.values().map(Vec::len).sum()
    }

    pub fn exec_trace_count(&self) -> usize {
        self.exec_traces.values().map(Vec::len).sum()
    }
}

/// 一条 TIP #280 命令帧的只读寄存器视图（渲染留给命令视图层）。
#[derive(Debug, Clone)]
pub struct DebugFrameRegister {
    pub pos: usize,
    pub top_level: usize,
    pub kind: &'static str,
    pub line: usize,
    pub file: Option<String>,
    /// `Some(text)` = 未加引号的命令源文本；`None` = 无命令文本（空占位）。
    pub cmd_text: Option<String>,
    pub proc_name: Option<String>,
    pub lambda_term: Option<String>,
    pub call_frame_id: u64,
    pub level_key: Option<usize>,
}

/// trace 寄存器摘要（宿主/调试模块读取）。
#[derive(Debug, Clone, Default)]
pub struct TraceRegisters {
    pub var_trace_hosts: usize,
    pub command_trace_records: usize,
    pub exec_trace_records: usize,
    pub xtrace_callback: String,
    pub in_trace_callback: bool,
}

/// 资源调试寄存器（只读）：步数/递归/栈量规/Tcl resource limit 的当前态。
/// 供宿主调试接口与资源诊断使用，不改变执行语义。
#[derive(Debug, Clone, Default)]
pub struct ResourceRegisters {
    pub cmd_count: u64,
    pub step_budget: Option<u64>,
    pub steps_used: u64,
    pub steps_remaining: Option<u64>,
    pub recursion_limit: usize,
    pub call_depth: usize,
    pub nest_depth: usize,
    pub stack_budget_bytes: usize,
    pub stack_used_bytes: usize,
    pub tcl_limit_active: u8,
    pub tcl_limit_exceeded: u8,
    pub tcl_command_limit: Option<u64>,
    pub tcl_time_limit_ms: Option<u64>,
}

/// 调试状态只读快照（稳定、无借用，可供宿主/未来调试模块读取）。
#[derive(Debug, Clone, Default)]
pub struct DebugSnapshot {
    pub cmd_count: u64,
    pub call_frame_depth: usize,
    pub cmd_frames: Vec<DebugFrameRegister>,
    pub error_info: Option<String>,
    pub error_code: Option<String>,
    pub error_stack: String,
    pub current_source: String,
    pub current_line: usize,
    pub trace: TraceRegisters,
    pub resources: ResourceRegisters,
}

/// 解释器调试寄存器的只读视图。
pub struct DebugView<'a> {
    interp: &'a Interp,
}

impl Interp {
    pub fn debug_view(&self) -> DebugView<'_> {
        DebugView { interp: self }
    }

    /// Stable read-only snapshot of the interpreter's debug registers
    /// (frames, error state, cmd count, trace registration summary).
    pub fn debug_snapshot(&self) -> DebugSnapshot {
        self.debug_view().snapshot()
    }
}

impl<'a> DebugView<'a> {
    pub fn cmd_count(&self) -> u64 {
        self.interp.cmd_count
    }

    pub fn trace_registers(&self) -> TraceRegisters {
        let debug = &self.interp.debug;
        TraceRegisters {
            var_trace_hosts: debug.n_trace_hosts,
            command_trace_records: debug.command_trace_count(),
            exec_trace_records: debug.exec_trace_count(),
            xtrace_callback: debug.xtrace_callback.clone(),
            in_trace_callback: debug.trace_guards.in_callback(),
        }
    }

    /// 资源调试寄存器只读快照。
    pub fn resource_registers(&self) -> ResourceRegisters {
        let limits = &self.interp.limits;
        let steps_used = limits.steps.get();
        let base = limits.gauge_base.get();
        let cur = super::stack_ptr();
        let stack_used_bytes = if cur < base { base - cur } else { 0 };
        let rl = &self.interp.resource_limits;
        ResourceRegisters {
            cmd_count: self.interp.cmd_count,
            step_budget: limits.max_steps,
            steps_used,
            steps_remaining: limits.max_steps.map(|m| m.saturating_sub(steps_used)),
            recursion_limit: limits.max_call_depth,
            call_depth: limits.call_depth,
            nest_depth: limits.nest_depth,
            stack_budget_bytes: limits.gauge_budget,
            stack_used_bytes,
            tcl_limit_active: rl.active,
            tcl_limit_exceeded: rl.exceeded,
            tcl_command_limit: if rl.active & 1 != 0 {
                rl.cmd_value
            } else {
                None
            },
            tcl_time_limit_ms: if rl.active & 2 != 0 {
                Some(rl.time_moment_ms)
            } else {
                None
            },
        }
    }

    pub fn error_stack(&self) -> String {
        self.interp.error_stack_render()
    }

    pub fn error_info(&self) -> Option<String> {
        self.interp.error_state.info_clone().or_else(|| {
            self.interp
                .get_var("::errorInfo")
                .ok()
                .map(|v| v.as_str().to_string())
        })
    }

    pub fn error_code(&self) -> Option<String> {
        self.interp
            .get_var("::errorCode")
            .ok()
            .map(|v| v.as_str().to_string())
    }

    /// `info frame` 层数（裸形计数；无命令帧时按 1 = 顶层伪帧）。
    pub fn frame_count(&self) -> usize {
        self.interp.cmd_frames.len().max(1)
    }

    /// 第 `pos`（1-based）条命令帧的只读寄存器；无活动命令帧时返回 None
    /// （命令视图报 `type precompiled`）。
    pub fn frame(&self, pos: usize) -> Option<DebugFrameRegister> {
        let top_level = self.frame_count();
        let cf_ref = self.interp.cmd_frames.get(pos - 1)?;
        let (rel_line, cmd_text) = if pos == top_level {
            if let Some(val) = cf_ref.saved_cmd_val.as_ref() {
                (1usize, Some(val.as_str().to_string()))
            } else {
                let cmd_span = self.interp.cur_cmd_text;
                let src = &self.interp.cur_source;
                let start = (cmd_span.start as usize).min(src.len());
                let end = (cmd_span.end as usize).min(src.len());
                (
                    self.interp.cur_cmd_line_abs.max(1),
                    Some(src[start..end].trim().to_string()),
                )
            }
        } else if let Some(val) = &cf_ref.saved_cmd_val {
            (1usize, Some(val.as_str().to_string()))
        } else {
            let cmd = cf_ref.saved_cmd_src.as_ref().map(|src| {
                let a = (cf_ref.saved_cmd_span.start as usize).min(src.len());
                let b = (cf_ref.saved_cmd_span.end as usize).min(src.len());
                src[a..b].trim().to_string()
            });
            (cf_ref.saved_line.max(1), cmd)
        };
        let line = cf_ref.base_line + rel_line.max(1) - 1;
        let kind = match cf_ref.kind {
            crate::interp::tip280::CmdFrameKind::Source => "source",
            crate::interp::tip280::CmdFrameKind::Eval => "eval",
            crate::interp::tip280::CmdFrameKind::Proc => "proc",
        };
        let file = if kind == "source" {
            cf_ref.file.as_ref().map(|f| {
                if f.starts_with('/') {
                    f.to_string()
                } else {
                    let cwd = self.interp.host.host_fs.pwd();
                    if cwd.is_empty() {
                        f.to_string()
                    } else {
                        format!("{}/{}", cwd, f)
                    }
                }
            })
        } else {
            None
        };
        let vis = self.interp.visible_var_frame_ids();
        let top_vis = vis.len().saturating_sub(1);
        let level_key = vis
            .iter()
            .rposition(|&id| id == cf_ref.call_frame_id)
            .map(|c| top_vis - c);
        Some(DebugFrameRegister {
            pos,
            top_level,
            kind,
            line,
            file,
            cmd_text,
            proc_name: cf_ref.proc_name.as_ref().map(|s| s.to_string()),
            lambda_term: cf_ref.lambda_term.as_ref().map(|s| s.to_string()),
            call_frame_id: cf_ref.call_frame_id,
            level_key,
        })
    }

    pub fn frames(&self) -> Vec<DebugFrameRegister> {
        (1..=self.frame_count())
            .filter_map(|pos| self.frame(pos))
            .collect()
    }

    /// `info level` 的栈深（proc 帧 + 命名空间 eval 层）。
    pub fn level_depth(&self) -> usize {
        self.interp
            .frames
            .iter()
            .filter(|f| !f.is_ns_frame && !f.level_transparent)
            .count()
            + self.interp.ns.ns_frames.len()
    }

    /// `info level 0` 的当前帧文本（含命名空间 eval 交错）。
    pub fn level0_current(&self) -> Option<String> {
        let frame_ns_depth = self.interp.frames.last().map(|f| f.ns_depth).unwrap_or(0);
        if self.interp.ns.ns_frames.len() > frame_ns_depth {
            if let Some(frame) = self.interp.ns.ns_frames.last() {
                return Some(frame.level0.clone());
            }
        }
        self.interp
            .frames
            .iter()
            .rev()
            .find(|f| !f.is_ns_frame)
            .map(|f| crate::interp::frame_level0(f))
    }

    /// 完整的 `info level` 条目栈（1-based 顺序；proc 帧与 ns eval 交错）。
    pub fn level_entries(&self) -> Vec<String> {
        let depth = self.level_depth();
        let mut entries: Vec<String> = Vec::with_capacity(depth);
        let mut consumed = 0usize;
        for f in &self.interp.frames {
            if f.is_ns_frame {
                continue;
            }
            while consumed < f.ns_depth && consumed < self.interp.ns.ns_frames.len() {
                entries.push(self.interp.ns.ns_frames[consumed].level0.clone());
                consumed += 1;
            }
            entries.push(crate::interp::frame_level0(f));
        }
        while consumed < self.interp.ns.ns_frames.len() {
            entries.push(self.interp.ns.ns_frames[consumed].level0.clone());
            consumed += 1;
        }
        entries
    }

    /// 逻辑帧指针寄存器（BP/SP）——调试视图只读端口。
    pub fn frame_pointers(&self) -> crate::interp::frame_model::FramePointers {
        self.interp.frame_pointers()
    }

    /// 逻辑帧符号表（槽下标 ↔ 局部变量名）。
    pub fn frame_symbols(
        &self,
        frame_idx: Option<usize>,
    ) -> Option<crate::interp::frame_model::FrameSymbolTable> {
        self.interp.frame_symbol_table(frame_idx)
    }

    /// 全部逻辑帧描述（BP/SP + 符号表 + proc/invocation）。
    pub fn frame_descriptors(&self) -> Vec<crate::interp::frame_model::FrameDescriptor> {
        self.interp.frame_descriptors()
    }

    pub fn snapshot(&self) -> DebugSnapshot {
        DebugSnapshot {
            cmd_count: self.interp.cmd_count,
            call_frame_depth: self.interp.frames.len(),
            cmd_frames: self.frames(),
            error_info: self.error_info(),
            error_code: self.error_code(),
            error_stack: self.error_stack(),
            current_source: self.interp.cur_source.to_string(),
            current_line: self.interp.cur_cmd_line_abs,
            trace: self.trace_registers(),
            resources: self.resource_registers(),
        }
    }
}

impl Interp {
    /// Move command traces when their command is renamed; an empty
    /// `new_key` (delete) drops them.  Execution traces follow the same
    /// rename.
    pub fn rekey_cmd_traces(&mut self, old_key: &str, new_key: &str) {
        if let Some(v) = self.debug.cmd_traces.remove(old_key) {
            if !new_key.is_empty() {
                self.debug
                    .cmd_traces
                    .entry(new_key.to_string())
                    .or_default()
                    .extend(v);
            }
        }
        if let Some(v) = self.debug.exec_traces.remove(old_key) {
            if !new_key.is_empty() {
                self.debug
                    .exec_traces
                    .entry(new_key.to_string())
                    .or_default()
                    .extend(v);
            }
        }
    }

    /// `proc` redefinition silently drops the old command's stored
    /// traces (tclsh: delete+create, no rename trace fires).
    pub fn wipe_cmd_exec_traces(&mut self, key: &str) {
        self.debug.cmd_traces.remove(key);
        self.debug.exec_traces.remove(key);
    }

    /// Fire one batch of execution-trace records by id (most-recent
    /// first).  `extra` carries the op-specific middle arguments (result /
    /// code for leave-style ops).  Handler errors ALWAYS propagate and
    /// REPLACE the traced command's outcome while the record stays
    /// registered (tclsh 8.6.17 dual-probed: leave handler error →
    /// `catch {foo}` = LE, record count 1 — D-39③; the former
    /// discard+auto-remove read of traceCmd.c was wrong).
    /// Returns `Some(result)` for leave-style ops: the result argument the
    /// NEXT callback in the sequence must see (tclsh 9.1: each leave/
    /// leavestep callback's normal return feeds forward as the next
    /// callback's `result` argument — D-39 精化项 chaining pin; the
    /// traced command's own outcome is NOT replaced). `None` for enter-
    /// style ops or when no live record fired.
    fn exec_fire_ids(
        &mut self,
        key: &str,
        ids: &[u64],
        cmdtext: &str,
        op: &str,
        extra: &[&str],
        frame_text: Option<&str>,
    ) -> Result<Option<String>> {
        let records: Vec<(u64, String)> = match self.debug.exec_traces.get(key) {
            Some(v) => v
                .iter()
                .filter(|t| ids.contains(&t.id) && t.ops.iter().any(|o| o == op))
                .map(|t| (t.id, t.script.clone()))
                .collect(),
            None => return Ok(None),
        };
        let _q = |v: &str| Value::from_list(&[Value::from_str(v)]).as_str().to_string();
        let chaining = op == "leave" || op == "leavestep";
        let mut extra: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
        // 专帧族文本（errframe 批 2026-12-01，oracle 9.1 钉形）：
        // `(enter trace on "<源文本>")` / `(leave trace on "<源文本>")`
        // ——帧文本 = 被追踪命令的**源码片段**（`g $v`，非替换后的
        // `g 5`——f2c 钉形；ensstep 改写形由调用方传改写形文本），
        // op 名只取 enter/leave 两形（enterstep→enter、leavestep→
        // leave，oracle f2b/f2d 钉形）。
        let frame_owned: String = match frame_text {
            Some(t) => t.to_string(),
            None => {
                // 改写形分派窗覆写（ens_step_dispatch 置位）优先，其余
                // = 命令源码片段。
                match self.step_frame_override.clone() {
                    Some(ov) => ov,
                    None => self.cur_cmd_text.slice(&self.cur_source).to_string(),
                }
            }
        };
        let frame_text = frame_owned.as_str();
        let frame_op = if op == "enterstep" {
            "enter"
        } else if op == "leavestep" {
            "leave"
        } else {
            op
        };
        // exec trace 触发序（2026-11-05 文件模式实测矩阵）：enter/
        // enterstep = 最新先（B A），leave/leavestep = 注册序最旧先
        // （A B——trace-34.2 自洽所需，bar 先跑才能摘掉 soom）。与
        // 变量 trace 的统一 latest-first 不同。
        let ordered = if chaining {
            records
        } else {
            records.into_iter().rev().collect()
        };
        for (id, script) in ordered {
            // firing 途中被别的回调 remove 的记录不再触发（trace-34.1
            // 恒等式语义全 op 通用——34.2/34.3：leave/enterstep handler
            // 里 trace remove 另一条记录，后者即哑）。快照只为顺序，
            // 存活以注册表为准。
            if let Some(v) = self.debug.exec_traces.get(key) {
                if !v.iter().any(|t| t.id == id) {
                    continue;
                }
            } else {
                break;
            }
            // perf-lint:expect(PERF012, reason = "trace callback command construction — once per trace fire, eval dominates")
            let mut trace_args: Vec<&str> = Vec::with_capacity(1 + extra.len());
            trace_args.push(cmdtext);
            for e in &extra {
                trace_args.push(e.as_str());
            }
            let cmd = crate::interp::trace_invoke::compose_callback(&script, &trace_args, op);
            self.debug.trace_guards.enter_step_run();
            // errframe 批：handler 报错的 errorInfo 面按 oracle 形补齐。
            // 旧形 eval_isolated 把 handler 自身链整体丢弃——错误直挂
            // 被追踪命令帧（ensstep 归档④）。oracle 形（f2b/f2c/f2d
            // 钉形）＝ handler 报错是一次**全新错误**：errorInfo 换成
            // handler 自身链（msg + while executing + procedure 帧 +
            // 回调调用帧），随后落专帧 `(enter/leave trace on …)`，
            // 再由外层归属机制按 fresh 抑制恰好一帧补齐：
            // - enter/enterstep/leavestep：被追踪命令的站点帧
            //   （`while executing "<cmd>"`）被抑制，proc 出口帧
            //   `(procedure …)` 与调用方帧 `invoked from within …`
            //   照常（oracle 同序）；
            // - enter/leave（入口/出口 fire）：调用方帧一并抑制——
            //   链止于专帧（oracle f2b enter 臂 / f2d leave 臂）；
            // - leave-after-error：被追踪命令自身的旧链整链**置换**
            //   （fresh 错误语义，oracle f2d 臂一）。
            let saved_info = self.error_state.take_info();
            let saved_fresh = self.error_state.take_err_fresh();
            let saved_raised = self.error_state.err_code_raised();
            let saved_subst = self.error_state.take_err_from_subst();
            let saved_pending = self.error_state.take_pending_top();
            let saved_chain = self.error_state.take_pending_chain();
            let saved_offset = self.line_offset;
            self.line_offset = 0;
            self.push_cmd_frame(crate::interp::tip280::CmdFrameKind::Eval, None, 1);
            let r = self.eval(&cmd);
            self.pop_cmd_frame();
            self.line_offset = saved_offset;
            self.error_state.set_err_from_subst(saved_subst);
            self.error_state.set_pending_top(saved_pending);
            self.error_state.set_pending_chain(saved_chain);
            self.debug.trace_guards.leave_step_run();
            let ok_val = match r {
                Err(e) => {
                    // 执行 trace 回调按 tclsh 的直接求值（TCL_EVAL_DIRECT）
                    // 记 INNER：回调脚本自身的命令词形（`error bar`），
                    // 不是编译态 invokeStk 形；若回调首词是 proc，错误
                    // 在 proc 体内，保留 invokeStk（trace 实测矩阵）。
                    // Explicit provenance from the proc boundary: an error
                    // whose INNER came from a proc body keeps invokeStk;
                    // a direct-eval callback error records command words.
                    if !self.error_state.stack.call_body() {
                        self.error_state.stack.strip_invoke_stk_prefix();
                    }
                    // 错误臂：不回填旧链（置换），补专帧 + fresh 抑制旗。
                    // perf-lint:expect(PERF012, reason = "cold error-exit construction")
                    self.err_exit_frame_raw(&format!("{} trace on \"{}\"", frame_op, frame_text));
                    self.error_state.set_err_fresh(true);
                    return Err(e);
                }
                // 成功臂：side-eval 不污染外层 errorInfo 态（旧形
                // eval_isolated 同款隔离）。
                Ok(v) => {
                    self.error_state.set_err_info(saved_info);
                    self.error_state.set_err_fresh(saved_fresh);
                    self.error_state.set_err_code_raised(saved_raised);
                    Some(v)
                }
            };
            // D-39 精化项（2026-11-29 oracle 钉形）：leave/leavestep
            // 回调的正常返回**链式进位**——成为序列中下一个回调的
            // `result` 实参（同键注册序批内 + 跨键批间皆然）；code
            // 实参不变；被追踪命令自身的终结果不替换（`[foo]` 仍是
            // 原结果）。enter/enterstep 的返回照旧丢弃。
            if chaining && !extra.is_empty() {
                if let Some(v) = ok_val {
                    extra[1] = v.as_str().to_string();
                }
            }
        }
        Ok(if chaining {
            extra.into_iter().nth(1)
        } else {
            None
        })
    }

    /// Fire the `enter` execution traces for `key`; the callback's error
    /// replaces the command's own invocation (trace-40.1).  `frame_text`：
    /// 专帧文本（None = 命令源码片段）。
    pub fn exec_fire_enter(
        &mut self,
        key: &str,
        cmdtext: &str,
        frame_text: Option<&str>,
    ) -> Result<()> {
        if self.debug.trace_guards.step_running() > 0 || self.debug.exec_traces.is_empty() {
            return Ok(());
        }
        let ids: Vec<u64> = match self.debug.exec_traces.get(key) {
            Some(v) => v.iter().map(|t| t.id).collect(),
            None => return Ok(()),
        };
        self.exec_fire_ids(key, &ids, cmdtext, "enter", &[], frame_text)
            .map(|_| ())
    }

    /// Fire the `leave` execution traces for `key`; a handler error
    /// propagates and becomes the command's outcome (D-39③).
    pub fn exec_fire_leave(
        &mut self,
        key: &str,
        cmdtext: &str,
        code: &str,
        result: &str,
        frame_text: Option<&str>,
    ) -> Result<()> {
        if self.debug.trace_guards.step_running() > 0 || self.debug.exec_traces.is_empty() {
            return Ok(());
        }
        let ids: Vec<u64> = match self.debug.exec_traces.get(key) {
            Some(v) => v.iter().map(|t| t.id).collect(),
            None => return Ok(()),
        };
        // Chaining happens inside the batch; the command's own outcome is
        // NOT replaced (tclsh 9.1: `[foo]` keeps the original result even
        // when a leave callback returns one).
        self.exec_fire_ids(key, &ids, cmdtext, "leave", &[code, result], frame_text)
            .map(|_| ())
    }

    /// Enterstep half of a command about to dispatch inside traced procs'
    /// bodies: snapshot EVERY traced proc on the stack (tclsh dynamic
    /// range — foo calling bar fires foo's enterstep for bar's commands
    /// too, D-39④) and fire enterstep.  Handler errors propagate and
    /// replace the command (D-39③).  `None` when nothing can fire — no
    /// step bookkeeping needed.
    pub fn exec_step_begin(
        &mut self,
        args: &[Value],
        frame_text: Option<&str>,
    ) -> Result<Option<ExecStepCtx>> {
        if self.debug.trace_guards.step_running() > 0 || self.debug.exec_traces.is_empty() {
            return Ok(None);
        }
        if self.debug.trace_guards.step_stack_empty() {
            return Ok(None);
        }
        let cmdtext = Value::from_list(args).as_str().to_string();
        // 专帧文本（errframe 批）：改写形 fire 由调用方传入改写形文本，
        // 原词形 fire 缺省取命令源码片段（改写形分派窗覆写优先）。
        let frame_owned;
        let ft = match frame_text {
            Some(t) => t,
            None => match &self.step_frame_override {
                Some(ov) => ov.as_str(),
                None => {
                    frame_owned = self.cur_cmd_text.slice(&self.cur_source).to_string();
                    &frame_owned
                }
            },
        }
        .to_string();
        let mut steps: Vec<(String, Vec<u64>)> = Vec::new();
        for (key, ids) in self.debug.trace_guards.step_stack() {
            // 同键去重（traceev 批 2026-11-30，oracle 钉形 p10/p11/p15）：
            // 递归 traced proc / 嵌套 traced eval 使同键在栈上叠多帧，
            // 每步只发一批——批序 = 栈内首现序（最外层先），leavestep
            // 端反序 + 链式进位不受影响。旧形按帧倍发（oracle `r 2`
            // 递归 10 步 vs rtcl 18）。
            if steps.iter().any(|(k, _)| k == key) {
                continue;
            }
            // 入口快照（非现取）：调用期内新加的执行 trace 不参与本帧
            // step（trace-36/37/38）。
            if !ids.is_empty() {
                steps.push((key.clone(), ids.clone()));
            }
        }
        if steps.is_empty() {
            return Ok(None);
        }
        for (key, ids) in &steps {
            self.exec_fire_ids(key, ids, &cmdtext, "enterstep", &[], Some(&ft))?;
        }
        Ok(Some(ExecStepCtx {
            steps,
            cmdtext,
            frame_text: ft,
        }))
    }

    /// Leavestep half: fire each snapshot's records that are *still
    /// registered* under its key (trace-34.1: a record removed and
    /// re-added inside the enterstep callback must NOT fire — identity
    /// is the registration, not the tuple).  Handler errors propagate
    /// and replace the command's outcome (D-39③).
    ///
    /// Cross-key order + chaining (tclsh 9.1 oracle pins, 2026-11-29):
    /// keys fire INNERMOST first (positional — `outer` calling traced
    /// `inner`, body command fires `inner`'s leavestep before `outer`'s,
    /// regardless of registration order), and each callback's normal
    /// return feeds the next callback's `result` argument across the
    /// whole per-command sequence.  Each command's sequence starts fresh
    /// from that command's own result; the command's outcome itself is
    /// not replaced.
    pub fn exec_step_end(&mut self, ctx: &ExecStepCtx, code: &str, result: &str) -> Result<()> {
        if self.debug.trace_guards.step_running() > 0 {
            return Ok(());
        }
        let mut chained: Option<String> = None;
        for (key, ids) in ctx.steps.iter().rev() {
            let res: &str = chained.as_deref().unwrap_or(result);
            chained = self.exec_fire_ids(
                key,
                ids,
                &ctx.cmdtext,
                "leavestep",
                &[code, res],
                Some(&ctx.frame_text),
            )?;
        }
        Ok(())
    }

    /// Fire command traces for `op` ("rename" | "delete"): each callback
    /// script gets ` oldName newName op` appended with `::`-qualified
    /// names (tclsh: `lappend got` sees `::foo ::bar rename`); errors are
    /// background errors and discarded. Delete traces die with the
    /// command.
    pub fn fire_cmd_traces(&mut self, key: &str, old: &str, new: &str, op: &str) {
        // tclsh 的 CommandTrace 活动位：rename 回调里再 rename 同一
        // 命令（trace-20.10）不得递归重入本 (key,op)。
        let guard = crate::interp::trace_invoke::GuardKey::new(b'C', key, None, Some(op));
        if !self.debug.trace_guards.enter_key(&guard) {
            return;
        }
        self.fire_cmd_traces_unguarded(key, old, new, op);
        self.debug.trace_guards.leave_key(&guard);
    }

    fn fire_cmd_traces_unguarded(&mut self, key: &str, old: &str, new: &str, op: &str) {
        let scripts: Vec<(String, String)> = self
            .debug
            .cmd_traces
            .get(key)
            .map(|v| {
                v.iter()
                    .filter(|(ops, _, _)| ops.iter().any(|o| o == op))
                    .map(|(_, s, ns)| (s.clone(), ns.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if op == "delete" {
            // tclsh fires a command's delete trace ONCE: consume the
            // registration up front so a nested delete (a callback deleting
            // the enclosing namespace — `namespace-56.2`) cannot re-fire it.
            self.debug.cmd_traces.remove(key);
            self.debug.exec_traces.remove(key);
        }
        self.fire_cmd_traces_scripts(key, old, new, op, scripts);
    }

    /// Fire previously-extracted trace scripts (the [`Self::fire_cmd_traces`]
    /// body) — used by `namespace delete` which must consume the registration
    /// itself, before the callback runs.
    pub fn fire_cmd_traces_scripts(
        &mut self,
        key: &str,
        old: &str,
        new: &str,
        op: &str,
        scripts: Vec<(String, String)>,
    ) {
        let qual = |v: &str| {
            if v.is_empty() {
                String::new()
            } else {
                crate::interp::commands::namespace::qualify("::", v)
            }
        };
        let q = |v: &str| Value::from_list(&[Value::from_str(v)]).as_str().to_string();
        let (oldq, newq) = (qual(old), qual(new));
        for (s, ns_name) in scripts.into_iter().rev() {
            // perf-lint:expect(PERF012, reason = "trace callback command construction — once per trace fire, eval dominates")
            let cmd = format!("{} {} {} {}", s, q(&oldq), q(&newq), op);
            // 回调在 trace 的**声明命名空间**求值（tclsh 保存其
            // framePtr/ns；路径/相对命令名随之解析）。
            let saved_ns = self.current_namespace;
            let ns_sym = self.sym_intern(&ns_name);
            self.set_current_namespace(ns_sym);
            let _ = self.eval_isolated(&cmd);
            self.set_current_namespace(saved_ns);
        }
        if op == "delete" {
            // Execution traces are command traces too: a deleted command
            // must not leave its handlers (and their captured scripts)
            // registered.
            self.debug.exec_traces.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[test]
    fn debug_snapshot_reads_trace_and_error_registers() {
        let mut interp = Interp::new();
        let before = interp.debug_snapshot().trace.command_trace_records;
        interp
            .eval("proc foo {} {}; trace add command foo rename {}")
            .unwrap();
        let snap = interp.debug_snapshot();
        assert_eq!(snap.trace.command_trace_records, before + 1);
        assert_eq!(snap.call_frame_depth, 0);
        interp.eval("trace remove command foo rename {}").unwrap();
        assert_eq!(interp.debug_snapshot().trace.command_trace_records, before);

        let _ = interp.eval("catch {error boom} m");
        let snap = interp.debug_snapshot();
        assert!(
            snap.error_info
                .as_deref()
                .is_some_and(|info| info.contains("boom")),
            "error_info register: {:?}",
            snap.error_info
        );
        assert!(!snap.error_stack.is_empty());
    }

    #[test]
    fn debug_snapshot_reports_resource_registers() {
        let mut interp = Interp::new();
        interp.set_max_steps(Some(1000));
        interp.set_max_call_depth(77);
        interp.set_stack_budget(256 * 1024);
        interp.eval("set x 0; while {$x < 5} {incr x}").unwrap();
        let r = interp.debug_snapshot().resources;
        assert_eq!(r.step_budget, Some(1000));
        assert!(r.steps_used >= 1, "steps_used={}", r.steps_used);
        assert_eq!(r.steps_remaining, Some(1000 - r.steps_used));
        assert_eq!(r.recursion_limit, 77);
        assert_eq!(r.stack_budget_bytes, 256 * 1024);
        assert!(r.stack_used_bytes <= 256 * 1024);
        assert_eq!(r.call_depth, 0);
        assert_eq!(r.tcl_command_limit, None);

        interp.set_max_steps(None);
        let r2 = interp.debug_snapshot().resources;
        assert_eq!(r2.step_budget, None);
        assert_eq!(r2.steps_remaining, None);
        assert_eq!(
            r2.steps_used, 0,
            "re-arming/disarming resets the step counter"
        );
    }
}
