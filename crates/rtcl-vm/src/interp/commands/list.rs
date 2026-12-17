//! List commands: list, llength, lindex, lappend, lrange, linsert, lreplace,
//! lassign, lrepeat, lreverse, concat, split, join, lmap, lset, lsubst.
//! See list_sort.rs for lsearch and lsort.

use std::borrow::Cow;

use crate::error::{Error, Result};
use crate::interp::error_code as ec;
use crate::interp::Interp;
use crate::value::{is_tcl_space, SeriesRep, Value};
use core::fmt::Write as _;

/// Build an error whose message survives `catch` verbatim (the interp
/// stores `e.to_string()` into the result variable, and `Error::Msg`
/// displays as exactly the payload).
pub(crate) fn tcl_err(msg: impl Into<String>) -> Error {
    Error::Msg(msg.into())
}

/// Tcl's wrong-#-args error (`WrongNumArgs` so `fill_wrong_args` and
/// `render_ens_wrong_args` substitute the invoked argv0 / ensemble head).
#[allow(dead_code)]
pub(crate) fn wrong_args(name: &str, usage: &str) -> Error {
    Error::wrong_args_with_usage(name, 1, 0, usage)
}

/// [`wrong_args`] with the `::errorCode` set to `TCL WRONGARGS`.
pub(crate) fn wrong_args_e(interp: &mut Interp, name: &str, usage: &str) -> Error {
    set_error_code(interp, ec::TCL_WRONGARGS);
    wrong_args(name, usage)
}

/// Resolve a Tcl index argument or raise the standard bad-index error.
pub(crate) fn require_index(interp: &mut Interp, idx: &str, len: usize) -> Result<i64> {
    parse_tcl_index(idx, len).ok_or_else(|| bad_index(interp, idx))
}

/// Generic runtime error (the shape most command errors use here).
pub(crate) fn generic_err(msg: impl Into<String>) -> Error {
    Error::runtime(msg, crate::error::ErrorCode::Generic)
}

/// Set `::errorCode` and build a Tcl-level error message.
pub(crate) fn code_err(interp: &mut Interp, code: &str, msg: impl Into<String>) -> Error {
    set_error_code(interp, code);
    tcl_err(msg)
}

/// ARITH DOMAIN error with Tcl's three-element errorCode list.
fn lseq_domain_err(interp: &mut Interp, msg: impl Into<String>) -> Error {
    set_error_code_list(
        interp,
        &[
            "ARITH",
            "DOMAIN",
            "domain error: argument not in valid range",
        ],
    );
    tcl_err(msg)
}

/// Split whitespace-separated static data into a command/option table.
pub(crate) fn data_words(data: &'static str) -> Vec<&'static str> {
    data.split_whitespace().collect()
}

/// Exact match wins, otherwise a unique prefix resolves. Returns
/// `(hit, ambiguous)`.
pub(crate) fn lookup_prefix<'a>(table: &[&'a str], raw: &str) -> (Option<&'a str>, bool) {
    if let Some(&exact) = table.iter().find(|s| **s == raw) {
        return (Some(exact), false);
    }
    let mut hit = None;
    for &cand in table {
        if cand.starts_with(raw) {
            if hit.is_some() {
                return (None, true);
            }
            hit = Some(cand);
        }
    }
    (hit, false)
}

/// "must be a, b, or c" option list text.
pub(crate) fn must_be<'a>(opts: impl Iterator<Item = &'a str>) -> String {
    let listed: Vec<&str> = opts.collect();
    let body: String = listed
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let sep = if i > 0 { ", " } else { "" };
            let or = if i + 1 == listed.len() { "or " } else { "" };
            format!("{sep}{or}{o}")
        })
        .collect();
    format!("must be {body}")
}

macro_rules! arity {
    ($cond:expr, $interp:expr, $name:expr, $usage:expr) => {
        if $cond {
            return Err(wrong_args_e($interp, $name, $usage));
        }
    };
}
macro_rules! idx_or_bad {
    ($interp:expr, $v:expr, $len:expr) => {
        $crate::interp::commands::list::require_index($interp, $v, $len)?
    };
}
pub(crate) use idx_or_bad;

/// 形态感知族 wrong-args（ARCH-TODO D1 主体，2026-12-06）：msg 首词 =
/// 子命令段。拆分形头 = ns_split 转发器的调用名（ns_split_head）+
/// msg 去首词（oracle 钉形：体无子命令段——`::tcl::array::get
/// arrayName ?pattern?"`）；顶层形头 = 族名 + msg 全文（`array get
/// arrayName ?pattern?"`）。
pub(crate) fn wrong_args_f(interp: &Interp, fam: &str, msg: &str) -> Error {
    match &interp.ns_split_head {
        Some(head) => {
            let rest = msg.split_once(' ').map(|(_, r)| r).unwrap_or("");
            if rest.is_empty() {
                tcl_err(format!("wrong # args: should be \"{head}\""))
            } else {
                tcl_err(format!("wrong # args: should be \"{head} {rest}\""))
            }
        }
        None => tcl_err(format!("wrong # args: should be \"{fam} {msg}\"")),
    }
}

/// Mirror Tcl setting `::errorCode` at the point an error is raised.
pub(crate) fn set_error_code(interp: &mut Interp, code: &str) {
    interp.global_insert("errorCode".to_string(), Value::from_str(code));
    interp.error_state.set_err_code_raised(true);
}

/// `::errorCode` 抬升为**多元素列表**（oracle 的 Tcl_SetErrorCode(interp,
/// "ARITH", "DOMAIN", msg, NULL) 形——第三元带空格，canonical 渲染括起）。
/// 平串形经 `dict getd $opts -errorcode` 读回时丢括号（lseq-4.21.4 钉形）。
pub(crate) fn set_error_code_list(interp: &mut Interp, elems: &[&str]) {
    let items: Vec<Value> = elems.iter().map(|s| Value::from_str(s)).collect();
    interp.global_insert("errorCode".to_string(), Value::from_list(&items));
    interp.error_state.set_err_code_raised(true);
}

/// Parse a command argument as a list; malformed lists raise Tcl's error
/// (`unmatched open brace in list` etc.) with the matching `::errorCode`.
pub(crate) fn strict_list(interp: &mut Interp, v: &Value) -> Result<Vec<Value>> {
    v.as_list_strict().map_err(|e| {
        set_error_code(interp, e.code);
        tcl_err(e.message)
    })
}

/// [`strict_list`] with a borrow fast path: a value already carrying a
/// list internal rep is viewed in place (zero-copy, tclsh's
/// `TclListObjGetElements` hands out pointers the same way); only
/// string/dict reps materialise a `Vec`.  Hot read paths (foreach,
/// lindex, llength) go through this.
pub(crate) fn strict_list_cow<'a>(interp: &mut Interp, v: &'a Value) -> Result<Cow<'a, [Value]>> {
    match v.as_list_ref() {
        Some(items) => Ok(Cow::Borrowed(items)),
        None => strict_list(interp, v).map(Cow::Owned),
    }
}

/// Tcl's bad-index error (`TCL VALUE INDEX`). 9.1 dropped the
/// "(looks like invalid octal number)" hint (TclCheckBadOctal) — oracle:
/// `string index abc 0o8` is the plain message.
pub(crate) fn bad_index(interp: &mut Interp, idx: &str) -> Error {
    set_error_code(interp, ec::TCL_VALUE_INDEX);
    tcl_err(format!(
        "bad index \"{}\": must be integer?[+-]integer? or end?[+-]integer?",
        idx
    ))
}

/// Tcl's whitespace set (also the list element separators).
pub(crate) fn trim_tcl_space(s: &str) -> &str {
    s.trim_matches(|c: char| is_tcl_space(c as u8))
}

/// Scan a Tcl integer at the start of `s` (9.1 TclParseNumber integer
/// rules: optional sign; `0x`/`0b`/`0o`/`0d` radix prefixes; a bare
/// leading `0` is DECIMAL — legacy octal is gone; `_` separators between
/// digits). Returns (value, bytes consumed) for prefix positions such as
/// index terms; a partial scan yields the accepted prefix.
pub(crate) fn scan_tcl_int(s: &str) -> Option<(i64, usize)> {
    let (neg, radix, digits, stop) = scan_int_parts(s)?;
    let mag = crate::types::bignum::accumulate_mag(digits.as_bytes(), radix)?;
    if mag > i64::MAX as u64 {
        return None;
    }
    let val = mag as i64;
    Some((if neg { -val } else { val }, stop))
}

/// Integer scan sharing parse_tcl_index_end's prefix rules:
/// `(negative, radix, digit-run, stop)`.
fn scan_int_parts(s: &str) -> Option<(bool, u32, &str, usize)> {
    let scan = crate::types::bignum::scan_number(s, true)?;
    let (radix, _) = scan.into_int()?;
    let digits = scan.int_digits(s);
    if digits.is_empty() || digits.bytes().all(|b| b == b'_') {
        return None;
    }
    Some((scan.neg, radix, digits, scan.stop))
}

/// Tcl_GetInt semantics: the whole (whitespace-trimmed) string is an integer.
pub(crate) fn tcl_get_int(s: &str) -> Option<i64> {
    let t = trim_tcl_space(s);
    let (v, used) = scan_tcl_int(t)?;
    if used == t.len() {
        Some(v)
    } else {
        None
    }
}

