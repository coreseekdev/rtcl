//! Array commands: array set/get/names/size/exists/unset plus the
//! startsearch/anymore/nextelement/donesearch/statistics machinery.

use crate::error::{Error, Result};
use crate::interp::{glob_match, ArraySearch, ArraySearchList, Interp};
use crate::value::Value;

use super::list::{
    code_err, data_words, generic_err, lookup_prefix, must_be, set_error_code, strict_list, tcl_err,
};
use crate::interp::error_code as ec;
use core::fmt::Write as _;

/// tclsh 9.1.0's `array` subcommand list, in the order it prints on an
/// unknown-or-ambiguous error (`default` and `for` are 9.x additions).
static ARRAY_SUBCMDS: std::sync::LazyLock<Vec<&'static str>> =
    std::sync::LazyLock::new(|| data_words(include_str!("data/array_subcmds.txt")));

/// Exact matches win; otherwise a unique prefix resolves, and anything
/// else gets tclsh's unknown-or-ambiguous error.
fn resolve_array_subcmd(raw: &str) -> Result<&'static str> {
    let table = ARRAY_SUBCMDS.as_slice();
    match lookup_prefix(table, raw) {
        (Some(one), _) => Ok(one),
        _ => Err(Error::runtime(
            format!(
                "unknown or ambiguous subcommand \"{}\": {}",
                raw,
                must_be(table.iter().copied())
            ),
            crate::error::ErrorCode::NotFound,
        )),
    }
}

/// array 族 wrong-args（ARCH-TODO D1 主体，2026-12-06）：SubCmdSpec
/// 构造侧统一——形态由 ns_split 转发器的调用名判（interp.ns_split_
/// head）：拆分形头 = 调用名 + usage 体（无子命令段，oracle 钉形
/// `::tcl::array::get arrayName ?pattern?"`）；顶层形头 =
/// 「array <sub>」+ usage 体。
fn usage(interp: &Interp, sub: &str, usage: &str) -> Error {
    match &interp.ns_split_head {
        Some(head) => Error::wrong_args_msg(format!("wrong # args: should be \"{head} {usage}\"")),
        None => Error::wrong_args_with_usage("array", 3, 0, format!("{sub} {usage}")),
    }
}

/// Search commands require an actual array (missing or scalar both error).
fn require_array(interp: &mut Interp, array_name: &str) -> Result<()> {
    if interp.is_array_semantic(array_name) {
        Ok(())
    } else {
        set_error_code(interp, &ec::lookup_array(&array_name));
        Err(tcl_err(format!("\"{}\" isn't an array", array_name)))
    }
}

/// Semantic array existence: a marked array or one with elements.
fn array_alive(interp: &Interp, name: &str) -> bool {
    interp.is_array_semantic(name) || interp.array_element_count(name).unwrap_or(0) > 0
}

/// The element table behind an array name (registry lookup).
fn array_elements<'a>(
    interp: &'a Interp,
    owner_fi: Option<usize>,
    base: &str,
) -> Option<&'a crate::interp::vararena::VarTable> {
    match owner_fi {
        Some(i) => interp
            .frames
            .get(i)
            .and_then(|f| f.vt.get(base))
            .filter(|v| v.is_array())
            .and_then(|v| v.elements()),
        None => interp
            .var_arena
            .root()
            .get(base)
            .filter(|v| v.is_array())
            .and_then(|v| v.elements()),
    }
}

/// `s-<digits>-<name>` shaped identifiers report "couldn't find search";
/// anything else is an "illegal search identifier".
/// Shape classification of a search id against the array being queried.
enum IdShape {
    /// `s-<digits>-<arrayName>` — plausible id for this array.
    ForArray,
    /// `s-<digits>-<other>` — well-formed, but names a different variable
    /// (set-old-10.9).
    ForOther,
    /// Anything else.
    Illegal,
}

fn classify_id(id: &str, array_name: &str) -> IdShape {
    match id.strip_prefix("s-").and_then(|r| r.split_once('-')) {
        Some((n, name)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            if name == array_name {
                IdShape::ForArray
            } else {
                IdShape::ForOther
            }
        }
        _ => IdShape::Illegal,
    }
}

