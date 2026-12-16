//! Dict commands: dict create/get/set/exists/unset/keys/values/size/for/merge/replace etc.
//!
//! Performance notes:
//! - Read-only operations (get, exists, keys, values, size, info, getwithdefault)
//!   use `borrow_dict()` which returns `Cow<DictMap>` — zero-copy when the value
//!   already has a Dict internal rep.
//! - Mutating operations (set, unset, append, incr, lappend) clone on demand.
//! - `dict create` supports `-ordered` (default) and `-unordered` flags.

use std::borrow::Cow;

use smallvec::SmallVec;

use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::interp::{glob_match, Interp};
use crate::value::{DictMap, Value};
use core::fmt::Write as _;

/// Parse a value as a dict, returning an owned DictMap (for mutation).
/// Apply `dict with` write-back updates at the end of a (possibly nested)
/// key path: descend `path` through nested dicts, then set each mapped key
/// to the variable's present value (or remove keys whose variable was
/// unset).
fn dict_with_writeback(
    interp: &Interp,
    val: &Value,
    path: &[&str],
    mapped: &DictMap,
) -> Result<Value> {
    let mut entries = parse_dict_raw(val).map_err(|e| super::list::tcl_err(e.msg))?;
    if path.is_empty() {
        for k in mapped.keys() {
            match interp.get_var(k) {
                Ok(v) => {
                    entries.insert(k.clone(), v.clone());
                }
                Err(_) => {
                    entries.shift_remove(k);
                }
            }
        }
    } else {
        // If the body replaced the outer dictionary and removed the key
        // path, tclsh leaves the variable's current value untouched
        // instead of recreating the missing path.
        let Some(child) = entries.get(path[0]).cloned() else {
            return Ok(Value::from_dict_cached(entries));
        };
        let new_child = dict_with_writeback(interp, &child, &path[1..], mapped)?;
        entries.insert(path[0].to_string(), new_child);
    }
    Ok(Value::from_dict_cached(entries))
}

/// A failed dict parse: Tcl's message plus the `::errorCode` tail that
/// tclDictObj.c raises with it.
struct DictParseFail {
    msg: String,
    code: &'static str,
}

/// Parse without touching the interp: used by nested re-parses whose
/// error paths only need the message.
fn parse_dict_raw(val: &Value) -> std::result::Result<DictMap, DictParseFail> {
    match val.as_dict() {
        Some(m) => Ok(m),
        None => {
            // Strict re-parse so malformed strings report the dict-specific
            // texts ("dict element in braces followed by ...") and
            // DICTIONARY errorCodes instead of the list ones.
            let list = crate::value::parse_dict_full(&val.to_str()).map_err(|e| DictParseFail {
                msg: e.message,
                code: e.code,
            })?;
            if list.len() % 2 != 0 {
                return Err(DictParseFail {
                    msg: "missing value to go with key".to_string(),
                    code: "TCL VALUE DICTIONARY",
                });
            }
            let mut map = DictMap::ordered_with_capacity(list.len() / 2);
            for c in list.chunks(2) {
                map.insert(c[0].as_str().to_string(), c[1].clone());
            }
            Ok(map)
        }
    }
}

/// Parse a value as a dict, mirroring Tcl's `::errorCode` on failure
/// (raise-time global plus the `-errorcode` carried in the error itself
/// so `catch ... -> opt` reports it, as `error msg info code` does).
pub(crate) fn parse_dict(interp: &mut Interp, val: &Value) -> Result<DictMap> {
    parse_dict_raw(val).map_err(|e| {
        super::list::set_error_code(interp, e.code);
        Error::ControlFlow {
            kind: crate::error::ControlFlow::Error,
            value: Some(Value::from_str(&e.msg)),
            level: 1,
            ret_code: 0,
            error_info: None,
            error_code: Some(e.code.to_string().into()),
        }
    })
}

/// Borrow a value as a dict without cloning when possible.
/// Returns `Cow::Borrowed` for zero-copy access to cached dicts.
fn borrow_dict<'a>(interp: &mut Interp, val: &'a Value) -> Result<Cow<'a, DictMap>> {
    match val.as_dict_cow() {
        Some(cow) => Ok(cow),
        None => Ok(std::borrow::Cow::Owned(parse_dict(interp, val)?)),
    }
}