/// tclsh's static ceilings, both consequences of C-`int` sized lengths:
/// a string value is at most INT_MAX bytes, a list at most 536870909
/// elements. `string repeat` and `lrepeat` report an exceedance as a
/// `TCL MEMORY` error instead of attempting the allocation.
///
/// 9.1 迁移注记：9.x 的长度是 64 位（Tcl_Size），这两个常数不再是
/// tclsh 的上限——lrepeat 的真上限是 `TCL91_LIST_MAX`（见下），string
/// repeat 的真上限是 `TCL_SIZE_MAX` 字节。它们降格为 **rtcl 的物化
/// 预算**：tclsh 9 对大 lrepeat 走惰性 lrepeatType 表示（不逐元素
/// 分配）、对巨 string repeat 真去 alloc；rtcl 一律急切物化，超过预算
/// 的按 9.1 的错误形状拒绝（形状逐字节可比，数字是预算本身），绝不
/// 进入不可捕获的分配中止。
pub(crate) const MAX_VALUE_BYTES: usize = i32::MAX as usize;
pub(crate) const MAX_LIST_ELEMENTS: usize = 536870909;

/// Small series windows/results keep the eager (materialized) path; only
/// larger results stay lazy.  This gives both implementations and keeps
/// ordinary-sized results indistinguishable from a normal list.
pub(crate) const SERIES_EAGER_MAX: i64 = 4096;
/// tclsh 9.1.0（x86-64）的 `LIST_MAX`：tclInt.h 的
/// `(TCL_SIZE_MAX - offsetof(ListStore, slots)) / sizeof(Tcl_Obj *)`，
/// 实测 `lrepeat 9223372036854775807 x` 报
/// `max length (1152921504606846970) of a Tcl list exceeded`。
pub(crate) const TCL91_LIST_MAX: u64 = 1152921504606846970;

/// A repeat/element count in Tcl 9's range（`Tcl_Size`，64 位有符号——
/// 8.6 的 C `int` 上限已随 TIP 626 移除，`4294967296` 是合法 count）：
/// 有效整数但超出 i64（bignum）报 `integer value too large to
/// represent`（ARITH IOVERFLOW），不是数字报 `expected integer but
/// got "…"`（TCL VALUE NUMBER）——都在分配之前（实测钉形）。
pub(crate) fn tcl_count(interp: &mut Interp, v: &Value) -> Result<i64> {
    match v.as_int() {
        Some(n) => Ok(n),
        None => match crate::types::bignum::parse_int(v.as_str().trim()) {
            Some(_) => {
                set_error_code(
                    interp,
                    ec::ARITH_IOVERFLOW_INTEGER_VALUE_TOO_LARGE_TO_REPRESENT,
                );
                Err(tcl_err("integer value too large to represent"))
            }
            None => {
                set_error_code(interp, ec::TCL_VALUE_NUMBER);
                Err(tcl_err(format!(
                    "expected integer but got \"{}\"",
                    v.as_str()
                )))
            }
        },
    }
}

/// A fallible allocation that ran out of room (Rust's default handler
/// aborts the process on a failed allocation, which Tcl `catch` cannot
/// intercept).
pub(crate) fn out_of_memory(interp: &mut Interp, bytes: usize) -> Error {
    set_error_code(interp, ec::TCL_MEMORY);
    tcl_err(format!("not enough memory to allocate {} bytes", bytes))
}

/// Parse a Tcl index (`integer?[+-]integer?` or `end?[+-]integer?`),
/// resolving `end` against `len`. The result may be negative or >= len;
/// callers clamp or report out-of-range as appropriate.
///
/// 9.1 semantics (TIP 626 / tclUtil.c Tcl_GetIntForIndexM，oracle 实测
/// 2026-11-27，E1 批 util-9.x)：项是任意大小整数——整个值先按数解析
/// （超出 wide 的 bignum 按符号饱和到 ±WIDE_MAX）；`end±int` /
/// `int±int` 两项各保留自己的符号，bignum 精确求和后按符号截断到
/// ±WIDE_MAX。**越界不再是错误**——`string index a 0x1FFFFFFFF+0` 是
/// 空串而非 bad index；8.6 的 2^32-1 项界与 C int 回绕（wrap_i32）随
/// 之废除（`-4294967295` 不再回绕成 1）。仅真正解析不出（`0x`、
/// `1.5`、`1+1+1`、`1 + 1`、多元素列表）才 None → bad index。
pub(crate) fn parse_tcl_index(s: &str, len: usize) -> Option<i64> {
    parse_tcl_index_end(s, len as i64 - 1)
}

/// [`parse_tcl_index`] with tclsh's explicit `endValue` (TclGetIntForIndexM
/// callers differ: most pass `length-1`, `string insert` passes `length`).
pub(crate) fn parse_tcl_index_end(s: &str, end_value: i64) -> Option<i64> {
    use crate::types::bignum::{accumulate_mag, parse_int, strip_separators, IntRep};
    use num_bigint::BigInt;
    use num_traits::{Signed, ToPrimitive};
    // 'e' 分流在**原始串**上（oracle GetEndOffsetFromObj tclUtil.c:3596
    // 的 `*bytes != 'e'`——end 臂无首部空白容许：" end"/"end "/" end-1"
    // 拒（9.1 实跑钉形 2026-12-14，N2/util-9.2.x）；"end-1 " 的尾部
    // 空白由 offset 数的 TclParseNumber 容许 → offset 尾 trim 保留。
    // 数字臂自吃首尾空白（TclParseNumber 同——" 3"/"3 " 均合法）。
    // Tcl 数字不以 'e' 起头，两臂互斥同 oracle。
    let t = if s.starts_with('e') {
        s
    } else {
        trim_tcl_space(s)
    };
    // 按符号饱和到 wide（Tcl：BIG → ±WIDE_MAX，C 源 mp_isneg 分支）。
    // 热路径（`12345`/`end-7`）全程 i64/i128，零 BigInt 分配——只有
    // bignum 项才提升（基准 e1_iostr_bench：BigInt 回退曾致 ix 命中
    // +20%）。
    fn sat_i128(v: i128) -> i64 {
        v.clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }
    fn saturate(v: &BigInt) -> i64 {
        v.to_i64()
            .unwrap_or(if v.is_negative() { i64::MIN } else { i64::MAX })
    }
    // 两项求和：双 i64 走 i128 精确（end/int±int 的 wide 数学饱和等价
    // i128 后饱和）；含 bignum 走 BigInt 精确后截断（oracle：任一项
    // BIG → 全式 expr 精确求值再 truncate）。
    fn op_sum(a: IntRep, minus: bool, b: IntRep) -> i64 {
        match (a, b) {
            (IntRep::I64(x), IntRep::I64(y)) => sat_i128(if minus {
                x as i128 - y as i128
            } else {
                x as i128 + y as i128
            }),
            (a, b) => {
                let (x, y) = (a.to_big(), b.to_big());
                let v = if minus { x - y } else { x + y };
                saturate(&v)
            }
        }
    }
    // 2. "end[+-]integer"（先于数字臂——oracle 'e' 分流先行）：操作符
    // 后无空白，第二项保留自己的符号。
    if s.starts_with('e') {
        let Some(rest) = t.strip_prefix("end") else {
            return None;
        };
        if rest.is_empty() {
            return Some(end_value);
        }
        let rb = rest.as_bytes();
        if rb.len() < 2 || !matches!(rb[0], b'+' | b'-') || is_tcl_space(rb[1]) {
            return None;
        }
        let off = parse_int(trim_tcl_space(&rest[1..]))?;
        return Some(op_sum(IntRep::I64(end_value), rb[0] == b'-', off));
    }
    // 1. 整值数字（Tcl_GetNumberFromObj 先行；end/表达式不是数字）。
    if let Some(rep) = parse_int(t) {
        return Some(match rep {
            IntRep::I64(i) => i,
            IntRep::Big(b) => saturate(&b),
        });
    }
    // 3. "integer[+-]integer"：首项是前缀扫描（剩余留给第二项）。
    let (neg, radix, digits, stop) = scan_int_parts(t)?;
    let first = match accumulate_mag(digits.as_bytes(), radix) {
        Some(mag) if neg && mag == i64::MAX as u64 + 1 => IntRep::I64(i64::MIN),
        Some(mag) if mag <= i64::MAX as u64 => {
            IntRep::I64(if neg { -(mag as i64) } else { mag as i64 })
        }
        _ => {
            let big = BigInt::parse_bytes(strip_separators(digits).as_bytes(), radix)?;
            IntRep::Big(if neg { -big } else { big })
        }
    };
    let rest = &t[stop..];
    if rest.is_empty() {
        return Some(match first {
            IntRep::I64(i) => i,
            IntRep::Big(ref b) => saturate(b),
        });
    }
    let rb = rest.as_bytes();
    if rb.len() < 2 || !matches!(rb[0], b'+' | b'-') || is_tcl_space(rb[1]) {
        return None;
    }
    let second = parse_int(&rest[1..])?;
    Some(op_sum(first, rb[0] == b'-', second))
}

