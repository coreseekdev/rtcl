//! The `trace` command (tclsh traceCmd.c): add / remove / info over
//! variable, command and execution traces.  Variable traces fire fully;
//! command traces fire on rename/delete; execution traces fire at proc
//! boundaries only (tclsh covers every command — see specs/trace.allium
//! and DIVERGENCES.md D-36..D-39 for the divergence ledger).  Legacy
//! `trace variable|vdelete|vinfo` forms use character ops (rwua).

use super::compat::{bail, err, prefix_hit, render_choices, wa};
use crate::error::{Error, Result};
use crate::interp::commands::list;
use crate::interp::{ExecStepCtx, ExecTrace, VarTrace};
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;

use super::fpmath::row_fns;

const TRACE_SUBCMDS: &[&str] = &["add", "info", "remove"];
const VAR_OPS: &[&str] = &["array", "read", "unset", "write"];
/// info/vinfo 的渲染序（tclsh traceCmd.c 的固定序，与 VAR_OPS 的错误
/// 文本序不同——bad-operation 消息是 "array, read, unset, or write"，
/// info 渲染是 read,write,unset,array；legacy 单字符序 r,w,u,a）。
const VAR_OPS_RENDER: &[&str] = &["read", "write", "unset", "array"];
const CMD_OPS: &[&str] = &["delete", "rename"];
const EXEC_OPS: &[&str] = &["enter", "leave", "enterstep", "leavestep"];

row_fns! {
    fn bad_option(what: &str, ops: &[&str]) -> Error { Error::runtime(format!("bad option \"{}\": must be {}", what, render_choices(ops)), crate::error::ErrorCode::Generic) }
    /// Resolve a trace subcommand (exact wins, then unique prefix).
    fn resolve_subcmd(sub: &str) -> Result<&'static str> { prefix_hit(TRACE_SUBCMDS, sub).0.ok_or_else(|| bad_option(sub, TRACE_SUBCMDS)) }
    /// Resolve a trace type (execution | command | variable).
    fn resolve_type(ty: &str) -> Result<&'static str> { prefix_hit(&["execution", "command", "variable"], ty).0.ok_or_else(|| bad_option(ty, &["execution", "command", "variable"])) }
}

/// Parse an op list (words) against a vocabulary; render canonically.
fn parse_ops(interp: &mut Interp, raw: &Value, vocab: &[&str]) -> Result<Vec<String>> {
    let items = list::strict_list(interp, raw)?;
    if items.is_empty() {
        bail!(
            "bad operation list \"{}\": must be one or more of {}",
            raw.as_str(),
            render_choices(vocab)
        );
    }
    let mut ops: Vec<String> = items
        .into_iter()
        .map(|it| {
            let op = it.as_str();
            if vocab.contains(&op) {
                Ok(op.to_string())
            } else {
                Err(Error::runtime(
                    format!("bad operation \"{op}\": must be {}", render_choices(vocab)),
                    crate::error::ErrorCode::Generic,
                ))
            }
        })
        .collect::<Result<_>>()?;
    // Canonical order = the vocabulary order.
    ops.sort_by_key(|o| vocab.iter().position(|v| v == o).unwrap());
    ops.dedup();
    Ok(ops)
}

/// Store/info 渲染序规范化（read,write,unset,array；D-37）。remove 的
/// 精确匹配两边同规范化，行为不受序影响。
fn canon_var_ops(mut ops: Vec<String>) -> Vec<String> {
    ops.sort_by_key(|o| VAR_OPS_RENDER.iter().position(|v| v == o).unwrap());
    ops
}

// Split `name` into (base, Some(elem)) when it is an element reference
// (including Tcl 9 empty-name array `(elem)` where `open == 0`, ARCH-TODO N6.3).
row_fns! {
    fn split_elem(name: &str) -> Option<(&str, &str)> { name.find('(').and_then(|open| name.rfind(')').filter(|&close| close == name.len() - 1 && close > open).map(|close| (&name[..open], &name[open + 1..close]))) }
}

// Parse `name opList command` for the variable trace add/remove forms.
row_fns! {
    fn check_trace_arity(rest: &[Value], cmd: &str) -> Result<()> { if rest.len() != 3 { Err(Error::wrong_args_with_usage(cmd, 4, rest.len() + 1, "name opList command")) } else { Ok(()) } }
}

