//! Interpreter introspection commands: exists, alias, local, upcall, unknown, ref/getref/setref/finalize, stacktrace.

use super::compat::{bail, err, wa};
use super::list::set_error_code;
use crate::error::{Error, ErrorCode, Result};
use crate::interp::{Interp, InvalidationReason};
use crate::value::Value;

use crate::interp::error_code as ec;
use crate::interp::varmap::FxHashedSet as HashSet;

use super::fpmath::row_fns;

// ---------- exists ----------

fn target_prefix(info: &AliasInfo) -> String {
    std::iter::once(info.target.as_str())
        .chain(info.prefix_args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}
fn command_known(interp: &Interp, name: &str) -> bool {
    interp.cmd.builtin_contains(name)
        || interp.cmd.object_contains(name)
        || interp.cmd.proc_contains(name)
}
fn alias_known(interp: &Interp, name: &str) -> bool {
    if interp.aliases.contains_key(name)
        || crate::interp::util::with_joined_str("::", name, |k| interp.aliases.contains_key(k))
    {
        return true;
    }
    if name.contains("::") {
        return false;
    }
    let Ok(syms) = interp.syms.try_borrow() else {
        return false;
    };
    let q = crate::interp::commands::namespace::qualify(syms.get(interp.current_namespace), name);
    drop(syms);
    interp.aliases.contains_key(&q)
}

/// exists ?-var|-proc|-command|-alias? name
pub fn cmd_exists(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(wa(
            args.len(),
            "exists",
            2,
            "?-var|-proc|-command|-alias? name",
        ));
    };
    let name = args[args.len() - 1].as_str();
    if args.len() == 2 {
        return Ok(Value::from_bool(
            command_known(interp, name) || interp.var_exists(name),
        ));
    }
    let qualifier = args[1].as_str();
    let found = match qualifier {
        "-var" | "-variable" => interp.var_exists(name),
        "-proc" => interp.cmd.proc_contains(name),
        "-command" | "-cmd" => command_known(interp, name),
        "-alias" => alias_known(interp, name),
        #[cfg(feature = "std")]
        "-channel" => interp.channels.contains(name),
        _ => {
            return Err(err!(
                "bad option \"{}\": must be -var, -proc, -command, -alias, or -channel",
                qualifier
            ))
        }
    };
    Ok(Value::from_bool(found))
}

// ---------- alias ----------

/// alias newname cmd ?arg ...?
pub fn cmd_alias(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(crate::interp::usage::wrong_args("alias", 3, args.len()));
    }
    let (new_name, target_cmd) = (args[1].as_str().to_string(), args[2].as_str().to_string());
    let prefix_args: Vec<String> = args[3..].iter().map(|a| a.as_str().to_string()).collect();
    // tclsh rejects an alias whose target chain comes back to it.
    let mut t = target_cmd.clone();
    for _ in 0..10_000 {
        if t == new_name {
            set_error_code(interp, ec::TCL_OPERATION_INTERP_ALIASLOOP);
            return Err(Error::runtime(
                format!("cannot define or rename alias \"{new_name}\": would create a loop"),
                ErrorCode::Generic,
            ));
        }
        let Some(info) = interp.aliases.get(&t) else {
            break;
        };
        t = info.target.clone();
    }
    // 19.6 token 律：在位重建先释放旧记录的 token；新记录 token = 注册名，
    // 旧记录仍持有时反复前置 `::` 直到唯一。
    interp
        .sub
        .alias_tokens
        .retain(|_, k| k.as_str() != new_name.as_str());
    let mut token = new_name.clone();
    while interp.sub.alias_tokens.contains_key(&token) {
        token = format!("::{token}");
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
    if interp
        .cmd
        .builtin_insert(new_name.clone(), alias_dispatch)
        .is_none()
    {
        interp.note_new_command(&new_name);
    }
    interp.cmd_category_insert(&new_name, crate::command::CommandCategory::Extension);
    interp.invalidate(InvalidationReason::TableMutated);
    Ok(Value::empty())
}