/// Whether a Tcl index is spelled from `end` — the one form whose value
/// depends on the length it is resolved against.
pub(crate) fn index_is_from_end(s: &str) -> bool {
    trim_tcl_space(s).starts_with("end")
}

pub fn cmd_list(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    Ok(Value::from_list(&args[1..]))
}

pub fn cmd_llength(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() != 2, interp, "llength", "list");
    if let Some(n) = args[1].lazy_len() {
        return Ok(Value::from_int(n as i64));
    }
    // 空串快径（tclListObj.c:2045 `bytes == &tclEmptyString` 对位，
    // oracle 2026-12-15 钉形：`llength ""` 不转 list——其余 list 族命令
    // 照常 SetListFromAny，无此豁免）。
    if args[1].is_unparsed_empty_str() {
        return Ok(Value::from_int(0));
    }
    let list = strict_list_cow(interp, &args[1])?;
    Ok(Value::from_int(list.len() as i64))
}

pub fn cmd_lindex(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() < 2, interp, "lindex", "list ?index ...?");
    // Tcl: with no index, the list is returned unparsed.
    if args.len() == 2 {
        return Ok(args[1].clone());
    }
    let mut current = args[1].clone();
    // Tcl: lindex list i j k ... descends into nested lists.
    // A single index argument is itself parsed as a list of indices;
    // a malformed one is treated as a single index string.
    let indices: Vec<Value> = if args.len() == 3 {
        match args[2].as_list() {
            Some(l) => l,
            None => vec![args[2].clone()],
        }
    } else {
        args[2..].to_vec()
    };
    for idx_val in &indices {
        let idx_str = idx_val.as_str();
        current = if let Some(n) = current.lazy_len() {
            let raw = require_index(interp, idx_str, n)?;
            if raw >= 0 && (raw as usize) < n {
                current.lazy_get(raw as usize).unwrap_or_else(Value::empty)
            } else {
                Value::empty()
            }
        } else {
            let list = strict_list_cow(interp, &current)?;
            let raw = require_index(interp, idx_str, list.len())?;
            if raw >= 0 && (raw as usize) < list.len() {
                list[raw as usize].clone()
            } else {
                Value::empty()
            }
        };
    }
    Ok(current)
}

pub fn cmd_lappend(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() < 2, interp, "lappend", "varName ?value ...?");
    let var_name = args[1].as_str();
    // Fast path: the variable already holds a list rep and every
    // mutation guard holds (`var_slot_fast`: no link, array, trace or
    // qualifier) — append in place to the list its slot holds, as tclsh
    // appends to the unshared list object.  Amortised O(1), and nothing
    // leaves a table (a value taken out and put back left a second entry
    // in the insertion log, which moved the variable at the next
    // listing).  Creation, string-rep sources, links, arrays and traced
    // variables keep the rebuilding path below; so does a value that is
    // not a list rep — the strict parse there owns its errors.
    if args.len() >= 3 {
        // D1 步骤 1：with_var_slot（全局臂双写 arena + 镜像重放）。
        if let Some(v) = interp.with_var_slot_any(var_name, |cell| {
            let items = cell.as_list_mut()?;
            for arg in &args[2..] {
                let mut v = arg.clone();
                v.promote_if_region();
                items.push(v);
            }
            Some(cell.clone())
        }) {
            return Ok(v);
        }
    }
    // lappend 是 read-modify-write：读阶段触发 read trace（tclsh 实测；
    // append 不触发——trace-3.1/3.2 钉形）。
    if interp.trace.n_trace_hosts != 0 {
        let (base, elem) = match crate::interp::util::split_array_ref(var_name) {
            Some((b, i)) => (b.to_string(), i.to_string()),
            None => (var_name.to_string(), String::new()),
        };
        let elem_opt = (!elem.is_empty()).then_some(elem.as_str());
        let _ = interp.fire_traces(&base, elem_opt, "read");
    }
    if args.len() == 2 {
        // `lappend var` with no values validates the list but returns the
        // variable's value unchanged (string representation preserved —
        // no canonicalization; creates an empty variable when missing).
        return match interp.get_var(var_name) {
            Ok(v) => {
                let v = v.clone();
                let _ = strict_list(interp, &v)?;
                Ok(v)
            }
            Err(_) => {
                let r = Value::from_list(&[]);
                interp.set_var(var_name, r)
            }
        };
    }
    let mut list = match interp.get_var(var_name) {
        Ok(v) => {
            let v = v.clone();
            strict_list(interp, &v)?
        }
        Err(_) => Vec::new(),
    };
    for arg in &args[2..] {
        list.push(arg.clone());
    }
    let result = Value::from_list(&list);
    interp.set_var(var_name, result.clone())
}

/// Materialize the requested inclusive window of a lazy list value,
/// staying on the concat representation when the window is large.
fn lazy_window(v: &Value, first: i64, last: i64) -> Value {
    let count = last - first + 1;
    if count <= SERIES_EAGER_MAX {
        let out: Vec<Value> = (first..=last)
            .map(|i| v.lazy_get(i as usize).unwrap_or_else(Value::empty))
            .collect();
        Value::from_list(&out)
    } else {
        Value::from_concat(
            v.lazy_slice_segs(first as usize, last as usize)
                .unwrap_or_default(),
        )
    }
}

/// Parse a list argument, borrowing its lazy length when the value carries
/// a lazy view instead of materializing it.
fn list_input(interp: &mut Interp, v: &Value) -> Result<(Option<Vec<Value>>, usize)> {
    if let Some(n) = v.lazy_len() {
        return Ok((None, n));
    }
    let list = strict_list(interp, v)?;
    let n = list.len();
    Ok((Some(list), n))
}

/// Splice `replacement` into a lazy list at `first`, dropping the old range
/// `[first, suffix_start)`; small results stay eager.
fn splice_lazy(
    src: &Value,
    len: usize,
    first: usize,
    suffix_start: usize,
    replacement: &[Value],
    total: usize,
) -> Value {
    let mut segs = Vec::new();
    if first > 0 {
        segs.extend(src.lazy_slice_segs(0, first - 1).unwrap_or_default());
    }
    if !replacement.is_empty() {
        segs.push(crate::value::ListSegment::Values(replacement.to_vec()));
    }
    if suffix_start < len {
        segs.extend(
            src.lazy_slice_segs(suffix_start, len - 1)
                .unwrap_or_default(),
        );
    }
    let v = Value::from_concat(segs);
    if total as i64 <= SERIES_EAGER_MAX {
        Value::from_list(&v.as_list().unwrap_or_default())
    } else {
        v
    }
}

pub fn cmd_lrange(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() != 4, interp, "lrange", "list first last");
    let (list, len) = list_input(interp, &args[1])?;
    let first_raw = idx_or_bad!(interp, args[2].as_str(), len);
    let last_raw = idx_or_bad!(interp, args[3].as_str(), len);
    // Tcl clamps: first < 0 → 0; last >= len → len-1; empty when the
    // resulting range is backwards or starts past the end.
    let first = first_raw.max(0);
    let last = last_raw.min(len as i64 - 1);
    if !(first <= last && (first as usize) < len) {
        return Ok(Value::empty());
    }
    if let Some(list) = list {
        return Ok(Value::from_list(&list[first as usize..=last as usize]));
    }
    // Series 保真（TclArithSeriesObjRange）：子窗 = 新 start 同
    // step/precision 的 arithseries，不物化（lseq-3.8 钉形）。
    if let Some(s) = args[1].series() {
        return Ok(Value::from_series(s.slice(first, last)));
    }
    Ok(lazy_window(&args[1], first, last))
}

pub fn cmd_linsert(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(wrong_args_e(interp, "linsert", "list index ?element ...?"));
    }
    let (list, len) = list_input(interp, &args[1])?;
    // Tcl resolves the index against len+1 (`end` means "after the last
    // element") and clamps into [0, len].
    let index = require_index(interp, args[2].as_str(), len + 1)?.clamp(0, len as i64) as usize;
    if let Some(list) = list {
        let mut result = Vec::with_capacity(list.len() + args.len() - 3);
        result.extend(list[..index].iter().cloned());
        result.extend(args[3..].iter().cloned());
        result.extend(list[index..].iter().cloned());
        return Ok(Value::from_list(&result));
    }
    Ok(splice_lazy(
        &args[1],
        len,
        index,
        index,
        &args[3..],
        len + args.len() - 3,
    ))
}

pub fn cmd_lreplace(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(wrong_args_e(
            interp,
            "lreplace",
            "list first last ?element ...?",
        ));
    }
    let (list, len) = list_input(interp, &args[1])?;
    // Tcl clamps first into [0, len] and last into [-inf, len-1];
    // last < first is a pure insertion at `first`.
    let first = require_index(interp, args[2].as_str(), len)?.clamp(0, len as i64) as usize;
    let last = require_index(interp, args[3].as_str(), len)?.min(len as i64 - 1);
    let suffix_start = if last >= first as i64 {
        (last + 1) as usize
    } else {
        first
    };
    if let Some(list) = list {
        let mut result = Vec::with_capacity(list.len() + args.len() - 4);
        result.extend(list[..first].iter().cloned());
        result.extend(args[4..].iter().cloned());
        result.extend(list[suffix_start..].iter().cloned());
        return Ok(Value::from_list(&result));
    }
    let total = first + (args.len() - 4) + len.saturating_sub(suffix_start);
    Ok(splice_lazy(
        &args[1],
        len,
        first,
        suffix_start,
        &args[4..],
        total,
    ))
}

