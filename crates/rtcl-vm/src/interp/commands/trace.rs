//! The `trace` command (tclsh traceCmd.c): add / remove / info over
//! variable, command and execution traces.  Variable traces fire fully;
//! command traces fire on rename/delete; execution traces fire at proc
//! boundaries only (tclsh covers every command — see specs/trace.allium
//! and DIVERGENCES.md D-36..D-39 for the divergence ledger).  Legacy
//! `trace variable|vdelete|vinfo` forms use character ops (rwua).

use crate::error::{Error, Result};
use crate::interp::commands::list;
use crate::interp::{ExecStepCtx, ExecTrace, VarTrace};
use crate::interp::Interp;
use crate::value::Value;

const TRACE_SUBCMDS: &[&str] = &["add", "info", "remove", "variable", "vdelete", "vinfo"];
const VAR_OPS: &[&str] = &["array", "read", "unset", "write"];
/// info/vinfo 的渲染序（tclsh traceCmd.c 的固定序，与 VAR_OPS 的错误
/// 文本序不同——bad-operation 消息是 "array, read, unset, or write"，
/// info 渲染是 read,write,unset,array；legacy 单字符序 r,w,u,a）。
const VAR_OPS_RENDER: &[&str] = &["read", "write", "unset", "array"];
const CMD_OPS: &[&str] = &["delete", "rename"];
const EXEC_OPS: &[&str] = &["enter", "enterstep", "leave", "leavestep"];

fn bad_option(what: &str, ops: &[&str]) -> Error {
    let joined = match ops.len() {
        1 => ops[0].to_string(),
        2 => format!("{} or {}", ops[0], ops[1]),
        _ => format!("{}, or {}", ops[..ops.len() - 1].join(", "), ops[ops.len() - 1]),
    };
    Error::runtime(
        format!("bad option \"{}\": must be {}", what, joined),
        crate::error::ErrorCode::Generic,
    )
}

/// Resolve a trace subcommand (exact wins, then unique prefix).
fn resolve_subcmd(sub: &str) -> Result<&'static str> {
    for c in TRACE_SUBCMDS {
        if *c == sub {
            return Ok(c);
        }
    }
    let mut matches = TRACE_SUBCMDS.iter().filter(|c| c.starts_with(sub));
    match (matches.next(), matches.next()) {
        (Some(c), None) => Ok(c),
        _ => Err(bad_option(sub, TRACE_SUBCMDS)),
    }
}

/// Resolve a trace type (execution | command | variable).
fn resolve_type(ty: &str) -> Result<&'static str> {
    let types = ["execution", "command", "variable"];
    for t in types {
        if t == ty {
            return Ok(t);
        }
    }
    let mut matches = types.iter().filter(|t| t.starts_with(ty));
    match (matches.next(), matches.next()) {
        (Some(t), None) => Ok(t),
        _ => Err(bad_option(
            ty,
            &["execution", "command", "variable"],
        )),
    }
}

/// Parse an op list (words) against a vocabulary; render canonically.
fn parse_ops(interp: &mut Interp, raw: &Value, vocab: &[&str]) -> Result<Vec<String>> {
    let items = list::strict_list(interp, raw)?;
    if items.is_empty() {
        return Err(Error::runtime(
            format!(
                "bad operation list \"{}\": must be one or more of {}",
                raw.as_str(),
                format_ops_vocab(vocab)
            ),
            crate::error::ErrorCode::Generic,
        ));
    }
    let mut ops = Vec::new();
    for it in items {
        let op = it.as_str();
        if !vocab.contains(&op) {
            return Err(Error::runtime(
                format!("bad operation \"{}\": must be {}", op, format_ops_vocab(vocab)),
                crate::error::ErrorCode::Generic,
            ));
        }
        if !ops.iter().any(|o| o == op) {
            ops.push(op.to_string());
        }
    }
    // Canonical order = the vocabulary order.
    ops.sort_by_key(|o| vocab.iter().position(|v| v == o).unwrap());
    Ok(ops)
}

fn format_ops_vocab(vocab: &[&str]) -> String {
    match vocab.len() {
        1 => vocab[0].to_string(),
        2 => format!("{} or {}", vocab[0], vocab[1]),
        _ => format!("{}, or {}", vocab[..vocab.len() - 1].join(", "), vocab[vocab.len() - 1]),
    }
}

/// Store/info 渲染序规范化（read,write,unset,array；D-37）。remove 的
/// 精确匹配两边同规范化，行为不受序影响。
fn canon_var_ops(mut ops: Vec<String>) -> Vec<String> {
    ops.sort_by_key(|o| VAR_OPS_RENDER.iter().position(|v| v == o).unwrap());
    ops
}

/// D-37：remove 每次只删第一条精确匹配（tclsh 逐条删，重复注册需
/// 逐条 remove）。
#[allow(dead_code)]
fn remove_first_trace(v: &mut Vec<VarTrace>, ops: &[String], script: &str) {
    if let Some(i) = v.iter().position(|t| t.ops == ops && t.script == script) {
        v.remove(i);
    }
}

