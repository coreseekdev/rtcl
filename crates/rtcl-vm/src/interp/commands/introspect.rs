//! Interpreter introspection commands: exists, alias, local, upcall, unknown, ref/getref/setref/finalize, stacktrace.

use crate::error::{Error, ErrorCode, Result};
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;

use crate::interp::error_code as ec;
use crate::interp::varmap::FxHashedSet as HashSet;

// ---------- exists ----------

/// exists ?-var|-proc|-command|-alias? name
pub fn cmd_exists(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(Error::wrong_args_with_usage(
            "exists",
            2,
            args.len(),
            "?-var|-proc|-command|-alias? name",
        ));
    }

    if args.len() == 2 {
        // No qualifier — check in order: command > proc > variable
        let name = args[1].as_str();
        let found = interp.cmd.builtin_contains(name)
            || interp.cmd.object_contains(name)
            || interp.cmd.proc_contains(name)
            || interp.var_exists(name);
        return Ok(Value::from_bool(found));
    }

    let qualifier = args[1].as_str();
    let name = args[2].as_str();
    match qualifier {
        "-var" | "-variable" => Ok(Value::from_bool(interp.var_exists(name))),
        "-proc" => Ok(Value::from_bool(interp.cmd.proc_contains(name))),
        "-command" | "-cmd" => {
            let found = interp.cmd.builtin_contains(name)
                || interp.cmd.object_contains(name)
                || interp.cmd.proc_contains(name);
            Ok(Value::from_bool(found))
        }
        "-alias" => {
            // 键解析同 alias_dispatch（注册键归一带前导 ::——相对词按
            // 当前 ns 限定；::name 双形）。
            let mut found = interp.aliases.contains_key(name);
            if !found {
                found = crate::interp::util::with_joined_str("::", name, |k| {
                    interp.aliases.contains_key(k)
                });
            }
            if !found && !name.contains("::") {
                let q = crate::interp::commands::namespace::qualify(
                    &interp.syms.borrow().get(interp.current_namespace),
                    name,
                );
                found = interp.aliases.contains_key(&q);
            }
            Ok(Value::from_bool(found))
        }
        #[cfg(feature = "std")]
        "-channel" => Ok(Value::from_bool(interp.channels.contains(name))),
        _ => Err(Error::runtime(
            format!(
                "bad option \"{}\": must be -var, -proc, -command, -alias, or -channel",
                qualifier
            ),
            ErrorCode::Generic,
        )),
    }
}

// ---------- alias ----------

/// alias newname cmd ?arg ...?
pub fn cmd_alias(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(crate::interp::usage::wrong_args("alias", 3, args.len()));
    }
    let new_name = args[1].as_str().to_string();
    let target_cmd = args[2].as_str().to_string();
    let prefix_args: Vec<String> = args[3..].iter().map(|a| a.as_str().to_string()).collect();

    // tclsh rejects an alias whose target chain comes back to it
    // (`cannot define or rename alias "a": would create a loop`). The
    // dispatcher calls the target in place, so `alias a a` used to
    // recurse until the native stack ran out. Existing chains are
    // loop-free by this very check; the hop cap only bounds a walk over
    // a table that predates it.
    {
        let mut t = target_cmd.clone();
        for _ in 0..10_000 {
            if t == new_name {
                super::list::set_error_code(interp, ec::TCL_OPERATION_INTERP_ALIASLOOP);
                return Err(Error::runtime(
                    format!(
                        "cannot define or rename alias \"{}\": would create a loop",
                        new_name
                    ),
                    ErrorCode::Generic,
                ));
            }
            match interp.aliases.get(&t) {
                Some(info) => t = info.target.clone(),
                None => break,
            }
        }
    }

    // 注册键限定（tclsh：别名 = 注册在创建 ns 的命令——`interp alias {}
    // nn::al` 的命令在 ::nn::al；相对词按当前 ns 限定，proc 同律）。
    // Store the alias definition
    // 19.6 token 律（oracle aliasTable，γ2 批 2026-12-15）：在位重建
    // （replace）先释放旧记录的 token；新记录 token = 注册名，键被
    // 改名出走的旧记录仍持有时反复前置 `::` 直到唯一
    //（`rename foo zop; alias foo bar` → token ::foo——interp-19.6）。
    interp
        .sub
        .alias_tokens
        .retain(|_, k| k.as_str() != new_name.as_str());
    let mut token = new_name.clone();
    while interp.sub.alias_tokens.contains_key(&token) {
        token = format!("::{}", token);
    }
    interp.sub.alias_tokens.insert(token, new_name.clone());
    interp.invalidate(InvalidationReason::Tier1LeafRenamed { key: &new_name });
    interp.aliases.insert(
        new_name.clone(),
        AliasInfo {
            target: target_cmd,
            prefix_args,
        },
    );

    // Register a dispatcher command in the command table
    if interp
        .cmd
        .builtin_insert(new_name.clone(), alias_dispatch)
        .is_none()
    {
        interp.note_new_command(&new_name);
    }
    interp
        .command_categories
        .insert(new_name, crate::command::CommandCategory::Extension);
    interp.invalidate(InvalidationReason::TableMutated);
    Ok(Value::empty())
}