pub fn cmd_lassign(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() < 2, interp, "lassign", "list ?varName ...?");
    let vars: Vec<&str> = args[2..].iter().map(|v| v.as_str()).collect();
    if let Some(len) = args[1].lazy_len() {
        for (i, var) in vars.iter().enumerate() {
            let value = if i < len {
                args[1].lazy_get(i).unwrap_or_else(Value::empty)
            } else {
                Value::empty()
            };
            interp.set_var(var, value)?;
        }
        if len > vars.len() {
            // Series 保真（TclArithSeriesObjRange 同窗算）：尾 = 子
            // arithseries，不物化（lseq-3.9 钉形；全取尽 = 裸空对象）。
            if let Some(s) = args[1].series() {
                return Ok(Value::from_series(
                    s.slice(vars.len() as i64, len as i64 - 1),
                ));
            }
            return Ok(lazy_window(&args[1], vars.len() as i64, len as i64 - 1));
        }
        return Ok(Value::empty());
    }
    let list = strict_list(interp, &args[1])?;
    for (i, var) in vars.iter().enumerate() {
        let value = list.get(i).cloned().unwrap_or_else(Value::empty);
        interp.set_var(var, value)?;
    }
    if list.len() > vars.len() {
        Ok(Value::from_list(&list[vars.len()..]))
    } else {
        Ok(Value::empty())
    }
}

pub fn cmd_lrepeat(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() < 2, interp, "lrepeat", "count ?value ...?");
    let count = tcl_count(interp, &args[1])?;
    if count < 0 {
        set_error_code(interp, ec::TCL_OPERATION_LREPEAT_NEGARG);
        return Err(tcl_err(format!(
            "bad count \"{}\": must be integer >= 0",
            args[1].as_str()
        )));
    }
    let elements: Vec<Value> = args[2..].to_vec();
    if elements.is_empty() {
        return Ok(Value::empty());
    }
    // tclsh 9.1 checks `objc > LIST_MAX/repeatCount` before building
    // (Tcl_ListObjRepeat) and reports `max length (N) of a Tcl list
    // exceeded` with TCL MEMORY.  rtcl materializes eagerly, so a second,
    // smaller budget applies below LIST_MAX — the same message shape with
    // the budget as the number (tclsh never errors inside its budget, so
    // that band has no byte-comparable oracle).
    let over = |interp: &mut Interp, max: u64| -> Error {
        set_error_code(interp, ec::TCL_MEMORY);
        tcl_err(format!("max length ({max}) of a Tcl list exceeded"))
    };
    // S21 wasm32 兼容：count×elements 的守卫留在 u128 域——usize=u32
    // 时 `count as usize` 先窄化会把 2^32 截成 0，守卫全被绕过且循环
    // 体静默产出空列表（silently wrong）。预算内（≤ MAX_LIST_ELEMENTS
    // < u32::MAX）再窄化，两个目标都安全。
    let total_wide = (count as u128) * (elements.len() as u128);
    if total_wide > TCL91_LIST_MAX as u128 {
        return Err(over(interp, TCL91_LIST_MAX));
    }
    if total_wide > MAX_LIST_ELEMENTS as u128 {
        return Err(over(interp, MAX_LIST_ELEMENTS as u64));
    }
    let count = count as usize;
    let total = total_wide as usize;
    let mut result = Vec::new();
    result
        .try_reserve(total)
        .map_err(|_| out_of_memory(interp, total * core::mem::size_of::<Value>()))?;
    for _ in 0..count {
        result.extend(elements.iter().cloned());
    }
    Ok(Value::from_list(&result))
}

pub fn cmd_lreverse(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() != 2, interp, "lreverse", "list");
    if let Some(len) = args[1].lazy_len() {
        // Series 保真（TclArithSeriesObjReverse）：start/end 换向 +
        // step 反号，不物化（lseq-3.11/3.30/3.31 钉形）。
        if let Some(s) = args[1].series() {
            return Ok(Value::from_series(s.reverse()));
        }
        if len as i64 <= SERIES_EAGER_MAX {
            let mut out = Vec::with_capacity(len);
            for i in (0..len).rev() {
                out.push(args[1].lazy_get(i).unwrap_or_else(Value::empty));
            }
            return Ok(Value::from_list(&out));
        }
        return Ok(Value::from_concat(
            args[1].lazy_reverse_segs().unwrap_or_default(),
        ));
    }
    let mut list = strict_list(interp, &args[1])?;
    list.reverse();
    Ok(Value::from_list(&list))
}

pub fn cmd_concat(_interp: &mut Interp, args: &[Value]) -> Result<Value> {
    // Tcl_ConcatObj（tclUtil.c）：先查全参数是否 canonical list（或空
    // 串）——是则走 **list 路径**（元素级拼接 → canonical list、无字节
    // 表示；首元素 '#' 检查只作用于第二及之后的 list——首个 list 直接
    // copy，oracle concat [list #a] [list b] = list rep 钉形）；否则串接
    // *string reps*（Tcl_ConcatObj 慢路径：TclNewObj + Tcl_SetObjLength
    // → SetStringFromAny → **string 型 + 字节面**），stripping
    // leading/trailing whitespace — but a trailing whitespace run whose
    // last char is backslash-escaped stays, so `{b\   }` trims to `b\ `
    // (util-4.2) while `b\\   ` trims to `b\\` (util-4.3).  No list
    // parsing, no re-escaping (probed: `{"x y"}` keeps its quotes,
    // `{a$b}` keeps the dollar, `a {b{c}` is not validated).
    // 全参数为非 canonical 空串时 list 路径 resPtr = TclNewObj 空对象
    // （pure + 字节面 tclEmptyString，oracle concat {} {} = pure 1）。
    let mut canon: Vec<Value> = Vec::new();
    let mut any_canon = false;
    for arg in &args[1..] {
        // lazy 视图（arithseries / lazy concat）= 纯列表元素面
        //（Tcl_ConcatObj 对 abstract-list 参数不落字符串物化——元素逐个
        // 生成即可；lseq-4.17 钉形：concat 后 series 实参字节面仍空）。
        let lazy_elems: Option<Vec<Value>> = arg.lazy_len().map(|len| {
            let mut elems = Vec::with_capacity(len);
            for i in 0..len {
                elems.push(arg.lazy_get(i).unwrap_or_else(Value::empty));
            }
            elems
        });
        let elems = match (arg.canonical_list_elems(), lazy_elems) {
            (Some(e), _) => e,
            (None, Some(e)) => e,
            (None, None) => {
                if !arg.as_str().is_empty() {
                    return Ok(concat_slow(args));
                }
                continue;
            }
        };
        any_canon = true;
        if !canon.is_empty() && elems.first().is_some_and(|e| e.as_str().starts_with('#')) {
            // Abandon ship（tclUtil.c '#' 律）→ slow 路径。
            return Ok(concat_slow(args));
        }
        canon.extend(elems);
    }
    if !any_canon {
        // 无 canonical 贡献（全空串）→ 新空对象（pure + 字节面）。
        return Ok(Value::from_str(""));
    }
    Ok(Value::from_list(&canon))
}

/// Tcl_ConcatObj 慢路径（字符串表示拼接 → string 型 + 字节面）。
fn concat_slow(args: &[Value]) -> Value {
    let mut result = String::new();
    for arg in &args[1..] {
        let trimmed = concat_trim(arg.as_str());
        if trimmed.is_empty() {
            continue;
        }
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(trimmed);
    }
    // mem_epoch 归区面（A2 N-parts 拼接——concat_values 增长臂的
    // 慢径孪生）：结果新鲜串落区 bump。
    let v = Value::from_string_fresh(result);
    v.mark_string_type();
    v
}

/// Strip leading Tcl whitespace; strip trailing whitespace but stop as
/// soon as the whitespace char being removed has a backslash before it
/// (an escaped space is element content, not a separator).
fn concat_trim(s: &str) -> &str {
    let b = s.as_bytes();
    let mut start = 0;
    while start < b.len() && is_tcl_space(b[start]) {
        start += 1;
    }
    let mut end = b.len();
    while end > start && is_tcl_space(b[end - 1]) {
        if end >= 2 && b[end - 2] == b'\\' {
            break;
        }
        end -= 1;
    }
    &s[start..end]
}

pub fn cmd_split(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(wrong_args_e(interp, "split", "string ?splitChars?"));
    }
    // P3 视图：片 = 源串连续字节区间 → 子串视图。共享面三态：父精确
    // 堆串/已冻结 → 原地冻结共享；父 append 缓冲（cap != len）→ 冻结
    // 拷贝一次（1 次整串拷贝替代 N 次片拷贝）；内联父 → 内联拷贝（片
    // ≤16B 零载荷分配，今日同形）。
    let _ = args[1].as_str();
    let parts = args[1].shared_parts();
    let string = args[1].as_str();
    if string.is_empty() {
        return Ok(Value::empty());
    }
    let split_chars = if args.len() == 3 {
        args[2].as_str()
    } else {
        " \t\n\r"
    };
    let view = |st: usize, en: usize| match parts {
        Some(pp) => Value::view_from_parts(pp, st, en),
        None => Value::from_str(&string[st..en]),
    };
    let result: Vec<Value> = if split_chars.is_empty() {
        string
            .char_indices()
            .map(|(i, c)| view(i, i + c.len_utf8()))
            .collect()
    } else {
        // Tcl splits on each splitChars byte individually, producing
        // empty fields for adjacent separators.
        string
            .split(|c| split_chars.contains(c))
            .map(|piece| {
                let st = piece.as_ptr() as usize - string.as_ptr() as usize;
                view(st, st + piece.len())
            })
            .collect()
    };
    Ok(Value::from_list(&result))
}