/// Split `name` into (base, Some(elem)) when it is an element reference
/// (including Tcl 9 empty-name array `(elem)` where `open == 0`, ARCH-TODO N6.3).
fn split_elem(name: &str) -> Option<(&str, &str)> {
    let open = name.find('(')?;
    let close = name.rfind(')')?;
    if close == name.len() - 1 && close > open {
        Some((&name[..open], &name[open + 1..close]))
    } else {
        None
    }
}

/// Register a variable trace; element traces on never-set elements also
/// create the phantom element (visible to `info exists` on the array,
/// invisible to names/get/size) and invalidate array searches.
/// D1 步骤 4：记录挂 Var（整变量族 = 名字宿主 Var 的 `traces.var`——
/// 无值占位宿主就地确保；元素族 = 数组基宿主 Var 的 `traces.elem`）。
fn add_variable(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "trace add variable",
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    // upvar 链接名先解析落点（oracle 的 variable 链接共享同一 Var——
    // trace 落 ::ns::X 本体，qualified 读同触发；9.1 tcltest Option
    // 机制钉形：Establish 的 `trace add variable temporaryDirectory`
    // 经帧链接落 ::tcltest::temporaryDirectory）。
    let name = match interp.frame_upvar_global(rest[0].as_str()) {
        Some(g) => g,
        None => rest[0].as_str().to_string(),
    };
    let ops = canon_var_ops(parse_ops(interp, &rest[1], VAR_OPS)?);
    let script = rest[2].as_str().to_string();
    let trace = VarTrace { ops, script };
    // A traced frame-local name leaves the slot model: slot writes don't
    // run the trace machinery, so the name-keyed store must own it (a
    // no-op for globals, qualified names, and non-table names).
    interp.degrade_frame_local_here(&name);
    if let Some((base, elem)) = split_elem(&name) {
        let base_s = base.to_string();
        if !interp.is_array_semantic(base) {
            if interp.var_exists(base) {
                return Err(Error::runtime(
                    format!("can't trace \"{}\": variable isn't array", name),
                    crate::error::ErrorCode::Generic,
                ));
            }
            // Phantom creation: the array starts existing (size 0).
            interp.mark_array(&base_s)?;
        }
        let elem = elem.to_string();
        let exists = interp.get_var(&name).is_ok();
        interp.trace_register_elem(&base_s, &elem, trace);
        if !exists {
            // Structural change: searches die (set-old-9.10).
            interp.bump_stamp_by_name(&base_s);
        }
    } else {
        interp.trace_register_var(&name, trace, true);
        // The variable is in its table from now on, value or not (tclsh
        // keeps the Var): a write to the bare name inside a namespace
        // body lands on it.  宿主占位条目由 trace_register_var 就地确保
        // （bare-:: 与旧 note_global_entry 同形 UNDEFINED 占位；限定名/
        // ns 体裸名为本步同形扩展——oracle 实测 trace 注册即建 Var）。
    }
    Ok(Value::empty())
}

fn remove_variable(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            "trace remove variable",
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    // upvar 链接名先解析落点（oracle 的 variable 链接共享同一 Var——
    // trace 落 ::ns::X 本体，qualified 读同触发；9.1 tcltest Option
    // 机制钉形：Establish 的 `trace add variable temporaryDirectory`
    // 经帧链接落 ::tcltest::temporaryDirectory）。
    let name = match interp.frame_upvar_global(rest[0].as_str()) {
        Some(g) => g,
        None => rest[0].as_str().to_string(),
    };
    let ops = canon_var_ops(parse_ops(interp, &rest[1], VAR_OPS)?);
    let script = rest[2].as_str().to_string();
    if let Some((base, elem)) = split_elem(&name) {
        interp.trace_unregister_elem(base, elem, &ops, &script);
    } else {
        let removed = interp.trace_unregister_var(&name, &ops, &script);
        // With its last trace gone, a variable that never had a value
        // loses its keep-alive phantom bit again (tclsh: the undefined
        // Var stays only while traces reference it).  条目本体与（可能
        // 已空的）trace 集留存——upvar-8.7 的「被追踪」判定按在席记录
        // 键（lingering 键形，基线钉形）。
        if removed && interp.trace_set_empty_at(&name) {
            interp.trace_host_relax(&name);
        }
    }
    Ok(Value::empty())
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
    let mut out: Vec<Value> = Vec::new();
    let traces = if let Some((base, elem)) = split_elem(name) {
        interp.trace_info_elem(base, elem)
    } else {
        interp.trace_info_var(name)
    };
    for t in traces.into_iter().rev() {
        let rendered = t.ops.join(" ");
        out.push(Value::from_list(&[
            Value::from_str(&rendered),
            Value::from_str(&t.script),
        ]));
    }
    Ok(Value::from_list(&out))
}