/// Alias dispatch function — looks up the alias definition and calls the target.
pub fn alias_dispatch(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    let name = args[0].as_str();
    // 限定源优先 cmd_lookup_in，无覆盖回落当前 ns；注册键可带/不带前导 ::。
    let ns = interp.cmd_lookup_in.unwrap_or(interp.current_namespace);
    let q = {
        let Ok(syms) = interp.syms.try_borrow() else {
            return Err(crate::error::Error::runtime(
                "interpreter symbol table busy",
                crate::error::ErrorCode::Generic,
            ));
        };
        let q = crate::interp::commands::namespace::qualify(syms.get(ns), name);
        drop(syms);
        q
    };
    let alt = q.trim_start_matches("::").to_string();
    let info = interp
        .aliases
        .get(name)
        .or_else(|| crate::interp::util::with_joined_str("::", name, |k| interp.aliases.get(k)))
        .or_else(|| interp.aliases.get(&q))
        .or_else(|| interp.aliases.get(&alt))
        .cloned()
        .ok_or_else(|| {
            Error::runtime(format!("alias \"{name}\" not found"), ErrorCode::NotFound)
        })?;
    let mut full_args = vec![Value::from_str(&info.target)];
    full_args.extend(info.prefix_args.iter().map(|a| Value::from_str(a)));
    full_args.extend_from_slice(&args[1..]);
    use super::interp_cmd::alias_target_head_is_proc;
    let name_only = !info.prefix_args.is_empty();
    let target_is_proc = alias_target_head_is_proc(interp, &info.target);
    let saved_rw = interp.ens_rewrite.take();
    let ins_new = 1 + info.prefix_args.len();
    interp.ens_rewrite = Some(merge_ens_rewrite(
        saved_rw.clone(),
        vec![Value::from_str(name)],
        1,
        ins_new,
    ));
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
    r.map_err(|e| rewrite_alias_usage(interp, e, name, &info, name_only, target_is_proc))
}

fn freeze_usage_error(interp: &Interp, e: Error) -> Error {
    let Error::WrongNumArgs {
        command,
        expected,
        usage,
        ..
    } = e
    else {
        return e;
    };
    let usage = usage.or_else(|| {
        interp
            .cmd_meta_get(command.as_str())
            .and_then(|m| (!m.usage.is_empty()).then(|| m.usage.into()))
    });
    Error::wrong_args_plain(&command, expected, &usage)
}

fn rewrite_alias_usage(
    interp: &Interp,
    e: Error,
    name: &str,
    info: &AliasInfo,
    name_only: bool,
    target_is_proc: bool,
) -> Error {
    let frozen = freeze_usage_error(interp, e);
    let msg = frozen.message_text();
    let Some(rest) = msg.strip_prefix("wrong # args: should be \"") else {
        return frozen;
    };
    let target_bare = info.target.trim_start_matches("::");
    let first_word = rest
        .split([' ', '"'])
        .next()
        .unwrap_or("")
        .trim_start_matches("::");
    let matches_target = first_word == target_bare;
    if !name_only {
        return if matches_target {
            super::interp_cmd::rename_wrong_args(&frozen, name, false)
        } else {
            frozen
        };
    }
    if target_is_proc {
        return if matches_target {
            super::interp_cmd::rename_wrong_args(&frozen, name, true)
        } else {
            frozen
        };
    }
    let pref = target_prefix(info);
    let pref_bare = pref.trim_start_matches("::");
    let qname = crate::value::tcl_quote(name);
    let mut changed = false;
    let out: String = rest
        .split("\" or \"")
        .enumerate()
        .map(|(i, clause)| {
            let mut s = if i > 0 {
                "\" or \"".to_string()
            } else {
                String::new()
            };
            let bare = clause.trim_start_matches("::");
            match bare.strip_prefix(pref_bare) {
                Some(after) if after.starts_with(' ') || after.starts_with('"') => {
                    s.push_str(&qname);
                    s.push_str(after);
                    changed = true;
                }
                _ => s.push_str(clause),
            }
            s
        })
        .collect();
    if changed {
        Error::WrongArgsMsg(format!("wrong # args: should be \"{out}"))
    } else {
        frozen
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
    let cmd_args = &args[1..];
    let cmd_name = cmd_args[0].as_str();
    let result = if let Some(proc_def) = interp.cmd.proc_get(cmd_name).cloned() {
        interp.call_proc(&proc_def, cmd_args, cmd_name, None)?
    } else if let Some(f) = interp.cmd.builtin_get(cmd_name) {
        f(interp, cmd_args)?
    } else {
        return Err(Error::invalid_command(cmd_name));
    };
    let proc_name = result.as_str().to_string();
    if !proc_name.is_empty() {
        interp.frame_mark_local_proc(proc_name);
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
        None => Err(err!(
            NotFound,
            "no previous command definition for \"{}\"",
            name
        )),
    }
}

// ---------- unknown handler ----------

// unknown args... (the handler proc; this registers the mechanism).
pub fn cmd_unknown(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        Err(wa(
            args.len(),
            "unknown",
            2,
            crate::interp::registry::usage("unknown"),
        ))
    } else {
        Err(Error::invalid_command(args[1].as_str()))
    }
}