pub fn cmd_join(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 || args.len() > 3 {
        return Err(wrong_args_e(interp, "join", "list ?joinString?"));
    }
    let list = strict_list(interp, &args[1])?;
    let sep = if args.len() == 3 {
        args[2].as_str()
    } else {
        " "
    };
    let result: String = list
        .iter()
        .map(|v| v.as_str())
        .collect::<Vec<&str>>()
        .join(sep);
    // mem_epoch 归区面（census §1.2 D4 serialize/join）。
    Ok(Value::from_string_fresh(result))
}

struct LoopGroup<'a> {
    vars: Vec<String>,
    data: super::loops::ListData<'a>,
}

fn parse_loop_groups<'a>(
    interp: &mut Interp,
    args: &'a [Value],
    cmd: &str,
    needvars_code: &str,
) -> Result<Vec<LoopGroup<'a>>> {
    let mut groups = Vec::new();
    let mut i = 1;
    while i < args.len() - 1 {
        let var_list = strict_list(interp, &args[i])?;
        if var_list.is_empty() {
            set_error_code(interp, needvars_code);
            return Err(tcl_err(format!("{cmd} varlist is empty")));
        }
        let vars = var_list.iter().map(|v| v.as_str().to_string()).collect();
        let data = super::loops::list_data(interp, &args[i + 1])?;
        groups.push(LoopGroup { vars, data });
        i += 2;
    }
    Ok(groups)
}

fn max_loop_iters(groups: &[LoopGroup<'_>]) -> usize {
    groups
        .iter()
        .map(|g| g.data.len().div_ceil(g.vars.len().max(1)))
        .max()
        .unwrap_or(0)
}

fn decorate_loop_var_err(interp: &mut Interp, e: Error, cmd: &str, var: &str) -> Error {
    if interp.err_is_error(&e) {
        set_error_code(interp, ec::TCL_WRITE_VARNAME);
        if interp.error_state.info_is_none() {
            interp.error_state.set_err_info(Some(e.message_text()));
        }
        if let Some(info) = interp.error_state.info_mut() {
            let _ = write!(info, "\n    (setting {cmd} loop variable \"{}\")", var);
        }
    }
    e
}

/// Shared implementation of `lmap` (filter=false) and `lfilter` (filter=true).
fn each_loop(interp: &mut Interp, args: &[Value], filter: bool) -> Result<Value> {
    const USAGE: &str = "varList list ?varList list ...? command";
    let (name, need, kind) = if filter {
        (
            "lfilter",
            ec::TCL_OPERATION_LFILTER_NEEDVARS,
            super::loops::LoopKind::Lfilter,
        )
    } else {
        (
            "lmap",
            ec::TCL_OPERATION_LMAP_NEEDVARS,
            super::loops::LoopKind::Lmap,
        )
    };
    if args.len() < 4 || !args.len().is_multiple_of(2) {
        return Err(wrong_args_e(interp, name, USAGE));
    }
    if (interp.lexical_body || interp.lexical_ctx_unit)
        && super::loops::foreach_inline_shape(interp, args)
    {
        return super::loops::foreach_lexical(interp, args, kind);
    }
    let body = &args[args.len() - 1];
    let mut collected: Vec<Value> = Vec::new();
    let groups = parse_loop_groups(interp, args, name, need)?;
    let max_iters = max_loop_iters(&groups);
    use crate::interp::commands::coro as c;
    let mut resumed = if filter {
        None
    } else {
        c::take_rust_loop_resume(
            interp,
            |k| {
                matches!(
                    k,
                    c::RustLoopKind::LmapBodyDone { .. } | c::RustLoopKind::LmapVarBind { .. }
                )
            },
            args,
        )
    };
    let start_idx = match &mut resumed {
        Some(c::RustLoopResume {
            kind: c::RustLoopKind::LmapBodyDone { idx, collected: c2 },
            feed,
            ..
        }) => {
            collected = std::mem::take(c2);
            collected.push(std::mem::take(feed));
            *idx + 1
        }
        Some(c::RustLoopResume {
            kind: c::RustLoopKind::LmapVarBind { idx, collected: c2 },
            ..
        }) => {
            collected = std::mem::take(c2);
            *idx
        }
        _ => 0,
    };
    let site = if filter {
        super::super::eval_site::EvalSite::LfilterBody
    } else {
        super::super::eval_site::EvalSite::LmapBody
    };
    for idx in start_idx..max_iters {
        interp.charge_step()?;
        let mut prime: Option<Value> = None;
        for (gi, g) in groups.iter().enumerate() {
            let n = g.vars.len();
            for (vi, var) in g.vars.iter().enumerate() {
                let value = g.data.get(idx * n + vi).unwrap_or_else(Value::empty);
                if filter && gi == 0 && vi == 0 {
                    prime = Some(value.clone());
                }
                if let Err(e) = interp.set_var(var, value) {
                    let e = decorate_loop_var_err(interp, e, name, var);
                    if !filter && e.is_suspend() {
                        c::arm_rust_loop_resume(
                            interp,
                            c::RustLoopKind::LmapVarBind {
                                idx,
                                collected: collected.clone(),
                            },
                            args,
                        );
                    }
                    return Err(e);
                }
            }
        }
        match interp.eval_site_body(site, body) {
            Ok(v) if filter => {
                if let Some(p) = prime {
                    if crate::types::expr_funcs::strict_bool(&v)? {
                        collected.push(p);
                    }
                }
            }
            Ok(v) => collected.push(v),
            Err(e) if !filter && e.is_suspend() => {
                c::arm_rust_loop_resume(
                    interp,
                    c::RustLoopKind::LmapBodyDone {
                        idx,
                        collected: collected.clone(),
                    },
                    args,
                );
                return Err(e);
            }
            Err(e) => {
                if e.is_break() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    break;
                }
                if e.is_continue() {
                    if e.loop_level() > 1 {
                        return Err(e.with_decremented_loop_level());
                    }
                    continue;
                }
                interp.err_exit_frame(if filter {
                    "\"lfilter\" body"
                } else {
                    "\"lmap\" body"
                });
                return Err(e);
            }
        }
    }
    Ok(Value::from_list(&collected))
}

/// lmap — Like foreach but collects body results into a list.
pub fn cmd_lmap(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    each_loop(interp, args, false)
}

/// lfilter varList list ?varList list ...? command — TIP 735 (tclsh 9.1).
pub fn cmd_lfilter(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    each_loop(interp, args, true)
}

