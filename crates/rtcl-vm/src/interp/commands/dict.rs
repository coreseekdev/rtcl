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

use super::list::{data_words, lookup_prefix, must_be};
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

/// Read a dict variable for mutation (missing variable starts empty).
fn dict_var_entries(interp: &mut Interp, var_name: &str) -> Result<DictMap> {
    let dict_val = interp.get_var(var_name).ok().cloned().unwrap_or_default();
    parse_dict(interp, &dict_val)
}

fn store_dict_var(interp: &mut Interp, var_name: &str, entries: DictMap) -> Result<Value> {
    interp.set_var(var_name, Value::from_dict_cached(entries))
}

/// Missing-key error for `dict get` (including errorCode and inner frame).
fn dict_get_missing(interp: &mut Interp, key: &str) -> Error {
    // tclsh：缺键 errorCode = TCL LOOKUP DICT <key>（dict-deep 探针）；
    // INNER = `dictGet`（编译的 INST_DICT_GET 指令名，eval 形同）。
    super::list::set_error_code(interp, &ec::lookup_dict(&crate::value::tcl_quote(key)));
    interp
        .error_state
        .stack
        .set_pending_inner(Some("dictGet".to_string()));
    not_known(key)
}

/// The two-variable-name list shared by `dict for/map/filter script`.
fn dict_two_vars(interp: &mut Interp, v: &Value, syntax_code: &str) -> Result<(String, String)> {
    let var_list = super::list::strict_list(interp, v)?;
    if var_list.len() != 2 {
        super::list::set_error_code(interp, syntax_code);
        return Err(Error::Msg(
            "must have exactly two variable names".to_string(),
        ));
    }
    Ok((
        var_list[0].as_str().to_string(),
        var_list[1].as_str().to_string(),
    ))
}

enum DictBodyStep {
    Done(Value),
    Break,
    Continue,
}

#[allow(clippy::too_many_arguments)]
fn dict_body_eval(
    interp: &mut Interp,
    key_var: &str,
    val_var: &str,
    k: &str,
    v: &Value,
    script: &Value,
    word: usize,
    total: usize,
    frame: &str,
) -> Result<DictBodyStep> {
    interp.set_var(key_var, Value::from_str(k))?;
    interp.set_var(val_var, v.clone())?;
    match interp.eval_site_arg(
        super::super::eval_site::EvalSite::DictArg,
        word,
        script,
        total,
    ) {
        Ok(val) => Ok(DictBodyStep::Done(val)),
        Err(e) if e.is_break() => Ok(DictBodyStep::Break),
        Err(e) if e.is_continue() => Ok(DictBodyStep::Continue),
        Err(e) => {
            if interp.err_is_error(&e) {
                interp.err_exit_frame(frame);
            }
            Err(e)
        }
    }
}

fn dict_int_err(interp: &mut Interp, v: &Value) -> Error {
    super::list::set_error_code(interp, ec::TCL_VALUE_NUMBER);
    super::list::generic_err(crate::value::expected_report("integer", v))
}

/// tclsh 9.1.0's `dict` subcommand list (`getdef`/`getwithdefault`
/// are the TIP 342 additions).
static DICT_SUBCMDS: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| data_words(include_str!("data/dict_subcmds.txt")));