/// Ok if `id` names an active, uninvalidated search on the array.
/// D1 步骤 3：搜索/戳键 = 宿主 VarRef（array_stamp_ref——宿主缺席即
/// 无搜索）。
fn validate_search(interp: &Interp, array_name: &str, id: &str) -> Result<()> {
    let stamp = interp.array_stamp(array_name);
    let live = interp.array_stamp_ref(array_name).and_then(|key| {
        interp
            .array_searches
            .get(&key)
            .and_then(|v| v.active.iter().find(|s| s.rendered == id))
            .map(|s| s.stamp == stamp)
    });
    if live == Some(true) {
        return Ok(());
    }
    match classify_id(id, array_name) {
        IdShape::ForArray => Err(Error::runtime(
            format!("couldn't find search \"{}\"", id),
            crate::error::ErrorCode::NotFound,
        )),
        IdShape::ForOther => Err(generic_err(format!(
            "search identifier \"{}\" isn't for variable \"{}\"",
            id, array_name
        ))),
        IdShape::Illegal => Err(generic_err(format!("illegal search identifier \"{}\"", id))),
    }
}

pub fn cmd_array(interp: &mut Interp, args: &[Value]) -> Result<Value> {
    if args.len() < 2 {
        return Err(Error::wrong_args_with_usage(
            "array",
            2,
            args.len(),
            "subcommand ?arg ...?",
        ));
    }

    let subcmd = resolve_array_subcmd(args[1].as_str())?;
    // 名读面守卫：`array for` 的 args[2] 是 **varlist**（可为 arithseries
    // ——as_str 会物化其字节面，oracle 实测 `array for` 不落 series 的
    // obj->bytes，lseq-3.14 钉形）。lazy 视图实参不作名字读；for 臂用
    // args[3] 自读（array_name2），本局部不在该臂使用。
    let array_name = if args.len() > 2 && args[2].lazy_len().is_none() {
        args[2].as_str()
    } else {
        ""
    };

    // 'array' op 的触发面（2026-11-05 对 tclsh 8.6.17 实测矩阵，D-37⑥）：
    // 恰在 array 子命令分派处——set/get/names/size/exists/unset 触发；
    // 纯变量机制（set a(k)、$a(k)、info exists、整数组 unset a）不触发。
    // 先于子命令体（trace 脚本可建元素并出现在列表，trace-5.8 序）。
    // search 族（anymore/donesearch/nextelement）rtcl 无触发面，tclsh
    // 行为未钉，不覆盖。
    // X7/N6.4（9.1 钉形 2026-12-07）：**标量不触发**——是数组或不存在
    // 才触发（`set b 0; array size b` 无 fire；`array exists new1` 于
    // 不存在名触发）。8.6 矩阵的「无论存在与否」未分标量/缺失两态。
    if matches!(
        subcmd,
        "set" | "get" | "names" | "size" | "exists" | "unset"
    ) && args.len() > 2
        && (interp.is_array_semantic(array_name) || !interp.var_exists(array_name))
    {
        let n = array_name.to_string();
        // 专帧族（errframe 批 2026-12-01，oracle 9.1 钉形）：array op
        // 的 handler 报错**上抛**——帧 `(array trace on "a0")` 落回调
        // 调用帧与触发命令帧之间，消息包 `can't trace array "a0": …`，
        // errorCode 不装（= handler 自留，`error` 默认 NONE——六个触发
        // 子命令 set/get/names/size/exists/unset 同形，f1f 钉形）。
        if let Err(e) = interp.fire_traces(&n, None, "array") {
            interp.err_exit_frame_raw(&format!("array trace on \"{}\"", n));
            let msg = e.message_text().to_string();
            return Err(generic_err(format!("can't trace array \"{}\": {}", n, msg)));
        }
    }

    macro_rules! wa {
        ($cond:expr, $sub:literal, $body:literal) => {
            if $cond {
                return Err(usage(interp, $sub, $body));
            }
        };
    }
    match subcmd {
        "anymore" | "donesearch" | "nextelement" => {
            if args.len() != 4 {
                let u = format!("{subcmd} arrayName searchId");
                return Err(Error::wrong_args_with_usage("array", 4, args.len(), u));
            }
            require_array(interp, array_name)?;
            let id = args[3].as_str();
            validate_search(interp, array_name, id)?;
            let key = interp.array_stamp_ref(array_name).expect("validated live");
            let list = interp.array_searches.get_mut(&key).unwrap();
            let search = list.active.iter_mut().find(|s| s.rendered == id).unwrap();
            match subcmd {
                "anymore" => Ok(Value::from_bool(!search.elements.is_empty())),
                "donesearch" => {
                    list.active.retain(|s| s.rendered != id);
                    // tclsh: an emptied search list resets the id counter.
                    if list.active.is_empty() {
                        list.ctr = 0;
                    }
                    Ok(Value::empty())
                }
                _ => Ok(search
                    .elements
                    .pop_front()
                    .map_or_else(Value::empty, |elem| Value::from_str(elem.as_str()))),
            }
        }
        "startsearch" => {
            wa!(args.len() != 3, "startsearch", "arrayName");
            require_array(interp, array_name)?;
            let key = interp.array_stamp_ref(array_name).expect("require_array");
            let stamp = interp.array_stamp(array_name);
            let elements = std::collections::VecDeque::from(interp.array_element_names(array_name));
            let list = interp
                .array_searches
                .entry(key)
                .or_insert_with(|| ArraySearchList {
                    ctr: 0,
                    active: Vec::new(),
                });
            list.ctr += 1;
            let n = list.ctr;
            let rendered = format!("s-{}-{}", n, array_name);
            list.active.push(ArraySearch {
                rendered: rendered.clone(),
                elements,
                stamp,
            });
            Ok(Value::from_str(&rendered))
        }
        "statistics" => {
            wa!(args.len() != 3, "statistics", "arrayName");
            require_array(interp, array_name)?;
            // tclsh reports the element table's own bucket statistics
            // (Tcl_HashStats); they are replayed over the keys ever
            // inserted, in order.  It printed a made-up table of one
            // bucket per entry before.
            let live = interp.array_element_names(array_name);
            let history = interp.array_element_history(array_name);
            // The buckets come from everything ever inserted; the chains
            // hold what is still there.
            let (buckets, _, _) = crate::interp::tclhash::tcl_table_stats(&history);
            let mut chains = vec![0u64; buckets as usize];
            for k in &live {
                let idx = (crate::interp::tclhash::tcl_hash(k) & (buckets - 1)) as usize;
                chains[idx] += 1;
            }
            let mut hist = [0u64; 11];
            let mut distance = 0u64;
            for c in chains {
                hist[c.min(10) as usize] += 1;
                distance += c * (c + 1) / 2;
            }
            let avg = if live.is_empty() {
                0.0
            } else {
                distance as f64 / live.len() as f64
            };
            let mut report = format!("{} entries in table, {} buckets\n", live.len(), buckets);
            for (n, count) in hist.iter().enumerate() {
                if n == 10 {
                    let _ = write!(
                        report,
                        "number of buckets with 10 or more entries: {count}\n"
                    );
                } else {
                    let _ = write!(report, "number of buckets with {n} entries: {count}\n");
                }
            }
            // (No newline after the last line, as tclsh prints it.)
            let _ = write!(report, "average search distance for entry: {:.1}", avg);
            Ok(Value::from_str(&report))
        }
        "set" => {
            wa!(args.len() != 4, "set", "arrayName list");
            // tclsh looks the variable up (creating) before parsing the
            // pair list, so the parent-namespace error wins over a
            // malformed list.
            interp.check_parent_ns(array_name)?;
            // An alias to an ELEMENT is a scalar slot: `array set` errors
            // even with an empty pair list (set-old-8.38.3, probed: the
            // upvar creates the container but not the element, and the
            // element slot is not an array).
            let not_array = |what: &str| {
                generic_err(format!(
                    "can't {what} \"{array_name}\": variable isn't array"
                ))
            };
            if array_name.contains('(') {
                return Err(not_array("set"));
            }
            if interp.resolves_to_element(array_name) {
                return Err(not_array("array set"));
            }
            let mut list = strict_list(interp, &args[3])?;
            if !list.len().is_multiple_of(2) {
                return Err(Error::runtime(
                    "list must have an even number of elements",
                    crate::error::ErrorCode::InvalidOp,
                ));
            }
            // tclsh quirk: with an empty pair list the upfront scalar
            // check fires ("can't array set"), with pairs the first
            // element write produces "can't set" via set_var (set-old-8.35).
            // An empty list on a MISSING variable still creates the array
            // (set-old-8.38: `info exists` -> 1, read -> "is array").
            let created = !interp.is_array_semantic(array_name) && !interp.var_exists(array_name);
            if !interp.is_array_semantic(array_name)
                && interp.var_exists(array_name)
                && list.is_empty()
            {
                return Err(not_array("array set"));
            }
            if created && list.is_empty() {
                interp.mark_array(array_name)?;
                return Ok(Value::empty());
            }
            // arr-list 批：无 trace 宿主时整批直插（宿主解析上提一次、
            // 桶数预配、元素对直落子表——逐对 format! + 全链 set_var
            // 退役；键整值移交新键槽）；错误形状（ts 槽标量首对报错）
            // 批内前置复刻。返回 false（标量宿主/ns 内顶层/env/限定名/
            // const/死链别名）回下方逐对慢径，语义原样——false 只在批
            // 内消费前返回，list 原样可用。
            if interp.trace.n_trace_hosts == 0 {
                match interp.array_set_batch(array_name, &mut list) {
                    Ok(true) => return Ok(Value::empty()),
                    Ok(false) => {}
                    Err(e) => return Err(e),
                }
            }
            for chunk in list.chunks(2) {
                // perf-lint:expect(PERF012, reason = "per-command element-name construction — once per script-level operation")
                let var_name = format!("{}({})", array_name, chunk[0].as_str());
                interp.set_var(&var_name, chunk[1].clone())?;
            }
            Ok(Value::empty())
        }
        "get" => {
            wa!(
                args.len() < 3 || args.len() > 4,
                "get",
                "arrayName ?pattern?"
            );
            let pattern = (args.len() > 3).then(|| args[3].as_str());
            // env 数组枚举先整表刷新为当前 environ（TclSetupEnv 面——
            // 子 interp 写入的 putenv 即时可见，env.test 1.3/envprep）。
            if is_env_array_name(array_name) {
                interp.env_array_refresh();
            }
            // arr-list 批：无 trace 宿主时借用域批量装配——逐元素
            // `array_get_element` 的平键拼接（format! ekey + 再拆解析
            // + trace 收集双空 Vec）+ 逐键中间 String 是大数组 get 面
            // （160k 元素列表）的主体开销。子表借用内一次完成枚举 +
            // 过滤 + 直读 + 装配（(键, 值格) 列随 Tcl 哈希序整列直排
            // ——免重探测；键 Value 由 &str 内联构造）。无宿主 = fire
            // 可证空转（同 set_var 快径门）。trace 在席走下方慢径
            // （交错 abort/skip 语义原样）。
            if interp.trace.n_trace_hosts == 0 {
                let result = interp.array_get_pairs(array_name, pattern);
                return Ok(Value::from_list_cached(result));
            }
            // Resolve through upvar links to the owning table (`upvar a
            // x; array get x` lists the target's elements).
            let (owner_fi, base) = interp.array_owner(array_name);
            // Element-name snapshot: callbacks that add elements during
            // the get don't join this enumeration (trace-1.11: the read
            // trace's `set x(foo) 1` never shows up in the same get).
            // Tcl hash order via the scope's insertion-log replay.
            // D1 步骤 1：元素名快照走 array_element_names（日志重放序
            // 保持）；原 table/prefix 绑定在本臂已无读者，删除。
            let vars: Vec<String> = interp
                .array_element_names(array_name)
                .into_iter()
                .filter(|elem| pattern.is_none_or(|pat| glob_match(pat, elem.as_str())))
                .collect();
            let mut result: Vec<Value> = Vec::with_capacity(vars.len() * 2);
            for elem in vars {
                // Each element is read through the traced access path —
                // per-element read traces fire with tclsh's interleaved
                // abort/skip semantics (`array names`/`array size` read
                // no values and fire none).
                match interp.array_get_element(owner_fi, &base, &elem) {
                    Ok(Some(val)) => {
                        result.push(Value::from_string(elem));
                        result.push(val);
                    }
                    Ok(None) => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(Value::from_list_cached(result))
        }
        "names" => {
            // array names arrayName ?mode? ?pattern?
            wa!(
                args.len() < 3 || args.len() > 5,
                "names",
                "arrayName ?mode? ?pattern?"
            );
            // env 数组枚举先整表刷新为当前 environ（TclSetupEnv 面）。
            if is_env_array_name(args[2].as_str()) {
                interp.env_array_refresh();
            }
            let mut mode = "glob";
            let mut pattern: Option<&str> = None;
            if args.len() > 3 {
                let first = args[3].as_str();
                if args.len() > 4 {
                    // Two extras: ?mode? ?pattern? — the first must be a mode.
                    mode = match first {
                        "-exact" => "exact",
                        "-glob" => "glob",
                        "-regexp" => "regexp",
                        _ => {
                            return Err(generic_err(format!(
                                "bad option \"{}\": must be -exact, -glob, or -regexp",
                                first
                            )))
                        }
                    };
                    pattern = Some(args[4].as_str());
                } else {
                    // One extra: it is always a PATTERN (set-old-8.53:
                    // `array names a -regexp` matches the element "-regexp").
                    pattern = Some(first);
                }
            }
            // A regular expression is compiled once, before the elements
            // are looked at — tclsh does the same, and reports a bad
            // pattern as its error.  It was compiled for every element,
            // and a pattern that did not compile matched nothing, silently.
            // Nothing to match against: no pattern is compiled, and a bad
            // one is no error (tclsh answers for a missing array first).
            #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
            let listed = {
                let (owner_fi, base) = interp.array_owner(array_name);
                interp.is_array_semantic(array_name)
                    || array_elements(interp, owner_fi, &base)
                        .is_some_and(|t| t.order_entries().any(|(_, v)| v.has_value()))
            };
            #[cfg(feature = "regexp")]
            let regex_engine: Option<std::rc::Rc<super::regexp_cmds::CachedEngine>> =
                match (mode, pattern) {
                    ("regexp", Some(pat)) if listed => Some(
                        super::regexp_cmds::compile_engine_cached(
                            interp, pat, false, false, false, false,
                        )
                        .map_err(Error::Msg)?,
                    ),
                    _ => None,
                };
            #[cfg(all(feature = "regexp-lite", not(feature = "regexp")))]
            let regex_engine: Option<regex_lite::Regex> = match (mode, pattern) {
                ("regexp", Some(pat)) if listed => {
                    Some(regex_lite::Regex::new(pat).map_err(|e| Error::Msg(e.to_string()))?)
                }
                _ => None,
            };
            let matches_elem = |elem: &str| -> bool {
                match (mode, pattern) {
                    (_, None) => true,
                    ("exact", Some(pat)) => elem == pat,
                    ("regexp", Some(_)) => {
                        #[cfg(any(feature = "regexp", feature = "regexp-lite"))]
                        {
                            regex_engine
                                .as_ref()
                                .is_some_and(|engine| engine.is_match(elem))
                        }
                        #[cfg(not(any(feature = "regexp", feature = "regexp-lite")))]
                        {
                            let _ = elem;
                            false
                        }
                    }
                    (_, Some(pat)) => glob_match(pat, elem),
                }
            };
            // Tcl hash-table iteration order (replayed from the scope's
            // insertion log — tclsh's `array names` walks the array's
            // bucket chains).
            let names: Vec<Value> = interp
                .array_element_names(array_name)
                .into_iter()
                .filter(|elem| matches_elem(elem.as_str()))
                .map(|elem| Value::from_str(elem.as_str()))
                .collect();
            Ok(Value::from_list(&names))
        }
        "size" => {
            wa!(args.len() != 3, "size", "arrayName");
            // P5: the per-scope element count is maintained at the
            // element write/remove sites (and seeded by `mark_array`,
            // which `upvar`'s element links ride) — one hash probe
            // instead of the old filter-scan of every key in the table.
            // A name with no count entry has no array: 0.
            Ok(Value::from_int(
                interp.array_element_count(array_name).unwrap_or(0) as i64,
            ))
        }
        // array default ?option? arrayName ?value? — TIP 508 (tclsh 9.1,
        // tclVar.c ArrayDefaultSubcmds).  The error faces pinned on the
        // 9.1 oracle (probe arrayconst91.tcl): wrong-args at the `default`
        // level report `array default option arrayName ?value?`; the
        // per-option ones the ::tcl::array::default path; a default-set
        // on a non-array creates the empty array (so `set` on a scalar is
        // the can't-set-is-array error).
        "default" => {
            // Three words (no option value pair) and other invalid counts
            // report the `default`-level usage text (pinned: `array default
            // set` -> `array default option arrayName ?value?`).
            if args.len() < 4 || args.len() > 5 {
                set_error_code(interp, ec::TCL_WRONGARGS);
                return Err(Error::wrong_args_with_usage(
                    "array",
                    3,
                    args.len(),
                    "default option arrayName ?value?",
                ));
            }
            let option = args[2].as_str();
            let dopt = match lookup_prefix(&["get", "set", "exists", "unset"], option) {
                (Some(one), _) => one,
                _ => {
                    return Err(code_err(
                        interp,
                        &ec::lookup_index_option(option),
                        format!("bad option \"{option}\": must be get, set, exists, or unset"),
                    ))
                }
            };
            let name = if args.len() > 3 { args[3].as_str() } else { "" };
            match (dopt, args.len()) {
                ("exists", 4) => {
                    // A non-existent name is plain 0 (even though a
                    // default for it could not exist either); an existing
                    // non-array errors with the ::tcl::array::default
                    // usage.
                    if !interp.var_exists_quiet(name) {
                        return Ok(Value::from_bool(false));
                    }
                    if !interp.is_array_semantic(name) {
                        return Err(tcl_err(format!("\"{}\" isn't an array", name)));
                    }
                    Ok(Value::from_bool(interp.array_default_of(name).is_some()))
                }
                ("get", 4) => {
                    require_array(interp, name)?;
                    interp.array_default_of(name).ok_or_else(|| {
                        code_err(
                            interp,
                            ec::TCL_READ_ARRAY_DEFAULT,
                            "array has no default value",
                        )
                    })
                }
                ("set", 5) => {
                    if interp.var_exists_quiet(name) && !interp.is_array_semantic(name) {
                        return Err(code_err(
                            interp,
                            ec::TCL_WRITE_VARNAME,
                            format!("can't array default set \"{name}\": variable isn't array"),
                        ));
                    }
                    if !interp.is_array_semantic(name) {
                        // Creation: mark the array and register an empty
                        // element count, like an element write would.
                        interp.mark_array(name)?;
                    }
                    interp.set_array_default(name, args[4].clone());
                    Ok(Value::empty())
                }
                ("unset", 4) => {
                    if !interp.var_exists_quiet(name) {
                        return Ok(Value::empty());
                    }
                    require_array(interp, name)?;
                    interp.unset_array_default(name);
                    Ok(Value::empty())
                }
                (opt, _) => {
                    // Per-option arity errors use the resolved
                    // ::tcl::array::default path (pinned: `array default
                    // exists a b` -> `wrong # args: should be
                    // "::tcl::array::default exists arrayName"`).
                    set_error_code(interp, ec::TCL_WRONGARGS);
                    Err(Error::Msg(format!(
                        "wrong # args: should be \"::tcl::array::default {} arrayName\"",
                        opt
                    )))
                }
            }
        }
        // array for {keyVar valueVar} arrayName body — 9.0 (tclVar.c
        // ArrayForNRCmd + ArrayForLoopCallback): body errors decorate
        // `("array for" body line N)`; a content change mid-iteration
        // errors `array changed during iteration` (TCL READ array for).
        "for" => {
            if args.len() != 5 {
                set_error_code(interp, ec::TCL_WRONGARGS);
                return Err(Error::wrong_args_with_usage(
                    "array",
                    3,
                    args.len(),
                    "for {key value} arrayName script",
                ));
            }
            let var_list = strict_list(interp, &args[2])?;
            if var_list.len() != 2 {
                set_error_code(interp, ec::TCL_SYNTAX_ARRAY_FOR);
                return Err(tcl_err("must have two variable names"));
            }
            let array_name2 = args[3].as_str();
            require_array(interp, array_name2)?;
            let keys = interp.array_element_names(array_name2);
            let stamp = interp.array_stamp(array_name2);
            for key in &keys {
                interp.charge_step()?;
                // The value read goes through the element read path (a
                // default-answer array reads defaults; a vanished element
                // errors).
                // perf-lint:expect(PERF012, reason = "per-command element-name construction — once per script-level operation")
                let Ok(value) = interp.read_var(&format!("{}({})", array_name2, key)) else {
                    continue;
                };
                interp.set_var(var_list[0].as_str(), Value::from_str(key))?;
                interp.set_var(var_list[1].as_str(), value)?;
                match interp
                    .eval_site_body(super::super::eval_site::EvalSite::ArrayForBody, &args[4])
                {
                    Ok(_) => {}
                    Err(e) => {
                        if e.is_break() {
                            if e.loop_level() > 1 {
                                return Err(e.with_decremented_loop_level());
                            }
                            return Ok(Value::empty());
                        }
                        if e.is_continue() {
                            if e.loop_level() > 1 {
                                return Err(e.with_decremented_loop_level());
                            }
                            continue;
                        }
                        if interp.err_is_error(&e) {
                            interp.err_exit_frame("\"array for\" body");
                        }
                        return Err(e);
                    }
                }
                if interp.array_stamp(array_name2) != stamp {
                    return Err(code_err(
                        interp,
                        ec::TCL_READ_ARRAY_FOR,
                        "array changed during iteration",
                    ));
                }
            }
            Ok(Value::empty())
        }
        "exists" => {
            wa!(args.len() != 3, "exists", "arrayName");
            // Semantic check: an array stays alive after its last element
            // is unset (registry marker), a scalar is not an array.  The
            // element count answers the elements-exist case in O(1)
            // (elements can only be created through the marked array
            // write path, so a name with a count has — at most — those
            // elements); an untracked name has no array.
            let exists = array_alive(interp, array_name);
            Ok(Value::from_bool(exists))
        }
        "unset" => {
            wa!(
                args.len() < 3 || args.len() > 4,
                "unset",
                "arrayName ?pattern?"
            );
            let pattern = (args.len() > 3).then(|| args[3].as_str());
            let Some(pat) = pattern else {
                // tclsh：无 pattern 的 array unset = 整数组 unset；9.1
                // 变量不存在静默成功，标量 no-op，trace 抛错不传播。
                if array_alive(interp, array_name) {
                    let _ = interp.unset_var(array_name);
                }
                return Ok(Value::empty());
            };
            let (owner_fi, base) = interp.array_owner(array_name);
            // D1 步骤 3：枚举经宿主 Var 的元素子表（插入序——逐元素
            // unset trace 的触发序 = 插入序，与旧平键枚举序逐字同）。
            let elements_to_remove: Vec<String> = match array_elements(interp, owner_fi, &base) {
                Some(t) => t
                    .order_entries()
                    .filter(|(_, v)| v.has_value())
                    .filter(|(k, _)| glob_match(pat, k))
                    .map(|(k, _)| k.to_string())
                    .collect(),
                None => Vec::new(),
            };
            for elem in elements_to_remove {
                // Through the name as given: `array unset ::a 1` inside a
                // proc reached a local `a(1)` when the key was spelled
                // for the owner's table, and unset nothing.  裸名形：
                // 整数组扫描的元素 unset trace 的 name1 = 裸数组名
                // （9.1 实测 {tb j unset}，与 unset tb(j) 直元素的
                // {tb(j) j unset} 相对，C 阶段钉形）。
                // perf-lint:expect(PERF012, reason = "per-command element-name construction — once per script-level operation")
                let _ = interp.unset_var_form(&format!("{}({})", array_name, elem), false);
            }
            Ok(Value::empty())
        }
        _ => unreachable!("resolve_array_subcmd validated the subcommand"),
    }
}

#[cfg(test)]
mod search_tests {
    use crate::interp::commands::list::test_helpers::{check_lines, eq_fresh, eq_tests};

    include!("data/array_test_cases.txt");

    /// Adding an element invalidates existing searches; overwriting or a
    /// failed unset does not.
    #[test]
    fn test_search_invalidation() {
        check_lines(include_str!("data/array_search_invalidation.txt"));
    }

    /// Missing or scalar arrayName → "X" isn't an array.
    #[test]
    fn test_search_isnt_array() {
        check_lines(include_str!("data/array_search_isnt_array.txt"));
    }

    /// tclsh usage strings (wrong # args) incl. prefix-resolved subcommands.
    #[test]
    fn test_array_usage_strings() {
        check_lines(include_str!("data/array_usage_cases.txt"));
    }

    /// Prefix ambiguity mirrors tclsh's canonical subcommand list.
    #[test]
    fn test_array_prefix_ambiguity() {
        check_lines(include_str!("data/array_prefix_cases.txt"));
    }
}

/// env 数组基名判定（`env` / `::env`——array 面的 environ 刷新守卫）。
fn is_env_array_name(name: &str) -> bool {
    name.trim_start_matches(':') == "env"
}