fn var_trace_parts(
    interp: &mut Interp,
    rest: &[Value],
    cmd: &str,
) -> Result<(String, Vec<String>, String)> {
    check_trace_arity(rest, cmd)?;
    let name = interp
        .frame_upvar_global(rest[0].as_str())
        .unwrap_or_else(|| rest[0].as_str().to_string());
    let ops = canon_var_ops(parse_ops(interp, &rest[1], VAR_OPS)?);
    Ok((name, ops, rest[2].as_str().to_string()))
}

fn command_trace_parts(
    interp: &mut Interp,
    rest: &[Value],
    label: &str,
    vocab: &[&str],
) -> Result<(String, Vec<String>, String)> {
    check_trace_arity(rest, label)?;
    let name = rest[0].as_str().to_string();
    let ops = parse_ops(interp, &rest[1], vocab)?;
    let key = stored_command_key(interp, &name)?;
    Ok((key, ops, rest[2].as_str().to_string()))
}

/// Register a variable trace; element traces on never-set elements also
/// create the phantom element (visible to `info exists` on the array,
/// invisible to names/get/size) and invalidate array searches.
/// D1 步骤 4：记录挂 Var（整变量族 = 名字宿主 Var 的 `traces.var`——
/// 无值占位宿主就地确保；元素族 = 数组基宿主 Var 的 `traces.elem`）。
fn add_variable(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    let (name, ops, script) = var_trace_parts(interp, rest, "trace add variable")?;
    let trace = VarTrace { ops, script };
    // A traced frame-local name leaves the slot model: slot writes don't
    // run the trace machinery, so the name-keyed store must own it.
    interp.degrade_frame_local_here(&name);
    if let Some((base, elem)) = split_elem(&name) {
        let (base_s, elem) = (base.to_string(), elem.to_string());
        if !interp.is_array_semantic(&base_s) {
            if interp.var_exists(&base_s) {
                bail!("can't trace \"{}\": variable isn't array", name);
            }
            interp.mark_array(&base_s)?;
        }
        let exists = interp.get_var(&name).is_ok();
        interp.trace_register_elem(&base_s, &elem, trace);
        if !exists {
            interp.bump_stamp_by_name(&base_s);
        }
    } else {
        interp.trace_register_var(&name, trace, true);
    }
    Ok(Value::empty())
}

fn remove_variable(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    let (name, ops, script) = var_trace_parts(interp, rest, "trace remove variable")?;
    if let Some((base, elem)) = split_elem(&name) {
        interp.trace_unregister_elem(base, elem, &ops, &script);
    } else if interp.trace_unregister_var(&name, &ops, &script) && interp.trace_set_empty_at(&name)
    {
        interp.trace_host_relax(&name);
    }
    Ok(Value::empty())
}

row_fns! {
    fn trace_info_row(ops: &[String], script: &str) -> Value { Value::from_list(&[Value::from_str(&ops.join(" ")), Value::from_str(script)]) }
    fn trace_frame_op(op: &str) -> &str { match op { "enterstep" => "enter", "leavestep" => "leave", _ => op } }
}

fn info_variable(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    if rest.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            "trace info variable",
            3,
            rest.len() + 1,
            "name",
        ));
    }
    let name = rest[0].as_str();
    let traces = if let Some((base, elem)) = split_elem(name) {
        interp.trace_info_elem(base, elem)
    } else {
        interp.trace_info_var(name)
    };
    Ok(Value::from_list(
        &traces
            .iter()
            .rev()
            .map(|t| trace_info_row(&t.ops, &t.script))
            .collect::<Vec<_>>(),
    ))
}

// Shared storage handling for command/execution traces. Both require the
// command to exist (`unknown command "X"` — trace-19.0.1, trace-28.8,
// trace-28.9).
row_fns! {
    fn stored_command_key(interp: &Interp, name: &str) -> Result<String> { match super::proc::resolve_command_key(interp, name) { Some(k) => Ok(k), None => Err(err!(NotFound, "unknown command \"{}\"", name)) } }
}

trait TraceRec {
    fn ops(&self) -> &Vec<String>;
    fn script(&self) -> &str;
}

impl TraceRec for (Vec<String>, String, String) {
    fn ops(&self) -> &Vec<String> {
        &self.0
    }