pub fn cmd_dict(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "dict",
            2,
            args.len(),
            crate::interp::registry::usage("dict"),
        ));
    }

    // 子命令解析：全名 → 唯一前缀缩写（dict-deep 探针：`dict cr a 1`
    // → create）；歧义/无匹配 → tclsh 同文错误。ensemble proc 回落
    // （`dict <name>` proc）仅对未解析名保留原行为。
    /// tclsh 9.1.0's `dict` subcommand list (`getdef`/`getwithdefault`
    /// are the TIP 342 additions).
    const DICT_SUBCMDS: &[&str] = &[
        "append",
        "create",
        "exists",
        "filter",
        "for",
        "get",
        "getdef",
        "getwithdefault",
        "incr",
        "info",
        "keys",
        "lappend",
        "map",
        "merge",
        "remove",
        "replace",
        "set",
        "size",
        "unset",
        "update",
        "values",
        "with",
    ];
    let raw = args[1].as_str();
    // Tcl_GetIndexFromObj: an EXACT match wins over prefix ambiguity
    // (`dict get` stays exact even with getdef/getwithdefault in the
    // table — 9.1 pinned).  Borrow the table entry instead of building a
    // per-call match vector/String — this runs on every `dict` command.
    let (lookup, ambiguous) = if DICT_SUBCMDS.contains(&raw) {
        (Some(raw), false)
    } else {
        let mut hit = None;
        let mut ambiguous = false;
        for &cand in DICT_SUBCMDS {
            if cand.starts_with(raw) {
                if hit.is_some() {
                    hit = None;
                    ambiguous = true;
                    break;
                }
                hit = Some(cand);
            }
        }
        (hit, ambiguous)
    };
    // D1 主体（2026-12-06）：形态感知 wrong-args——拆分形头 = 调用
    // 名（ns_split_head，dict_ensemble! 宏设）+ usage 体（无子命令
    // 段，oracle 钉形）；顶层形头 = 「dict <sub>」+ 体。
    fn dict_wrong_usage(
        interp: &Interp,
        sub: &str,
        min: usize,
        actual: usize,
        body: &str,
    ) -> Error {
        match &interp.ns_split_head {
            Some(head) => {
                Error::wrong_args_msg(format!("wrong # args: should be \"{head} {body}\""))
            }
            None => Error::wrong_args_with_usage("dict", min, actual, format!("{sub} {body}")),
        }
    }

    const DICT_SUBCMD_LIST: &str = "append, create, exists, filter, for, get, getdef, getwithdefault, incr, info, keys, lappend, map, merge, remove, replace, set, size, unset, update, values, or with";
    let subcmd = match lookup {
        Some(one) => one,
        None => {
            if !ambiguous
                && crate::interp::util::with_joined_str("dict ", raw, |k| {
                    interp.cmd.proc_contains(k)
                })
            {
                raw
            } else {
                super::list::set_error_code(interp, &ec::lookup_subcommand(raw));
                return Err(Error::runtime(
                    format!(
                        "unknown or ambiguous subcommand \"{}\": must be {}",
                        raw, DICT_SUBCMD_LIST
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        }
    };
    // `::tcl::dict::<sub>` / namespace-split forwarding inserts the
    // subcommand word at args[1]; script-argument provenance indices must
    // be mapped back to the actual source command words (the top CmdFrame
    // spans always describe the command as written).
    let word_shift =
        usize::from(interp.ns_split_head.as_deref() == args.first().map(|v| v.as_str()));
    let adj_word = |idx: usize| idx.saturating_sub(word_shift);
    let adj_total = |n: usize| n.saturating_sub(word_shift);
    match subcmd {
        // ── dict create ?key value ...? ──────────────────────────
        // No -ordered/-unordered options: those are Tcl 8.7/jimtcl
        // extensions; 8.6 takes only pairs (a leading "-unordered" is
        // just a key, and an odd count is the standard arity error).
        "create" => {
            let start = 2;
            if !(args.len() - start).is_multiple_of(2) {
                return Err(dict_wrong_usage(
                    interp,
                    "create",
                    2,
                    args.len(),
                    "?key value ...?",
                ));
            }
            let mut entries = DictMap::ordered_with_capacity((args.len() - start) / 2);
            for c in args[start..].chunks(2) {
                entries.insert(c[0].as_str().to_string(), c[1].clone());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict get dictionary ?key ...? ──────────────────────
        "get" => {
            if args.len() < 3 {
                return Err(dict_wrong_usage(
                    interp,
                    "get",
                    3,
                    args.len(),
                    "dictionary ?key ...?",
                ));
            }
            if args.len() == 3 {
                // 无键返回整字典，但奇长仍须先报（dict-deep 探针：
                // `dict get {a b c}` → missing value to go with key）。
                parse_dict(interp, &args[2])?;
                return Ok(args[2].clone());
            }
            // Single-key fast path: zero-copy via borrow
            if args.len() == 4 {
                let entries = borrow_dict(interp, &args[2])?;
                let key = args[3].as_str();
                return match entries.get(key) {
                    Some(v) => Ok(v.clone()),
                    None => {
                        // tclsh：缺键 errorCode = TCL LOOKUP DICT <key>
                        //（dict-deep 探针）；INNER = `dictGet`（编译的
                        // INST_DICT_GET 指令名，eval 形同——C4 实测）。
                        super::list::set_error_code(
                            interp,
                            &ec::lookup_dict(&crate::value::tcl_quote(key)),
                        );
                        interp
                            .error_state
                            .stack
                            .set_pending_inner(Some("dictGet".to_string()));
                        Err(Error::runtime(
                            format!("key \"{}\" not known in dictionary", key),
                            crate::error::ErrorCode::NotFound,
                        ))
                    }
                };
            }
            // Multi-key: must clone intermediate dicts
            let mut current = args[2].clone();
            for key_arg in &args[3..] {
                let key = key_arg.as_str();
                let entries = borrow_dict(interp, &current)?;
                match entries.get(key) {
                    Some(v) => current = v.clone(),
                    None => {
                        super::list::set_error_code(
                            interp,
                            &ec::lookup_dict(&crate::value::tcl_quote(key)),
                        );
                        interp
                            .error_state
                            .stack
                            .set_pending_inner(Some("dictGet".to_string()));
                        return Err(Error::runtime(
                            format!("key \"{}\" not known in dictionary", key),
                            crate::error::ErrorCode::NotFound,
                        ));
                    }
                }
            }
            Ok(current)
        }

        // ── dict getdef|getwithdefault dictionary ?key ...? key default ──
        // TIP 342 (tclsh 9.1, tclDictObj.c DictGetDefCmd): like `dict get`
        // with >= 1 key, but an absent key (or key-path element) yields
        // the default instead of erroring.  The dictionary itself is
        // still validated first (odd dict -> missing value to go with
        // key); the DEFAULT is returned verbatim (not required to be a
        // list element).
        "getdef" | "getwithdefault" => {
            if args.len() < 5 {
                // The usage names the INVOKED spelling (dict-26.7 vs
                // dict-27.7 pin both forms), and respects ns_split_head
                // when invoked via `::tcl::dict::getdef|getwithdefault`.
                return Err(dict_wrong_usage(
                    interp,
                    subcmd,
                    4,
                    args.len(),
                    "dictionary ?key ...? key default",
                ));
            }
            let default = args[args.len() - 1].clone();
            let keys = &args[3..args.len() - 1];
            let mut current = args[2].clone();
            for key_arg in keys {
                let key = key_arg.as_str();
                let entries = borrow_dict(interp, &current)?;
                match entries.get(key) {
                    Some(v) => current = v.clone(),
                    None => return Ok(default),
                }
            }
            Ok(current)
        }

        // ── dict set dictVariable key ?key ...? value ──────────
        "set" => {
            if args.len() < 5 {
                return Err(dict_wrong_usage(
                    interp,
                    "set",
                    5,
                    args.len(),
                    "dictVarName key ?key ...? value",
                ));
            }
            let var_name = args[2].as_str();
            // Fast path: single-key AND nested multi-key `dict set` whose
            // variable already holds a dict rep — take the value out of
            // its store (sole owner, or through the proc-declared
            // `variable` link), walk the COW dict reps in place and put
            // it back.  O(path length), no re-parse/re-serialize per op,
            // so a feed loop like `dict set m k $i v $i` stays linear
            // overall (tclsh mutates the refcnt==1 nested object the
            // same way).  Variable creation, string-rep sources,
            // non-dict reps along the nested path, links other than
            // `variable`, traced variables and arrays keep the
            // rebuilding path below — which owns the exact Tcl parse
            // errors ("missing value to go with key" et al.).
            let updated = interp
                .with_dict_slot(var_name, |v| {
                    let keys: SmallVec<[&str; 4]> = args[3..args.len() - 1]
                        .iter()
                        .map(|av| av.as_str())
                        .collect();
                    // Not every level is a dict rep: the variable is as it
                    // was, and the rebuilding path parses its string (it
                    // owns the same errors).
                    Some(dict_set_inplace(v, &keys, &args[args.len() - 1]).then(|| v.clone()))
                })
                .flatten();
            if let Some(result) = updated {
                return Ok(result);
            }
            let value = args[args.len() - 1].clone();
            let keys: SmallVec<[&str; 4]> =
                args[3..args.len() - 1].iter().map(|v| v.as_str()).collect();
            let dict_val = interp.get_var(var_name).ok().cloned().unwrap_or_default();
            let entries = parse_dict(interp, &dict_val)?;
            let new_entries = dict_set_nested(entries, &keys, value)?;
            let result_val = Value::from_dict_cached(new_entries);
            interp.set_var(var_name, result_val)
        }

        // ── dict unset dictVariable key ?key ...? ──────────────
        "unset" => {
            if args.len() < 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "unset",
                    4,
                    args.len(),
                    "dictVarName key ?key ...?",
                ));
            }
            let var_name = args[2].as_str();
            let dict_val = interp.get_var(var_name).ok().cloned().unwrap_or_default();
            let mut entries = parse_dict(interp, &dict_val)?;
            if args.len() == 4 {
                entries.shift_remove(args[3].as_str());
            } else {
                let keys: Vec<&str> = args[3..].iter().map(|v| v.as_str()).collect();
                dict_unset_nested(&mut entries, &keys)?;
            }
            let result = Value::from_dict_cached(entries);
            interp.set_var(var_name, result)
        }

        // ── dict exists dictionary key ?key ...? ───────────────
        "exists" => {
            if args.len() < 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "exists",
                    4,
                    args.len(),
                    "dictionary key ?key ...?",
                ));
            }
            // Single-key fast path: zero-copy
            if args.len() == 4 {
                let entries = borrow_dict(interp, &args[2]);
                let key = args[3].as_str();
                return Ok(Value::from_bool(entries.is_ok_and(|e| e.contains_key(key))));
            }
            // Multi-key: walk nested dicts
            let mut current = args[2].clone();
            for key_arg in &args[3..] {
                let key = key_arg.as_str();
                match current.as_dict_cow() {
                    Some(entries) => match entries.get(key) {
                        Some(v) => current = v.clone(),
                        None => return Ok(Value::from_bool(false)),
                    },
                    None => return Ok(Value::from_bool(false)),
                }
            }
            Ok(Value::from_bool(true))
        }

        // ── dict keys dictionary ?pattern? ─────────────────────
        "keys" => {
            if args.len() < 3 || args.len() > 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "keys",
                    3,
                    args.len(),
                    "dictionary ?pattern?",
                ));
            }
            let entries = borrow_dict(interp, &args[2])?;
            let pattern = if args.len() == 4 {
                Some(args[3].as_str())
            } else {
                None
            };
            let keys: Vec<Value> = entries
                .keys()
                .filter(|k| pattern.is_none() || glob_match(pattern.unwrap(), k))
                .map(|k| Value::from_str(k))
                .collect();
            Ok(Value::from_list_cached(keys))
        }

        // ── dict values dictionary ?pattern? ───────────────────
        "values" => {
            if args.len() < 3 || args.len() > 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "values",
                    3,
                    args.len(),
                    "dictionary ?pattern?",
                ));
            }
            let entries = borrow_dict(interp, &args[2])?;
            let pattern = if args.len() == 4 {
                Some(args[3].as_str())
            } else {
                None
            };
            let values: Vec<Value> = entries
                .values()
                .filter(|v| pattern.is_none() || glob_match(pattern.unwrap(), v.as_str()))
                .cloned()
                .collect();
            Ok(Value::from_list_cached(values))
        }

        // ── dict size dictionary ───────────────────────────────
        "size" => {
            if args.len() != 3 {
                return Err(dict_wrong_usage(
                    interp,
                    "size",
                    3,
                    args.len(),
                    "dictionary",
                ));
            }
            let entries = borrow_dict(interp, &args[2])?;
            Ok(Value::from_int(entries.len() as i64))
        }

        // ── dict for {keyVar valueVar} dictionary body ─────────
        "for" => {
            if args.len() != 5 {
                return Err(dict_wrong_usage(
                    interp,
                    "for",
                    5,
                    args.len(),
                    "{keyVarName valueVarName} dictionary script",
                ));
            }
            let var_list = super::list::strict_list(interp, &args[2])?;
            if var_list.len() != 2 {
                super::list::set_error_code(interp, ec::TCL_SYNTAX_DICT_FOR);
                return Err(Error::Msg(
                    "must have exactly two variable names".to_string(),
                ));
            }
            let key_var = var_list[0].as_str().to_string();
            let val_var = var_list[1].as_str().to_string();
            // Clone the dict: body evaluation may modify variables
            let entries = parse_dict(interp, &args[3])?;
            let body = &args[4];
            for (k, v) in &entries {
                interp.charge_step()?;
                interp.set_var(&key_var, Value::from_str(k))?;
                interp.set_var(&val_var, v.clone())?;
                match interp.eval_site_arg(
                    super::super::eval_site::EvalSite::DictArg,
                    adj_word(4),
                    body,
                    adj_total(args.len()),
                ) {
                    Ok(_) => {}
                    Err(e) => {
                        if e.is_break() {
                            break;
                        }
                        if e.is_continue() {
                            continue;
                        }
                        if interp.err_is_error(&e) {
                            interp.err_exit_frame("\"dict for\" body");
                        }
                        return Err(e);
                    }
                }
            }
            // dict for 恒返回空串（dict-deep 探针：tclsh 不回显体末值）。
            Ok(Value::empty())
        }

        // ── dict merge ?dictionary ...? ────────────────────────
        "merge" => {
            // tclsh seeds the result with a duplicate of the first
            // dictionary; the duplicate only becomes observable (keeps the
            // original string representation, spaces and all) when no
            // later dict inserts anything. Any non-empty later dict — even
            // one whose entries duplicate existing pairs (dict-20.23) —
            // invalidates the string rep and forces a rebuild.
            let first = if args.len() > 2 {
                Some(parse_dict(interp, &args[2])?)
            } else {
                None
            };
            let mut entries = first.clone().unwrap_or_else(DictMap::ordered);
            let mut touched = false;
            for arg in args.get(3..).unwrap_or(&[]) {
                let new_entries = parse_dict(interp, arg)?;
                touched = touched || !new_entries.is_empty();
                entries.extend(new_entries);
            }
            if first.is_some() && !touched {
                return Ok(args[2].clone());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict replace dictionary ?key value ...? ────────────
        "replace" => {
            if args.len() < 3 {
                return Err(dict_wrong_usage(
                    interp,
                    "replace",
                    3,
                    args.len(),
                    "dictionary ?key value ...?",
                ));
            }
            if !(args.len() - 3).is_multiple_of(2) {
                return Err(dict_wrong_usage(
                    interp,
                    "replace",
                    3,
                    args.len(),
                    "dictionary ?key value ...?",
                ));
            }
            let mut entries = parse_dict(interp, &args[2])?;
            for chunk in args[3..].chunks(2) {
                entries.insert(chunk[0].as_str().to_string(), chunk[1].clone());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict append dictVariable key ?string ...? ──────────
        "append" => {
            if args.len() < 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "append",
                    4,
                    args.len(),
                    "dictVarName key ?value ...?",
                ));
            }
            let var_name = args[2].as_str();
            let key = args[3].as_str();
            let dict_val = interp.get_var(var_name).ok().cloned().unwrap_or_default();
            let mut entries = parse_dict(interp, &dict_val)?;
            let cur = entries
                .get(key)
                .map(|v| v.as_str().to_string())
                .unwrap_or_default();
            let mut s = cur;
            for v in &args[4..] {
                s.push_str(v.as_str());
            }
            entries.insert(key.to_string(), Value::from_str(&s));
            let result = Value::from_dict_cached(entries);
            interp.set_var(var_name, result)
        }

        // ── dict incr dictVariable key ?increment? ─────────────
        "incr" => {
            if args.len() < 4 || args.len() > 5 {
                return Err(dict_wrong_usage(
                    interp,
                    "incr",
                    4,
                    args.len(),
                    "dictVarName key ?increment?",
                ));
            }
            let var_name = args[2].as_str();
            let key = args[3].as_str();
            let incr = if args.len() == 5 {
                args[4].as_int().ok_or_else(|| {
                    super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                    Error::runtime(
                        crate::value::expected_report("integer", &args[4]),
                        crate::error::ErrorCode::Generic,
                    )
                })?
            } else {
                1
            };
            let dict_val = interp.get_var(var_name).ok().cloned().unwrap_or_default();
            let mut entries = parse_dict(interp, &dict_val)?;
            // 现存键非整数 → 报错且不动字典（dict-deep 探针：tclsh
            // `expected integer but got "abc"`、d 保持 k abc——原
            // unwrap_or(0) 会静默覆盖成 1）。9.1 口径（D5 重钉）：
            // 非数字现值 errorCode = TCL VALUE NUMBER（smallface d2）。
            let cur = match entries.get(key) {
                Some(v) => v.as_int().ok_or_else(|| {
                    super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
                    Error::runtime(
                        crate::value::expected_report("integer", v),
                        crate::error::ErrorCode::Generic,
                    )
                })?,
                None => 0,
            };
            entries.insert(key.to_string(), Value::from_int(cur + incr));
            let result = Value::from_dict_cached(entries);
            interp.set_var(var_name, result)
        }

        // ── dict lappend dictVariable key ?value ...? ──────────
        "lappend" => {
            if args.len() < 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "lappend",
                    4,
                    args.len(),
                    "dictVarName key ?value ...?",
                ));
            }
            let var_name = args[2].as_str();
            let key = args[3].as_str();
            let dict_val = interp.get_var(var_name).ok().cloned().unwrap_or_default();
            let mut entries = parse_dict(interp, &dict_val)?;
            let cur_val = entries.get(key).cloned().unwrap_or_default();
            // D-14②：现存值坏列表 → `unmatched open brace in list` +
            // TCL VALUE LIST BRACE，dict 不动（静默重置丢数据）。
            let mut list = if cur_val.is_empty() {
                Vec::new()
            } else {
                match cur_val.as_list_strict() {
                    Ok(l) => l,
                    Err(e) => {
                        super::list::set_error_code(interp, e.code);
                        return Err(Error::runtime(e.message, crate::error::ErrorCode::Generic));
                    }
                }
            };
            for v in &args[4..] {
                list.push(v.clone());
            }
            let new_val = Value::from_list_cached(list);
            entries.insert(key.to_string(), new_val);
            let result = Value::from_dict_cached(entries);
            interp.set_var(var_name, result)
        }

        // ── dict remove dictionary ?key ...? ───────────────────
        "remove" => {
            if args.len() < 3 {
                return Err(dict_wrong_usage(
                    interp,
                    "remove",
                    3,
                    args.len(),
                    "dictionary ?key ...?",
                ));
            }
            let mut entries = parse_dict(interp, &args[2])?;
            for key_arg in &args[3..] {
                entries.shift_remove(key_arg.as_str());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict with dictVariable ?key ...? body ──────────────
        "with" => {
            if args.len() < 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "with",
                    4,
                    args.len(),
                    "dictVarName ?key ...? script",
                ));
            }
            let var_name = args[2].as_str();
            let body = &args[args.len() - 1];

            let mut current = interp.get_var(var_name)?.clone();
            let keys: Vec<&str> = args[3..args.len() - 1].iter().map(|a| a.as_str()).collect();
            for key in &keys {
                let entries = parse_dict(interp, &current)?;
                match entries.get(key) {
                    Some(v) => current = v.clone(),
                    None => {
                        return Err(Error::runtime(
                            format!("key \"{}\" not known in dictionary", key),
                            crate::error::ErrorCode::Generic,
                        ));
                    }
                }
            }

            let entries = parse_dict(interp, &current)?;

            for (k, v) in &entries {
                interp.set_var(k, v.clone())?;
            }

            let result = interp.eval_site_arg(
                super::super::eval_site::EvalSite::DictArg,
                adj_word(args.len() - 1),
                body,
                adj_total(args.len()),
            );
            if let Err(e) = &result {
                if interp.err_is_error(e) {
                    interp.err_exit_frame_raw("body of \"dict with\"");
                }
            }
            // tclsh leaves the mapped variables in place on error and does
            // not write the dict back; break/continue still write back.
            match &result {
                Err(Error::ControlFlow { kind, .. }) => {
                    if *kind == crate::error::ControlFlow::Error {
                        return result;
                    }
                }
                Err(_) => return result,
                Ok(_) => {}
            }

            // Write-back updates the variable's CURRENT dict (mid-body
            // `dict set d ...` survives, dict-22.12): mapped keys take the
            // variables' present values, deleted variables remove their
            // keys. A variable deleted mid-body stays deleted. Nested key
            // paths write back through the chain (dict-22.16).
            if let Ok(var_now) = interp.get_var(var_name) {
                let fresh = dict_with_writeback(interp, var_now, &keys, &entries)?;
                interp.set_var(var_name, fresh)?;
            }

            result
        }

        // ── dict filter dictionary filterType ... ──────────────
        "filter" => {
            if args.len() < 4 {
                return Err(dict_wrong_usage(
                    interp,
                    "filter",
                    4,
                    args.len(),
                    "dictionary filterType ?arg ...?",
                ));
            }
            // The dictionary string is parsed before the filter type is
            // examined (dict-17.5: odd list beats everything else).
            let entries = parse_dict(interp, &args[2])?;
            let ordered = entries.is_ordered();
            let filter_type = args[3].as_str();

            match filter_type {
                "key" => {
                    // Zero or more patterns; a key matching ANY is kept
                    // (dict-17.4: no patterns -> empty result).
                    let patterns: Vec<String> =
                        args[4..].iter().map(|a| a.as_str().to_string()).collect();
                    let filtered = DictMap::from_iter_with_order(
                        ordered,
                        entries
                            .into_iter()
                            .filter(|(k, _)| patterns.iter().any(|p| glob_match(p, k))),
                    );
                    Ok(Value::from_dict_cached(filtered))
                }
                "value" => {
                    let patterns: Vec<String> =
                        args[4..].iter().map(|a| a.as_str().to_string()).collect();
                    let filtered = DictMap::from_iter_with_order(
                        ordered,
                        entries
                            .into_iter()
                            .filter(|(_, v)| patterns.iter().any(|p| glob_match(p, v.as_str()))),
                    );
                    Ok(Value::from_dict_cached(filtered))
                }
                "script" => {
                    if args.len() < 6 {
                        return Err(dict_wrong_usage(
                            interp,
                            "filter",
                            6,
                            args.len(),
                            "dictionary script {keyVarName valueVarName} filterScript",
                        ));
                    }
                    let var_list = super::list::strict_list(interp, &args[4])?;
                    if var_list.len() != 2 {
                        super::list::set_error_code(interp, ec::TCL_SYNTAX_DICT_FILTER);
                        return Err(Error::Msg(
                            "must have exactly two variable names".to_string(),
                        ));
                    }
                    let key_var = var_list[0].as_str().to_string();
                    let val_var = var_list[1].as_str().to_string();
                    let script = &args[5];
                    let mut filtered = entries.empty_like(0);
                    for (k, v) in &entries {
                        interp.set_var(&key_var, Value::from_str(k))?;
                        interp.set_var(&val_var, v.clone())?;
                        match interp.eval_site_arg(
                            super::super::eval_site::EvalSite::DictArg,
                            adj_word(5),
                            script,
                            adj_total(args.len()),
                        ) {
                            Ok(r) => {
                                // tclsh requires a boolean body result
                                // ("expected boolean value but got ...").
                                if crate::types::expr_funcs::strict_bool(&r)? {
                                    filtered.insert(k.clone(), v.clone());
                                }
                            }
                            Err(e) => {
                                if e.is_break() {
                                    break;
                                }
                                if e.is_continue() {
                                    continue;
                                }
                                if interp.err_is_error(&e) {
                                    interp.err_exit_frame("\"dict filter\" script");
                                }
                                return Err(e);
                            }
                        }
                    }
                    Ok(Value::from_dict_cached(filtered))
                }
                _ => Err(Error::runtime(
                    format!(
                        "bad filterType \"{}\": must be key, script, or value",
                        filter_type
                    ),
                    crate::error::ErrorCode::InvalidOp,
                )),
            }
        }

        // ── dict map {keyVar valueVar} dictionary body ─────────
        "map" => {
            if args.len() != 5 {
                return Err(dict_wrong_usage(
                    interp,
                    "map",
                    5,
                    args.len(),
                    "{keyVarName valueVarName} dictionary script",
                ));
            }
            let var_list = super::list::strict_list(interp, &args[2])?;
            if var_list.len() != 2 {
                super::list::set_error_code(interp, ec::TCL_SYNTAX_DICT_MAP);
                return Err(Error::Msg(
                    "must have exactly two variable names".to_string(),
                ));
            }
            let key_var = var_list[0].as_str().to_string();
            let val_var = var_list[1].as_str().to_string();
            let entries = parse_dict(interp, &args[3])?;
            let body = &args[4];
            let mut result_entries = entries.empty_like(entries.len());
            for (k, v) in &entries {
                interp.set_var(&key_var, Value::from_str(k))?;
                interp.set_var(&val_var, v.clone())?;
                match interp.eval_site_arg(
                    super::super::eval_site::EvalSite::DictArg,
                    adj_word(4),
                    body,
                    adj_total(args.len()),
                ) {
                    Ok(new_v) => {
                        result_entries.insert(k.clone(), new_v);
                    }
                    Err(e) => {
                        if e.is_break() {
                            // tclsh dict map 的 break 丢弃已累积结果
                            //（dict-deep 探针：返回空串，非半成 dict）。
                            return Ok(Value::empty());
                        }
                        if e.is_continue() {
                            continue;
                        }
                        if interp.err_is_error(&e) {
                            interp.err_exit_frame("\"dict map\" body");
                        }
                        return Err(e);
                    }
                }
            }
            Ok(Value::from_dict_cached(result_entries))
        }

        // ── dict info dictionary ───────────────────────────────
        "info" => {
            if args.len() != 3 {
                return Err(dict_wrong_usage(
                    interp,
                    "info",
                    3,
                    args.len(),
                    "dictionary",
                ));
            }
            // tclsh's Tcl_HashStats over the dict's string-key table: the
            // table is built inserting pairs in list order, so replay the
            // keys through the hash mechanics (interp::tclhash).
            let entries = borrow_dict(interp, &args[2])?;
            let keys: Vec<String> = entries.iter().map(|(k, _)| k.to_string()).collect();
            let (buckets, hist, avg) = crate::interp::tclhash::tcl_table_stats(&keys);
            let mut out = format!("{} entries in table, {} buckets\n", entries.len(), buckets);
            const LABELS: [&str; 11] = [
                "0",
                "1",
                "2",
                "3",
                "4",
                "5",
                "6",
                "7",
                "8",
                "9",
                "10 or more",
            ];
            for (i, label) in LABELS.iter().enumerate() {
                let _ = write!(
                    out,
                    "number of buckets with {} entries: {}\n",
                    label, hist[i]
                );
            }
            let _ = write!(out, "average search distance for entry: {:.1}", avg);
            Ok(Value::from_str(&out))
        }

        // ── dict update dictVariable key varName ?key varName ...? body
        "update" => {
            if args.len() < 5 || (args.len() - 3).is_multiple_of(2) {
                return Err(dict_wrong_usage(
                    interp,
                    "update",
                    5,
                    args.len(),
                    "dictVarName key varName ?key varName ...? script",
                ));
            }
            let var_name = args[2].as_str().to_string();
            let body = &args[args.len() - 1];
            let pairs: Vec<(String, String)> = args[3..args.len() - 1]
                .chunks(2)
                .map(|c| (c[0].as_str().to_string(), c[1].as_str().to_string()))
                .collect();

            let dict_val = match interp.get_var(&var_name) {
                Ok(v) => v.clone(),
                // dict update 要求变量已存在（dict-deep 探针：tclsh
                // `can't read "novar": no such variable`、不创建——原
                // unwrap_or_default 静默空字典起跑）。
                Err(e) => return Err(e),
            };
            let entries = parse_dict(interp, &dict_val)?;

            for (key, local_var) in &pairs {
                if let Some(v) = entries.get(key.as_str()) {
                    interp.set_var(local_var, v.clone())?;
                }
            }

            let result = interp.eval_site_arg(
                super::super::eval_site::EvalSite::DictArg,
                adj_word(args.len() - 1),
                body,
                adj_total(args.len()),
            );

            if interp.get_var(&var_name).is_ok() {
                let cur_val = interp.get_var(&var_name).ok().cloned().unwrap_or_default();
                let mut new_entries = parse_dict(interp, &cur_val)?;
                for (key, local_var) in &pairs {
                    if let Ok(val) = interp.get_var(local_var) {
                        new_entries.insert(key.clone(), val.clone());
                    } else {
                        new_entries.shift_remove(key.as_str());
                    }
                }
                interp.set_var(&var_name, Value::from_dict_cached(new_entries))?;
            }

            result
        }

        // ── fallback: check for a proc named "dict $subcmd" ────
        _ => {
            let multi_name = format!("dict {}", subcmd);
            if let Some(proc_def) = interp.cmd.proc_get(&multi_name).cloned() {
                let mut new_args = vec![Value::from_str(&multi_name)];
                new_args.extend_from_slice(&args[2..]);
                return interp.call_proc(&proc_def, &new_args, &multi_name, None);
            }
            Err(Error::runtime(
                format!("unknown dict subcommand: {}", subcmd),
                crate::error::ErrorCode::InvalidOp,
            ))
        }
    }
}