/// Alias dispatch function — looks up the alias definition and calls the target.
pub(crate) fn alias_dispatch(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let name = args[0].as_str();
    // Invoked under either spelling of its name (`x`, `::x`), or by a
    // RELATIVE word resolved through the current namespace (the command
    // resolution qualifies; the map lookup must too — oo-6.16 的
    // forward→alias 链：forward 目标词 `handler1` 在对象 ns 限定解析到
    // `::oo::ObjN::handler1`，alias 表按注册键在席).
    let mut info = interp
        .aliases
        .get(name)
        .or_else(|| crate::interp::util::with_joined_str("::", name, |k| interp.aliases.get(k)))
        .cloned();
    if info.is_none() {
        // 限定源优先 cmd_lookup_in（lookup-override 分派——forward 目标
        // 词在对象 ns 解析；oo-6.16 链），无覆盖回落当前 ns；注册键 =
        // 调用拼写原样（可带/不带前导 ::）——限定形双探。
        let ns = interp.cmd_lookup_in.unwrap_or(interp.current_namespace);
        let q = crate::interp::commands::namespace::qualify(&interp.syms.borrow().get(ns), name);
        info = interp.aliases.get(&q).cloned();
        if info.is_none() {
            let alt = q.trim_start_matches("::").to_string();
            if alt != q {
                info = interp.aliases.get(&alt).cloned();
            }
        }
    }
    let info = info.ok_or_else(|| {
        Error::runtime(format!("alias \"{}\" not found", name), ErrorCode::NotFound)
    })?;

    // Build the full argument list: target_cmd prefix_args... caller_args...
    let mut full_args = Vec::with_capacity(1 + info.prefix_args.len() + args.len() - 1);
    full_args.push(Value::from_str(&info.target));
    for a in &info.prefix_args {
        full_args.push(Value::from_str(a));
    }
    for a in &args[1..] {
        full_args.push(a.clone());
    }

    // The target is looked up like any command word, here and now
    // (tclsh: the alias's own command lookup): a proc under any spelling
    // of its name (`::tgt`, `ns::tgt`), a built-in, an ensemble — or
    // another alias, each hop one more dispatch, so the call depth bounds
    // a chain on its own.  Probing the proc and builtin tables by the
    // bare key found only the global bare-named ones.
    // C38（9.1 钉形）：别名目标的 wrong-args 消息命令名 = **别名调用词**
    // （同 cross_alias_dispatch——9.1 统一别名名，原 rtcl 一律目标名）。
    // 带前缀实参：名字后不带参数表（should be "b5"）。
    use super::interp_cmd::{alias_target_head_is_proc, rename_wrong_args};
    let name_only = !info.prefix_args.is_empty();
    let target_is_proc = alias_target_head_is_proc(interp, &info.target);
    // alias hop 加入 ensemble rewrite（tclInterp.c AliasCmd 的
    // TclInitRewriteEnsemble(interp, 1, prefc, objv) 同构，oo-6.16 的
    // forward→alias→forward 链改写累计面）：removed = 1（别名调用词），
    // inserted = 1 + 前缀词数（目标命令词 + prefix_args）；嵌套累计律与
    // forward 同源（numIns < numRemoved 补差换新，否则加差）。
    let saved_rw = interp.ens_rewrite.take();
    let ins_new = 1 + info.prefix_args.len();
    interp.ens_rewrite = Some(match &saved_rw {
        None => crate::error::EnsRewrite {
            source: vec![name.to_string()],
            removed: 1,
            inserted: ins_new,
            arg_positions: Vec::new(),
        },
        Some(rw) => {
            let mut n = rw.clone();
            if n.inserted < 1 {
                n.removed += 1 - n.inserted;
                n.inserted = ins_new;
            } else {
                n.inserted += ins_new - 1;
            }
            n
        }
    });
    // tclsh 别名目标词在**全局**命名空间查找（`namespace eval a` 内调用
    // `y -> x` 仍解析 ::x，trace-21.11），但目标命令**执行期**保留调用方
    // 的 current_namespace / 变量语境（`namespace eval ns { set x 7;
    // interp alias {} g {} set; g x }` 必须读 ns::x；别名内建目标变量
    // 解析、别名→命令变量名传参等均依赖）。cmd_lookup_ns 正是「查找用
    // 覆盖 ns、执行回调用方 ns」的既有机制。
    let saved_in = interp.cmd_lookup_in.take();
    let saved_lookup_ns = interp.cmd_lookup_ns.take();
    interp.cmd_lookup_ns = Some(interp.ns_root);
    let r = interp.dispatch_values(&full_args);
    interp.cmd_lookup_in = saved_in;
    interp.cmd_lookup_ns = saved_lookup_ns;
    let is_root_rw = saved_rw.is_none();
    interp.ens_rewrite = saved_rw;
    if !is_root_rw {
        return r;
    }
    match r {
        Err(e) => {
            // 先把未渲染的 WrongNumArgs 补齐 registry usage 并冻成平面串
            // （防外层 fill_wrong_args 用别名名覆写已判放弃改写的目标词，
            // 如 `alias mya1 split x; mya1 y z` → 保持 `split ...`）。
            let frozen = match e {
                Error::WrongNumArgs {
                    command,
                    expected,
                    actual: _,
                    usage,
                } => {
                    let usage = usage.or_else(|| {
                        interp
                            .command_meta
                            .get(command.as_str())
                            .and_then(|m| (!m.usage.is_empty()).then(|| m.usage.into()))
                    });
                    Error::wrong_args_plain(&command, expected, &usage)
                }
                other => other,
            };
            let msg = frozen.message_text();
            if let Some(rest) = msg.strip_prefix("wrong # args: should be \"") {
                let target_bare = info.target.trim_start_matches("::");
                let first_word = rest
                    .split([' ', '"'])
                    .next()
                    .unwrap_or("")
                    .trim_start_matches("::");
                if !name_only {
                    if first_word == target_bare {
                        return Err(rename_wrong_args(&frozen, name, false));
                    }
                } else if target_is_proc && first_word == target_bare {
                    return Err(rename_wrong_args(&frozen, name, true));
                } else if !target_is_proc {
                    // 多词内建目标（`alias a {} chan read`）：双子句形
                    //（`" or "`）每子句独立剥目标词前缀换别名调用词
                    //（9.1 alias TclInitRewriteEnsemble 累计——两子句头
                    // 同源；al-read 钉形）。未命中的子句原样保留。
                    let mut pref = info.target.clone();
                    for a in &info.prefix_args {
                        pref.push(' ');
                        pref.push_str(a);
                    }
                    let pref_bare = pref.trim_start_matches("::").to_string();
                    let qname = crate::value::tcl_quote(name);
                    let clauses: Vec<&str> = rest.split("\" or \"").collect();
                    let mut changed = false;
                    let mut out = String::with_capacity(rest.len() + qname.len());
                    for (i, clause) in clauses.iter().enumerate() {
                        if i > 0 {
                            out.push_str("\" or \"");
                        }
                        let bare = clause.trim_start_matches("::");
                        match bare.strip_prefix(pref_bare.as_str()) {
                            Some(after) if after.starts_with(' ') || after.starts_with('"') => {
                                out.push_str(&qname);
                                out.push_str(after);
                                changed = true;
                            }
                            _ => out.push_str(clause),
                        }
                    }
                    if changed {
                        return Err(Error::WrongArgsMsg(format!(
                            "wrong # args: should be \"{out}"
                        )));
                    }
                }
            }
            Err(frozen)
        }
        ok => ok,
    }
}