/// lseq — numeric series (tclsh 9.1, TIP 746: no expr evaluation; the
/// arguments decode per tclCmdIL.c `Tcl_LseqObjCmd`'s arg_key state
/// machine, the math per tclArithSeries.c).
pub fn cmd_lseq(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    use crate::types::bignum::{accumulate_mag, int_rep, strip_separators, IntRep};
    use num_bigint::BigInt;
    use num_traits::{Signed, ToPrimitive};

    #[derive(Clone, Copy, PartialEq)]
    enum Op {
        Dots,
        To,
        Count,
        By,
    }
    #[derive(Clone, Copy)]
    struct Num {
        i: i64,
        d: f64,
        dbl: bool,
        big: bool,
    }
    impl Num {
        fn int(i: i64) -> Self {
            Num {
                i,
                d: i as f64,
                dbl: false,
                big: false,
            }
        }
        fn big() -> Self {
            Num {
                i: 0,
                d: f64::NAN,
                dbl: false,
                big: true,
            }
        }
        fn dbl(d: f64) -> Self {
            Num {
                i: 0,
                d,
                dbl: true,
                big: false,
            }
        }
    }

    let wrong = |i: &mut Interp| wrong_args_e(i, "lseq", "n ??op? n ??by? n??");
    let as_number = |v: &Value| match int_rep(v) {
        Some(IntRep::I64(i)) => Some(Num::int(i)),
        Some(IntRep::Big(_)) => Some(Num::big()),
        None => v.as_float().map(Num::dbl),
    };
    let wide_err = |i: &mut Interp, v: &Value| {
        code_err(
            i,
            ec::TCL_VALUE_INTEGER,
            format!("expected integer but got \"{}\"", v.as_str()),
        )
    };
    let over_err = |i: &mut Interp| {
        code_err(
            i,
            ec::ARITH_IOVERFLOW_INTEGER_VALUE_TOO_LARGE_TO_REPRESENT,
            "integer value too large to represent",
        )
    };

    if args.len() > 6 {
        return Err(wrong(interp));
    }
    const NUMERIC: u8 = 1;
    const RANGE_KW: u8 = 2;
    let objc = args.len();
    let mut arg_key: u32 = 0;
    let mut nums: Vec<(Value, Num)> = Vec::new();
    let mut ops: Vec<Op> = Vec::new();
    let mut rem_nums = 3i32;
    let mut allowed = NUMERIC;
    for i in 1..objc {
        let v = &args[i];
        if allowed & NUMERIC != 0 {
            if let Some(n) = as_number(v) {
                rem_nums -= 1;
                arg_key = arg_key.wrapping_mul(10) + 1;
                allowed = RANGE_KW;
                if rem_nums != 1 || (objc - 1 - i) != 2 {
                    allowed |= NUMERIC;
                }
                nums.push((v.clone(), n));
                continue;
            }
        }
        if allowed & RANGE_KW != 0 {
            let op = match v.as_str() {
                ".." => Some(Op::Dots),
                "to" => Some(Op::To),
                "count" => Some(Op::Count),
                "by" => Some(Op::By),
                _ => None,
            };
            if let Some(op) = op {
                if i == objc - 1 {
                    return Err(tcl_err(format!("missing \"{}\" value.", v.as_str())));
                }
                arg_key = arg_key.wrapping_mul(10) + 2;
                allowed = NUMERIC;
                ops.push(op);
                continue;
            }
        }
        if allowed & NUMERIC == 0 {
            return Err(code_err(
                interp,
                ec::TCL_LOOKUP_INDEX_OPERATION,
                format!(
                    "bad operation \"{}\": must be .., to, count, or by",
                    v.as_str()
                ),
            ));
        }
        return Err(code_err(
            interp,
            ec::TCL_VALUE_NUMBER,
            format!("expected number but got \"{}\"", v.as_str()),
        ));
    }

    let nth = |i: usize| nums.get(i).cloned();
    let zero = || Some((Value::from_int(0), Num::int(0)));
    let roles = match arg_key {
        1 => [zero(), None, None, nth(0)],
        11 => [nth(0), nth(1), None, None],
        111 => [nth(0), nth(1), nth(2), None],
        121 => match ops[0] {
            Op::Dots | Op::To => [nth(0), nth(1), None, None],
            Op::By => [zero(), None, nth(1), nth(0)],
            Op::Count => [nth(0), None, None, nth(1)],
        },
        1211 => match ops[0] {
            Op::Dots | Op::To => [nth(0), nth(1), nth(2), None],
            Op::Count => [nth(0), None, nth(2), nth(1)],
            _ => return Err(wrong(interp)),
        },
        1121 if ops[0] == Op::By => [nth(0), nth(1), nth(2), None],
        12121 if ops[1] == Op::By => match ops[0] {
            Op::Dots | Op::To => [nth(0), nth(1), nth(2), None],
            Op::Count => [nth(0), None, nth(2), nth(1)],
            Op::By => return Err(wrong(interp)),
        },
        _ => return Err(wrong(interp)),
    };
    let [start_obj, end_obj, step_obj, count_obj] = roles;
    let use_d = [&start_obj, &end_obj, &step_obj]
        .into_iter()
        .flatten()
        .any(|(_, n)| n.dbl);
    const WIDE_F: f64 = 9223372036854775808.0;
    let count_val = match &count_obj {
        Some((cv, n)) if n.big => return Err(over_err(interp)),
        Some((cv, n))
            if n.dbl
                && !(n.d.is_finite() && n.d.floor() == n.d && (-WIDE_F..WIDE_F).contains(&n.d)) =>
        {
            return Err(wide_err(interp, cv));
        }
        Some((_, n)) => Some(if n.dbl { n.d as i64 } else { n.i }),
        None => None,
    };
    let mut ints = [0i64, 0, 1];
    let mut dbls = [0.0f64, 0.0, 1.0];
    for (k, slot) in [start_obj.as_ref(), end_obj.as_ref(), step_obj.as_ref()]
        .into_iter()
        .enumerate()
    {
        let Some((v, n)) = slot else { continue };
        if use_d {
            dbls[k] = n.d;
        } else if n.big {
            return Err(over_err(interp));
        } else if n.dbl && !(-WIDE_F..WIDE_F).contains(&n.d) {
            return Err(wide_err(interp, v));
        } else {
            ints[k] = if n.dbl { n.d as i64 } else { n.i };
        }
    }
    let (mut istart, mut iend, mut istep) = (ints[0], ints[1], ints[2]);
    let (mut dstart, mut dend, mut dstep) = (dbls[0], dbls[1], dbls[2]);

    let prec_of = |slot: &Option<(Value, Num)>| -> u32 {
        slot.as_ref().map_or(0, |(v, _)| {
            let s = v.as_str();
            if s.contains('e') || s.contains('E') {
                0
            } else {
                s.find('.').map_or(0, |p| (s.len() - p - 1) as u32)
            }
        })
    };
    let precision = prec_of(&start_obj)
        .max(prec_of(&end_obj))
        .max(prec_of(&step_obj));
    let arith_len_int = |start: i64, end: i64, step: i64| -> i64 {
        let delta = end.wrapping_sub(start);
        if (step > 0 && delta < 0) || (step < 0 && delta > 0) {
            return 0;
        }
        if step == 0 {
            return 1;
        }
        delta.wrapping_div(step).wrapping_add(1).max(0)
    };
    let round_i = |x: f64| x.round() as i64;
    let arith_len_dbl = |mut start: f64, mut end: f64, mut step: f64, prec: u32| -> i64 {
        if step == 0.0 {
            return 1;
        }
        if prec > 0 {
            let scale = 10f64.powi(prec as i32);
            start *= scale;
            end *= scale;
            step *= scale;
        }
        end -= start;
        if (-WIDE_F..=WIDE_F).contains(&end) && (-WIDE_F..=WIDE_F).contains(&step) {
            let istep = round_i(step);
            if istep != 0 {
                let ilen = round_i(end).wrapping_div(istep).wrapping_add(1);
                return if ilen < 0 { 0 } else { ilen };
            }
        }
        let mut len = (end / step) + 1.0;
        if len >= 1.8446744073709552e19 {
            len = 1.8446744073709552e19;
        } else if len <= 0.0 {
            len = 1.0;
        }
        if len >= 9.223372036854776e18 {
            i64::MIN
        } else {
            len as i64
        }
    };
    let len: i64 = if end_obj.is_some() {
        if step_obj.is_none() {
            if use_d {
                if dstart > dend {
                    dstep = -1.0;
                }
            } else if istart > iend {
                istep = -1;
            }
        }
        if let Some(c) = count_val {
            c
        } else if use_d {
            if dstart.is_infinite() || dend.is_infinite() {
                return Err(code_err(
                    interp,
                    ec::TCL_MEMORY,
                    "max length of a Tcl list exceeded",
                ));
            }
            if dend.is_nan() && !dstart.is_nan() {
                let shown = Value::from_float(dend).as_str().to_string();
                return Err(lseq_domain_err(
                    interp,
                    format!("cannot use non-numeric floating-point value \"{shown}\" to estimate length of arith-series"),
                ));
            }
            arith_len_dbl(dstart, dend, dstep, precision)
        } else {
            arith_len_int(istart, iend, istep)
        }
    } else if use_d {
        count_val.unwrap_or(1)
    } else {
        count_val.unwrap_or(1)
    };
    if !use_d && len >= 1 {
        let ni = (len - 1) as u64;
        let abs_step = istep.unsigned_abs();
        let product = (abs_step as i128) * (ni as i128);
        let bad = (abs_step != 0 && (u64::MAX / abs_step) < ni)
            || (istep > 0 && (istart as i128) > (i64::MAX as i128) - product)
            || (istep == i64::MIN && (ni > 0 || istart < 0))
            || (istep < 0 && istep != i64::MIN && (istart as i128) < (i64::MIN as i128) + product);
        if bad {
            return Err(code_err(
                interp,
                ec::ARITH_DOMAIN_INVALID_ARITHMETIC_SERIES_PARAMETER_VALUES,
                "invalid arithmetic series parameter values",
            ));
        }
    }
    if use_d && (dstart + ((len - 1) as f64) * dstep).is_nan() {
        return Err(lseq_domain_err(
            interp,
            "domain error: argument not in valid range",
        ));
    }
    if len < 0 {
        return Ok(Value::empty());
    }
    Ok(Value::from_series(SeriesRep {
        is_double: use_d,
        start: istart,
        step: istep,
        dstart,
        dstep,
        len,
        precision,
    }))
}

/// lpop varName ?index ...? — remove and return an element (tclsh 9.1;
/// tclCmdIL.c Tcl_LpopObjCmd: extraction via TclLindexFlat, removal via
/// TclLsetFlat — an out-of-range index pops empty and then fails in the
/// removal with `index "raw" out of range`).
pub fn cmd_lpop(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() < 2, interp, "lpop", "listvar ?index?");
    let var_name = args[1].as_str().to_string();
    let current = interp.get_var(&var_name)?.clone();
    let list = strict_list(interp, &current)?;

    // No index argument: pop the last element (an empty list reports the
    // same error as an explicit "end").
    let indices: Vec<Value> = if args.len() == 2 {
        if list.is_empty() {
            set_error_code(interp, ec::TCL_VALUE_INDEX_OUTOFRANGE);
            return Err(tcl_err("index \"end\" out of range"));
        }
        vec![Value::from_int(list.len() as i64 - 1)]
    } else {
        // `lpop varName ?index ...?` takes each index as a separate Tcl
        // index word (unlike lindex, `{}` / `{1 0}` is not flattened into
        // an index list; lpop-1.7/1.9/4.7/4.9).
        args[2..].to_vec()
    };

    // Extract (lindex-flat semantics: out of range yields the empty
    // string, malformed intermediates error from the strict list parse).
    let extracted = lindex_flat(interp, &list, &indices)?;

    // Remove (lset-flat semantics: out of range errors with the raw
    // index spelling at the failing level).
    let new_list = lremove_flat(interp, &list, &indices)?;
    interp.set_var(&var_name, new_list)?;
    Ok(extracted)
}