/// Shared storage handling for command/execution traces. Both require the
/// command to exist (`unknown command "X"` — trace-19.0.1, trace-28.8,
/// trace-28.9).
fn stored_command_key(interp: &Interp, name: &str) -> Result<String> {
    match super::proc::resolve_command_key(interp, name) {
        Some(k) => Ok(k),
        None => Err(Error::runtime(
            format!("unknown command \"{}\"", name),
            crate::error::ErrorCode::NotFound,
        )),
    }
}

fn store_trace(
    interp: &mut Interp,
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &mut HashMap<String, Vec<(Vec<String>, String)>>,
    ty: &str,
    vocab: &[&str],
    rest: &[Value],
) -> Result<Value> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            format!("trace add {}", ty).as_str(),
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    let name = rest[0].as_str().to_string();
    let ops = parse_ops(interp, &rest[1], vocab)?;
    let script = rest[2].as_str().to_string();
    let key = stored_command_key(interp, &name)?;
    table.entry(key).or_default().push((ops, script));
    Ok(Value::empty())
}

fn store_exec_trace(
    interp: &mut Interp,
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &mut HashMap<String, Vec<ExecTrace>>,
    ty: &str,
    vocab: &[&str],
    rest: &[Value],
) -> Result<Value> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            format!("trace add {}", ty).as_str(),
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    let name = rest[0].as_str().to_string();
    let ops = parse_ops(interp, &rest[1], vocab)?;
    let script = rest[2].as_str().to_string();
    let key = stored_command_key(interp, &name)?;
    let id = interp.next_exec_trace_id();
    table.entry(key).or_default().push(ExecTrace { id, ops, script });
    Ok(Value::empty())
}

use crate::interp::varmap::FxHashedMap as HashMap;

impl Interp {
    pub(crate) fn next_exec_trace_id(&mut self) -> u64 {
        self.exec_trace_ids += 1;
        self.exec_trace_ids
    }

    /// Move command traces when their command is renamed; an empty
    /// `new_key` (delete) drops them.  Execution traces follow the same
    /// rename.
    pub(crate) fn rekey_cmd_traces(&mut self, old_key: &str, new_key: &str) {
        if let Some(v) = self.cmd_traces.remove(old_key) {
            if !new_key.is_empty() {
                self.cmd_traces.entry(new_key.to_string()).or_default().extend(v);
            }
        }
        if let Some(v) = self.exec_traces.remove(old_key) {
            if !new_key.is_empty() {
                self.exec_traces.entry(new_key.to_string()).or_default().extend(v);
            }
        }
    }