// ---------- local ----------

/// local cmd ?args?
/// Marks a command (usually a proc created by lambda/curry) for deletion when
/// the current call frame exits.
pub fn cmd_local(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(crate::interp::usage::wrong_args("local", 2, args.len()));
    }

    // First, evaluate the command (which typically creates the proc)
    let result = {
        let cmd_args: Vec<Value> = args[1..].to_vec();
        let cmd_name = cmd_args[0].as_str();

        if let Some(proc_def) = interp.cmd.proc_get(cmd_name).cloned() {
            interp.call_proc(&proc_def, &cmd_args, cmd_name, None)?
        } else if let Some(f) = interp.cmd.builtin_get(cmd_name) {
            f(interp, &cmd_args)?
        } else {
            return Err(Error::invalid_command(cmd_name));
        }
    };

    // Mark the resulting proc name for cleanup on frame exit
    let proc_name = result.as_str().to_string();
    if !proc_name.is_empty() {
        if let Some(frame) = interp.frames.last_mut() {
            frame.local_procs.push(proc_name);
        }
    }

    Ok(result)
}

// ---------- upcall ----------

/// upcall cmd ?args?
/// Calls the previous definition of a command that was overridden with `local`.
pub fn cmd_upcall(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(crate::interp::usage::wrong_args("upcall", 2, args.len()));
    }
    let name = args[1].as_str();

    // Look for the saved upcall target
    let saved = interp.saved_commands.get(name).cloned();
    match saved {
        Some(SavedCommand::Proc(proc_def)) => interp.call_proc(&proc_def, args, name, None),
        Some(SavedCommand::Builtin(f)) => f(interp, args),
        None => Err(Error::runtime(
            format!("no previous command definition for \"{}\"", name),
            ErrorCode::NotFound,
        )),
    }
}