    fn script(&self) -> &str {
        &self.1
    }
}

impl TraceRec for ExecTrace {
    fn ops(&self) -> &Vec<String> {
        &self.ops
    }

    fn script(&self) -> &str {
        &self.script
    }
}

fn store_trace<T>(
    interp: &mut Interp,
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &mut HashMap<String, Vec<T>>,
    ty: &str,
    vocab: &[&str],
    rest: &[Value],
    make: impl FnOnce(&mut Interp, Vec<String>, String) -> T,
) -> Result<Value> {
    let (key, ops, script) = command_trace_parts(interp, rest, &format!("trace add {ty}"), vocab)?;
    let record = make(interp, ops, script);
    table.entry(key).or_default().push(record);
    Ok(Value::empty())
}

fn with_cmd_traces<R>(
    interp: &mut Interp,
    f: impl FnOnce(&mut Interp, &mut HashMap<String, Vec<(Vec<String>, String, String)>>) -> R,
) -> R {
    let mut table = std::mem::take(&mut interp.trace.cmd_traces);
    let r = f(interp, &mut table);
    interp.trace.cmd_traces = table;
    r
}

fn with_exec_traces<R>(
    interp: &mut Interp,
    f: impl FnOnce(&mut Interp, &mut HashMap<String, Vec<ExecTrace>>) -> R,
) -> R {
    let mut table = std::mem::take(&mut interp.trace.exec_traces);
    let r = f(interp, &mut table);
    interp.trace.exec_traces = table;
    r
}

use crate::interp::varmap::FxHashedMap as HashMap;

fn rekey_map<V>(map: &mut HashMap<String, Vec<V>>, old_key: &str, new_key: &str) {
    map.remove(old_key)
        .into_iter()
        .filter(|_| !new_key.is_empty())
        .for_each(|v| map.entry(new_key.to_string()).or_default().extend(v));
}

impl Interp {
    pub(crate) fn next_exec_trace_id(&mut self) -> u64 {
        self.trace.exec_trace_ids += 1;
        self.trace.exec_trace_ids
    }

    /// Move command traces when their command is renamed; an empty
    /// `new_key` (delete) drops them.  Execution traces follow the same
    /// rename.
    pub(crate) fn rekey_cmd_traces(&mut self, old_key: &str, new_key: &str) {
        rekey_map(&mut self.trace.cmd_traces, old_key, new_key);
        rekey_map(&mut self.trace.exec_traces, old_key, new_key);
    }

    /// `proc` redefinition silently drops the old command's stored
    /// traces (tclsh: delete+create, no rename trace fires).
    pub(crate) fn wipe_cmd_exec_traces(&mut self, key: &str) {
        self.trace.cmd_traces.remove(key);
        self.trace.exec_traces.remove(key);
    }

    // Fire one batch of execution-trace records by id (most-recent
    // first).  `extra` carries the op-specific middle arguments (result /
    // code for leave-style ops).  Handler errors ALWAYS propagate and
    // REPLACE the traced command's outcome while the record stays
    // registered (tclsh 8.6.17 dual-probed: leave handler error →
    // `catch {foo}` = LE, record count 1 — D-39③; the former
    // discard+auto-remove read of traceCmd.c was wrong).
    // Returns `Some(result)` for leave-style ops: the result argument the
    // NEXT callback in the sequence must see (tclsh 9.1: each leave/
    // leavestep callback's normal return feeds forward as the next
    // callback's `result` argument — D-39 精化项 chaining pin; the
    // traced command's own outcome is NOT replaced). `None` for enter-
    // style ops or when no live record fired.
    row_fns! {
        fn trace_frame_text(&self, frame_text: Option<&str>) -> String { match frame_text { Some(t) => t.to_string(), None => match self.step_frame_override.clone() { Some(ov) => ov, None => self.cur_cmd_text.slice(&self.cur_source).to_string() } } }
    }