// ---------- defer ----------

// defer script
// Register a script to be executed when the current proc exits.
pub fn cmd_defer(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        Err(crate::interp::usage::wrong_args("defer", 2, args.len()))
    } else {
        interp.frame_push_deferred(args[1].as_str().to_string());
        Ok(Value::empty())
    }
}

// ---------- ref / getref / setref / finalize ----------

/// ref value ?tag? ?finalizer?
/// Creates a reference (opaque handle) to a value.
pub fn cmd_ref(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 4 {
        return Err(crate::interp::usage::wrong_args("ref", 2, args.len()));
    }
    let (value, tag) = (
        args[1].clone(),
        args.get(2)
            .map_or_else(String::new, |v| v.as_str().to_string()),
    );
    let finalizer = args.get(3).map(|v| v.as_str().to_string());
    let id = interp.next_ref_id;
    interp.next_ref_id += 1;
    let handle = format!("<reference.{tag}.{id:08x}>");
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

// getref reference
pub fn cmd_getref(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        Err(crate::interp::usage::wrong_args("getref", 2, args.len()))
    } else {
        let handle = args[1].as_str();
        Ok(interp
            .references
            .get(handle)
            .ok_or_else(|| invalid_ref(handle))?
            .value
            .clone())
    }
}

/// setref reference value
pub fn cmd_setref(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 3 {
        return Err(crate::interp::usage::wrong_args("setref", 3, args.len()));
    }
    let handle = args[1].as_str().to_string();
    let info = interp
        .references
        .get_mut(&handle)
        .ok_or_else(|| invalid_ref(&handle))?;
    Ok(std::mem::replace(&mut info.value, args[2].clone()))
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
        push_elems(&mut work, value.elements());
    }
    for frame in &interp.frames {
        for value in frame.vt.values().filter(|v| v.has_value()) {
            work.push(value.value.clone());
            push_elems(&mut work, value.elements());
        }
        work.extend(frame.slots.iter().filter(|v| !v.is_unset()).cloned());
    }
    work.extend(
        interp
            .cmd
            .proc_values()
            .flat_map(|def| def.statics.values().cloned()),
    );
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
            if reachable.insert(handle.clone()) {
                if let Some(info) = interp.references.get(&handle) {
                    work.push(info.value.clone());
                }
            }
        }
    }

    let mut dead: Vec<String> = interp
        .references
        .keys()
        .filter(|handle| !reachable.contains(handle.as_str()))
        .cloned()
        .collect();
    dead.sort();
    let mut collected: i64 = 0;
    for handle in dead {
        let finalizer = interp
            .references
            .get_mut(&handle)
            .and_then(|info| info.finalizer.take());
        if let Some(script) = finalizer {
            let _ = interp.eval_isolated(&script);
        }
        collected += interp.references.remove(&handle).is_some() as i64;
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
    } else if let Some(items) = value.as_list_ref() {
        items
            .iter()
            .for_each(|item| scan_for_handles(item, handles, found));
    } else if handles.contains(value.as_str()) {
        found.push(value.as_str().to_string());
    }
}

/// finalize reference ?destructor?
pub fn cmd_finalize(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(crate::interp::usage::wrong_args("finalize", 2, args.len()));
    }
    let handle = args[1].as_str().to_string();
    let info = interp
        .references
        .get_mut(&handle)
        .ok_or_else(|| invalid_ref(&handle))?;
    Ok(if args.len() == 3 {
        info.finalizer = Some(args[2].as_str().to_string());
        Value::empty()
    } else {
        Value::from_str(info.finalizer.as_deref().unwrap_or(""))
    })
}

// ---------- stacktrace ----------

// stacktrace — return the current call stack as a list.
// Each entry is {proc file line}.
pub fn cmd_stacktrace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 1 {
        Err(Error::wrong_args("stacktrace", 1, args.len()))
    } else {
        let frames = interp.frame_descriptors();
        Ok(Value::from_list(
            &frames
                .iter()
                .rev()
                .flat_map(|d| {
                    [
                        Value::from_str(&format!("frame{}", d.index)),
                        Value::from_str(""),
                        Value::from_int(0),
                    ]
                })
                .collect::<Vec<_>>(),
        ))
    }
}