// ---------- unknown handler ----------

/// unknown args... (the handler proc; this registers the mechanism)
/// This isn't a standalone command — it modifies eval_command dispatch.
/// The actual "unknown" proc is user-defined in Tcl.
/// We provide a default stub that errors.
pub fn cmd_unknown(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Default unknown handler: just error
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "unknown",
            2,
            args.len(),
            crate::interp::registry::usage("unknown"),
        ));
    }
    Err(Error::invalid_command(args[1].as_str()))
}

// ---------- defer ----------

/// defer script
/// Register a script to be executed when the current proc exits.
pub fn cmd_defer(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("defer", 2, args.len()));
    }
    let script = args[1].as_str().to_string();
    if let Some(frame) = interp.frames.last_mut() {
        frame.deferred_scripts.push(script);
    }
    Ok(Value::empty())
}

// ---------- ref / getref / setref / finalize ----------

/// ref value ?tag? ?finalizer?
/// Creates a reference (opaque handle) to a value.
pub fn cmd_ref(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        return Err(crate::interp::usage::wrong_args("ref", 2, args.len()));
    }
    let value = args[1].clone();
    let tag = if args.len() > 2 {
        args[2].as_str().to_string()
    } else {
        String::new()
    };
    let finalizer = if args.len() > 3 {
        Some(args[3].as_str().to_string())
    } else {
        None
    };

    let id = interp.next_ref_id;
    interp.next_ref_id += 1;

    let handle = format!("<reference.{}.{:08x}>", tag, id);
    interp.references.insert(
        handle.clone(),
        RefInfo {
            value,
            tag,
            finalizer,
        },
    );
    Ok(Value::from_str(&handle))
}

/// getref reference
pub fn cmd_getref(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("getref", 2, args.len()));
    }
    let handle = args[1].as_str();
    let info = interp.references.get(handle).ok_or_else(|| {
        Error::runtime(
            format!("invalid reference \"{}\"", handle),
            ErrorCode::NotFound,
        )
    })?;
    Ok(info.value.clone())
}

/// setref reference value
pub fn cmd_setref(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(crate::interp::usage::wrong_args("setref", 3, args.len()));
    }
    let handle = args[1].as_str().to_string();
    let new_value = args[2].clone();
    let info = interp.references.get_mut(&handle).ok_or_else(|| {
        Error::runtime(
            format!("invalid reference \"{}\"", handle),
            ErrorCode::NotFound,
        )
    })?;
    let old_value = std::mem::replace(&mut info.value, new_value);
    Ok(old_value)
}