    fn exec_fire_ids(
        &mut self,
        key: &str,
        ids: &[u64],
        cmdtext: &str,
        op: &str,
        extra: &[&str],
        frame_text: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(v) = self.trace.exec_traces.get(key) else {
            return Ok(None);
        };
        let records: Vec<(u64, String)> = v
            .iter()
            .filter(|t| ids.contains(&t.id) && t.ops.iter().any(|o| o == op))
            .map(|t| (t.id, t.script.clone()))
            .collect();
        let chaining = op == "leave" || op == "leavestep";
        let mut extra: Vec<String> = extra.iter().map(|s| s.to_string()).collect();
        // 专帧族文本（errframe 批 2026-12-01，oracle 9.1 钉形）：
        // `(enter trace on "<源文本>")` / `(leave trace on "<源文本>")`
        // ——帧文本 = 被追踪命令的**源码片段**（`g $v`，非替换后的
        // `g 5`——f2c 钉形；ensstep 改写形由调用方传改写形文本），
        // op 名只取 enter/leave 两形（enterstep→enter、leavestep→
        // leave，oracle f2b/f2d 钉形）。
        let frame_owned = self.trace_frame_text(frame_text);
        let frame_text = frame_owned.as_str();
        let frame_op = trace_frame_op(op);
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
            let Some(v) = self.trace.exec_traces.get(key) else {
                break;
            };
            if !v.iter().any(|t| t.id == id) {
                continue;
            }
            // perf-lint:expect(PERF012, reason = "trace callback command construction — once per trace fire, eval dominates")
            let trace_args: Vec<&str> = std::iter::once(cmdtext)
                .chain(extra.iter().map(|e| e.as_str()))
                .collect();
            let cmd = crate::interp::trace_invoke::compose_callback(&script, &trace_args, op);
            self.trace.trace_guards.enter_step_run();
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
            self.trace.trace_guards.leave_step_run();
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
                    Some(v)
                }
            };
            // D-39 精化项（2026-11-29 oracle 钉形）：leave/leavestep
            // 回调的正常返回**链式进位**——成为序列中下一个回调的
            // `result` 实参（同键注册序批内 + 跨键批间皆然）；code
            // 实参不变；被追踪命令自身的终结果不替换（`[foo]` 仍是
            // 原结果）。enter/enterstep 的返回照旧丢弃。
            if let Some(v) = ok_val.filter(|_| chaining && !extra.is_empty()) {
                extra[1] = v.as_str().to_string();
            }
        }
        Ok(if chaining {
            extra.into_iter().nth(1)
        } else {
            None
        })
    }

    /// Shared gate/id snapshot for enter/leave firing.
    fn exec_fire_simple(
        &mut self,
        key: &str,
        cmdtext: &str,
        op: &str,
        extra: &[&str],
        frame_text: Option<&str>,
    ) -> Result<()> {
        if self.trace.trace_guards.step_running() > 0 || self.trace.exec_traces.is_empty() {
            return Ok(());
        }
        let Some(v) = self.trace.exec_traces.get(key) else {
            return Ok(());
        };
        let ids: Vec<u64> = v.iter().map(|t| t.id).collect();
        self.exec_fire_ids(key, &ids, cmdtext, op, extra, frame_text)
            .map(|_| ())
    }

    // Fire the `enter` execution traces for `key`; the callback's error
    // replaces the command's own invocation (trace-40.1).  `frame_text`：
    // 专帧文本（None = 命令源码片段）。
    row_fns! {
        pub(crate) fn exec_fire_enter(&mut self, key: &str, cmdtext: &str, frame_text: Option<&str>) -> Result<()> { self.exec_fire_simple(key, cmdtext, "enter", &[], frame_text) }
    }

    // Fire the `leave` execution traces for `key`; a handler error
    // propagates and becomes the command's outcome (D-39③).
    row_fns! {
        pub(crate) fn exec_fire_leave(&mut self, key: &str, cmdtext: &str, code: &str, result: &str, frame_text: Option<&str>) -> Result<()> { self.exec_fire_simple(key, cmdtext, "leave", &[code, result], frame_text) }
    }

    /// Enterstep half of a command about to dispatch inside traced procs'
    /// bodies: snapshot EVERY traced proc on the stack (tclsh dynamic
    /// range — foo calling bar fires foo's enterstep for bar's commands
    /// too, D-39④) and fire enterstep.  Handler errors propagate and
    /// replace the command (D-39③).  `None` when nothing can fire — no
    /// step bookkeeping needed.
    pub(crate) fn exec_step_begin(
        &mut self,
        args: &[Value],
        frame_text: Option<&str>,
    ) -> Result<Option<ExecStepCtx>> {
        if self.trace.trace_guards.step_running() > 0
            || self.trace.exec_traces.is_empty()
            || self.trace.trace_guards.step_stack_empty()
        {
            return Ok(None);
        }
        let cmdtext = Value::from_list(args).as_str().to_string();
        // 专帧文本（errframe 批）：改写形 fire 由调用方传入改写形文本，
        // 原词形 fire 缺省取命令源码片段（改写形分派窗覆写优先）。
        let ft = self.trace_frame_text(frame_text);
        let mut steps: Vec<(String, Vec<u64>)> = Vec::new();
        for (key, ids) in self.trace.trace_guards.step_stack() {
            if steps.iter().any(|(k, _)| k == key) || ids.is_empty() {
                continue;
            }
            steps.push((key.clone(), ids.clone()));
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
    pub(crate) fn exec_step_end(
        &mut self,
        ctx: &ExecStepCtx,
        code: &str,
        result: &str,
    ) -> Result<()> {
        if self.trace.trace_guards.step_running() > 0 {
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
    pub(crate) fn fire_cmd_traces(&mut self, key: &str, old: &str, new: &str, op: &str) {
        // tclsh 的 CommandTrace 活动位：rename 回调里再 rename 同一
        // 命令（trace-20.10）不得递归重入本 (key,op)。
        let guard = crate::interp::trace_invoke::GuardKey::new(b'C', key, None, Some(op));
        if !self.trace.trace_guards.enter_key(&guard) {
            return;
        }
        self.fire_cmd_traces_unguarded(key, old, new, op);
        self.trace.trace_guards.leave_key(&guard);
    }

    fn fire_cmd_traces_unguarded(&mut self, key: &str, old: &str, new: &str, op: &str) {
        let scripts: Vec<(String, String)> =
            self.trace.cmd_traces.get(key).map_or_else(Vec::new, |v| {
                v.iter()
                    .filter(|(ops, _, _)| ops.iter().any(|o| o == op))
                    .map(|(_, s, ns)| (s.clone(), ns.clone()))
                    .collect()
            });
        if op == "delete" {
            self.trace.cmd_traces.remove(key);
            self.trace.exec_traces.remove(key);
        }
        self.fire_cmd_traces_scripts(key, old, new, op, scripts);
    }

    /// Fire previously-extracted trace scripts (the [`Self::fire_cmd_traces`]
    /// body) — used by `namespace delete` which must consume the registration
    /// itself, before the callback runs.
    pub(crate) fn fire_cmd_traces_scripts(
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
                super::namespace::qualify("::", v)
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
            self.current_namespace = self.syms.borrow_mut().intern(&ns_name);
            let _ = self.eval_isolated(&cmd);
            self.current_namespace = saved_ns;
        }
        if op == "delete" {
            // Execution traces are command traces too: a deleted command
            // must not leave its handlers (and their captured scripts)
            // registered.
            self.trace.exec_traces.remove(key);
        }
    }
}

pub fn cmd_trace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(wa(
            args.len(),
            "trace",
            2,
            crate::interp::registry::usage("trace"),
        ));
    };
    let sub = resolve_subcmd(args[1].as_str())?;
    match sub {
        "add" | "remove" => {
            if args.len() < 3 {
                return Err(wa(args.len(), &format!("trace {sub}"), 3, "type ?arg ...?"));
            };
            let rest = &args[3..];
            let ty = resolve_type(args[2].as_str())?;
            let r = match (sub, ty) {
                ("add", "variable") => return add_variable(interp, rest),
                ("add", "command") => with_cmd_traces(interp, |interp, table| {
                    store_trace(
                        interp,
                        table,
                        "command",
                        CMD_OPS,
                        rest,
                        |interp, ops, script| {
                            let decl_ns = interp
                                .syms
                                .borrow()
                                .get(interp.current_namespace)
                                .to_string();
                            (ops, script, decl_ns)
                        },
                    )
                }),
                ("add", _) => with_exec_traces(interp, |interp, table| {
                    store_trace(
                        interp,
                        table,
                        "execution",
                        EXEC_OPS,
                        rest,
                        |interp, ops, script| ExecTrace {
                            id: interp.next_exec_trace_id(),
                            ops,
                            script,
                        },
                    )
                }),
                (_, "variable") => return remove_variable(interp, rest),
                (_, "command") => with_cmd_traces(interp, |interp, table| {
                    remove_trace(interp, table, CMD_OPS, rest, "command")
                }),
                _ => with_exec_traces(interp, |interp, table| {
                    remove_trace(interp, table, EXEC_OPS, rest, "execution")
                }),
            };
            if ty == "execution" && r.is_ok() {
                interp.invalidate(InvalidationReason::Sweep);
            }
            r
        }
        "info" => {
            if args.len() != 4 {
                let ty = args
                    .get(2)
                    .and_then(|v| resolve_type(v.as_str()).ok())
                    .unwrap_or("type");
                return Err(Error::wrong_args_with_usage(
                    "trace info",
                    3,
                    args.len(),
                    &format!("{ty} name"),
                ));
            }
            let rest = &args[3..];
            match resolve_type(args[2].as_str())? {
                "variable" => info_variable(interp, rest),
                "command" => with_cmd_traces(interp, |interp, table| {
                    info_trace(interp, table, rest, false)
                }),
                "execution" => with_exec_traces(interp, |interp, table| {
                    info_trace(interp, table, rest, true)
                }),
                _ => unreachable!(),
            }
        }
        _ => unreachable!(),
    }
}