    /// `proc` redefinition silently drops the old command's stored
    /// traces (tclsh: delete+create, no rename trace fires).
    pub(crate) fn wipe_cmd_exec_traces(&mut self, key: &str) {
        self.cmd_traces.remove(key);
        self.exec_traces.remove(key);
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
        let records: Vec<(u64, String)> = match self.exec_traces.get(key) {
            Some(v) => v
                .iter()
                .filter(|t| ids.contains(&t.id) && t.ops.iter().any(|o| o == op))
                .map(|t| (t.id, t.script.clone()))
                .collect(),
            None => return Ok(None),
        };
        let q = |v: &str| Value::from_list(&[Value::from_str(v)]).as_str().to_string();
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
            if let Some(v) = self.exec_traces.get(key) {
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
            let cmd = crate::interp::trace_invoke::compose_callback(
                &script,
                &trace_args,
                op,
            );
            self.exec_step_running += 1;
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
            let saved_info = self.error_state.err_info.take();
            let saved_fresh = std::mem::take(&mut self.error_state.err_fresh);
            let saved_subst = std::mem::take(&mut self.error_state.err_from_subst);
            let saved_pending = self.error_state.err_pending_top.take();
            let saved_chain = std::mem::take(&mut self.error_state.err_pending_chain);
            let saved_offset = self.line_offset;
            self.line_offset = 0;
            self.push_cmd_frame(crate::interp::tip280::CmdFrameKind::Eval, None, 1);
            let r = self.eval(&cmd);
            self.pop_cmd_frame();
            self.line_offset = saved_offset;
            self.error_state.err_from_subst = saved_subst;
            self.error_state.err_pending_top = saved_pending;
            self.error_state.err_pending_chain = saved_chain;
            self.exec_step_running -= 1;
            let ok_val = match r {
                Err(e) => {
                    // 执行 trace 回调按 tclsh 的直接求值（TCL_EVAL_DIRECT）
                    // 记 INNER：回调脚本自身的命令词形（`error bar`），
                    // 不是编译态 invokeStk 形；若回调首词是 proc，错误
                    // 在 proc 体内，保留 invokeStk（trace 实测矩阵）。
                    let first = script
                        .split(|c: char| c.is_whitespace() || c == ';')
                        .find(|w| !w.is_empty())
                        .unwrap_or("");
                    let first_is_proc = !first.is_empty()
                        && (self.cmd.proc_contains(first)
                            || self.cmd.proc_contains(&format!("::{first}")));
                    if !first_is_proc {
                        if let Some(inner) = &mut self.error_state.stack.inner {
                            if let Some(rest) = inner.strip_prefix("invokeStk ") {
                                *inner = rest.to_string();
                            } else if let Some(rest) = inner.strip_prefix("invokeStk1 ") {
                                *inner = rest.to_string();
                            }
                        }
                    }
                    // 错误臂：不回填旧链（置换），补专帧 + fresh 抑制旗。
// perf-lint:expect(PERF012, reason = "cold error-exit construction")
                    self.err_exit_frame_raw(&format!(
                        "{} trace on \"{}\"",
                        frame_op, frame_text
                    ));
                    self.error_state.err_fresh = true;
                    return Err(e);
                }
                // 成功臂：side-eval 不污染外层 errorInfo 态（旧形
                // eval_isolated 同款隔离）。
                Ok(v) => {
                    self.error_state.err_info = saved_info;
                    self.error_state.err_fresh = saved_fresh;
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
        Ok(if chaining { extra.into_iter().nth(1) } else { None })
    }

    /// Fire the `enter` execution traces for `key`; the callback's error
    /// replaces the command's own invocation (trace-40.1).  `frame_text`：
    /// 专帧文本（None = 命令源码片段）。
    pub(crate) fn exec_fire_enter(
        &mut self,
        key: &str,
        cmdtext: &str,
        frame_text: Option<&str>,
    ) -> Result<()> {
        if self.exec_step_running > 0 || self.exec_traces.is_empty() {
            return Ok(());
        }
        let ids: Vec<u64> = match self.exec_traces.get(key) {
            Some(v) => v.iter().map(|t| t.id).collect(),
            None => return Ok(()),
        };
        self.exec_fire_ids(key, &ids, cmdtext, "enter", &[], frame_text)
            .map(|_| ())
    }

    /// Fire the `leave` execution traces for `key`; a handler error
    /// propagates and becomes the command's outcome (D-39③).
    pub(crate) fn exec_fire_leave(
        &mut self,
        key: &str,
        cmdtext: &str,
        code: &str,
        result: &str,
        frame_text: Option<&str>,
    ) -> Result<()> {
        if self.exec_step_running > 0 || self.exec_traces.is_empty() {
            return Ok(());
        }
        let ids: Vec<u64> = match self.exec_traces.get(key) {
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
    pub(crate) fn exec_step_begin(
        &mut self,
        args: &[Value],
        frame_text: Option<&str>,
    ) -> Result<Option<ExecStepCtx>> {
        if self.exec_step_running > 0 || self.exec_traces.is_empty() {
            return Ok(None);
        }
        if self.exec_step_stack.is_empty() {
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
        for key in &self.exec_step_stack {
            // 同键去重（traceev 批 2026-11-30，oracle 钉形 p10/p11/p15）：
            // 递归 traced proc / 嵌套 traced eval 使同键在栈上叠多帧，
            // 每步只发一批——批序 = 栈内首现序（最外层先），leavestep
            // 端反序 + 链式进位不受影响。旧形按帧倍发（oracle `r 2`
            // 递归 10 步 vs rtcl 18）。
            if steps.iter().any(|(k, _)| k == key) {
                continue;
            }
            if let Some(v) = self.exec_traces.get(key) {
                let ids: Vec<u64> = v.iter().map(|t| t.id).collect();
                if !ids.is_empty() {
                    steps.push((key.clone(), ids));
                }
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
    pub(crate) fn exec_step_end(&mut self, ctx: &ExecStepCtx, code: &str, result: &str) -> Result<()> {
        if self.exec_step_running > 0 {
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
        let scripts: Vec<String> = self
            .cmd_traces
            .get(key)
            .map(|v| {
                v.iter()
                    .filter(|(ops, _)| ops.iter().any(|o| o == op))
                    .map(|(_, s)| s.clone())
                    .collect()
            })
            .unwrap_or_default();
        if op == "delete" {
            // tclsh fires a command's delete trace ONCE: consume the
            // registration up front so a nested delete (a callback deleting
            // the enclosing namespace — `namespace-56.2`) cannot re-fire it.
            self.cmd_traces.remove(key);
            self.exec_traces.remove(key);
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
        scripts: Vec<String>,
    ) {
        let qual = |v: &str| {
            if v.is_empty() {
                String::new()
            } else {
                super::namespace::qualify("::", v)
            }
        };
        let q =
            |v: &str| Value::from_list(&[Value::from_str(v)]).as_str().to_string();
        let (oldq, newq) = (qual(old), qual(new));
        for s in scripts.into_iter().rev() {
// perf-lint:expect(PERF012, reason = "trace callback command construction — once per trace fire, eval dominates")
            let cmd = format!("{} {} {} {}", s, q(&oldq), q(&newq), op);
            let _ = self.eval_isolated(&cmd);
        }
        if op == "delete" {
            // Execution traces are command traces too: a deleted command
            // must not leave its handlers (and their captured scripts)
            // registered.
            self.exec_traces.remove(key);
        }
    }
}

pub fn cmd_trace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage("trace", 2, args.len(), "option ?arg ...?"));
    }
    let sub = resolve_subcmd(args[1].as_str())?;
    match sub {
        "add" => {
            if args.len() < 3 {
                return Err(Error::wrong_args_with_usage(
                    "trace add",
                    3,
                    args.len(),
                    "type ?arg ...?",
                ));
            }
            match resolve_type(args[2].as_str())? {
                "variable" => add_variable(interp, &args[3..]),
                "command" => {
                    let mut t = std::mem::take(&mut interp.cmd_traces);
                    let r = store_trace(interp, &mut t, "command", CMD_OPS, &args[3..]);
                    interp.cmd_traces = t;
                    r
                }
                "execution" => {
                    let mut t = std::mem::take(&mut interp.exec_traces);
                    let r = store_exec_trace(interp, &mut t, "execution", EXEC_OPS, &args[3..]);
                    interp.exec_traces = t;
                    if r.is_ok() {
                        // M3：执行 trace 的注册改变「折叠 op 世界」的可
                        // 观察性——trace 只在分派/树走查面触发，而折叠
                        // op（set/incr/lappend…）绕过分派。不 bump 的
                        // 窗口：同一编译单元内 add 之后的折叠 op 全部
                        // 漏触发（h2/h5 探针定谳：interp 字节码与 JIT
                        // set 宿主臂双方都漏）。bump 后 exec_bytecode
                        // 的逐 op epoch 检查从 add 起重分派 →
                        // bytecode_applicable 活检（exec_traces 非空）
                        // 压到树走查；JIT classic/fast 面的回边 epoch
                        // 比对同点 STALE。粒度对齐 bytecode_applicable
                        //（任意执行 trace 全关字节码），非 Tier1 名的
                        // trace 同样收窄世界——保守 sweep 正确且罕见。
                        super::super::vm_exec::note_tier1_sweep(interp);
                    }
                    r
                }
                _ => unreachable!(),
            }
        }
        "remove" => {
            if args.len() < 3 {
                return Err(Error::wrong_args_with_usage(
                    "trace remove",
                    3,
                    args.len(),
                    "type ?arg ...?",
                ));
            }
            match resolve_type(args[2].as_str())? {
                "variable" => remove_variable(interp, &args[3..]),
                "command" => {
                    let mut t = std::mem::take(&mut interp.cmd_traces);
                    let r = remove_stored(interp, &mut t, CMD_OPS, &args[3..], "command");
                    interp.cmd_traces = t;
                    r
                }
                "execution" => {
                    let mut t = std::mem::take(&mut interp.exec_traces);
                    let r = remove_exec_trace(interp, &mut t, EXEC_OPS, &args[3..], "execution");
                    interp.exec_traces = t;
                    if r.is_ok() {
                        // F2 与 add 对称：trace 面变化即 bump——末条 trace
                        // 摘除后世界回到「无 trace」形状（单元重编译恢复
                        // Tier1 折叠），既有 trace_mode 单元失配重编译。
                        super::super::vm_exec::note_tier1_sweep(interp);
                    }
                    r
                }
                _ => unreachable!(),
            }
        }
        "info" => {
            if args.len() != 4 {
                return Err(Error::wrong_args_with_usage("trace info", 3, args.len(), "type name"));
            }
            match resolve_type(args[2].as_str())? {
                "variable" => info_variable(interp, &args[3..]),
                "command" => {
                    let t = std::mem::take(&mut interp.cmd_traces);
                    let r = info_stored(interp, &t, &args[3..]);
                    interp.cmd_traces = t;
                    r
                }
                "execution" => {
                    let t = std::mem::take(&mut interp.exec_traces);
                    let r = info_exec_trace(interp, &t, &args[3..]);
                    interp.exec_traces = t;
                    r
                }
                _ => unreachable!(),
            }
        }
        // Legacy character-op forms (rwua); rare, corpus-free, but parse.
        "variable" | "vdelete" | "vinfo" => {
            legacy_trace(interp, sub, &args[2..])
        }
        _ => unreachable!(),
    }
}

fn remove_stored(
    interp: &mut Interp,
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &mut HashMap<String, Vec<(Vec<String>, String)>>,
    vocab: &[&str],
    rest: &[Value],
    ty: &str,
) -> Result<Value> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            format!("trace remove {}", ty).as_str(),
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    let name = rest[0].as_str().to_string();
    let ops = parse_ops(interp, &rest[1], vocab)?;
    let script = rest[2].as_str().to_string();
    // Mirror the store-time key resolution; a missing command errors
    // (trace-27.2, trace-27.3).
    let key = stored_command_key(interp, &name)?;
    if let Some(v) = table.get_mut(&key) {
        if let Some(i) = v.iter().position(|(o, s)| *o == ops && *s == script) {
            v.remove(i);
            // 末条摘除即摘 key（同 remove_exec_trace：空 Vec 残留钉形状）。
            if v.is_empty() {
                table.remove(&key);
            }
        }
    }
    Ok(Value::empty())
}

fn remove_exec_trace(
    interp: &mut Interp,
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &mut HashMap<String, Vec<ExecTrace>>,
    vocab: &[&str],
    rest: &[Value],
    ty: &str,
) -> Result<Value> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            format!("trace remove {}", ty).as_str(),
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    let name = rest[0].as_str().to_string();
    let ops = parse_ops(interp, &rest[1], vocab)?;
    let script = rest[2].as_str().to_string();
    let key = stored_command_key(interp, &name)?;
    if let Some(v) = table.get_mut(&key) {
        if let Some(i) = v.iter().position(|t| t.ops == ops && t.script == script) {
            v.remove(i);
            // 末条摘除即摘 key：空 Vec 残留使 is_empty() 恒 false——
            // trace_mode 编译形状永久钉住（review m2 真根因：oracle
            // 回无 trace 世界，rtcl 卡 trace 形 3/层 记账不回）。
            if v.is_empty() {
                table.remove(&key);
            }
        }
    }
    Ok(Value::empty())
}

fn info_stored(
    interp: &mut Interp,
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &HashMap<String, Vec<(Vec<String>, String)>>,
    rest: &[Value],
) -> Result<Value> {
    if rest.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            "trace info",
            3,
            rest.len() + 1,
            "name",
        ));
    }
    let name = rest[0].as_str();
    let mut out: Vec<Value> = Vec::new();
    // A missing command errors (trace-27.3 shape).
    let key = stored_command_key(interp, name)?;
    if let Some(v) = table.get(&key) {
        for (ops, script) in v {
            out.push(Value::from_list(&[
                Value::from_str(&ops.join(" ")),
                Value::from_str(script),
            ]));
        }
    }
    let _ = interp;
    Ok(Value::from_list(&out))
}

fn info_exec_trace(
    interp: &mut Interp,
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    table: &HashMap<String, Vec<ExecTrace>>,
    rest: &[Value],
) -> Result<Value> {
    if rest.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            "trace info",
            3,
            rest.len() + 1,
            "name",
        ));
    }
    let name = rest[0].as_str();
    let mut out: Vec<Value> = Vec::new();
    let key = stored_command_key(interp, name)?;
    if let Some(v) = table.get(&key) {
        // tclsh 9.1 实测（d39_info 钉形 2026-11-29）：execution 的
        // info 列表 = **最新注册先**（与触发序——leave 族最旧先——
        // 相互独立）。此前按注册序列表是分歧。
        for t in v.iter().rev() {
            out.push(Value::from_list(&[
                Value::from_str(&t.ops.join(" ")),
                Value::from_str(&t.script),
            ]));
        }
    }
    let _ = interp;
    Ok(Value::from_list(&out))
}