/// collect — run finalizers on unreferenced values.
///
/// Mark-and-sweep over the reference table: every value reachable from
/// the interpreter state (globals, live frames, proc statics, `result`)
/// is scanned for exact reference-handle strings; a referenced entry is
/// kept only when its handle appears that way, either in a root value or
/// in the value of another reachable entry.  Entries left unreachable
/// have their finalizer evaluated (errors ignored, like trace
/// callbacks), then are removed.  Returns the number of collected refs.
pub fn cmd_collect(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(Error::wrong_args("collect", 1, args.len()));
    }

    // Snapshot the roots first: the mark phase only needs clones, and
    // finalizers below must run without any borrow of the tables held.
    let mut work: Vec<Value> = Vec::new();
    // D1 步骤 1/3：根快照读经 arena（values 枚举——顺序不承载语义）；
    // 数组元素的值驻宿主 Var 的子表——元素值一并入根域（引用句柄可
    // 藏在元素值里）。
    for value in interp.var_arena.root().values() {
        work.push(value.value.clone());
        if let Some(sub) = value.elements() {
            for ev in sub.values().filter(|v| v.has_value()) {
                work.push(ev.value.clone());
            }
        }
    }
    for frame in &interp.frames {
        // D1 步骤 2/3：帧名键面根快照走 vt（values 枚举——顺序不承载
        // 语义；has_value 过滤与旧平表同域——旧 locals 无占位条目）；
        // 帧数组元素的值经子表一并入根域。
        for value in frame.vt.values().filter(|v| v.has_value()) {
            work.push(value.value.clone());
            if let Some(sub) = value.elements() {
                for ev in sub.values().filter(|v| v.has_value()) {
                    work.push(ev.value.clone());
                }
            }
        }
        for value in &frame.slots {
            if !value.is_unset() {
                work.push(value.clone());
            }
        }
    }
    for def in interp.cmd.proc_values() {
        for value in def.statics.values() {
            work.push(value.clone());
        }
    }
    work.push(interp.result.clone());

    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let handles: HashSet<String> = interp.references.keys().cloned().collect();
    // perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
    let mut reachable: HashSet<String> = HashSet::default();
    let mut found: Vec<String> = Vec::new();
    while let Some(value) = work.pop() {
        found.clear();
        scan_for_handles(&value, &handles, &mut found);
        for handle in found.drain(..) {
            // Each entry is scanned at most once; unreachable entries are
            // never scanned, so a handle inside one cannot keep it alive.
            if !reachable.insert(handle.clone()) {
                continue;
            }
            if let Some(info) = interp.references.get(&handle) {
                work.push(info.value.clone());
            }
        }
    }

    let mut dead: Vec<String> = interp
        .references
        .keys()
        .filter(|handle| !reachable.contains(handle.as_str()))
        .cloned()
        .collect();
    // Stable finalizer order (handle ids are zero-padded hex).
    dead.sort();

    let mut collected = 0;
    for handle in dead {
        // Take the finalizer before running it: a re-entrant `collect`
        // then cannot fire the same finalizer twice.
        let finalizer = interp
            .references
            .get_mut(&handle)
            .and_then(|info| info.finalizer.take());
        if let Some(script) = finalizer {
            let _ = interp.eval_isolated(&script);
        }
        if interp.references.remove(&handle).is_some() {
            collected += 1;
        }
    }

    Ok(Value::from_int(collected))
}

/// Record every known reference handle that `value` holds.
///
/// Matching is on the value's own string, never on a substring of the
/// rendered text: a handle only counts when a whole Value (or a dict key)
/// is exactly that string.  Typed lists and dicts are walked through
/// their cached elements so nesting does not hide a handle.
// perf-lint:expect(PERF006, reason = "cold administrative state — lookup once per command invocation; dispatch hot path is SymId-keyed (cmd_cache) since 阶段 3a")
fn scan_for_handles(value: &Value, handles: &HashSet<String>, found: &mut Vec<String>) {
    if value.is_unset() {
        return;
    }
    if let Some(map) = value.as_dict_ref() {
        for (key, entry) in map.iter() {
            if handles.contains(key.as_str()) {
                found.push(key.clone());
            }
            scan_for_handles(entry, handles, found);
        }
        return;
    }
    if let Some(items) = value.as_list_ref() {
        for item in items {
            scan_for_handles(item, handles, found);
        }
        return;
    }
    let s = value.as_str();
    if handles.contains(s) {
        found.push(s.to_string());
    }
}

/// finalize reference ?destructor?
pub fn cmd_finalize(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(crate::interp::usage::wrong_args("finalize", 2, args.len()));
    }
    let handle = args[1].as_str().to_string();
    let info = interp.references.get_mut(&handle).ok_or_else(|| {
        Error::runtime(
            format!("invalid reference \"{}\"", handle),
            ErrorCode::NotFound,
        )
    })?;
    if args.len() == 3 {
        // Set new finalizer
        info.finalizer = Some(args[2].as_str().to_string());
        Ok(Value::empty())
    } else {
        // Return current finalizer
        Ok(Value::from_str(info.finalizer.as_deref().unwrap_or("")))
    }
}

// ---------- stacktrace ----------