fn remove_trace<T: TraceRec>(
    interp: &mut Interp,
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &mut HashMap<String, Vec<T>>,
    vocab: &[&str],
    rest: &[Value],
    ty: &str,
) -> Result<Value> {
    // Mirror the store-time key resolution; missing commands error (trace-27.2/27.3).
    let (key, ops, script) =
        command_trace_parts(interp, rest, &format!("trace remove {ty}"), vocab)?;
    if let Some(v) = table.get_mut(&key) {
        if let Some(i) = v
            .iter()
            .position(|t| *t.ops() == ops && t.script() == script)
        {
            v.remove(i);
            if v.is_empty() {
                table.remove(&key);
            }
        }
    }
    Ok(Value::empty())
}

fn info_trace<T: TraceRec>(
    interp: &mut Interp,
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &HashMap<String, Vec<T>>,
    rest: &[Value],
    reverse: bool,
) -> Result<Value> {
    if rest.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            "trace info",
            3,
            rest.len() + 1,
            "name",
        ));
    }
    let key = stored_command_key(interp, rest[0].as_str())?;
    let mut out: Vec<Value> = Vec::new();
    if let Some(v) = table.get(&key) {
        if reverse {
            out.extend(v.iter().rev().map(|t| trace_info_row(t.ops(), t.script())));
        } else {
            out.extend(v.iter().map(|t| trace_info_row(t.ops(), t.script())));
        }
    }
    Ok(Value::from_list(&out))
}
#[cfg(test)]
mod tests {
    use crate::interp::commands::compat::case_tests;
    const CASES: &str = include_str!("data/trace_cases.txt");
    case_tests!(CASES,
        test_trace_add_info_remove => "test_trace_add_info_remove",
        test_trace_write_read_fire_order => "test_trace_write_read_fire_order",
        test_trace_write_error_propagates => "test_trace_write_error_propagates",
        test_trace_ops_errors => "test_trace_ops_errors", test_trace_element_phantom => "test_trace_element_phantom",
        test_trace_phantom_invalidates_searches => "test_trace_phantom_invalidates_searches",
        test_trace_array_op_fires_on_creation => "test_trace_array_op_fires_on_creation",
        test_trace_unset_fires_after_delete => "test_trace_unset_fires_after_delete",
        test_cmd_trace_fires_on_rename_and_delete => "test_cmd_trace_fires_on_rename_and_delete",
        cmd_traces_follow_rename => "cmd_traces_follow_rename",
        cmd_trace_callback_receives_old_and_new_names => "cmd_trace_callback_receives_old_and_new_names",
        test_trace_most_recent_fires_first => "test_trace_most_recent_fires_first",
        test_trace_info_reverse_order => "test_trace_info_reverse_order",
        test_trace_names_on_missing_fires_array => "test_trace_names_on_missing_fires_array",
        test_trace_add_command_requires_existing => "test_trace_add_command_requires_existing",
        test_trace_read_fires_on_missing_scalar_not_elem => "test_trace_read_fires_on_missing_scalar_not_elem",
        upvar_alias_elem_trace_lands_on_target => "upvar_alias_elem_trace_lands_on_target",
    );
}