// ── Helpers ────────────────────────────────────────────────────

/// In-place structural write for the `dict set` fast path: walk the COW
/// dict reps down `keys`, inserting fresh sub-dicts for missing
/// intermediates and opening each level through `as_dict_mut`, then write
/// the leaf — O(path length), no parent re-parse or re-serialize.  The
/// root rep was checked by the caller; every level here re-checks and
/// returns false when a node is not a dict rep (immediate, scalar string,
/// list …), making the caller restore the taken variable and fall back to
/// the rebuilding path — which owns the exact Tcl parse errors.
fn dict_set_inplace(v: &mut Value, keys: &[&str], value: &Value) -> bool {
    if v.as_dict_ref().is_none() {
        return false;
    }
    if keys.len() == 1 {
        return match v.as_dict_mut() {
            Some(map) => {
                let mut owned = value.clone();
                owned.promote_if_region();
                map.insert(keys[0].to_string(), owned);
                true
            }
            None => false,
        };
    }
    let Some(map) = v.as_dict_mut() else {
        return false;
    };
    if !map.contains_key(keys[0]) {
        map.insert(
            keys[0].to_string(),
            Value::from_dict_cached(DictMap::ordered()),
        );
    }
    let Some(child) = map.get_mut(keys[0]) else {
        return false;
    };
    dict_set_inplace(child, &keys[1..], value)
}

