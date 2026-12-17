//! The `trace` command (tclsh traceCmd.c): add / remove / info over
//! variable, command and execution traces.  Variable traces fire fully;
//! command traces fire on rename/delete; execution traces fire at proc
//! boundaries only (tclsh covers every command — see specs/trace.allium
//! and DIVERGENCES.md D-36..D-39 for the divergence ledger).  Legacy
//! `trace variable|vdelete|vinfo` forms use character ops (rwua).

use crate::error::{Error, Result};
use crate::interp::commands::list;
use crate::interp::VarTrace;
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;

const TRACE_SUBCMDS: &[&str] = &["add", "info", "remove"];
const VAR_OPS: &[&str] = &["array", "read", "unset", "write"];
/// info/vinfo 的渲染序（tclsh traceCmd.c 的固定序，与 VAR_OPS 的错误
/// 文本序不同——bad-operation 消息是 "array, read, unset, or write"，
/// info 渲染是 read,write,unset,array；legacy 单字符序 r,w,u,a）。
const VAR_OPS_RENDER: &[&str] = &["read", "write", "unset", "array"];
const CMD_OPS: &[&str] = &["delete", "rename"];
const EXEC_OPS: &[&str] = &["enter", "leave", "enterstep", "leavestep"];

fn bad_option(what: &str, ops: &[&str]) -> Error {
    let joined = match ops.len() {
        1 => ops[0].to_string(),
        2 => format!("{} or {}", ops[0], ops[1]),
        _ => format!(
            "{}, or {}",
            ops[..ops.len() - 1].join(", "),
            ops[ops.len() - 1]
        ),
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
        _ => Err(bad_option(ty, &["execution", "command", "variable"])),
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
                format!(
                    "bad operation \"{}\": must be {}",
                    op,
                    format_ops_vocab(vocab)
                ),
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
        _ => format!(
            "{}, or {}",
            vocab[..vocab.len() - 1].join(", "),
            vocab[vocab.len() - 1]
        ),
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
    match crate::interp::commands::proc::resolve_command_key(interp, name) {
        Some(k) => Ok(k),
        None => Err(Error::runtime(
            format!("unknown command \"{}\"", name),
            crate::error::ErrorCode::NotFound,
        )),
    }
}

fn command_trace_args(
    interp: &mut Interp,
    ty: &str,
    vocab: &[&str],
    rest: &[Value],
    verb: &str,
) -> Result<(String, Vec<String>, String)> {
    if rest.len() != 3 {
        return Err(Error::wrong_args_with_usage(
            format!("trace {} {}", verb, ty).as_str(),
            4,
            rest.len() + 1,
            "name opList command",
        ));
    }
    let name = rest[0].as_str().to_string();
    let ops = parse_ops(interp, &rest[1], vocab)?;
    let script = rest[2].as_str().to_string();
    let key = stored_command_key(interp, &name)?;
    Ok((key, ops, script))
}

fn store_trace(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    let (key, ops, script) = command_trace_args(interp, "command", CMD_OPS, rest, "add")?;
    // 命令 trace 记录**声明命名空间**：delete/rename 回调在注册者
    // 的命名空间语境求值（namespace-7.9/51.13/56.6/57.0）。
    let decl_ns = interp
        .syms
        .borrow()
        .get(interp.current_namespace)
        .to_string();
    interp
        .debug
        .register_command_trace(key, ops, script, decl_ns);
    Ok(Value::empty())
}

fn store_exec_trace(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    let (key, ops, script) = command_trace_args(interp, "execution", EXEC_OPS, rest, "add")?;
    interp.debug.register_exec_trace(key, ops, script);
    Ok(Value::empty())
}

pub fn cmd_trace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "trace",
            2,
            args.len(),
            crate::interp::registry::usage("trace"),
        ));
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
                "command" => store_trace(interp, &args[3..]),
                "execution" => {
                    let r = store_exec_trace(interp, &args[3..]);
                    if r.is_ok() {
                        // 执行 trace 注册改变折叠 op 世界可观察性（见
                        // 原 M3 注释）：bump 使字节码/JIT 回退重分派。
                        interp.invalidate(InvalidationReason::Sweep);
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
                "command" => remove_stored(interp, &args[3..]),
                "execution" => {
                    let r = remove_exec_trace(interp, &args[3..]);
                    if r.is_ok() {
                        interp.invalidate(InvalidationReason::Sweep);
                    }
                    r
                }
                _ => unreachable!(),
            }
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
            match resolve_type(args[2].as_str())? {
                "variable" => info_variable(interp, &args[3..]),
                "command" => info_stored(interp, &args[3..]),
                "execution" => info_exec_trace(interp, &args[3..]),
                _ => unreachable!(),
            }
        }
        _ => unreachable!(),
    }
}