// tclsh's invalid-reference error (`TCL LOOKUP`/NotFound).
// `expected integer but got "…"` for pack/unpack arguments.
// `le`/`be` (and long spellings, empty = le) → big-endian flag.
fn invalid_ref(handle: &str) -> Error {
    Error::runtime(
        format!("invalid reference \"{}\"", handle),
        ErrorCode::NotFound,
    )
}
fn int_arg(v: &Value) -> Result<i64> {
    v.as_int().ok_or_else(|| {
        Error::runtime(
            format!("expected integer but got \"{}\"", v.as_str()),
            ErrorCode::Generic,
        )
    })
}
fn endian_arg(type_name: &str) -> Result<bool> {
    match type_name {
        "be" | "bigendian" => Ok(true),
        "le" | "littleendian" | "" => Ok(false),
        _ => Err(err!(
            "unknown type \"{}\": must be le, be, littleendian, or bigendian",
            type_name
        )),
    }
}
fn push_elems(work: &mut Vec<Value>, elems: Option<&crate::interp::vararena::VarTable>) {
    work.extend(
        elems
            .into_iter()
            .flat_map(|sub| sub.values())
            .filter(|v| v.has_value())
            .map(|v| v.value.clone()),
    )
}

pub fn merge_ens_rewrite(
    prev: Option<crate::error::EnsRewrite>,
    source: Vec<Value>,
    removed: usize,
    inserted: usize,
) -> crate::error::EnsRewrite {
    match prev {
        None => crate::error::EnsRewrite {
            source,
            removed,
            inserted,
            arg_positions: Vec::new(),
        },
        Some(rw) => crate::error::EnsRewrite {
            removed: if rw.inserted < removed {
                rw.removed + removed - rw.inserted
            } else {
                rw.removed
            },
            inserted: if rw.inserted < removed {
                inserted
            } else {
                rw.inserted + inserted - removed
            },
            ..rw
        },
    }
}

// ---------- pack / unpack ----------

/// pack varName value type bitwidth ?bitoffset?
pub fn cmd_pack(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 5 || args.len() > 6 {
        return Err(wa(
            args.len(),
            "pack",
            5,
            "varName value type bitwidth ?bitoffset?",
        ));
    };
    let (var_name, type_name) = (args[1].as_str(), args[3].as_str());
    let value = int_arg(&args[2])?;
    let bit_width = int_arg(&args[4])?;
    let bit_offset = args.get(5).map_or(Ok(0), int_arg)?;
    // Widths and offsets are validated before they reach a size: the
    // unchecked `as usize` turned `pack v 1 le 0 -1` into a 2^61-byte
    // resize (an aborting allocation).
    if !(1..=64).contains(&bit_width) {
        bail!("bad bitwidth \"{}\": must be 1..64", args[4].as_str());
    }
    if bit_offset < 0 {
        bail!("bad bitoffset \"{}\": must be >= 0", args[5].as_str());
    }
    let (bit_width, bit_offset) = (bit_width as usize, bit_offset as usize);
    let mut data = match interp.get_var(var_name) {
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
    if data.len() < total_bytes {
        data.try_reserve(total_bytes - data.len())
            .map_err(|_| super::list::out_of_memory(interp, total_bytes))?;
        data.resize(total_bytes, 0);
    }
    pack_int(
        &mut data,
        value,
        bit_width,
        bit_offset,
        endian_arg(type_name)?,
    );
    let result = Value::from_str(&String::from_utf8_lossy(&data));
    interp.set_var(var_name, result.clone())?;
    Ok(result)
}

// unpack binValue type bitpos bitwidth
pub fn cmd_unpack(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 5 {
        Err(wa(args.len(), "unpack", 5, "binValue type bitpos bitwidth"))
    } else {
        let (bin_data, type_name) = (args[1].as_str().as_bytes(), args[2].as_str());
        let (bit_pos, bit_width) = (int_arg(&args[3])? as usize, int_arg(&args[4])? as usize);
        Ok(Value::from_int(unpack_int(
            bin_data,
            bit_width,
            bit_pos,
            endian_arg(type_name)?,
        )))
    }
}

fn bit_index(base: usize, width: usize, i: usize, big_endian: bool) -> usize {
    if big_endian {
        base + width - 1 - i
    } else {
        base + i
    }
}

/// Pack an integer value into a byte array at a bit position.
fn pack_int(data: &mut [u8], value: i64, bit_width: usize, bit_offset: usize, big_endian: bool) {
    if bit_width == 0 || bit_width > 64 {
        return;
    }
    let val = (value as u64)
        & if bit_width == 64 {
            u64::MAX
        } else {
            (1u64 << bit_width) - 1
        };
    if bit_offset.is_multiple_of(8) && bit_width.is_multiple_of(8) {
        let (byte_offset, num_bytes) = (bit_offset / 8, bit_width / 8);
        if byte_offset + num_bytes > data.len() {
            return;
        }
        let bytes = if big_endian {
            val.to_be_bytes()
        } else {
            val.to_le_bytes()
        };
        let start = if big_endian { 8 - num_bytes } else { 0 };
        data[byte_offset..byte_offset + num_bytes]
            .copy_from_slice(&bytes[start..start + num_bytes]);
        return;
    }
    for i in 0..bit_width {
        let target_bit = bit_index(bit_offset, bit_width, i, big_endian);
        if let Some(byte) = data.get_mut(target_bit / 8) {
            let mask = 1u8 << (target_bit % 8);
            *byte = (*byte & !mask) | ((((val >> i) as u8) & 1) * mask);
        }
    }
}

fn unpack_int(data: &[u8], bit_width: usize, bit_offset: usize, big_endian: bool) -> i64 {
    if bit_width == 0 || bit_width > 64 {
        return 0;
    }
    if bit_offset.is_multiple_of(8) && bit_width.is_multiple_of(8) {
        let (byte_offset, num_bytes) = (bit_offset / 8, bit_width / 8);
        let mut bytes = [0u8; 8];
        let start = if big_endian { 8 - num_bytes } else { 0 };
        let avail = data.len().saturating_sub(byte_offset).min(num_bytes);
        bytes[start..start + avail].copy_from_slice(&data[byte_offset..byte_offset + avail]);
        return if big_endian {
            i64::from_be_bytes(bytes)
        } else {
            i64::from_le_bytes(bytes)
        };
    }
    let mut val: u64 = 0;
    for i in 0..bit_width {
        let source_bit = bit_index(bit_offset, bit_width, i, big_endian);
        let byte_idx = source_bit / 8;
        if byte_idx < data.len() && (data[byte_idx] >> (source_bit % 8)) & 1 == 1 {
            val |= 1 << i;
        }
    }
    val as i64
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
pub enum SavedCommand {
    Proc(super::super::ProcDef),
    Builtin(crate::command::CommandFunc),
}

// ---------- taint / untaint ----------

/// `taint varName` — Mark a variable as tainted (untrusted input).
pub fn cmd_taint(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("taint", 2, args.len()));
    }
    interp.get_var(args[1].as_str())?;
    interp
        .tainted_vars
        .insert(args[1].as_str().to_string(), true);
    Ok(Value::empty())
}