fn dict_set_nested(mut entries: DictMap, keys: &[&str], value: Value) -> Result<DictMap> {
    if keys.len() == 1 {
        entries.insert(keys[0].to_string(), value);
    } else {
        let key = keys[0];
        let sub_val = entries.get(key).cloned().unwrap_or_default();
        let sub_entries = parse_dict_raw(&sub_val).map_err(|e| super::list::tcl_err(e.msg))?;
        let new_sub_entries = dict_set_nested(sub_entries, &keys[1..], value)?;
        entries.insert(key.to_string(), Value::from_dict_cached(new_sub_entries));
    }
    Ok(entries)
}

fn dict_unset_nested(entries: &mut DictMap, keys: &[&str]) -> Result<()> {
    if keys.len() == 1 {
        entries.shift_remove(keys[0]);
    } else {
        let key = keys[0];
        // A missing key along the path is an error ("key "c" not known in
        // dictionary"); a present key whose value is not a dict fails in
        // the recursive parse below (dict-16.14/16.15).
        let sub_val = entries.get(key).cloned().ok_or_else(|| not_known(key))?;
        let mut sub_entries = parse_dict_raw(&sub_val).map_err(|e| super::list::tcl_err(e.msg))?;
        dict_unset_nested(&mut sub_entries, &keys[1..])?;
        entries.insert(key.to_string(), Value::from_dict_cached(sub_entries));
    }
    Ok(())
}