/// stacktrace — return the current call stack as a list.
/// Each entry is {proc file line}.
pub fn cmd_stacktrace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        return Err(Error::wrong_args("stacktrace", 1, args.len()));
    }
    // Build a list of stack entries
    let depth = interp.frames.len();
    let mut entries = Vec::new();
    for i in (0..depth).rev() {
        // perf-lint:expect(PERF012, reason = "introspection report builder (info command, once per invocation)")
        let frame_info = format!("frame{}", i);
        entries.push(Value::from_str(&frame_info));
        entries.push(Value::from_str("")); // file (not tracked yet)
        entries.push(Value::from_int(0)); // line (not tracked yet)
    }
    Ok(Value::from_list(&entries))
}

// ---------- pack / unpack ----------

/// pack varName value type bitwidth ?bitoffset?
pub fn cmd_pack(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 5 || args.len() > 6 {
        return Err(Error::wrong_args_with_usage(
            "pack",
            5,
            args.len(),
            "varName value type bitwidth ?bitoffset?",
        ));
    }
    let var_name = args[1].as_str();
    let value = args[2].as_int().ok_or_else(|| {
        Error::runtime(
            format!("expected integer but got \"{}\"", args[2].as_str()),
            ErrorCode::Generic,
        )
    })?;
    let type_name = args[3].as_str();
    let bad_int = |v: &Value| {
        Error::runtime(
            format!("expected integer but got \"{}\"", v.as_str()),
            ErrorCode::Generic,
        )
    };
    let bit_width = args[4].as_int().ok_or_else(|| bad_int(&args[4]))?;
    let bit_offset = match args.len() {
        6 => args[5].as_int().ok_or_else(|| bad_int(&args[5]))?,
        _ => 0,
    };
    // Widths and offsets are validated before they reach a size: the
    // unchecked `as usize` turned `pack v 1 le 0 -1` into a 2^61-byte
    // resize (an aborting allocation).
    if !(1..=64).contains(&bit_width) {
        return Err(Error::runtime(
            format!("bad bitwidth \"{}\": must be 1..64", args[4].as_str()),
            ErrorCode::Generic,
        ));
    }
    if bit_offset < 0 {
        return Err(Error::runtime(
            format!("bad bitoffset \"{}\": must be >= 0", args[5].as_str()),
            ErrorCode::Generic,
        ));
    }
    let (bit_width, bit_offset) = (bit_width as usize, bit_offset as usize);

    // Get existing binary data or create empty
    let existing = match interp.get_var(var_name) {
        Ok(v) => v.as_str().as_bytes().to_vec(),
        Err(_) => Vec::new(),
    };

    let total_bytes = bit_offset
        .checked_add(bit_width)
        .map(|bits| bits.div_ceil(8))
        .filter(|&n| n <= super::list::MAX_VALUE_BYTES)
        .ok_or_else(|| {
            super::list::set_error_code(interp, ec::TCL_MEMORY);
            Error::runtime(
                "result exceeds max size for a Tcl value (2147483647 bytes)".to_string(),
                ErrorCode::Generic,
            )
        })?;
    let mut data = existing;
    if data.len() < total_bytes {
        data.try_reserve(total_bytes - data.len())
            .map_err(|_| super::list::out_of_memory(interp, total_bytes))?;
        data.resize(total_bytes, 0);
    }

    let is_big_endian = match type_name {
        "be" | "bigendian" => true,
        "le" | "littleendian" | "" => false,
        _ => {
            return Err(Error::runtime(
                format!(
                    "unknown type \"{}\": must be le, be, littleendian, or bigendian",
                    type_name
                ),
                ErrorCode::Generic,
            ));
        }
    };

    // Pack the value into the byte array
    pack_int(&mut data, value, bit_width, bit_offset, is_big_endian);

    // Store as binary string
    let result = Value::from_str(&String::from_utf8_lossy(&data));
    interp.set_var(var_name, result.clone())?;
    Ok(result)
}

/// unpack binValue type bitpos bitwidth
pub fn cmd_unpack(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 5 {
        return Err(Error::wrong_args_with_usage(
            "unpack",
            5,
            args.len(),
            "binValue type bitpos bitwidth",
        ));
    }
    let bin_data = args[1].as_str().as_bytes();
    let type_name = args[2].as_str();
    let bit_pos = args[3].as_int().ok_or_else(|| {
        Error::runtime(
            format!("expected integer but got \"{}\"", args[3].as_str()),
            ErrorCode::Generic,
        )
    })? as usize;
    let bit_width = args[4].as_int().ok_or_else(|| {
        Error::runtime(
            format!("expected integer but got \"{}\"", args[4].as_str()),
            ErrorCode::Generic,
        )
    })? as usize;

    let is_big_endian = match type_name {
        "be" | "bigendian" => true,
        "le" | "littleendian" | "" => false,
        _ => {
            return Err(Error::runtime(
                format!(
                    "unknown type \"{}\": must be le, be, littleendian, or bigendian",
                    type_name
                ),
                ErrorCode::Generic,
            ));
        }
    };

    let value = unpack_int(bin_data, bit_width, bit_pos, is_big_endian);
    Ok(Value::from_int(value))
}