fn remove_stored(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    let (key, ops, script) = command_trace_args(interp, "command", CMD_OPS, rest, "remove")?;
    interp.debug.unregister_command_trace(&key, &ops, &script);
    Ok(Value::empty())
}

fn remove_exec_trace(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    let (key, ops, script) = command_trace_args(interp, "execution", EXEC_OPS, rest, "remove")?;
    interp.debug.unregister_exec_trace(&key, &ops, &script);
    Ok(Value::empty())
}

fn info_stored(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    if rest.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            "trace info",
            3,
            rest.len() + 1,
            "name",
        ));
    }
    let key = stored_command_key(interp, rest[0].as_str())?;
    let out: Vec<Value> = interp
        .debug
        .command_traces(&key)
        .into_iter()
        .map(|(ops, script)| {
            Value::from_list(&[Value::from_str(&ops.join(" ")), Value::from_str(&script)])
        })
        .collect();
    Ok(Value::from_list(&out))
}

fn info_exec_trace(interp: &mut Interp, rest: &[Value]) -> Result<Value> {
    if rest.len() != 1 {
        return Err(Error::wrong_args_with_usage(
            "trace info",
            3,
            rest.len() + 1,
            "name",
        ));
    }
    let key = stored_command_key(interp, rest[0].as_str())?;
    let out: Vec<Value> = interp
        .debug
        .exec_traces(&key)
        .into_iter()
        .rev()
        .map(|(ops, script)| {
            Value::from_list(&[Value::from_str(&ops.join(" ")), Value::from_str(&script)])
        })
        .collect();
    Ok(Value::from_list(&out))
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
        assert_eq!(interp.eval("trace info variable x").unwrap().as_str(), "");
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
            (
                "catch {trace add variable y rw cb} m; set m",
                "bad operation \"rw\": must be array, read, unset, or write",
            ),
            (
                "catch {trace add variable y {} cb} m; set m",
                "bad operation list \"\": must be one or more of array, read, unset, or write",
            ),
            (
                "catch {trace add variable z} m; set m",
                "wrong # args: should be \"trace add variable name opList command\"",
            ),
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
        assert_eq!(
            r,
            "{x 3} 1 1 1 {can't read \"a(y)\": no such element in array}"
        );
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
                 list [catch {array next a $x} m] $m",
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(r, "1 {couldn't find search \"s-1-a\"}");
        let r2 = interp
            .eval(
                "catch {unset b2}; set b2(a) 1; set x [array startsearch b2]; \
                 trace add var b2(a) read {}; array next b2 $x",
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
                 trace add variable g7 array at; array set g7 {k 1}; set log",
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
                 list $log [info exists g8] [catch {unset g8} m] $m",
            )
            .unwrap()
            .as_str()
            .to_string();
        assert_eq!(
            r,
            "{{g8 {} unset}} 0 1 {can't unset \"g8\": no such variable}"
        );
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
                 list $log [info commands bar]",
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
                 list $log [trace info command baz]",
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
                 set got",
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
                 set x 1; set log",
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
                 trace info variable x",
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
                 set res \"names: [array names x]\"; set res",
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
                 catch {set g5(3)}; list $a1 $log [catch {info exists g5} x]",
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