/// lindex-flat: navigate `indices` from `list`, lenient about
/// out-of-range (empty result), strict about malformed intermediates.
fn lindex_flat(interp: &mut Interp, list: &[Value], indices: &[Value]) -> Result<Value> {
    let mut cur: Vec<Value> = list.to_vec();
    let mut element: Option<Value> = None;
    for idx in indices {
        let s = idx.as_str();
        let raw = require_index(interp, s, cur.len())?;
        if raw < 0 || raw >= cur.len() as i64 {
            element = Some(Value::empty());
            // Further indices operate on the empty list (lindex keeps
            // navigating; every remaining index is out of range).
            cur = Vec::new();
            continue;
        }
        let v = cur[raw as usize].clone();
        element = Some(v.clone());
        cur = strict_list(interp, &v)?;
    }
    Ok(element.unwrap_or_else(Value::empty))
}

/// lset-flat with a NULL value (removal): mirrors TclLsetFlat's errors —
/// `index "raw" out of range` at the failing level, list-parse errors for
/// malformed intermediates.
fn lremove_flat(interp: &mut Interp, list: &[Value], indices: &[Value]) -> Result<Value> {
    if indices.is_empty() {
        // 无索引 = 无移除（oracle：lremove {} 原样返回；rtcl 曾 index
        // [0] 越界 panic——lpop.test ERR 因）。
        return Ok(crate::value::Value::from_list(&list.to_vec()));
    }
    let idx_str = indices[0].as_str();
    let raw = require_index(interp, idx_str, list.len())?;
    if raw < 0 || raw >= list.len() as i64 {
        set_error_code(interp, ec::TCL_VALUE_INDEX_OUTOFRANGE);
        return Err(tcl_err(format!("index \"{}\" out of range", idx_str)));
    }
    let idx = raw as usize;
    let mut new_list = list.to_vec();
    if indices.len() == 1 {
        new_list.remove(idx);
    } else {
        let sub = strict_list(interp, &new_list[idx])?;
        let new_sub = lremove_flat(interp, &sub, &indices[1..])?;
        new_list[idx] = new_sub;
    }
    Ok(Value::from_list(&new_list))
}

/// lremove list ?index ...? — remove elements by index, simultaneously
/// (tclsh 9.1; tclCmdIL.c Tcl_LremoveObjCmd: indices sorted descending,
/// duplicates and out-of-range values skipped).
pub fn cmd_lremove(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    arity!(args.len() < 2, interp, "lremove", "list ?index ...?");
    let list = strict_list(interp, &args[1])?;
    if args.len() == 2 {
        return Ok(args[1].clone());
    }
    let len = list.len();
    let mut idxs: Vec<i64> = Vec::with_capacity(args.len() - 2);
    for a in &args[2..] {
        idxs.push(idx_or_bad!(interp, a.as_str(), len));
    }
    idxs.sort_unstable_by(|a, b| b.cmp(a));
    idxs.dedup();
    let mut result = list.clone();
    for &idx in &idxs {
        if idx < 0 || idx >= len as i64 {
            continue;
        }
        result.remove(idx as usize);
    }
    Ok(Value::from_list(&result))
}

/// ledit listVar first last ?element ...? — replace a range in a list
/// variable (tclsh 9.1; tclCmdIL.c Tcl_LeditObjCmd: first clamped into
/// [0, len], last clamped to < len, last < first is a pure insert).
pub fn cmd_ledit(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 4 {
        return Err(wrong_args_e(
            interp,
            "ledit",
            "listVar first last ?element ...?",
        ));
    }
    let var_name = args[1].as_str().to_string();
    let current = interp.get_var(&var_name)?.clone();
    let list = strict_list(interp, &current)?;
    let len = list.len();
    let first_raw = idx_or_bad!(interp, args[2].as_str(), len);
    let last_raw = idx_or_bad!(interp, args[3].as_str(), len);
    let first = first_raw.clamp(0, len as i64) as usize;
    let last = last_raw.min(len as i64 - 1);

    let mut result = Vec::with_capacity(len + args.len() - 4);
    result.extend(list[..first].iter().cloned());
    result.extend(args[4..].iter().cloned());
    if last >= first as i64 {
        result.extend(list[(last + 1) as usize..].iter().cloned());
    } else {
        result.extend(list[first..].iter().cloned());
    }
    let result = Value::from_list(&result);
    interp.set_var(&var_name, result.clone())?;
    Ok(result)
}

/// lset varName ?index ...? value
/// Set an element in a list variable.
pub fn cmd_lset(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 3 {
        return Err(wrong_args_e(
            interp,
            "lset",
            "listVar ?index? ?index ...? value",
        ));
    }

    let var_name = args[1].as_str();
    let value = args[args.len() - 1].clone();

    // The variable must exist even when it is replaced wholesale.
    // 读走 read_var：read trace 在席必发且失败即中断（lset-1.3——
    // `can't read "noRead": trace failed`；曾走 get_var 静默吞 trace）。
    let current = interp.read_var(var_name)?.clone();

    if args.len() == 3 {
        // lset var value — replace entire list with value
        interp.set_var(var_name, value.clone())?;
        return Ok(value);
    }

    // Single index case: lset var index value
    // Multi-index: lset var i1 i2 ... value (nested lists)
    // A single index argument is itself parsed as a list of indices;
    // a malformed one is treated as a single index string.
    let indices: Vec<Value> = if args.len() == 4 {
        match args[2].as_list() {
            Some(l) => l,
            None => vec![args[2].clone()],
        }
    } else {
        args[2..args.len() - 1].to_vec()
    };

    if indices.is_empty() {
        // lset var {} value — replace the whole variable
        interp.set_var(var_name, value.clone())?;
        return Ok(value);
    }

    let list = strict_list(interp, &current)?;
    let result = lset_nested(interp, &list, &indices, &value)?;
    interp.set_var(var_name, result.clone())?;
    Ok(result)
}

/// Recursively set a nested element in a list.
fn lset_nested(
    interp: &mut Interp,
    list: &[Value],
    indices: &[Value],
    value: &Value,
) -> Result<Value> {
    if indices.is_empty() {
        return Ok(value.clone());
    }
    let idx_str = indices[0].as_str();
    let len = list.len();
    let raw = idx_or_bad!(interp, idx_str, len);
    // Tcl allows idx == len: the list grows by one element.  越界错误 =
    // tclCmdIL.c TclLsetFlat 的 `index "raw" out of range`（原样索引拼
    // 写）+ TCL VALUE INDEX OUTOFRANGE（lset.test 4.3/4.4/4.5a/4.5b/
    // 8.5-8.12 钉形——曾为泛化的 "list index out of range"）。
    if raw < 0 || raw > len as i64 {
        set_error_code(interp, ec::TCL_VALUE_INDEX_OUTOFRANGE);
        return Err(tcl_err(format!("index \"{}\" out of range", idx_str)));
    }
    let idx = raw as usize;
    let mut new_list = list.to_vec();
    if indices.len() == 1 {
        if idx == len {
            new_list.push(value.clone());
        } else {
            new_list[idx] = value.clone();
        }
    } else {
        let sub_list = if idx == len {
            Vec::new()
        } else {
            strict_list(interp, &new_list[idx])?
        };
        let new_sub = lset_nested(interp, &sub_list, &indices[1..], value)?;
        if idx == len {
            new_list.push(new_sub);
        } else {
            new_list[idx] = new_sub;
        }
    }
    Ok(Value::from_list(&new_list))
}