/// Pack an integer value into a byte array at a bit position.
fn pack_int(data: &mut [u8], value: i64, bit_width: usize, bit_offset: usize, big_endian: bool) {
    if bit_width == 0 || bit_width > 64 {
        return;
    }
    let mask = if bit_width == 64 {
        u64::MAX
    } else {
        (1u64 << bit_width) - 1
    };
    let val = (value as u64) & mask;

    if bit_offset.is_multiple_of(8) && bit_width.is_multiple_of(8) {
        // Fast path: byte-aligned
        let byte_offset = bit_offset / 8;
        let num_bytes = bit_width / 8;
        let bytes = if big_endian {
            val.to_be_bytes()
        } else {
            val.to_le_bytes()
        };
        if big_endian {
            let start = 8 - num_bytes;
            for i in 0..num_bytes {
                if byte_offset + i < data.len() {
                    data[byte_offset + i] = bytes[start + i];
                }
            }
        } else {
            for i in 0..num_bytes {
                if byte_offset + i < data.len() {
                    data[byte_offset + i] = bytes[i];
                }
            }
        }
    } else {
        // Slow path: bit-by-bit
        for i in 0..bit_width {
            let bit_val = (val >> i) & 1;
            let target_bit = if big_endian {
                bit_offset + bit_width - 1 - i
            } else {
                bit_offset + i
            };
            let byte_idx = target_bit / 8;
            let bit_idx = target_bit % 8;
            if byte_idx < data.len() {
                if bit_val == 1 {
                    data[byte_idx] |= 1 << bit_idx;
                } else {
                    data[byte_idx] &= !(1 << bit_idx);
                }
            }
        }
    }
}

/// Unpack an integer value from a byte array at a bit position.
fn unpack_int(data: &[u8], bit_width: usize, bit_offset: usize, big_endian: bool) -> i64 {
    if bit_width == 0 || bit_width > 64 {
        return 0;
    }

    if bit_offset.is_multiple_of(8) && bit_width.is_multiple_of(8) {
        // Fast path: byte-aligned
        let byte_offset = bit_offset / 8;
        let num_bytes = bit_width / 8;
        let mut bytes = [0u8; 8];
        if big_endian {
            let start = 8 - num_bytes;
            for i in 0..num_bytes {
                if byte_offset + i < data.len() {
                    bytes[start + i] = data[byte_offset + i];
                }
            }
            i64::from_be_bytes(bytes)
        } else {
            for i in 0..num_bytes {
                if byte_offset + i < data.len() {
                    bytes[i] = data[byte_offset + i];
                }
            }
            i64::from_le_bytes(bytes)
        }
    } else {
        // Slow path: bit-by-bit
        let mut val: u64 = 0;
        for i in 0..bit_width {
            let source_bit = if big_endian {
                bit_offset + bit_width - 1 - i
            } else {
                bit_offset + i
            };
            let byte_idx = source_bit / 8;
            let bit_idx = source_bit % 8;
            if byte_idx < data.len() && (data[byte_idx] >> bit_idx) & 1 == 1 {
                val |= 1 << i;
            }
        }
        val as i64
    }
}

// ── Types needed by the interpreter ────────────────────────────────────

/// Alias definition: target command + prefix arguments.
#[derive(Debug, Clone)]
pub struct AliasInfo {
    pub target: String,
    pub prefix_args: Vec<String>,
}

/// Reference info for the ref/getref/setref system.
#[derive(Debug, Clone)]
pub struct RefInfo {
    pub value: Value,
    pub tag: String,
    pub finalizer: Option<String>,
}

/// Saved command for upcall support.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) enum SavedCommand {
    Proc(super::super::ProcDef),
    Builtin(crate::command::CommandFunc),
}

// ---------- taint / untaint ----------

/// `taint varName` — Mark a variable as tainted (untrusted input).
pub fn cmd_taint(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("taint", 2, args.len()));
    }
    let name = args[1].as_str().to_string();
    // Verify variable exists
    interp.get_var(&name)?;
    interp.tainted_vars.insert(name, true);
    Ok(Value::empty())
}