/// `tcl::dict::<sub>` ensemble commands: dispatch to `dict <sub> ...`
/// with the invoked name preserved for error messages.
macro_rules! dict_ensemble {
    ($($fn_name:ident => $sub:literal),* $(,)?) => { $(
        pub fn $fn_name(interp: &mut Interp, args: &[Value]) -> Result<Value> {
            let mut full: Vec<Value> = Vec::with_capacity(args.len() + 1);
            if let Some(first) = args.first() {
                full.push(first.clone());
            }
            full.push(Value::from_str($sub));
            full.extend_from_slice(&args[1..]);
            // D1 主体（2026-12-06）：拆分形头来源（cmd_dict 的
            // wrong-args 助手按此判形态——调用名 = args[0] 拆分词）。
            // P2 目标形态 3：拆分形头语境改块级 RAII 守卫（恢复点 =
            // 块出口，与原恢复同点）。
            let out = {
                let mut head_ctx = crate::interp::ctx_guard::NsSplitHeadGuard::arm(interp);
                let interp = &mut *head_ctx;
                if let Some(first) = args.first() {
                    interp.ns_split_head = Some(first.as_str().to_string());
                }
                cmd_dict(interp, &full)
            };
            out
        }
    )* };
}

dict_ensemble! {
    cmd_dict_ens_append => "append",
    cmd_dict_ens_create => "create",
    cmd_dict_ens_exists => "exists",
    cmd_dict_ens_filter => "filter",
    cmd_dict_ens_for => "for",
    cmd_dict_ens_get => "get",
    cmd_dict_ens_getdef => "getdef",
    cmd_dict_ens_getwithdefault => "getwithdefault",
    cmd_dict_ens_incr => "incr",
    cmd_dict_ens_info => "info",
    cmd_dict_ens_keys => "keys",
    cmd_dict_ens_lappend => "lappend",
    cmd_dict_ens_map => "map",
    cmd_dict_ens_merge => "merge",
    cmd_dict_ens_remove => "remove",
    cmd_dict_ens_replace => "replace",
    cmd_dict_ens_set => "set",
    cmd_dict_ens_size => "size",
    cmd_dict_ens_unset => "unset",
    cmd_dict_ens_update => "update",
    cmd_dict_ens_values => "values",
    cmd_dict_ens_with => "with",
}