fn dict_usage(key: &str) -> &'static str {
    static USAGES: std::sync::LazyLock<Vec<(&'static str, &'static str)>> =
        std::sync::LazyLock::new(|| {
            include_str!("data/dict_usages.txt")
                .lines()
                .filter_map(|l| l.split_once('|'))
                .collect()
        });
    USAGES
        .iter()
        .find(|(k, _)| *k == key)
        .map_or("", |(_, u)| *u)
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
    let raw = args[1].as_str();
    // Tcl_GetIndexFromObj: an EXACT match wins over prefix ambiguity
    // (`dict get` stays exact even with getdef/getwithdefault in the
    // table — 9.1 pinned).  Borrow the table entry instead of building a
    // per-call match vector/String — this runs on every `dict` command.
    let (lookup, ambiguous) = lookup_prefix(DICT_SUBCMDS.as_slice(), raw);
    // D1 主体（2026-12-06）：形态感知 wrong-args——拆分形头 = 调用
    // 名（ns_split_head，dict_ensemble! 宏设）+ usage 体（无子命令
    // 段，oracle 钉形）；顶层形头 = 「dict <sub>」+ 体。
    fn dict_bad(interp: &Interp, sub: &str, min: usize, actual: usize, body: &str) -> Error {
        match &interp.ns_split_head {
            Some(head) => {
                Error::wrong_args_msg(format!("wrong # args: should be \"{head} {body}\""))
            }
            None => Error::wrong_args_with_usage("dict", min, actual, format!("{sub} {body}")),
        }
    }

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
                        "unknown or ambiguous subcommand \"{}\": {}",
                        raw,
                        must_be(DICT_SUBCMDS.iter().copied())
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
    macro_rules! wa {
        ($cond:expr, $min:expr) => {
            if $cond {
                return Err(dict_bad(
                    interp,
                    subcmd,
                    $min,
                    args.len(),
                    dict_usage(subcmd),
                ));
            }
        };
        ($cond:expr, $min:expr, $key:literal) => {
            if $cond {
                return Err(dict_bad(interp, subcmd, $min, args.len(), dict_usage($key)));
            }
        };
    }
    match subcmd {
        // ── dict create ?key value ...? ──────────────────────────
        // No -ordered/-unordered options: those are Tcl 8.7/jimtcl
        // extensions; 8.6 takes only pairs (a leading "-unordered" is
        // just a key, and an odd count is the standard arity error).
        "create" => {
            let start = 2;
            wa!(!(args.len() - start).is_multiple_of(2), 2);
            let mut entries = DictMap::ordered_with_capacity((args.len() - start) / 2);
            for c in args[start..].chunks(2) {
                entries.insert(c[0].as_str().to_string(), c[1].clone());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict get dictionary ?key ...? ──────────────────────
        "get" => {
            wa!(args.len() < 3, 3);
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
                return entries
                    .get(key)
                    .cloned()
                    .ok_or_else(|| dict_get_missing(interp, key));
            }
            // Multi-key: must clone intermediate dicts
            let mut current = args[2].clone();
            for key_arg in &args[3..] {
                let key = key_arg.as_str();
                let entries = borrow_dict(interp, &current)?;
                match entries.get(key) {
                    Some(v) => current = v.clone(),
                    None => return Err(dict_get_missing(interp, key)),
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
            // The usage names the INVOKED spelling (dict-26.7 vs
            // dict-27.7 pin both forms), and respects ns_split_head.
            wa!(args.len() < 5, 4);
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
            wa!(args.len() < 5, 5);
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
            let keys: SmallVec<[&str; 4]> =
                args[3..args.len() - 1].iter().map(|v| v.as_str()).collect();
            let updated = interp
                .with_dict_slot(var_name, |v| {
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
            let entries = dict_var_entries(interp, var_name)?;
            let new_entries = dict_set_nested(entries, &keys, value)?;
            let result_val = Value::from_dict_cached(new_entries);
            interp.set_var(var_name, result_val)
        }

        // ── dict unset dictVariable key ?key ...? ──────────────
        "unset" => {
            wa!(args.len() < 4, 4);
            let var_name = args[2].as_str();
            let mut entries = dict_var_entries(interp, var_name)?;
            if args.len() == 4 {
                entries.shift_remove(args[3].as_str());
            } else {
                let keys: Vec<&str> = args[3..].iter().map(|v| v.as_str()).collect();
                dict_unset_nested(&mut entries, &keys)?;
            }
            store_dict_var(interp, var_name, entries)
        }

        // ── dict exists dictionary key ?key ...? ───────────────
        "exists" => {
            wa!(args.len() < 4, 4);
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
            wa!(args.len() < 3 || args.len() > 4, 3);
            let entries = borrow_dict(interp, &args[2])?;
            let pattern = (args.len() == 4).then(|| args[3].as_str());
            let keys: Vec<Value> = entries
                .keys()
                .filter(|k| pattern.is_none() || glob_match(pattern.unwrap(), k))
                .map(|k| Value::from_str(k))
                .collect();
            Ok(Value::from_list_cached(keys))
        }

        // ── dict values dictionary ?pattern? ───────────────────
        "values" => {
            wa!(args.len() < 3 || args.len() > 4, 3);
            let entries = borrow_dict(interp, &args[2])?;
            let pattern = (args.len() == 4).then(|| args[3].as_str());
            let values: Vec<Value> = entries
                .values()
                .filter(|v| pattern.is_none() || glob_match(pattern.unwrap(), v.as_str()))
                .cloned()
                .collect();
            Ok(Value::from_list_cached(values))
        }

        // ── dict size dictionary ───────────────────────────────
        "size" => {
            wa!(args.len() != 3, 3);
            let entries = borrow_dict(interp, &args[2])?;
            Ok(Value::from_int(entries.len() as i64))
        }

        // ── dict for {keyVar valueVar} dictionary body ─────────
        "for" => {
            wa!(args.len() != 5, 5);
            let (key_var, val_var) = dict_two_vars(interp, &args[2], ec::TCL_SYNTAX_DICT_FOR)?;
            // Clone the dict: body evaluation may modify variables
            let entries = parse_dict(interp, &args[3])?;
            let body = &args[4];
            for (k, v) in &entries {
                interp.charge_step()?;
                let step = dict_body_eval(
                    interp,
                    &key_var,
                    &val_var,
                    k,
                    v,
                    body,
                    adj_word(4),
                    adj_total(args.len()),
                    "\"dict for\" body",
                )?;
                match step {
                    DictBodyStep::Done(_) => {}
                    DictBodyStep::Break => break,
                    DictBodyStep::Continue => continue,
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
            wa!(args.len() < 3 || !(args.len() - 3).is_multiple_of(2), 3);
            let mut entries = parse_dict(interp, &args[2])?;
            for chunk in args[3..].chunks(2) {
                entries.insert(chunk[0].as_str().to_string(), chunk[1].clone());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict append dictVariable key ?string ...? ──────────
        "append" => {
            wa!(args.len() < 4, 4);
            let var_name = args[2].as_str();
            let key = args[3].as_str();
            let mut entries = dict_var_entries(interp, var_name)?;
            let mut s = entries
                .get(key)
                .map_or_else(String::new, |v| v.as_str().to_string());
            for v in &args[4..] {
                s.push_str(v.as_str());
            }
            entries.insert(key.to_string(), Value::from_str(&s));
            store_dict_var(interp, var_name, entries)
        }

        // ── dict incr dictVariable key ?increment? ─────────────
        "incr" => {
            wa!(args.len() < 4 || args.len() > 5, 4);
            let var_name = args[2].as_str();
            let key = args[3].as_str();
            let incr = if args.len() == 5 {
                args[4]
                    .as_int()
                    .ok_or_else(|| dict_int_err(interp, &args[4]))?
            } else {
                1
            };
            let mut entries = dict_var_entries(interp, var_name)?;
            // 现存键非整数 → 报错且不动字典（dict-deep 探针：tclsh
            // `expected integer but got "abc"`、d 保持 k abc——原
            // unwrap_or(0) 会静默覆盖成 1）。9.1 口径（D5 重钉）：
            // 非数字现值 errorCode = TCL VALUE NUMBER（smallface d2）。
            let cur = match entries.get(key) {
                Some(v) => v.as_int().ok_or_else(|| dict_int_err(interp, v))?,
                None => 0,
            };
            entries.insert(key.to_string(), Value::from_int(cur + incr));
            store_dict_var(interp, var_name, entries)
        }

        // ── dict lappend dictVariable key ?value ...? ──────────
        "lappend" => {
            wa!(args.len() < 4, 4);
            let var_name = args[2].as_str();
            let key = args[3].as_str();
            let mut entries = dict_var_entries(interp, var_name)?;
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
            store_dict_var(interp, var_name, entries)
        }

        // ── dict remove dictionary ?key ...? ───────────────────
        "remove" => {
            wa!(args.len() < 3, 3);
            let mut entries = parse_dict(interp, &args[2])?;
            for key_arg in &args[3..] {
                entries.shift_remove(key_arg.as_str());
            }
            Ok(Value::from_dict_cached(entries))
        }

        // ── dict with dictVariable ?key ...? body ──────────────
        "with" => {
            wa!(args.len() < 4, 4);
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
            // tclsh leaves the mapped variables in place on error and does
            // not write the dict back; break/continue still write back.
            if let Err(e) = &result {
                if interp.err_is_error(e) {
                    interp.err_exit_frame_raw("body of \"dict with\"");
                }
                let pass_through = matches!(
                    e,
                    Error::ControlFlow { kind, .. }
                        if *kind != crate::error::ControlFlow::Error
                );
                if !pass_through {
                    return result;
                }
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
            wa!(args.len() < 4, 4);
            // The dictionary string is parsed before the filter type is
            // examined (dict-17.5: odd list beats everything else).
            let entries = parse_dict(interp, &args[2])?;
            let ordered = entries.is_ordered();
            let filter_type = args[3].as_str();

            match filter_type {
                "key" | "value" => {
                    // Zero or more patterns; a key/value matching ANY is kept.
                    let patterns: Vec<&str> = args[4..].iter().map(Value::as_str).collect();
                    let by_key = filter_type == "key";
                    let filtered = DictMap::from_iter_with_order(
                        ordered,
                        entries.into_iter().filter(|(k, v)| {
                            let text = if by_key { k.as_str() } else { v.as_str() };
                            patterns.iter().any(|p| glob_match(p, text))
                        }),
                    );
                    Ok(Value::from_dict_cached(filtered))
                }
                "script" => {
                    wa!(args.len() < 6, 6, "filter-script");
                    let (key_var, val_var) =
                        dict_two_vars(interp, &args[4], ec::TCL_SYNTAX_DICT_FILTER)?;
                    let script = &args[5];
                    let mut filtered = entries.empty_like(0);
                    for (k, v) in &entries {
                        let step = dict_body_eval(
                            interp,
                            &key_var,
                            &val_var,
                            k,
                            v,
                            script,
                            adj_word(5),
                            adj_total(args.len()),
                            "\"dict filter\" script",
                        )?;
                        match step {
                            DictBodyStep::Done(r) => {
                                if crate::types::expr_funcs::strict_bool(&r)? {
                                    filtered.insert(k.clone(), v.clone());
                                }
                            }
                            DictBodyStep::Break => break,
                            DictBodyStep::Continue => continue,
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
            wa!(args.len() != 5, 5);
            let (key_var, val_var) = dict_two_vars(interp, &args[2], ec::TCL_SYNTAX_DICT_MAP)?;
            let entries = parse_dict(interp, &args[3])?;
            let body = &args[4];
            let mut result_entries = entries.empty_like(entries.len());
            for (k, v) in &entries {
                let step = dict_body_eval(
                    interp,
                    &key_var,
                    &val_var,
                    k,
                    v,
                    body,
                    adj_word(4),
                    adj_total(args.len()),
                    "\"dict map\" body",
                )?;
                match step {
                    DictBodyStep::Done(new_v) => {
                        result_entries.insert(k.clone(), new_v);
                    }
                    DictBodyStep::Break => return Ok(Value::empty()),
                    DictBodyStep::Continue => continue,
                }
            }
            Ok(Value::from_dict_cached(result_entries))
        }

        // ── dict info dictionary ───────────────────────────────
        "info" => {
            wa!(args.len() != 3, 3);
            // tclsh's Tcl_HashStats over the dict's string-key table: the
            // table is built inserting pairs in list order, so replay the
            // keys through the hash mechanics (interp::tclhash).
            let entries = borrow_dict(interp, &args[2])?;
            let keys: Vec<String> = entries.iter().map(|(k, _)| k.to_string()).collect();
            let (buckets, hist, avg) = crate::interp::tclhash::tcl_table_stats(&keys);
            let mut out = format!("{} entries in table, {} buckets\n", entries.len(), buckets);
            for (i, n) in hist.iter().enumerate() {
                let label = if i == 10 {
                    "10 or more".to_string()
                } else {
                    i.to_string()
                };
                let _ = write!(out, "number of buckets with {label} entries: {n}\n");
            }
            let _ = write!(out, "average search distance for entry: {:.1}", avg);
            Ok(Value::from_str(&out))
        }

        // ── dict update dictVariable key varName ?key varName ...? body
        "update" => {
            wa!(args.len() < 5 || (args.len() - 3).is_multiple_of(2), 5);
            let var_name = args[2].as_str().to_string();
            let body = &args[args.len() - 1];
            let pairs: Vec<(String, String)> = args[3..args.len() - 1]
                .chunks(2)
                .map(|c| (c[0].as_str().to_string(), c[1].as_str().to_string()))
                .collect();

            // dict update 要求变量已存在（dict-deep 探针：tclsh
            // `can't read "novar": no such variable`、不创建——原
            // unwrap_or_default 静默空字典起跑）。
            let dict_val = interp.get_var(&var_name)?.clone();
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

            if let Some(cur_val) = interp.get_var(&var_name).ok().cloned() {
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
    use crate::interp::commands::list::test_helpers::{
        check_err_lines, check_ev_lines, check_lines, eq_err_fresh, eq_fresh, eq_test, eq_tests,
        err_eq_tests,
    };
    use crate::interp::Interp;

    fn fx(name: &str) -> &'static str {
        let data = include_str!("data/dict_test_fixtures.txt");
        let tag = format!("@@ {name}\n");
        let start = data.find(&tag).unwrap() + tag.len();
        let end = data[start..]
            .find("\n@@ ")
            .map_or(data.len(), |e| start + e);
        &data[start..end]
    }

    include!("data/dict_test_cases.txt");

    #[test]
    fn test_dict_with_nested_key_path() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/dict_nested_path_cases.txt"));
    }

    #[test]
    fn test_dict_getwithdefault_missing_key_errors() {
        check_err_lines(include_str!("data/dict_getdef_missing_cases.txt"));
    }

    #[test]
    fn test_dict_update_basic() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/dict_update_basic_cases.txt"));
    }

    #[test]
    fn test_dict_parse_junk_errors() {
        check_err_lines(include_str!("data/dict_parse_junk_errors.txt"));
    }

    #[test]
    fn test_dict_unset_missing_path_key() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/dict_unset_cases.txt"));
    }

    #[test]
    fn test_dict_for_varlist_strict() {
        let _ = include_str!("data/dict_filter_error_cases.txt");
        check_err_lines("dict for \"\\{x\" x x|unmatched open brace in list");
    }

    #[test]
    fn test_tcl_mathop_plus() {
        check_lines(include_str!("data/dict_mathop_cases.txt"));
        check_err_lines(include_str!("data/dict_mathop_error.txt"));
    }

    #[test]
    fn test_dict_filter_parses_dict_before_type() {
        check_err_lines(include_str!("data/dict_filter_error_cases.txt"));
    }

    #[test]
    fn test_dict_filter_script_varlist_strict() {
        check_err_lines(include_str!("data/dict_varlist_error_cases.txt"));
    }

    #[test]
    fn test_dict_nested_set_fastpath_repeated_writes() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/dict_nested_fast_cases.txt"));
    }

    #[test]
    fn test_dict_nested_set_drill_into_scalar_is_an_error() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/dict_drill_cases.txt"));
    }

    #[test]
    fn test_dict_ordered_set_preserves_existing_order() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/dict_ordered_set_cases.txt"));
    }
}