/// `untaint varName` — Clear the taint flag on a variable.
pub fn cmd_untaint(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("untaint", 2, args.len()));
    }
    let name = args[1].as_str().to_string();
    interp.tainted_vars.remove(&name);
    Ok(Value::empty())
}

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    #[cfg(feature = "ext")]
    #[test]
    fn test_exists_variable() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("set x 42").unwrap();
        assert_eq!(interp.eval("exists -var x").unwrap().as_str(), "1");
        assert_eq!(interp.eval("exists -var y").unwrap().as_str(), "0");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_exists_command() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        assert_eq!(interp.eval("exists -command set").unwrap().as_str(), "1");
        assert_eq!(interp.eval("exists -command nope").unwrap().as_str(), "0");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_exists_proc() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("proc foo {} { return 1 }").unwrap();
        assert_eq!(interp.eval("exists -proc foo").unwrap().as_str(), "1");
        assert_eq!(interp.eval("exists -proc bar").unwrap().as_str(), "0");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_exists_no_qualifier() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        assert_eq!(interp.eval("exists set").unwrap().as_str(), "1");
        assert_eq!(interp.eval("exists nope").unwrap().as_str(), "0");
    }

    #[test]
    fn test_alias_basic() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("alias mylist list").unwrap();
        let result = interp.eval("mylist a b c").unwrap();
        assert_eq!(result.as_str(), "a b c");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_alias_with_prefix() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("alias hello puts -nonewline").unwrap();
        // Just test alias exists
        assert_eq!(interp.eval("exists -alias hello").unwrap().as_str(), "1");
    }

    #[test]
    fn test_ref_getref_setref() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let handle = interp.eval("ref hello mytag").unwrap();
        let handle_str = handle.as_str().to_string();
        assert!(handle_str.starts_with("<reference.mytag."));

        let val = interp.eval(&format!("getref {}", handle_str)).unwrap();
        assert_eq!(val.as_str(), "hello");

        interp
            .eval(&format!("setref {} world", handle_str))
            .unwrap();
        let val2 = interp.eval(&format!("getref {}", handle_str)).unwrap();
        assert_eq!(val2.as_str(), "world");
    }

    #[test]
    fn test_finalize() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let handle = interp.eval("ref myval tag {puts destroyed}").unwrap();
        let h = handle.as_str().to_string();
        let fin = interp.eval(&format!("finalize {}", h)).unwrap();
        assert_eq!(fin.as_str(), "puts destroyed");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_stacktrace() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("stacktrace").unwrap();
        // At global level, stack is empty
        assert_eq!(result.as_str(), "");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_pack_unpack_le() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("pack buf 0x1234 le 16").unwrap();
        let val = interp.eval("unpack [set buf] le 0 16").unwrap();
        assert_eq!(val.as_int(), Some(0x1234));
    }

    #[test]
    fn test_collect() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let result = interp.eval("collect").unwrap();
        assert_eq!(result.as_str(), "0");
    }

    #[cfg(feature = "ext")]
    // ── taint / untaint tests ────────────────────────────────────
    #[test]
    fn test_taint_untaint() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("set x hello").unwrap();
        interp.eval("taint x").unwrap();
        assert!(interp.tainted_vars.contains_key("x"));
        interp.eval("untaint x").unwrap();
        assert!(!interp.tainted_vars.contains_key("x"));
    }

    #[test]
    fn test_taint_nonexistent_var() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        let _ = interp.eval("namespace import ::rtcl::*");
        assert!(interp.eval("taint nonexistent").is_err());
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_untaint_not_tainted() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        // untaint on a non-tainted var is a no-op, not an error
        interp.eval("untaint whatever").unwrap();
    }

    #[test]
    fn test_taint_wrong_args() {
        let mut interp = Interp::new();
        assert!(interp.eval("taint").is_err());
        assert!(interp.eval("taint a b").is_err());
        assert!(interp.eval("untaint").is_err());
        assert!(interp.eval("untaint a b").is_err());
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_debug_tainted_integration() {
        let mut interp = Interp::new();
        let _ = interp.eval("namespace import ::rtcl::*");
        interp.eval("set a 1").unwrap();
        interp.eval("set b 2").unwrap();
        interp.eval("taint a").unwrap();
        interp.eval("taint b").unwrap();
        let r = interp.eval("::rtcl::debug tainted").unwrap();
        assert_eq!(r.as_str(), "a b");
        interp.eval("untaint a").unwrap();
        let r2 = interp.eval("::rtcl::debug tainted").unwrap();
        assert_eq!(r2.as_str(), "b");
    }
}