/// Tcl's `key "X" not known in dictionary`.
fn not_known(key: &str) -> Error {
    Error::runtime(
        format!("key \"{}\" not known in dictionary", key),
        crate::error::ErrorCode::NotFound,
    )
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use crate::interp::Interp;

    // ── Ordered dict tests ─────────────────────────────────────

    // ── dict with (tclsh 8.6 semantics, corpus dict-22.x) ──────

    #[test]
    fn test_dict_with_writeback_updates_current_dict() {
        let mut interp = Interp::new();
        // 22.12: mid-body `dict set d c 3` survives the write-back; the
        // unset mapped variable removes its key; set vars take new values.
        let r = interp
            .eval(
                r#"set d {a 1 b 2}
                list [dict with d {
                    set a $b
                    unset b
                    dict set d c 3
                    list ok
                }] $d"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "ok {a 2 c 3}");
    }

    #[test]
    fn test_dict_with_break_writes_back() {
        let mut interp = Interp::new();
        // 22.14: break mid-body still writes back the mapped vars.
        let r = interp
            .eval(
                r#"set d {a 1 b 2}
                foreach x {1 2 3} {
                    dict with d {
                        incr a $b
                        if {$x == 2} break
                    }
                    unset a b
                }
                list $a $b $x $d"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "5 2 2 {a 5 b 2}");
    }

    #[test]
    fn test_dict_with_nested_key_path() {
        let mut interp = Interp::new();
        // 22.16: nested path writes back through the chain.
        let r = interp
            .eval(
                r#"set d {p {q {a 1 b 2}}}
                dict with d p q {
                    set a $b.$a
                }
                set d"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "p {q {a 2.1 b 2}}");
        // A path key that does not exist is an error.
        assert_eq!(
            interp
                .eval("catch {dict with d nope {zz}} m; set m")
                .unwrap()
                .as_str(),
            "key \"nope\" not known in dictionary"
        );
    }

    #[test]
    fn test_dict_with_vars_persist_no_restore() {
        let mut interp = Interp::new();
        // 22.20: empty body — the mapped variables remain afterwards.
        let r = interp
            .eval(
                r#"apply {d {
                dict with d {
                }
                return $a,$b
            }} {a 1 b 2}"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "1,2");
    }

    #[test]
    fn test_dict_with_error_no_writeback() {
        let mut interp = Interp::new();
        // Body error: variables stay mapped, dict not written back.
        let r = interp
            .eval(
                r#"set d {a 1 b 2}
                catch {dict with d {error boom}}
                list [info exists a] $d"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "1 {a 1 b 2}");
    }

    #[test]
    fn test_dict_create_and_get() {
        let mut interp = Interp::new();
        assert_eq!(interp.eval("dict get {a 1 b 2} a").unwrap().as_str(), "1");
        assert_eq!(interp.eval("dict get {a 1 b 2} b").unwrap().as_str(), "2");
        let r = interp.eval("dict get [dict create x 10 y 20] y").unwrap();
        assert_eq!(r.as_str(), "20");
    }

    #[test]
    fn test_dict_set_and_get() {
        let mut interp = Interp::new();
        interp.eval("dict set d name Jim").unwrap();
        let r = interp.eval("dict get $d name").unwrap();
        assert_eq!(r.as_str(), "Jim");
    }

    #[test]
    fn test_dict_exists() {
        let mut interp = Interp::new();
        assert_eq!(
            interp.eval("dict exists {a 1 b 2} a").unwrap().as_str(),
            "1"
        );
        assert_eq!(
            interp.eval("dict exists {a 1 b 2} c").unwrap().as_str(),
            "0"
        );
    }

    #[test]
    fn test_dict_keys_values() {
        let mut interp = Interp::new();
        assert_eq!(
            interp.eval("dict keys {a 1 b 2 c 3}").unwrap().as_str(),
            "a b c"
        );
        assert_eq!(
            interp.eval("dict values {a 1 b 2 c 3}").unwrap().as_str(),
            "1 2 3"
        );
    }

    #[test]
    fn test_dict_size() {
        let mut interp = Interp::new();
        assert_eq!(
            interp.eval("dict size {a 1 b 2 c 3}").unwrap().as_str(),
            "3"
        );
    }

    #[test]
    fn test_dict_remove() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict get [dict remove {a 1 b 2 c 3} b] a")
                .unwrap()
                .as_str(),
            "1"
        );
        assert_eq!(
            interp
                .eval("dict size [dict remove {a 1 b 2 c 3} b]")
                .unwrap()
                .as_str(),
            "2"
        );
    }

    #[test]
    fn test_dict_merge() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict get [dict merge {a 1 b 2} {c 3 d 4}] c")
                .unwrap()
                .as_str(),
            "3"
        );
    }

    #[test]
    fn test_dict_replace() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict get [dict replace {a 1 b 2} b 99] b")
                .unwrap()
                .as_str(),
            "99"
        );
    }

    #[test]
    fn test_dict_incr() {
        let mut interp = Interp::new();
        interp.eval("set d [dict create count 5]").unwrap();
        interp.eval("dict incr d count").unwrap();
        assert_eq!(interp.eval("dict get $d count").unwrap().as_str(), "6");
    }

    #[test]
    fn test_dict_for_basic() {
        let mut interp = Interp::new();
        interp.eval("set result {}").unwrap();
        interp
            .eval("dict for {k v} {a 1 b 2} { lappend result $k=$v }")
            .unwrap();
        assert_eq!(interp.eval("set result").unwrap().as_str(), "a=1 b=2");
    }

    // D-16 收口：getdef/getwithdefault 非 8.6 子命令——tclsh 报
    // unknown or ambiguous + TCL LOOKUP SUBCOMMAND。
    #[test]
    fn test_dict_getwithdefault_found() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"dict getwithdefault {a 1 b 2} a "default""#)
            .unwrap();
        assert_eq!(r.as_str(), "1");
    }

    #[test]
    fn test_dict_getwithdefault_fallback() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"dict getwithdefault {a 1 b 2} c "default""#)
            .unwrap();
        assert_eq!(r.as_str(), "default");
    }

    #[test]
    fn test_dict_getwithdefault_nested() {
        let mut interp = Interp::new();
        let r = interp
            .eval(r#"dict getwithdefault {a {x 10 y 20} b 2} a y "nope""#)
            .unwrap();
        assert_eq!(r.as_str(), "20");
    }

    #[test]
    fn test_dict_getwithdefault_missing_key_errors() {
        let mut interp = Interp::new();
        let err = interp.eval(r#"dict getwithdefault {a 1} a"#).unwrap_err();
        assert!(
            err.to_string().starts_with(
                "wrong # args: should be \"dict getwithdefault dictionary ?key ...? key default\""
            ),
            "{}",
            err
        );
    }

    #[test]
    fn test_dict_update_basic() {
        let mut interp = Interp::new();
        interp
            .eval(r#"set d [dict create name "Jim" age 30]"#)
            .unwrap();
        interp
            .eval(r#"dict update d name n age a { set n "Updated"; set a 31 }"#)
            .unwrap();
        assert_eq!(interp.eval("dict get $d name").unwrap().as_str(), "Updated");
        assert_eq!(interp.eval("dict get $d age").unwrap().as_str(), "31");
    }

    #[test]
    fn test_dict_update_return_body() {
        let mut interp = Interp::new();
        interp.eval(r#"set d {x 10}"#).unwrap();
        let r = interp
            .eval(r#"dict update d x v { expr {$v + 5} }"#)
            .unwrap();
        assert_eq!(r.as_str(), "15");
    }

    #[test]
    fn test_dict_filter_key() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict keys [dict filter {abc 1 abd 2 xyz 3} key ab*]")
                .unwrap()
                .as_str(),
            "abc abd"
        );
    }

    #[test]
    fn test_dict_parse_junk_errors() {
        // dict-4.14/4.15: tclDictObj.c's dict-specific element errors.
        let mut interp = Interp::new();
        let e = interp.eval("dict replace { a b {}c d }").unwrap_err();
        assert_eq!(
            e.to_string(),
            "dict element in braces followed by \"c\" instead of space"
        );
        let e = interp.eval("dict replace { a b \"\"c d }").unwrap_err();
        assert_eq!(
            e.to_string(),
            "dict element in quotes followed by \"c\" instead of space"
        );
        let e = interp.eval(r#"dict replace " a b \"c d ""#).unwrap_err();
        assert_eq!(e.to_string(), "unmatched open quote in dict");
        let e = interp.eval("dict replace \"{\"").unwrap_err();
        assert_eq!(e.to_string(), "unmatched open brace in dict");
    }

    #[test]
    fn test_dict_parse_junk_errorcode() {
        // dict-4.14a/4.16a: DICTIONARY JUNK / QUOTE errorCodes.
        let mut interp = Interp::new();
        let r = interp
            .eval("catch {dict replace { a b {}c d }} -> opt; dict get $opt -errorcode")
            .unwrap();
        assert_eq!(r.as_str(), "TCL VALUE DICTIONARY JUNK");
        let r = interp
            .eval(r#"catch {dict replace " a b \"c d "} -> opt; dict get $opt -errorcode"#)
            .unwrap();
        assert_eq!(r.as_str(), "TCL VALUE DICTIONARY QUOTE");
    }

    #[test]
    fn test_dict_merge_no_args() {
        // `dict merge` with no dictionaries is an empty dict.
        let mut interp = Interp::new();
        assert_eq!(interp.eval("dict merge").unwrap().as_str(), "");
    }

    #[test]
    fn test_dict_merge_preserves_first_string() {
        // dict-20.21/20.22: merging without additions returns the first
        // dictionary unchanged, spaces and all.
        let mut interp = Interp::new();
        assert_eq!(
            interp.eval("dict merge { a b c d }").unwrap().as_str(),
            " a b c d "
        );
        assert_eq!(
            interp.eval("dict merge { a b c d } {}").unwrap().as_str(),
            " a b c d "
        );
        // Adding keys rebuilds the string rep.
        assert_eq!(
            interp
                .eval("dict merge { a b c d } { e f }")
                .unwrap()
                .as_str(),
            "a b c d e f"
        );
        // An empty first dict yields the rebuilt result.
        assert_eq!(
            interp.eval("dict merge {} { a b c d }").unwrap().as_str(),
            "a b c d"
        );
    }

    #[test]
    fn test_dict_unset_missing_path_key() {
        // dict-16.15: a missing key along a multi-key unset path errors;
        // a single missing key is a no-op.
        let mut interp = Interp::new();
        interp.eval("set d {a b}").unwrap();
        let e = interp.eval("dict unset d c d").unwrap_err();
        assert_eq!(e.to_string(), "key \"c\" not known in dictionary");
        let r = interp.eval("dict unset d c").unwrap();
        assert_eq!(r.as_str(), "a b");
    }

    #[test]
    fn test_dict_for_varlist_strict() {
        // dict-14.7: the varlist is parsed as a strict list, before the dict.
        let mut interp = Interp::new();
        let e = interp.eval("dict for \"\\{x\" x x").unwrap_err();
        assert!(e.to_string().contains("unmatched open brace in list"));
    }

    #[test]
    fn test_return_level0_in_command_bodies() {
        // dict-24.22: `return -level 0` completes the body with its value
        // instead of unwinding; a plain return still propagates.
        let mut interp = Interp::new();
        let r = interp
            .eval("dict map {k v} {a 1 b 2} {return -level 0 \"$k,$v\"}")
            .unwrap();
        assert_eq!(r.as_str(), "a a,1 b b,2");
        let r = interp
            .eval("apply {{} {dict map {k v} {a 1} {return -level 0 X}}}")
            .unwrap();
        assert_eq!(r.as_str(), "a X");
        // plain return in a body propagates to the proc boundary
        let r = interp
            .eval("apply {{} {dict map {k v} {a 1} {return X}}} ")
            .unwrap();
        assert_eq!(r.as_str(), "X");
        // return -level 0 inside a caught script is a normal completion
        let r = interp.eval("catch {return -level 0 xyz} m; set m").unwrap();
        assert_eq!(r.as_str(), "xyz");
        // ...and the script CONTINUES past it (tclsh-probed)
        let r = interp
            .eval("set L {}; catch {return -level 0 xyz; lappend L tail}; set L")
            .unwrap();
        assert_eq!(r.as_str(), "tail");
    }

    #[test]
    fn test_tcl_dict_ensemble() {
        // dict-23.3/23.5: tcl::dict::lappend / tcl::dict::incr.
        let mut interp = Interp::new();
        let r = interp
            .eval("apply {{} {tcl::dict::lappend foo bar [format baz]}}")
            .unwrap();
        assert_eq!(r.as_str(), "bar baz");
        let r = interp
            .eval("apply {{} {tcl::dict::incr foo2 [format bar]}}")
            .unwrap();
        assert_eq!(r.as_str(), "bar 1");
    }

    #[test]
    fn test_tcl_mathop_plus() {
        // dict-24.24: tcl::mathop::+ folds with expr semantics.
        let mut interp = Interp::new();
        assert_eq!(interp.eval("tcl::mathop::+ 1 2 3").unwrap().as_str(), "6");
        assert_eq!(interp.eval("tcl::mathop::+").unwrap().as_str(), "0");
        assert_eq!(
            interp
                .eval("tcl::mathop::+ {*}[list 1 2]")
                .unwrap()
                .as_str(),
            "3"
        );
        let e = interp.eval("tcl::mathop::+ abc").unwrap_err();
        // 9.1（C16 钉形）：cannot use non-numeric string "abc" as left
        // operand of "+"。
        assert_eq!(
            e.to_string(),
            "cannot use non-numeric string \"abc\" as left operand of \"+\""
        );
    }

    #[test]
    fn test_dict_filter_zero_patterns_empty() {
        // dict-17.4: key/value with no patterns yields nothing (no usage error).
        let mut interp = Interp::new();
        assert_eq!(
            interp.eval("dict filter {a b c d} key").unwrap().as_str(),
            ""
        );
    }

    #[test]
    fn test_dict_filter_parses_dict_before_type() {
        // dict-17.5: an odd dictionary beats every other error, even a bad type.
        let mut interp = Interp::new();
        let e = interp.eval("dict filter {a b c} key").unwrap_err();
        assert!(e.to_string().contains("missing value to go with key"));
        let e = interp.eval("dict filter {a b c} JUNK").unwrap_err();
        assert!(e.to_string().contains("missing value to go with key"));
        let e = interp.eval("dict filter {a b} JUNK").unwrap_err();
        assert_eq!(
            e.to_string(),
            "bad filterType \"JUNK\": must be key, script, or value"
        );
    }

    #[test]
    fn test_dict_filter_multi_pattern_or() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict keys [dict filter {abc 1 abd 2 xyz 3} key xy* ab*]")
                .unwrap()
                .as_str(),
            "abc abd xyz"
        );
    }

    #[test]
    fn test_dict_filter_script_varlist_strict() {
        // dict-17.20: a malformed varlist is a strict list parse error.
        let mut interp = Interp::new();
        let e = interp
            .eval("dict filter {a b} script \\{k v {expr 1}")
            .unwrap_err();
        assert!(e.to_string().contains("unmatched open brace in list"));
        let e = interp.eval("dict map \\{k {a 1} {set x 1}").unwrap_err();
        assert!(e.to_string().contains("unmatched open brace in list"));
    }

    #[test]
    fn test_dict_filter_script_requires_boolean() {
        // dict-17.29: a non-boolean body result is an error, not a keep.
        // 9.1（C 阶段钉形）：多元素 list 值的布尔转换报不引值形。
        let mut interp = Interp::new();
        let e = interp
            .eval("dict filter {a 1 b 2} script {k v} {list $k $v}")
            .unwrap_err();
        assert_eq!(e.to_string(), "expected boolean value but got a list");
    }

    #[test]
    fn test_dict_map_basic() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict get [dict map {k v} {a 1 b 2} { expr {$v * 10} }] b")
                .unwrap()
                .as_str(),
            "20"
        );
    }

    #[test]
    fn test_dict_nested_set_get() {
        let mut interp = Interp::new();
        interp.eval("set d [dict create]").unwrap();
        interp.eval("dict set d a b 42").unwrap();
        assert_eq!(interp.eval("dict get $d a b").unwrap().as_str(), "42");
    }

    #[test]
    fn test_dict_nested_set_fastpath_repeated_writes() {
        // The in-place structural fast path (every level a dict rep):
        // repeated nested writes must behave exactly like the rebuilding
        // path — deep updates visible to `dict get` and string reps
        // re-render the mutated content (as_dict_mut invalidates the
        // cached strings on each walked level).  Verified against
        // tclsh 8.6.
        let mut interp = Interp::new();
        interp
            .eval(
                r#"set d {p {q {a 0 b 0}} s {}}
                dict set d p q a 1
                dict set d p q c 2
                dict set d p q a 3
                dict set d s x y z 9"#,
            )
            .unwrap();
        assert_eq!(
            interp.eval("dict get $d p q").unwrap().as_str(),
            "a 3 b 0 c 2"
        );
        assert_eq!(
            interp.eval("set d").unwrap().as_str(),
            "p {q {a 3 b 0 c 2}} s {x {y {z 9}}}"
        );
    }

    #[test]
    fn test_dict_nested_set_drill_into_scalar_is_an_error() {
        // A path drilling through an existing scalar rep falls back to
        // the rebuild path, which owns tclsh's exact parse error
        // ("missing value to go with key") and leaves the variable
        // unchanged.
        let mut interp = Interp::new();
        interp.eval("set d3 [dict create pods 9]").unwrap();
        assert_eq!(
            interp
                .eval("catch {dict set d3 pods 0 status zz} m; set m")
                .unwrap()
                .as_str(),
            "missing value to go with key"
        );
        assert_eq!(interp.eval("set d3").unwrap().as_str(), "pods 9");
    }

    #[test]
    fn test_dict_nested_set_via_variable_link() {
        // `variable m` inside a proc installs the namespace link; the
        // in-place fast path follows it (`var_slot_fast_link`, which also
        // drops the frame-local seed so the rep stays unshared): writes
        // land in the owning namespace's variable and reads refresh.
        // Output verified against tclsh 8.6.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"namespace eval tln {variable m [dict create p {}]}
                proc tln::writer {k v} {
                    variable m
                    dict set m p $k $v
                    dict set m p seen [expr {[dict size $m] + 0}]
                }
                tln::writer alpha 21
                tln::writer beta 5
                list [dict get $tln::m p alpha] [dict get $tln::m p seen] [set tln::m]"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "21 1 {p {alpha 21 seen 1 beta 5}}");
    }

    #[test]
    fn test_dict_nested_set_qualified_name() {
        // `dict set ::m …` inside a proc — the qualified name is
        // frame-independent, so `var_slot_fast_link`'s split_global arm
        // addresses the global store directly.  Output verified against
        // tclsh 8.6.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"set ::m [dict create]
                proc wq {n} { for {set i 0} {$i < $n} {incr i} { dict set ::m pods $i x $i } }
                wq 100
                list [dict get $::m pods 99 x] [dict get $::m pods 99] [dict size $::m]"#,
            )
            .unwrap();
        assert_eq!(r.as_str(), "99 {x 99} 1");
    }

    #[test]
    fn test_dict_nested_set_namespace_eval_bare_and_relative() {
        // `namespace eval` bodies run at eval level: bare names write the
        // namespace's canonical variable and relative-qualified names
        // nest under the current namespace (a write never lands on a
        // global-named "shadow").  Output verified against tclsh 8.6.
        let mut interp = Interp::new();
        let r = interp
            .eval(
                r#"namespace eval tb { dict set q pods 0 v 1 ; dict set q pods 1 v 2 ; dict set q pods 0 w 3 }
                namespace eval tc { dict set sc pods 0 x 1 ; dict set sc pods 1 x 2 ; dict set sc pods 9 x 9 }
                list [set ::tb::q] [set ::tc::sc]"#,
            )
            .unwrap();
        assert_eq!(
            r.as_str(),
            "{pods {0 {v 1 w 3} 1 {v 2}}} {pods {0 {x 1} 1 {x 2} 9 {x 9}}}"
        );
    }

    // ── Ordered-specific tests ─────────────────────────────────

    #[test]
    fn test_dict_preserves_insertion_order() {
        let mut interp = Interp::new();
        assert_eq!(
            interp
                .eval("dict keys [dict create z 1 a 2 m 3]")
                .unwrap()
                .as_str(),
            "z a m"
        );
    }

    #[test]
    fn test_dict_ordered_for_preserves_order() {
        let mut interp = Interp::new();
        interp.eval("set result {}").unwrap();
        interp
            .eval("dict for {k v} [dict create z 1 a 2 m 3] { lappend result $k }")
            .unwrap();
        assert_eq!(interp.eval("set result").unwrap().as_str(), "z a m");
    }

    #[test]
    fn test_dict_ordered_replace_preserves_order() {
        let mut interp = Interp::new();
        // Replace existing key — order should remain
        let r = interp
            .eval("dict keys [dict replace [dict create z 1 a 2 m 3] a 99]")
            .unwrap();
        assert_eq!(r.as_str(), "z a m");
    }

    #[test]
    fn test_dict_ordered_merge_preserves_order() {
        let mut interp = Interp::new();
        let r = interp
            .eval("dict keys [dict merge [dict create z 1 a 2] [dict create m 3 b 4]]")
            .unwrap();
        assert_eq!(r.as_str(), "z a m b");
    }

    #[test]
    fn test_dict_ordered_remove_preserves_order() {
        let mut interp = Interp::new();
        let r = interp
            .eval("dict keys [dict remove [dict create z 1 a 2 m 3] a]")
            .unwrap();
        assert_eq!(r.as_str(), "z m");
    }

    #[test]
    fn test_dict_ordered_filter_preserves_order() {
        let mut interp = Interp::new();
        let r = interp
            .eval("dict keys [dict filter [dict create bz 1 aa 2 ba 3 ab 4] key a*]")
            .unwrap();
        assert_eq!(r.as_str(), "aa ab");
    }

    #[test]
    fn test_dict_ordered_map_preserves_order() {
        let mut interp = Interp::new();
        let r = interp
            .eval("dict keys [dict map {k v} [dict create z 1 a 2 m 3] { expr {$v * 10} }]")
            .unwrap();
        assert_eq!(r.as_str(), "z a m");
    }

    #[test]
    fn test_dict_ordered_set_preserves_existing_order() {
        let mut interp = Interp::new();
        interp.eval("set d [dict create z 1 a 2 m 3]").unwrap();
        interp.eval("dict set d a 99").unwrap();
        assert_eq!(interp.eval("dict keys $d").unwrap().as_str(), "z a m");
        assert_eq!(interp.eval("dict get $d a").unwrap().as_str(), "99");
    }

    // ── Unordered dict tests ───────────────────────────────────
}