/// `lsubst ?-command? ?-variable? ?-nobackslashes? ?-nocommands? ?-novariables? string` —
/// Perform substitution like `subst` but split the result into a proper Tcl list.
///
/// This is the jimtcl extension: parse a string with substitutions and return the result as a list.
pub fn cmd_lsubst(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "lsubst",
            2,
            args.len(),
            "?-nobackslashes? ?-nocommands? ?-novariables? string",
        ));
    }
    // Parse flags
    let mut no_backslashes = false;
    let mut no_commands = false;
    let mut no_variables = false;
    for arg in &args[1..args.len() - 1] {
        match arg.as_str() {
            "-nobackslashes" => no_backslashes = true,
            "-nocommands" => no_commands = true,
            "-novariables" => no_variables = true,
            other => {
                return Err(Error::runtime(
                    format!(
                        "bad option \"{}\": must be -nobackslashes, -nocommands, or -novariables",
                        other
                    ),
                    crate::error::ErrorCode::Generic,
                ));
            }
        }
    }
    let input = args[args.len() - 1].as_str();
    // Perform substitution respecting flags
    let substituted = if no_backslashes && no_commands && no_variables {
        input.to_string()
    } else {
        let mut subst_args = vec![Value::from_str("subst")];
        for (flag, set) in [
            ("-nobackslashes", no_backslashes),
            ("-nocommands", no_commands),
            ("-novariables", no_variables),
        ] {
            if set {
                subst_args.push(Value::from_str(flag));
            }
        }
        subst_args.push(Value::from_str(input));
        super::misc::cmd_subst(interp, &subst_args)?
            .as_str()
            .to_string()
    };
    // Split result into a list
    let elements = Value::from_str(&substituted).as_list().unwrap_or_default();
    Ok(Value::from_list(&elements))
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use crate::interp::Interp;

    pub fn ev(i: &mut Interp, s: &str) -> String {
        i.eval(s).unwrap().as_str().to_string()
    }

    pub fn fresh(s: &str) -> String {
        let mut i = Interp::new();
        ev(&mut i, s)
    }

    pub fn fresh_err(s: &str) -> String {
        let mut i = Interp::new();
        i.eval(s).unwrap_err().to_string()
    }

    pub fn eq_fresh(script: &str, expected: &str) {
        assert_eq!(fresh(script), expected, "script: {script}");
    }

    pub fn eq_err_fresh(script: &str, expected: &str) {
        assert_eq!(fresh_err(script), expected, "script: {script}");
    }

    pub fn contains_err(script: &str, needle: &str) {
        let got = fresh_err(script);
        assert!(got.contains(needle), "script: {script}, got: {got}");
    }

    pub fn starts_err(script: &str, prefix: &str) {
        let got = fresh_err(script);
        assert!(got.starts_with(prefix), "script: {script}, got: {got}");
    }

    pub fn check_lines(data: &str) {
        for line in data.lines().filter(|l| !l.is_empty()) {
            let (script, expected) = line.split_once('|').unwrap();
            assert_eq!(fresh(script), expected, "script: {script}");
        }
    }

    pub fn check_err_lines(data: &str) {
        for line in data.lines().filter(|l| !l.is_empty()) {
            let (script, expected) = line.split_once('|').unwrap();
            assert_eq!(fresh_err(script), expected, "script: {script}");
        }
    }

    pub fn check_starts_lines(data: &str) {
        for line in data.lines().filter(|l| !l.is_empty()) {
            let (script, prefix) = line.split_once('|').unwrap();
            let got = fresh(script);
            assert!(got.starts_with(prefix), "script: {script}, got: {got}");
        }
    }

    pub fn check_ev_lines(i: &mut Interp, data: &str) {
        for line in data.lines().filter(|l| !l.is_empty()) {
            let (script, expected) = line.split_once('|').unwrap();
            assert_eq!(ev(i, script), expected, "script: {script}");
        }
    }

    macro_rules! eq_tests {
        ($($(#[$a:meta])* $n:ident : $s:expr => $e:expr;)*) => { $(
            $(#[$a])* #[test] fn $n() { eq_fresh($s, $e); }
        )* };
    }
    pub(crate) use eq_tests;

    macro_rules! eq_test {
        ($($(#[$a:meta])* $n:ident { $($s:expr => $e:expr),* $(,)? })*) => { $(
            $(#[$a])* #[test] fn $n() { $(eq_fresh($s, $e);)* }
        )* };
    }
    pub(crate) use eq_test;

    macro_rules! err_eq_tests {
        ($($(#[$a:meta])* $n:ident : $s:expr => $e:expr;)*) => { $(
            $(#[$a])* #[test] fn $n() { eq_err_fresh($s, $e); }
        )* };
    }
    pub(crate) use err_eq_tests;

    macro_rules! err_contains_tests {
        ($($(#[$a:meta])* $n:ident : $s:expr => $e:expr;)*) => { $(
            $(#[$a])* #[test] fn $n() { contains_err($s, $e); }
        )* };
    }
    pub(crate) use err_contains_tests;

    macro_rules! err_starts_tests {
        ($($(#[$a:meta])* $n:ident : $s:expr => $e:expr;)*) => { $(
            $(#[$a])* #[test] fn $n() { starts_err($s, $e); }
        )* };
    }
    pub(crate) use err_starts_tests;
}

#[cfg(test)]
mod tests {
    use super::test_helpers::{check_ev_lines, check_lines, ev, fresh, fresh_err};
    use super::{concat_trim, parse_tcl_index};
    use crate::interp::Interp;

    // --- parse_tcl_index: Tcl 9.1 index grammar ---

    fn idx(s: &str, len: usize) -> Option<i64> {
        parse_tcl_index(s, len)
    }

    fn check_index_cases(group: &str) {
        let data = include_str!("data/list_index_cases.txt");
        for line in data
            .lines()
            .filter(|l| l.starts_with(group))
            .filter(|l| !l.is_empty())
        {
            let mut it = line.split('|');
            let _g = it.next().unwrap();
            let input = it.next().unwrap();
            let len: usize = it.next().unwrap().parse().unwrap();
            let expected = match it.next().unwrap() {
                "None" => None,
                n => Some(n.parse().unwrap()),
            };
            assert_eq!(idx(input, len), expected, "index {input:?} len {len}");
        }
    }

    #[test]
    fn index_plain_and_prefixed() {
        check_index_cases("plain");
    }

    #[test]
    fn index_chains() {
        check_index_cases("chains_ok");
        check_index_cases("chains_bad");
    }

    #[test]
    fn index_malformed_octal() {
        check_index_cases("octal_ok");
        check_index_cases("octal_bad");
    }

    #[test]
    fn index_91_wide_and_bignum() {
        check_index_cases("wide");
    }

    #[test]
    fn concat_trim_escapes() {
        for (input, expected) in [
            ("a b", "a b"),
            ("  x  ", "x"),
            ("b\\ ", "b\\ "),
            ("b\\   ", "b\\ "),
            ("b\\\\   ", "b\\\\ "),
            ("x\\\\ ", "x\\\\ "),
            ("   ", ""),
        ] {
            assert_eq!(concat_trim(input), expected, "input {input:?}");
        }
    }

    #[cfg(feature = "ext")]
    fn ext_interp() -> Interp {
        let mut i = Interp::new();
        let _ = i.eval("namespace import ::rtcl::*");
        let _ = i.eval("namespace import ::rtcl::*");
        i
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_lsubst_simple() {
        let mut i = ext_interp();
        assert_eq!(ev(&mut i, "lsubst {a b c}"), "a b c");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_lsubst_variable() {
        let mut i = ext_interp();
        i.eval("set x hello").unwrap();
        assert_eq!(ev(&mut i, "lsubst {$x world}"), "hello world");
    }

    #[cfg(feature = "ext")]
    #[test]
    fn test_lsubst_novariables() {
        let mut i = ext_interp();
        i.eval("set x hello").unwrap();
        assert_eq!(ev(&mut i, "lsubst -novariables {$x world}"), "{$x} world");
    }

    #[test]
    fn test_lsubst_no_args_error() {
        assert!(!fresh_err("lsubst").is_empty());
    }

    #[test]
    fn test_lsubst_bad_option() {
        assert!(!fresh_err("lsubst -badopt {a b}").is_empty());
    }

    #[test]
    fn test_lseq_huge_is_lazy() {
        check_lines(include_str!("data/list_lseq_lazy_cases.txt"));
    }

    /// lseq 恒产 arithseries 表示，消费族不 shimmer。
    #[test]
    fn test_lseq_series_rep_fidelity() {
        let mut i = Interp::new();
        for script in include_str!("data/list_lseq_rep_scripts.txt").lines() {
            i.eval(script).unwrap();
            let rep = ev(&mut i, "lindex [::tcl::unsupported::representation $r] 3");
            assert_eq!(rep, "arithseries", "script: {script}");
        }
        for line in include_str!("data/list_lseq_rep_setups.txt").lines() {
            let (setup, expected) = line.split_once('|').unwrap();
            let script = format!("{setup}; lindex [::tcl::unsupported::representation $r] 3");
            assert_eq!(fresh(&script), expected, "setup: {setup}");
        }
    }

    /// lrange/lassign/lreverse 的 Series 子窗/换向数学与 oracle 逐元素一致。
    #[test]
    fn test_lseq_series_slice_reverse_values() {
        check_lines(include_str!("data/list_lseq_slice_cases.txt"));
        assert_eq!(
            fresh("lreverse [lseq 1.1 29.9 0.3]"),
            include_str!("data/list_reverse_lseq.txt").trim()
        );
    }

    /// ARITH DOMAIN 抬升码 = 三元列表（lseq-4.21.4/4.21.5 钉形）。
    #[test]
    fn test_lseq_nan_errorcode_list_form() {
        check_lines(include_str!("data/list_lseq_nan_cases.txt"));
    }

    #[test]
    fn test_series_lazy_and_eager_paths_agree() {
        let mut i = Interp::new();
        check_ev_lines(&mut i, include_str!("data/list_series_lazy_cases.txt"));
    }

    #[test]
    fn test_lazy_concat_insert_replace() {
        let mut i = Interp::new();
        ev(&mut i, "set s [lseq 0 99999]");
        check_ev_lines(&mut i, include_str!("data/list_lazy_concat_cases.txt"));
    }
}