/// `untaint varName` — Clear the taint flag on a variable.
pub fn cmd_untaint(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() != 2 {
        return Err(crate::interp::usage::wrong_args("untaint", 2, args.len()));
    }
    interp.tainted_vars.remove(args[1].as_str());
    Ok(Value::empty())
}

#[cfg(test)]
mod tests {
    use crate::interp::commands::compat::{case_tests, cases};
    const CASES: &str = include_str!("data/introspect_cases.txt");
    case_tests!(CASES,
        #[cfg(feature = "ext")] test_exists_variable => "test_exists_variable",
        #[cfg(feature = "ext")] test_exists_command => "test_exists_command",
        #[cfg(feature = "ext")] test_exists_proc => "test_exists_proc",
        #[cfg(feature = "ext")] test_exists_no_qualifier => "test_exists_no_qualifier",
        test_alias_basic => "test_alias_basic",
        #[cfg(feature = "ext")] test_alias_with_prefix => "test_alias_with_prefix",
        #[cfg(feature = "ext")] test_stacktrace => "test_stacktrace",
        #[cfg(feature = "ext")] test_pack_unpack_le => "test_pack_unpack_le", test_collect => "test_collect",
        test_taint_nonexistent_var => "test_taint_nonexistent_var",
        #[cfg(feature = "ext")] test_untaint_not_tainted => "test_untaint_not_tainted",
        test_taint_wrong_args => "test_taint_wrong_args",
        #[cfg(feature = "ext")] test_debug_tainted_integration => "test_debug_tainted_integration",
        test_ref_getref_setref => "test_ref_getref_setref", test_finalize => "test_finalize",
    );

    #[test]
    fn test_taint_untaint() {
        let mut i = cases::ext();
        i.eval("set x hello; taint x").unwrap();
        assert!(i.tainted_vars.contains_key("x"));
        i.eval("untaint x").unwrap();
        assert!(!i.tainted_vars.contains_key("x"));
    }
}