/// Legacy `trace variable name opChars command` (also vdelete/vinfo).
fn legacy_trace(interp: &mut Interp, sub: &str, rest: &[Value]) -> Result<Value> {
    match sub {
        "vinfo" => {
            if rest.len() != 1 {
                return Err(Error::wrong_args_with_usage(
                    "trace vinfo",
                    3,
                    rest.len(),
                    "name",
                ));
            }
            let name = rest[0].as_str();
            // Render whole-var traces with character ops (tclsh legacy);
            // element forms look up the element's table（D-38②）。
            let (base, elem) = match split_elem(name) {
                Some((b, e)) => (b, Some(e)),
                None => (name, None),
            };
            let traces = match elem {
                Some(e) => interp.trace_info_elem(base, e),
                None => interp.trace_info_var(base),
            };
            let mut out: Vec<Value> = Vec::new();
            for t in traces {
                let chars: String = t
                    .ops
                    .iter()
                    .map(|o| match o.as_str() {
                        "read" => 'r',
                        "write" => 'w',
                        "unset" => 'u',
                        _ => 'a',
                    })
                    .collect();
                out.push(Value::from_list(&[
                    Value::from_str(&chars),
                    Value::from_str(&t.script),
                ]));
            }
            Ok(Value::from_list(&out))
        }
        _ => {
            if rest.len() != 3 {
                return Err(Error::wrong_args_with_usage(
                    format!("trace {}", sub).as_str(),
                    4,
                    rest.len(),
                    "name ops command",
                ));
            }
            let name = rest[0].as_str().to_string();
            let raw = rest[1].as_str();
            let mut ops: Vec<String> = Vec::new();
            for c in raw.chars() {
                let op = match c {
                    'r' => "read",
                    'w' => "write",
                    'u' => "unset",
                    'a' => "array",
                    // tclsh legacy 文本（D-38①）：bad operations "q":
                    // should be one or more of rwua（整个 op 串入文）。
                    _ => {
                        return Err(Error::runtime(
                            format!("bad operations \"{raw}\": should be one or more of rwua"),
                            crate::error::ErrorCode::Generic,
                        ))
                    }
                };
                if !ops.iter().any(|o| o == op) {
                    ops.push(op.to_string());
                }
            }
            if ops.is_empty() {
                return Err(Error::runtime(
                    format!("bad operations \"{raw}\": should be one or more of rwua"),
                    crate::error::ErrorCode::Generic,
                ));
            }
            ops.sort_by_key(|o| VAR_OPS_RENDER.iter().position(|v| v == o).unwrap());
            let script = rest[2].as_str().to_string();
            if sub == "variable" {
                // D-38②：legacy 同样路由元素形式（trace variable a(k) w cb
                // 注册的是元素 trace，元素写触发）。D1 步骤 4：挂 Var。
                if let Some((base, elem)) = split_elem(&name) {
                    interp.trace_register_elem(base, elem, VarTrace { ops, script });
                } else {
                    interp.trace_register_var(&name, VarTrace { ops, script }, false);
                }
            } else if let Some((base, elem)) = split_elem(&name) {
                interp.trace_unregister_elem(base, elem, &ops, &script);
            } else {
                interp.trace_unregister_var(&name, &ops, &script);
            }
            Ok(Value::empty())
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    fn eval_err(script: &str) -> String {
        Interp::new().eval(script).unwrap_err().to_string()
    }

    #[test]
    fn test_trace_add_info_remove() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("proc cb {a b c} {}; trace add variable x {read write} cb; trace info variable x")
                .unwrap()
                .as_str(),
            "{{read write} cb}"
        );
        interp
            .eval("trace remove variable x {write read} cb")
            .unwrap();
        assert_eq!(
            interp.eval("trace info variable x").unwrap().as_str(),
            ""
        );
    }

    #[test]
    fn test_trace_write_read_fire_order() {
        let mut interp = Interp::new();
        let out = interp
            .eval(
                "set log {}\n\
                 proc cb {args} {lappend ::log [list [lindex $args 0] [lindex $args 1] [lindex $args 2]]}\n\
                 catch {unset x}\n\
                 trace add variable x {read write} cb\n\
                 set x 5\n\
                 set x\n\
                 set log",
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(out, "{x {} write} {x {} read}");
    }

    #[test]
    fn test_trace_write_error_propagates() {
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {unset x}; trace add variable x write {error boom;#}; catch {set x 6} m; list $m [info exists x]")
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "{can't set \"x\": boom} 1");
    }

    #[test]
    fn test_trace_ops_errors() {
        let mut interp = Interp::new();
        for (script, want) in [
            ("catch {trace add variable y rw cb} m; set m", "bad operation \"rw\": must be array, read, unset, or write"),
            ("catch {trace add variable y {} cb} m; set m", "bad operation list \"\": must be one or more of array, read, unset, or write"),
            ("catch {trace add variable z} m; set m", "wrong # args: should be \"trace add variable name opList command\""),
        ] {
            assert_eq!(interp.eval(script).unwrap().as_str(), want, "{}", script);
        }
    }

    #[test]
    fn test_trace_element_phantom() {
        // set-old-8.19/8.25: traced-but-unset element invisible to
        // names/get/size; array starts existing.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "catch {unset a}; set a(x) 3; trace add var a(y) write {}; \
                 list [array get a] [array size a] [info exists a] [catch {set a(y)} m] $m",
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "{x 3} 1 1 1 {can't read \"a(y)\": no such element in array}");
    }

    #[test]
    fn test_trace_phantom_invalidates_searches() {
        // set-old-9.10 vs 9.11: phantom element trace kills searches,
        // existing-element trace does not.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "catch {unset a}; set a(a) 1; set x [array startsearch a]; \
                 trace add var a(b) read {}; \
                 list [catch {array next a $x} m] $m"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "1 {couldn't find search \"s-1-a\"}");
        let r2 = interp
            .eval(
                "catch {unset b2}; set b2(a) 1; set x [array startsearch b2]; \
                 trace add var b2(a) read {}; array next b2 $x"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r2, "a");
    }

    #[test]
    fn test_trace_array_op_fires_on_creation() {
        // tclsh: 'array' traces fire when `array set` creates the array.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set log {}; proc at {n1 n2 op} {lappend ::log $op}; \
                 trace add variable g7 array at; array set g7 {k 1}; set log"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "array");
    }

    #[test]
    fn test_trace_unset_fires_after_delete() {
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set log {}; proc u {n1 n2 op} {lappend ::log [list $n1 $n2 $op]}; \
                 set g8 5; trace add variable g8 unset u; unset g8; \
                 list $log [info exists g8] [catch {unset g8} m] $m"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "{{g8 {} unset}} 0 1 {can't unset \"g8\": no such variable}");
    }

    #[test]
    fn test_cmd_trace_fires_on_rename_and_delete() {
        // tclsh: rename/delete traces fire after the operation; errors
        // in the callback are background errors (discarded).
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set log {}; \
                 proc foo {} {}; \
                 trace add command foo rename {append ::log R;#}; \
                 trace add command foo delete {error boom}; \
                 rename foo bar; rename bar {}; \
                 list $log [info commands bar]"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "R {}");
    }

    #[test]
    fn cmd_traces_follow_rename() {
        // Traces attach to the command record: rename foo bar, then
        // renaming bar again still fires; info moves to the new name.
        // (tclsh 8.6.17: `trace info command` on a name that no longer
        // resolves — renamed away or never defined — is
        // `unknown command "<as-typed>"`.)
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set log {}; \
                 proc foo {} {}; \
                 trace add command foo rename {append ::log R;#}; \
                 rename foo bar; rename bar baz; \
                 list $log [trace info command baz]"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "RR {{rename {append ::log R;#}}}");
        assert_eq!(
            eval_err("trace info command neverexisted"),
            "unknown command \"neverexisted\""
        );
    }

    #[test]
    fn cmd_trace_callback_receives_old_and_new_names() {
        // tclsh probe: callback sees `::old ::new rename` / `::old {} delete`.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set got {}; \
                 proc foo {} {}; \
                 trace add command foo rename {lappend ::got}; \
                 trace add command foo delete {lappend ::got}; \
                 rename foo bar; rename bar {}; \
                 set got"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "::foo ::bar rename ::bar {} delete");
    }

    #[test]
    fn test_trace_most_recent_fires_first() {
        // tclsh: two write traces fire most-recent-first (T2 T1).
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set log {}; catch {unset x}; \
                 trace add variable x write {append ::log T1;#}; \
                 trace add variable x write {append ::log T2;#}; \
                 set x 1; set log"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "T2T1");
    }

    #[test]
    fn test_trace_info_reverse_order() {
        // trace-14.16: trace info lists most recent first.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "catch {unset x}; \
                 trace add variable x write {traceTag 1}; \
                 trace add variable x write traceProc; \
                 trace add variable x write {traceTag 2}; \
                 trace info variable x"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(
            r,
            "{write {traceTag 2}} {write traceProc} {write {traceTag 1}}"
        );
    }

    #[test]
    fn test_trace_names_on_missing_fires_array() {
        // trace-5.8: array names on a missing array fires 'array' traces.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "catch {unset x}; \
                 trace add variable x array {set x(foo) 1 ;#}; \
                 set res \"names: [array names x]\"; set res"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "names: foo");
    }

    #[test]
    fn test_trace_add_command_requires_existing() {
        // trace-19.0.1: command traces need the command to exist.
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {trace add command nosuchname rename tc} m; set m")
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "unknown command \"nosuchname\"");
    }

    #[test]
    fn test_trace_read_fires_on_missing_scalar_not_elem() {
        let mut interp = Interp::new();
        let r = interp
            .eval(
                "set log {}; proc rf {a b c} {lappend ::log $a}; \
                 catch {unset g5}; trace add variable g5 read rf; \
                 catch {set g5}; set a1 $log; set log {}; \
                 catch {set g5(3)}; list $a1 $log [catch {info exists g5} x]"
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "g5 {} 0");
    }
}

#[cfg(test)]
mod tmp_alias_tests {
    use crate::interp::Interp;

    /// X-trace-alias（oracle C 探针钉形 2026-12-09）：upvar 链接名上的
    /// `trace add variable` 必须落链接的**全局本体**（::P(k)），不得把
    /// 解析出的裸键再次 ns 相对解析（proc 帧内落帧局部 vt、随帧亡，
    /// 读零触发）。9.1 tcltest Option 机制（upvar 0 Option(-match)
    /// match + EstablishAutoConfigureTraces 的 read trace）依赖此律。
    #[test]
    fn upvar_alias_elem_trace_lands_on_target() {
        let mut interp = Interp::new();
        let r = interp.eval(
            "array set P {k 0}\n\
             proc proc1 args { set ::t2(alias) 1 }\n\
             namespace eval zz {}\n\
             proc zz::setup {} { upvar #0 ::P(k) m2 ; trace add variable m2 read [namespace code {proc1 ;#}] }\n\
             zz::setup\n\
             proc readP {} { global P ; return $P(k) }\n\
             set _ [readP]\n\
             list [info exists ::t2(alias)] [trace info variable P(k)]",
        );
        let out = r.unwrap().as_str().to_string();
        assert!(
            out.starts_with("1 {"),
            "alias-registered elem trace must land on ::P(k) and fire: {out}"
        );
        let mut interp2 = Interp::new();
        // 同律整变量形（::tcltest::temporaryDirectory 钉形的帧内变体）。
        let r2 = interp2.eval(
            "proc proc1 args { set ::t3(v) 1 }\n\
             proc setup2 {} { upvar #0 ::V m ; trace add variable m write {proc1 ;#} }\n\
             setup2\n\
             set V 5\n\
             set ::t3(v)",
        );
        assert_eq!(r2.unwrap().as_str(), "1");
    }
}
